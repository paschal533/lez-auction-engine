//! Least authority (ruling R13-9): every plan marks [`Authority::Signer`] exactly on its signer's
//! engine proxy `(signer, E)` (admin, keeper and owner roots) and, for a payer, on its token actor
//! `(payer, T)`, the holding that pays; `Init` also marks the holding the protocol token's first
//! supply is written to, which upstream's token only writes if that holding authorises it
//! (Plan 16); a permissionless plan marks nothing. Each set is pinned exactly, the plan
//! simulates through the SDK and applies in-process with those marks and no others, and the plan
//! without any one of its marks fails simulation, so no set is wider than it needs to be. Plus the
//! SDK's recommended clock granularity (ruling R13-2) and the rounded time claim.

use std::collections::BTreeSet;

use auction_engine_params::args::{DEBT_RELIST_DELAY_MS, EngineParamsArgs};
use borsh::{BorshDeserialize, BorshSerialize};
use engine_core::msg::{EngineMsg, ProtocolGenesis};
use harness::{
    Chain, Key, World,
    system::{TAKER, TAKER_GENESIS},
    world::{CLOCK_GRANULARITY_MS, RAY, SALT, SLACK_MS},
};
use lee::{AccountId, Actor, Authority};
use sdk::{
    BidArgs, Deployment, InitArgs, LiquidateArgs, Plan, SdkError, StateSource, TakeArgs, plan_bid,
    plan_check_solvency, plan_claim_leftover, plan_close_debt, plan_close_surplus, plan_init,
    plan_liquidate, plan_observe_feed, plan_set_collateral, plan_set_pause_level, plan_set_slack,
    plan_settle_debt, plan_settle_empty, plan_start_debt, plan_start_surplus, plan_take_debt,
    plan_take_surplus, recommended_clock_granularity, rounded_claim_ms, simulate_with,
};

const COLLATERAL: u128 = 500_000;
const DEBT: u128 = 600_000;
const TARGET: u128 = 660_000;
const FUNDS: u128 = 1_000_000;
const T: u64 = 1_000_000;
/// `EngineParamsArgs::defaults_for_tests().system_ttl_ms`.
const TTL: u64 = 14_400_000;

/// The harness chain as the SDK's state source.
struct InProcess<'c>(&'c Chain);

impl StateSource for InProcess<'_> {
    fn actor_state(&self, actor: Actor) -> Option<Vec<u8>> {
        self.0.raw_state(actor)
    }

    fn account_exists(&self, account: AccountId) -> bool {
        self.0.account_exists(account)
    }
}

/// The actors `plan` marks [`Authority::Signer`].
fn marks(plan: &Plan) -> BTreeSet<Actor> {
    plan.actors()
        .into_iter()
        .filter_map(|(actor, authority)| (authority == Authority::Signer).then_some(actor))
        .collect()
}

fn set<const N: usize>(actors: [Actor; N]) -> BTreeSet<Actor> {
    actors.into_iter().collect()
}

fn deployment(w: &World) -> Deployment {
    Deployment::load(&InProcess(&w.chain), w.engine, w.config.account_id).expect("config loads")
}

/// [`least_of`] for an engine plan.
fn least(w: &mut World, label: &str, plan: &Plan, keys: &[&Key], expected: &BTreeSet<Actor>) {
    least_of::<EngineMsg>(w, label, plan, keys, expected);
}

/// Pins `plan`'s marks to `expected`, then: it simulates through the SDK (paid by the admin) with
/// exactly those marks; without any one of them it fails simulation (each is needed); and it
/// applies in-process declaring exactly its own marks, signed by `keys`. `M` is the root
/// message's type.
fn least_of<M: BorshDeserialize + BorshSerialize>(
    w: &mut World,
    label: &str,
    plan: &Plan,
    keys: &[&Key],
    expected: &BTreeSet<Actor>,
) {
    assert_eq!(&marks(plan), expected, "{label}: the marks");
    let simulate =
        |plan: &Plan| simulate_with(&InProcess(&w.chain), w.chain.catalog(), plan, w.admin);
    simulate(plan).unwrap_or_else(|err| panic!("{label} simulates with its marks: {err}"));
    for dropped in expected {
        let narrower = Plan {
            signer_marks: plan
                .signer_marks
                .iter()
                .copied()
                .filter(|actor| actor != dropped)
                .collect(),
            ..plan.clone()
        };
        match simulate(&narrower) {
            Err(SdkError::WouldRevert(reason)) => println!("{label} without {dropped:?}: {reason}"),
            other => panic!("{label} without the mark {dropped:?}: {other:?}"),
        }
    }
    let msg: M = borsh::from_slice(&plan.message).expect("the root message decodes");
    let applied = if plan.evidence.is_empty() {
        w.chain.send_marked(plan.root, &plan.actors(), keys, &msg)
    } else {
        // Only permissionless plans carry evidence here: the harness marks nothing without keys,
        // which is the plan's own (empty) set.
        assert!(
            expected.is_empty() && keys.is_empty(),
            "{label}: evidence with marks"
        );
        w.chain
            .send_with_evidence(plan.root, &plan.actors, keys, &plan.evidence, &msg)
    };
    applied.unwrap_or_else(|err| panic!("{label} applies with its marks: {err}"));
}

#[test]
fn recommended_clock_granularity_is_one() {
    for slack_ms in [1, 60_000, 300_000] {
        let granularity = recommended_clock_granularity(slack_ms);
        assert_eq!(granularity, 1, "slack {slack_ms}");
        // The engine accepts `1..=slack_ms + 1`.
        assert!(
            (1..=slack_ms + 1).contains(&granularity),
            "slack {slack_ms}"
        );
    }
}

#[test]
fn a_claim_is_the_clock_reading_rounded_down_to_the_granularity() {
    assert_eq!(rounded_claim_ms(125_400, 1), 125_400);
    assert_eq!(rounded_claim_ms(125_400, 1_000), 125_000);
    assert_eq!(rounded_claim_ms(125_400, 60_000), 120_000);
    assert_eq!(rounded_claim_ms(119_999, 60_000), 60_000);
    assert_eq!(rounded_claim_ms(0, 3_000), 0);
}

/// The world's `Init` arguments with the protocol token's genesis `protocol_genesis`.
fn init_args(w: &World, protocol_genesis: Option<ProtocolGenesis>) -> InitArgs {
    InitArgs {
        salt: SALT,
        params: World::engine_params(),
        host: w.params,
        token: w.token,
        stable_def: w.stable_def,
        oracle: w.oracle,
        clock: w.chain.clock(),
        slack_ms: SLACK_MS,
        ref_oracle: None,
        protocol_genesis,
        ext: risk_core::EngineExtArgs::legacy(),
        clock_granularity_ms: CLOCK_GRANULARITY_MS,
        host_kind: sdk::HostKind::Mock,
    }
}

/// `Init` with a genesis: the recipient's own account is the protocol token's first holding, so
/// it signs beside the admin and the plan marks its token actor beside the admin's proxy; without
/// either mark the plan fails simulation. A recipient that is the admin itself signs once.
#[test]
fn init_with_a_genesis_marks_the_recipients_holding() {
    let mut w = World::bare_at(RAY / 2);
    let admin_key = w.admin_key.clone();
    let (recipient_key, recipient) = w.chain.key("genesis-recipient");
    w.chain.fund(recipient, 1);
    let genesis = ProtocolGenesis {
        to: recipient,
        supply: TAKER_GENESIS,
    };

    let init = plan_init(w.engine, w.admin, init_args(&w, Some(genesis))).expect("init plan");
    assert_eq!(init.signers, vec![w.admin, recipient]);
    let expected = set([
        Actor::new(w.admin, w.engine),
        Actor::new(recipient, w.token),
    ]);
    least(
        &mut w,
        "init with a genesis",
        &init,
        &[&admin_key, &recipient_key],
        &expected,
    );
    assert_eq!(w.balance(recipient, w.protocol_def()), TAKER_GENESIS);

    let own = ProtocolGenesis {
        to: w.admin,
        supply: TAKER_GENESIS,
    };
    let init = plan_init(w.engine, w.admin, init_args(&w, Some(own))).expect("init plan");
    assert_eq!(init.signers, vec![w.admin], "the admin signs once");
    assert_eq!(
        marks(&init),
        set([Actor::new(w.admin, w.engine), Actor::new(w.admin, w.token)])
    );
}

/// The slice: admin (`SetCollateral`, `SetPauseLevel`) and keeper (`Liquidate`) roots and the
/// owner's `ClaimLeftover` mark their engine proxy; `Init` marks the admin's proxy and, with no
/// genesis, the admin's own token actor (the protocol token's first, empty holding); a bidder
/// marks its token actor; the permissionless `SettleEmpty` marks nothing.
#[test]
fn slice_plans_mark_least_authority() {
    let mut w = World::bare_at(RAY / 2);
    let (admin_key, keeper_key) = (w.admin_key.clone(), w.keeper_key.clone());
    let admin_proxy = set([Actor::new(w.admin, w.engine)]);

    let init = plan_init(w.engine, w.admin, init_args(&w, None)).expect("init plan");
    assert_eq!(init.signers, vec![w.admin]);
    let admin_marks = set([Actor::new(w.admin, w.engine), Actor::new(w.admin, w.token)]);
    least(&mut w, "init", &init, &[&admin_key], &admin_marks);

    let d = deployment(&w);
    let setc = plan_set_collateral(&d, w.collateral_def, World::collateral_args(), w.now_ms)
        .expect("set-collateral plan");
    least(&mut w, "set_collateral", &setc, &[&admin_key], &admin_proxy);
    let pause = plan_set_pause_level(&d, w.collateral_def, 0, w.now_ms).expect("pause plan");
    least(
        &mut w,
        "set_pause_level",
        &pause,
        &[&admin_key],
        &admin_proxy,
    );
    w.bind_host().expect("the host binds the config actor");

    w.set_now_ms(T);
    let position = w.open_unsafe_position(COLLATERAL, DEBT);
    w.set_price(RAY / 2);
    let host_vault = w.host_vault(position);
    let host_actors = [Actor::new(position, w.host_prog), host_vault];
    let args = LiquidateArgs {
        keeper: w.keeper,
        collateral_def: w.collateral_def,
        position,
        nonce: 0,
        now_ms: T,
    };
    let liq = plan_liquidate(&d, &args, &host_actors).expect("liquidate plan");
    let keeper_proxy = set([Actor::new(w.keeper, w.engine)]);
    least(&mut w, "liquidate", &liq, &[&keeper_key], &keeper_proxy);

    let bidder = w.fund_bidder("bidder", FUNDS);
    let bid = plan_bid(
        &d,
        &BidArgs {
            bidder: bidder.account,
            collateral_to: w.holding_account(bidder.account, w.collateral_def),
            collateral_def: w.collateral_def,
            position,
            nonce: 0,
            max_debt_in: TARGET,
            min_collateral_out: 0,
            now_ms: T,
        },
    )
    .expect("bid plan");
    let payer = set([Actor::new(bidder.account, w.token)]);
    least(&mut w, "bid", &bid, &[&bidder.key], &payer);

    let owner = w.owner_of(position);
    let (owner_account, owner_key) = (owner.account, owner.key.clone());
    let claim =
        plan_claim_leftover(&d, (owner_account, owner_account), position, 0).expect("claim plan");
    let owner_proxy = set([Actor::new(owner_account, w.engine)]);
    least(
        &mut w,
        "claim_leftover",
        &claim,
        &[&owner_key],
        &owner_proxy,
    );

    let empty = w.open_unsafe_position(3, 10_000);
    w.set_price(RAY / 2);
    w.liquidate(empty, 0).expect("the reward takes the lot");
    let settle = plan_settle_empty(&d, w.collateral_def, empty, 0).expect("settle plan");
    least(&mut w, "settle_empty", &settle, &[], &BTreeSet::new());
}

fn token_params() -> EngineParamsArgs {
    EngineParamsArgs {
        protocol_token_enabled: true,
        ref_oracle_enabled: true,
        ..World::engine_params()
    }
}

/// No protocol token: `ObserveFeed`, `SettleDebt` and `CheckSolvency` mark nothing; `SetSlack`
/// marks the admin's proxy.
#[test]
fn permissionless_system_plans_mark_nothing() {
    let mut w = World::new();
    w.set_now_ms(T);
    w.book_shortfall();
    let admin_key = w.admin_key.clone();
    let d = deployment(&w);
    let none = BTreeSet::new();

    let observe = plan_observe_feed(&d, w.collateral_def, T).expect("observe plan");
    least(&mut w, "observe_feed", &observe, &[], &none);
    let settle = plan_settle_debt(&InProcess(&w.chain), &d, u128::MAX).expect("settle plan");
    least(&mut w, "settle_debt", &settle, &[], &none);
    let check = plan_check_solvency(&InProcess(&w.chain), &d, T).expect("check plan");
    least(&mut w, "check_solvency", &check, &[], &none);

    let slack = plan_set_slack(&InProcess(&w.chain), &d, w.admin, 30_000, 15_000, w.now_ms)
        .expect("set-slack plan");
    let admin_proxy = set([Actor::new(w.admin, w.engine)]);
    least(&mut w, "set_slack", &slack, &[&admin_key], &admin_proxy);
}

/// The surplus and debt auctions: a taker marks its token actor, the holding that pays (its
/// protocol holding for a surplus take, its stablecoin holding for a debt take); starts and
/// closes mark nothing.
#[test]
fn takes_mark_the_payers_token_actor() {
    let mut w = World::with_system(token_params());
    w.set_now_ms(T);
    // The taker's own account is its protocol holding (the genesis); its stablecoin is another.
    let (taker_key, taker) = w.chain.key(TAKER);
    let d = deployment(&w);
    let none = BTreeSet::new();
    let payer = set([Actor::new(taker, w.token)]);
    let buffer = w.buffer().account_id;
    w.donate_stable(buffer, 1_500);

    let start = plan_start_surplus(&InProcess(&w.chain), &d, 0, T).expect("start plan");
    least(&mut w, "start_surplus", &start, &[], &none);
    let take = TakeArgs {
        taker,
        pay_to: w.holding_account(taker, w.stable_def),
        nonce: 0,
        amount_coin: 500,
        limit: TAKER_GENESIS,
        now_ms: T,
    };
    let take_surplus = plan_take_surplus(&d, take).expect("take plan");
    least(&mut w, "take_surplus", &take_surplus, &[&taker_key], &payer);

    w.donate_stable(buffer, 500);
    w.start_surplus(1)
        .expect("the second surplus auction starts");
    w.set_now_ms(T + TTL);
    let close = plan_close_surplus(&InProcess(&w.chain), &d, 1, T + TTL).expect("close plan");
    least(&mut w, "close_surplus", &close, &[], &none);

    let mut w = World::with_system(token_params());
    w.set_now_ms(T);
    w.book_shortfall();
    // A debt take is paid in stablecoin, from the taker's stablecoin holding, which signs.
    let (_, identity) = w.chain.key(TAKER);
    w.fund_bidder(TAKER, 1_000);
    let taker = w.holding_account(identity, w.stable_def);
    let taker_key = w.holding_key(identity, w.stable_def).expect("its key");
    let d = deployment(&w);
    let payer = set([Actor::new(taker, w.token)]);
    let start = plan_start_debt(&InProcess(&w.chain), &d, 0, T).expect("start plan");
    least(&mut w, "start_debt", &start, &[], &none);
    let take = TakeArgs {
        taker,
        pay_to: identity,
        nonce: 0,
        amount_coin: 500,
        limit: 0,
        now_ms: T,
    };
    let take_debt = plan_take_debt(&d, take).expect("take plan");
    least(&mut w, "take_debt", &take_debt, &[&taker_key], &payer);

    let relist = T + DEBT_RELIST_DELAY_MS;
    w.set_now_ms(relist);
    w.start_debt(1).expect("the second debt auction starts");
    w.set_now_ms(relist + TTL);
    let close = plan_close_debt(&d, 1, relist + TTL).expect("close plan");
    least(&mut w, "close_debt", &close, &[], &none);
}

/// A mark on an actor whose account does not sign is refused by LEZ before execution (and not
/// caught by simulation): the SDK refuses to build such a message.
#[test]
fn a_mark_on_an_account_that_does_not_sign_is_refused() {
    let w = World::new();
    let d = deployment(&w);
    let observe = plan_observe_feed(&d, w.collateral_def, 0).expect("observe plan");
    let marked = Plan {
        signer_marks: vec![w.oracle],
        ..observe
    };
    match simulate_with(&InProcess(&w.chain), w.chain.catalog(), &marked, w.admin) {
        Err(SdkError::WouldRevert(reason)) => assert!(
            reason.contains("carries signer authority its account does not sign for"),
            "{reason}"
        ),
        other => panic!("a mark on a non-signing account: {other:?}"),
    }
}

/// The session's token and mock-host plans (`sdk::session`, the e2e fixtures): each marks the
/// smallest set its program needs, checked the same way against the harness world.
#[cfg(feature = "session")]
mod session_plans {
    use mock_host_core::HostMsg;
    use sdk::session::{Programs, Setup, Signer};
    use upstream_token_core::Message as TokenMsg;

    use super::*;

    fn signer(key: &Key) -> Signer {
        Signer {
            key: key.secret().clone(),
            account: key.account(),
        }
    }

    /// The session's fixtures over the world's token, oracle and mock host.
    fn setup(w: &mut World) -> Setup {
        let (publisher_key, _) = w.chain.key("publisher");
        Setup {
            p: Programs {
                token: w.token,
                oracle: w.oracle.program_account_id,
                host: w.host_prog,
                relay: w.publisher.program_account_id,
                engine: w.engine,
            },
            params: w.params,
            params_key: signer(&w.params_key),
            oracle: w.oracle,
            publisher: signer(&publisher_key),
            whale: signer(&w.whale_key),
            collateral_def: w.collateral_def,
            stable_def: w.stable_def,
        }
    }

    /// Funding an owner marks the whale's token actor; opening a position marks the owner's
    /// host proxy and token actor (the deposit's debit); generating debt marks only the proxy.
    /// On upstream's token the owner's own account is its collateral holding, initialised before
    /// it is funded, and the debt is minted to another account, a stablecoin holding.
    #[test]
    fn opening_a_position_marks_the_owners_proxy_and_token_actor() {
        let mut w = World::new();
        let s = setup(&mut w);
        let (owner_key, owner) = w.chain.key("session-owner");
        w.chain.fund(owner, 1);
        w.ensure_holding(owner, w.collateral_def);
        let (_, debt_to) = w.chain.key("session-owner/stable");
        w.ensure_holding(debt_to, w.stable_def);
        let whale_key = w.whale_key.clone();

        let fund = s.fund_plan(owner, COLLATERAL, vec![]).expect("fund plan");
        let whale = set([Actor::new(s.whale.account, w.token)]);
        least_of::<TokenMsg>(&mut w, "fund owner", &fund, &[&whale_key], &whale);

        let open = s.open_plan(owner, COLLATERAL).expect("open plan");
        let proxy = Actor::new(owner, w.host_prog);
        let owner_marks = set([proxy, Actor::new(owner, w.token)]);
        least_of::<HostMsg>(&mut w, "open position", &open, &[&owner_key], &owner_marks);

        let generate = s
            .generate_plan(owner, DEBT / 6, debt_to)
            .expect("generate plan");
        least_of::<HostMsg>(
            &mut w,
            "generate debt",
            &generate,
            &[&owner_key],
            &set([proxy]),
        );
        assert_eq!(w.balance(debt_to, w.stable_def), DEBT / 6);
        assert_eq!(w.balance(owner, w.collateral_def), 0, "all deposited");
    }

    /// A definition marks its own token actor and that of its first holding: upstream's token
    /// writes each only where its account authorises it. Neither account exists beforehand, as
    /// in a live session, where they are fresh signers.
    #[test]
    fn a_definition_marks_itself_and_its_first_holding() {
        let mut w = World::bare();
        let s = setup(&mut w);
        let (definition_key, definition) = w.chain.key("session-definition");
        let (first_key, first) = w.chain.key("session-definition/first");

        let new = s
            .definition_plan(definition, ("session", 7), None, first)
            .expect("definition plan");
        let both = set([Actor::new(definition, w.token), Actor::new(first, w.token)]);
        let keys = [&definition_key, &first_key];
        least_of::<TokenMsg>(&mut w, "new definition", &new, &keys, &both);
        assert_eq!(w.supply(definition), 7);
        assert_eq!(w.balance(first, definition), 7);
    }

    /// Initialising a holding marks the holder's own token actor, and the account can then be
    /// paid: the whale funds it.
    #[test]
    fn initialising_a_holding_marks_the_holders_token_actor() {
        let mut w = World::new();
        let s = setup(&mut w);
        let (holder_key, holder) = w.chain.key("session-holder");
        let whale_key = w.whale_key.clone();

        let init = s
            .holding_plan(holder, w.collateral_def)
            .expect("holding plan");
        let at = set([Actor::new(holder, w.token)]);
        least_of::<TokenMsg>(&mut w, "init holding", &init, &[&holder_key], &at);

        let fund = s.fund_plan(holder, COLLATERAL, vec![]).expect("fund plan");
        let whale = set([Actor::new(s.whale.account, w.token)]);
        least_of::<TokenMsg>(&mut w, "fund holder", &fund, &[&whale_key], &whale);
        assert_eq!(w.balance(holder, w.collateral_def), COLLATERAL);
    }

    /// Binding the host to the engine's config marks the host params actor.
    #[test]
    fn binding_the_host_marks_its_params_actor() {
        let mut w = World::bare();
        let s = setup(&mut w);
        let params_key = w.params_key.clone();
        let bind = s.bind_plan(w.config).expect("bind plan");
        let params = set([w.params]);
        least_of::<HostMsg>(&mut w, "bind", &bind, &[&params_key], &params);
    }
}
