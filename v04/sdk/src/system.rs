//! Plans of the system instructions (design note §4.2 rows 1, 3, 9-16): `SetEngineParams`,
//! `ObserveFeed`, `SettleDebt`, the surplus and debt auctions and `CheckSolvency`.
//!
//! A plan declares the actors its run touches, plus the ones it *may* touch once state another
//! party can change has moved between planning and inclusion (ruling R-8b). An undeclared actor
//! reverts the whole transaction, and a revert is charged its whole gas limit (ADR-061), so an
//! exact prediction would let anyone make a keeper pay for nothing: crediting 1 unit of
//! stablecoin to the buffer (credits are permissionless) turns a no-burn settle into a burn, and
//! a booked shortfall turns a `Healthy` check into a `Freeze`, both through actors an exact plan
//! left out. Hence the may-touch actors, declared whatever today's state predicts:
//!
//! - the stablecoin definition (the implicit settle's `Burn` at the buffer lowers its supply) on
//!   `StartDebt`, `CheckSolvency` and a non-zero `SettleDebt` whenever the accounting carries
//!   unbacked debt (a start of a surplus auction that simulates as successful declares it always:
//!   the new vault's initialisation asks it; a refused start declares only what runs before the
//!   refusal);
//! - the bound host on `CheckSolvency` whenever the config can freeze (no protocol token, or
//!   `freeze_on_bad_debt`);
//! - what a successful start touches, on `StartSurplus` and `StartDebt` whenever the reference
//!   oracle answers the standard price read (`ref_scale` 2): it computes its price on chain, so a
//!   plan cannot tell whether that price lets the auction start.
//!
//! So a 1-unit donation to the buffer cannot revert a pending `CheckSolvency` or `StartDebt` (the
//! griefing fix of ruling R-8b). One race remains: the definition is keyed on `unbacked_debt` at
//! planning time, so a plan built at zero leaves it out; if a shortfall is booked together with a
//! buffer credit before inclusion, the send reverts and is charged its gas limit (ADR-061), and
//! the keeper re-plans from fresh state.
//!
//! A declared actor the run does not reach costs nothing: it does not execute. Everything else is
//! exact. Where it depends on state the attacker cannot steer cheaply (a transfer back only from a
//! non-empty vault, the accounting only if `SetEngineParams` changes a locked field, a start's
//! auction only if the start succeeds at a price the plan can read), the plan reads `source` and runs the engine's own pure
//! computation (`engine_core::system`) at the claimed time; a plan whose state then changes fails
//! its pre-send simulation rather than being sent. An op the computation refuses declares only
//! what runs before the refusal (and the may-touch actors), so the simulation reports the
//! engine's own error.
//!
//! Token actors (ADR-089, Plan 16): on upstream's token the buffer, the protocol sink and each
//! surplus vault are holdings, each the token actor of its own PDA; the buffer and the sink exist
//! from `Init` on and a surplus vault is initialised by its `StartSurplus`. A take's payer and
//! `pay_to` are *holding accounts* (see [`crate::builder`]); `pay_to` must already hold the right
//! definition.
//!
//! Evidence: the buffer always exists, so no plan needs evidence for it ([`buffer_evidence`] is
//! empty). The plans that claim time (`StartSurplus`, `StartDebt`, `CheckSolvency`) read the
//! reference oracle, which may sit at an account nobody has funded yet (final review Minor 1):
//! while that account is absent they attach the deployment's
//! [`Deployment::ref_oracle_evidence`]. An oracle lives at a key account, so that is `Key`, whose
//! public key the chain does not record: the caller supplies it, and a plan without it fails
//! with [`SdkError::MissingState`]. The absent oracle then reads as unpublished (the admin price).

use auction_engine_params::args::EngineParamsArgs;
use engine_core::{
    SystemCtx,
    actors::{accounting_actor, collateral_actor, config_actor, protocol_def},
    msg::EngineMsg,
    state::{AccountingState, ConfigState, OracleReadingRec, SystemParamsRec},
    system::{ref_price, start_debt_op, start_surplus_op},
    system_state::RefReading,
};
use lee::{AccountId, Actor, PublicAccountEvidence};
use oracle_core::OracleState;
use risk_core::{EngineExtArgs, REF_SCALE_STANDARD};
use upstream_token_core::TokenState;

use crate::{
    SdkError,
    builder::{Deployment, Marks, Plan},
    simulate::StateSource,
};

/// The fields of `SetEngineParams`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetEngineParamsArgs {
    pub salt: u64,
    pub params: EngineParamsArgs,
    /// The reference oracle, present iff `params.ref_oracle_enabled`.
    pub ref_oracle: Option<Actor>,
    /// The engine's reference-oracle and relist parameters (Plan 10, R10-1).
    pub ext: EngineExtArgs,
    /// The clock claim, ms; checked against the clock only if the change queues (Plan 12).
    pub now_ms: u64,
}

/// A take from a surplus or debt auction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TakeArgs {
    /// The taker, who signs (its tokens pay).
    pub taker: AccountId,
    /// Is paid what the take buys (the stablecoin of a surplus take, the protocol tokens of a
    /// debt take); the taker itself, or any other account.
    pub pay_to: AccountId,
    pub nonce: u64,
    pub amount_coin: u128,
    /// `max_protocol_in` for a surplus take, `min_protocol_out` for a debt take.
    pub limit: u128,
    /// The clock claim, ms.
    pub now_ms: u64,
}

/// `SetEngineParams` at the admin's proxy, signed by the admin: proxy, config and the clock (a
/// change that queues claims time; an unreached actor costs nothing); the config's
/// recorded collateral actor (`AssertCapAtMost`) if it has one; the accounting
/// (`AssertSystemIdle`) if the protocol token, the reference oracle, the system parameters or
/// `ext.ref_scale` change (R10-5), as the engine decides it from the config's state in `source`.
///
/// # Errors
/// [`SdkError::MissingState`] if the config is absent or does not decode; [`SdkError::Encode`].
pub fn plan_set_engine_params(
    source: &impl StateSource,
    engine: AccountId,
    admin: AccountId,
    args: SetEngineParamsArgs,
) -> Result<Plan, SdkError> {
    let config = config_actor(engine, admin, args.salt);
    let state = config_state(source, config)?;
    let proxy = Actor::new(admin, engine);
    let mut actors = vec![proxy, config, state.clock];
    actors.extend(
        state
            .collateral_def
            .map(|def| collateral_actor(engine, config.account_id, def)),
    );
    // A params set the engine refuses reverts at the config, before either assertion.
    if let Ok(system) = args.params.validate() {
        let next_token = args
            .params
            .protocol_token_enabled
            .then(|| protocol_def(engine, config.account_id));
        let locked_fields_change = next_token != state.protocol_token
            || args.ref_oracle != state.protocol_token_oracle
            || SystemParamsRec::from_core(&system) != state.system
            || args.ext.ref_scale != state.ext.engine.ref_scale;
        if locked_fields_change {
            actors.push(accounting_actor(engine, config.account_id));
        }
    }
    let msg = EngineMsg::SetEngineParams {
        salt: args.salt,
        params: Box::new(args.params),
        ref_oracle: args.ref_oracle,
        ext: Box::new(args.ext),
        now_ms: args.now_ms,
    };
    Plan::new(proxy, actors, Marks::Proxy(proxy), Vec::new(), &msg)
}

/// `SetSlack` at the admin's proxy, signed by the admin: the proxy, the config and the clock (a
/// change that queues claims time), and the config's recorded collateral actor (`SlackUpdate`) if it has one, as read from `source`. The
/// new `clock_granularity_ms` must lie in `1..=slack_ms + 1` (ruling R13-2; see
/// [`crate::recommended_clock_granularity`]).
///
/// # Errors
/// [`SdkError::MissingState`] if the config is absent or does not decode; [`SdkError::Encode`].
pub fn plan_set_slack(
    source: &impl StateSource,
    d: &Deployment,
    admin: AccountId,
    slack_ms: u64,
    clock_granularity_ms: u64,
    now_ms: u64,
) -> Result<Plan, SdkError> {
    let proxy = Actor::new(admin, d.engine);
    let state = config_state(source, d.config)?;
    let mut actors = vec![proxy, d.config, d.clock];
    actors.extend(
        state
            .collateral_def
            .map(|def| collateral_actor(d.engine, d.config.account_id, def)),
    );
    let msg = EngineMsg::SetSlack {
        salt: d.salt,
        slack_ms,
        clock_granularity_ms,
        now_ms,
    };
    Plan::new(proxy, actors, Marks::Proxy(proxy), Vec::new(), &msg)
}

/// `AcceptHostOracle` at the admin's proxy, signed by the admin (ADR-092; upstream's host kind
/// only): the proxy, the config, the oracle to accept, the host, and the config's recorded
/// collateral actor (`OracleUpdate`) if it has one, as read from `source`. The engine accepts
/// only the oracle the host's state names and that answers the price read. Once it has
/// applied, `d.oracle` is out of date: build later plans from a [`Deployment`] that names
/// `oracle`.
///
/// # Errors
/// [`SdkError::MissingState`] if the config is absent or does not decode; [`SdkError::Encode`].
pub fn plan_accept_host_oracle(
    source: &impl StateSource,
    d: &Deployment,
    admin: AccountId,
    oracle: Actor,
) -> Result<Plan, SdkError> {
    let proxy = Actor::new(admin, d.engine);
    let state = config_state(source, d.config)?;
    let mut actors = vec![proxy, d.config, oracle, d.host];
    actors.extend(
        state
            .collateral_def
            .map(|def| collateral_actor(d.engine, d.config.account_id, def)),
    );
    let msg = EngineMsg::AcceptHostOracle {
        salt: d.salt,
        oracle,
    };
    Plan::new(proxy, actors, Marks::Proxy(proxy), Vec::new(), &msg)
}

/// `ObserveFeed` at the collateral actor, permissionless: collateral actor, host params, oracle,
/// clock.
///
/// # Errors
/// [`SdkError::Encode`] if the message does not encode.
pub fn plan_observe_feed(
    d: &Deployment,
    collateral_def: AccountId,
    now_ms: u64,
) -> Result<Plan, SdkError> {
    let root = d.collateral(collateral_def);
    let actors = vec![root, d.host, d.oracle, d.clock];
    let msg = EngineMsg::ObserveFeed {
        config: d.config.account_id,
        collateral_def,
        now_ms,
    };
    Plan::new(root, actors, Marks::Nobody, Vec::new(), &msg)
}

/// `SettleDebt` at the config, permissionless: config, accounting, the buffer (read, and burnt
/// from) and, if the settle may burn (a non-zero `amount` while the accounting carries unbacked
/// debt; see the module doc), the stablecoin definition.
///
/// # Errors
/// [`SdkError::MissingState`] if the config or the accounting does not decode, or the buffer is
/// not a stablecoin holding; [`SdkError::Encode`].
pub fn plan_settle_debt(
    source: &impl StateSource,
    d: &Deployment,
    amount: u128,
) -> Result<Plan, SdkError> {
    let reading = SystemReading::load(source, d, false)?;
    let mut actors = reading.base(d);
    if amount > 0 {
        actors.extend(reading.may_burn(d));
    }
    let msg = EngineMsg::SettleDebt {
        config: d.config.account_id,
        amount,
    };
    Plan::new(d.config, actors, Marks::Nobody, reading.evidence, &msg)
}

/// `StartSurplus` at the config, permissionless: config, accounting, the buffer (read, then
/// debited the lot), the clock, the reference oracle (if configured); then, if the start
/// succeeds, the stablecoin definition (the new vault's initialisation asks it, and an implicit
/// settle's burn lowers its supply), the new auction and its vault (initialised, then credited
/// the lot). With a reference oracle read by the standard price read those are always declared.
///
/// # Errors
/// As [`plan_settle_debt`].
pub fn plan_start_surplus(
    source: &impl StateSource,
    d: &Deployment,
    nonce: u64,
    now_ms: u64,
) -> Result<Plan, SdkError> {
    let reading = SystemReading::load(source, d, true)?;
    let mut actors = reading.base(d);
    let reference = reading.reference(now_ms);
    let started = start_surplus_op(
        &reading.acc,
        &reading.ctx,
        reading.buffer,
        reference,
        now_ms,
        nonce,
    );
    if started.is_ok() || reading.priced_on_chain() {
        actors.extend([
            d.holding(d.stable_def),
            d.surplus(nonce),
            d.surplus_vault(nonce),
        ]);
    }
    let msg = EngineMsg::StartSurplus {
        config: d.config.account_id,
        nonce,
        now_ms,
    };
    Plan::new(d.config, actors, Marks::Nobody, reading.evidence, &msg)
}

/// `TakeSurplus` at the config, signed by the taker, whose token actor `(taker, T)` it marks
/// `Signer` (ruling R13-9): config, clock, the auction, its vault, the accounting, the taker's
/// protocol holding (pays), the protocol sink (the payment is pulled into it and burnt there),
/// the protocol definition, the stablecoin holding `pay_to`.
///
/// # Errors
/// [`SdkError::Encode`] if the message does not encode.
pub fn plan_take_surplus(d: &Deployment, args: TakeArgs) -> Result<Plan, SdkError> {
    let actors = vec![
        d.config,
        d.clock,
        d.surplus(args.nonce),
        d.surplus_vault(args.nonce),
        d.accounting,
        d.holding(args.taker),
        d.protocol_sink(),
        d.holding(d.protocol_def),
        d.holding(args.pay_to),
    ];
    let msg = EngineMsg::TakeSurplus {
        taker: args.taker,
        coin_to: args.pay_to,
        config: d.config.account_id,
        nonce: args.nonce,
        amount_coin: args.amount_coin,
        max_protocol_in: args.limit,
        now_ms: args.now_ms,
    };
    Plan::new(
        d.config,
        actors,
        Marks::Payer(d.holding(args.taker)),
        Vec::new(),
        &msg,
    )
}

/// `CloseSurplus` at the config, permissionless: config, clock, the auction, its vault (read),
/// the accounting; and, if the vault holds anything, the buffer (the transfer back). No evidence.
///
/// # Errors
/// [`SdkError::MissingState`] if the vault is not a stablecoin holding; [`SdkError::Encode`].
pub fn plan_close_surplus(
    source: &impl StateSource,
    d: &Deployment,
    nonce: u64,
    now_ms: u64,
) -> Result<Plan, SdkError> {
    let vault = d.surplus_vault(nonce);
    let mut actors = vec![d.config, d.clock, d.surplus(nonce), vault, d.accounting];
    if balance(source, vault, d.stable_def)? > 0 {
        actors.push(d.buffer());
    }
    let msg = EngineMsg::CloseSurplus {
        config: d.config.account_id,
        nonce,
        now_ms,
    };
    Plan::new(d.config, actors, Marks::Nobody, Vec::new(), &msg)
}

/// `StartDebt` at the config, permissionless: config, accounting, the buffer (read), the clock,
/// the reference oracle (if configured), the stablecoin definition (if the implicit settle may
/// burn); then, if the start succeeds, the new auction (always declared with a reference oracle
/// read by the standard price read).
///
/// # Errors
/// As [`plan_settle_debt`].
pub fn plan_start_debt(
    source: &impl StateSource,
    d: &Deployment,
    nonce: u64,
    now_ms: u64,
) -> Result<Plan, SdkError> {
    let reading = SystemReading::load(source, d, true)?;
    let mut actors = reading.base(d);
    actors.extend(reading.may_burn(d));
    let reference = reading.reference(now_ms);
    let started = start_debt_op(
        &reading.acc,
        &reading.ctx,
        reading.buffer,
        reference,
        now_ms,
        nonce,
    );
    if started.is_ok() || reading.priced_on_chain() {
        actors.push(d.debt(nonce));
    }
    let msg = EngineMsg::StartDebt {
        config: d.config.account_id,
        nonce,
        now_ms,
    };
    Plan::new(d.config, actors, Marks::Nobody, reading.evidence, &msg)
}

/// `TakeDebt` at the config, signed by the taker, whose token actor `(taker, T)` it marks
/// `Signer` (ruling R13-9): config, clock, the auction, the accounting, the taker's stablecoin
/// holding (pays), the buffer (the payment is pulled into it and burnt there), the stablecoin
/// definition, the config's own token actor (the protocol token's mint authority), the protocol
/// definition and the protocol holding `pay_to` (the mint).
///
/// # Errors
/// [`SdkError::Encode`] if the message does not encode.
pub fn plan_take_debt(d: &Deployment, args: TakeArgs) -> Result<Plan, SdkError> {
    let actors = vec![
        d.config,
        d.clock,
        d.debt(args.nonce),
        d.accounting,
        d.holding(args.taker),
        d.buffer(),
        d.holding(d.stable_def),
        d.mint_authority(),
        d.holding(d.protocol_def),
        d.holding(args.pay_to),
    ];
    let msg = EngineMsg::TakeDebt {
        taker: args.taker,
        protocol_to: args.pay_to,
        config: d.config.account_id,
        nonce: args.nonce,
        amount_coin: args.amount_coin,
        min_protocol_out: args.limit,
        now_ms: args.now_ms,
    };
    Plan::new(
        d.config,
        actors,
        Marks::Payer(d.holding(args.taker)),
        Vec::new(),
        &msg,
    )
}

/// `CloseDebt` at the config, permissionless: config, clock, the auction, the accounting.
///
/// # Errors
/// [`SdkError::Encode`] if the message does not encode.
pub fn plan_close_debt(d: &Deployment, nonce: u64, now_ms: u64) -> Result<Plan, SdkError> {
    let actors = vec![d.config, d.clock, d.debt(nonce), d.accounting];
    let msg = EngineMsg::CloseDebt {
        config: d.config.account_id,
        nonce,
        now_ms,
    };
    Plan::new(d.config, actors, Marks::Nobody, Vec::new(), &msg)
}

/// `CheckSolvency` at the config, permissionless: config, accounting, the buffer (read), the
/// clock, the reference oracle (if configured); the stablecoin definition if the implicit settle
/// may burn; the bound host whenever the config
/// can freeze (routed finding 1, ruling R-8b: without a protocol token the threshold alone
/// freezes, ADR-017; with one only if `freeze_on_bad_debt`), whatever the decision on today's
/// state, so a later donation or booked shortfall cannot revert the check.
///
/// # Errors
/// As [`plan_settle_debt`].
pub fn plan_check_solvency(
    source: &impl StateSource,
    d: &Deployment,
    now_ms: u64,
) -> Result<Plan, SdkError> {
    let reading = SystemReading::load(source, d, true)?;
    let mut actors = reading.base(d);
    actors.extend(reading.may_burn(d));
    if reading.ctx.protocol_token.is_none() || reading.ctx.freeze_on_bad_debt {
        actors.push(reading.config.host);
    }
    let msg = EngineMsg::CheckSolvency {
        config: d.config.account_id,
        now_ms,
    };
    Plan::new(d.config, actors, Marks::Nobody, reading.evidence, &msg)
}

/// The evidence a system plan that reads the buffer needs: none. On upstream's token the buffer
/// is a holding the engine initialises at `Init`, so its account always exists (Plan 16, F9).
/// Kept so callers written against the old token still build; it goes with the session's port.
#[must_use]
pub const fn buffer_evidence(
    _source: &impl StateSource,
    _d: &Deployment,
) -> Vec<PublicAccountEvidence> {
    Vec::new()
}

/// The evidence a timed system plan needs for the config's reference oracle `oracle`: none
/// without one or while its account exists; else `supplied` (the deployment's
/// [`Deployment::ref_oracle_evidence`]), which must prove that account. The accounting reads an
/// absent oracle as `Undecodable` (an empty reply), so the plan then prices at the admin price.
fn ref_oracle_evidence(
    source: &impl StateSource,
    oracle: Option<Actor>,
    supplied: Option<&PublicAccountEvidence>,
) -> Result<Vec<PublicAccountEvidence>, SdkError> {
    let Some(oracle) = oracle else {
        return Ok(Vec::new());
    };
    if source.account_exists(oracle.account_id) {
        return Ok(Vec::new());
    }
    match supplied {
        Some(evidence) if evidence.account_id() == Some(oracle.account_id) => {
            Ok(vec![evidence.clone()])
        }
        _ => Err(SdkError::MissingState(format!(
            "the reference oracle's account {} is absent: supply its evidence \
             (Deployment::with_ref_oracle_evidence)",
            oracle.account_id
        ))),
    }
}

/// The reference oracle's reading as the accounting takes it: `Undecodable` unless `oracle`
/// holds our own oracle's state. An oracle that answers the standard price read
/// (`ref_scale` [`REF_SCALE_STANDARD`]) computes its reply on chain, so a plan has only the admin
/// price there, and the starts do not rely on it ([`SystemReading::priced_on_chain`]).
fn ref_reading(source: &impl StateSource, ctx: &SystemCtx, oracle: Actor) -> RefReading {
    if ctx.ext.ref_scale == REF_SCALE_STANDARD {
        return RefReading::Undecodable;
    }
    source
        .actor_state(oracle)
        .and_then(|bytes| OracleState::decode(&bytes))
        .map_or(RefReading::Undecodable, |o| {
            RefReading::Valid(OracleReadingRec {
                price_raw: o.price_ray,
                confidence_raw: o.confidence,
                timestamp_ms: o.timestamp_ms,
            })
        })
}

/// What the accounting reads for a system op, from `source`: the config (its context), the
/// accounting, the buffer's balance and the reference oracle's state.
struct SystemReading {
    config: ConfigState,
    ctx: SystemCtx,
    acc: AccountingState,
    buffer: u128,
    reference: Option<RefReading>,
    evidence: Vec<PublicAccountEvidence>,
    /// Whether the op claims time, and so reads the clock and the reference oracle.
    timed: bool,
}

impl SystemReading {
    /// The reading for an op that claims time iff `timed`: its evidence is, if `timed`, the
    /// reference oracle's.
    fn load(source: &impl StateSource, d: &Deployment, timed: bool) -> Result<Self, SdkError> {
        let config = config_state(source, d.config)?;
        let ctx = SystemCtx::from_config(d.config.account_id, &config);
        let acc = source
            .actor_state(d.accounting)
            .and_then(|bytes| AccountingState::decode(&bytes))
            .ok_or_else(|| SdkError::MissingState("no engine accounting".into()))?;
        let buffer = balance(source, d.buffer(), d.stable_def)?;
        let reference = ctx
            .ref_oracle
            .map(|oracle| ref_reading(source, &ctx, oracle));
        let evidence = if timed {
            let supplied = d.ref_oracle_evidence.as_ref();
            ref_oracle_evidence(source, ctx.ref_oracle, supplied)?
        } else {
            Vec::new()
        };
        Ok(Self {
            config,
            ctx,
            acc,
            buffer,
            reference,
            evidence,
            timed,
        })
    }

    /// The reference price the accounting computes at `now_ms`.
    fn reference(&self, now_ms: u64) -> u128 {
        ref_price(&self.ctx, self.reference, now_ms)
    }

    /// Whether the price comes from an oracle that computes it on chain (the standard price
    /// read), so that whether a start succeeds is known only there.
    fn priced_on_chain(&self) -> bool {
        self.ctx.ref_oracle.is_some() && self.ctx.ext.ref_scale == REF_SCALE_STANDARD
    }

    /// The stablecoin definition while the accounting carries unbacked debt: an implicit settle
    /// (or a `SettleDebt`) may then burn from the buffer, which lowers the definition's supply,
    /// since anyone can credit the buffer between planning and inclusion (ruling R-8b, may-touch).
    fn may_burn(&self, d: &Deployment) -> Option<Actor> {
        (self.acc.unbacked_debt > 0).then(|| d.holding(d.stable_def))
    }

    /// The actors every run of the op touches: config, accounting, the buffer; for an op that
    /// claims time, the clock and the reference oracle.
    fn base(&self, d: &Deployment) -> Vec<Actor> {
        let mut actors = vec![d.config, d.accounting, d.buffer()];
        if self.timed {
            actors.push(d.clock);
            actors.extend(self.ctx.ref_oracle);
        }
        actors
    }
}

/// The config state at `config`.
pub(crate) fn config_state(
    source: &impl StateSource,
    config: Actor,
) -> Result<ConfigState, SdkError> {
    source
        .actor_state(config)
        .and_then(|bytes| ConfigState::decode(&bytes))
        .ok_or_else(|| SdkError::MissingState(format!("no engine config at {}", config.account_id)))
}

/// The balance of `holding`, a holding of `definition`; 0 while it has no token state.
///
/// # Errors
/// [`SdkError::MissingState`] if the state is a definition or a holding of another definition.
pub fn balance(
    source: &impl StateSource,
    holding: Actor,
    definition: AccountId,
) -> Result<u128, SdkError> {
    let Some(bytes) = source
        .actor_state(holding)
        .filter(|bytes| !bytes.is_empty())
    else {
        return Ok(0);
    };
    match borsh::from_slice::<TokenState>(&bytes) {
        Ok(TokenState::Holding(held)) if held.definition_id == definition => Ok(held.balance),
        _ => Err(SdkError::MissingState(format!(
            "{} is not a holding of {definition}",
            holding.account_id
        ))),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use upstream_token_core::{TokenDefinition, TokenHolding};

    use super::*;

    struct States(BTreeMap<Actor, Vec<u8>>);

    impl StateSource for States {
        fn actor_state(&self, actor: Actor) -> Option<Vec<u8>> {
            self.0.get(&actor).cloned()
        }

        fn account_exists(&self, account: AccountId) -> bool {
            self.0.keys().any(|actor| actor.account_id == account)
        }
    }

    fn id(byte: u8) -> AccountId {
        AccountId::new([byte; 32])
    }

    fn held(state: Option<TokenState>) -> Result<u128, SdkError> {
        let holding = Actor::new(id(1), id(9));
        let states = state.map(|state| (holding, state.encode())).into_iter();
        balance(&States(states.collect()), holding, id(2))
    }

    #[test]
    fn a_holding_of_the_definition_reads_its_balance_and_no_state_reads_zero() {
        let holding = TokenState::Holding(TokenHolding {
            definition_id: id(2),
            balance: 77,
        });
        assert_eq!(held(Some(holding)), Ok(77));
        assert_eq!(held(None), Ok(0));
    }

    #[test]
    fn a_holding_of_another_token_or_a_definition_is_not_read_as_a_balance() {
        let other = TokenState::Holding(TokenHolding {
            definition_id: id(3),
            balance: 77,
        });
        let definition = TokenState::Definition(TokenDefinition {
            name: "x".to_owned(),
            total_supply: 77,
            authority: None,
        });
        for state in [other, definition] {
            assert!(matches!(held(Some(state)), Err(SdkError::MissingState(_))));
        }
    }
}
