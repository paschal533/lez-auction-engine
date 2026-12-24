//! The plans before the bid, and the bid: every public actor, private account, presentation,
//! binding and fee.

use lee::{
    Actor, PublicAccountEvidence, RecipientEncryption, SenderPresentation, native_token,
    signature::initial_key,
};
use lee_core::{
    EphemeralSecretKey, PrivateAccountKind, Recipient, native_token::NATIVE_TOKEN_PROGRAM_ID,
};
use sdk::{
    SdkError,
    private::{
        Asset, Binding, FlowState, Funding, PrivateAccount, PrivateFee, PrivatePlan, Role,
        plan_deshield, plan_open_holding, plan_open_private, plan_open_target, plan_private_bid,
    },
};
use upstream_token_core::Message;

use super::{
    INBOX_FEE, NATIVE, STABLE, bid, collateral_def, deployment, inbox, key_set, ready, sent, start,
    start_args, target_keys, token_msg,
};

const fn part(account: lee::AccountId, role: Role) -> PrivateAccount {
    PrivateAccount {
        account,
        role,
        openings: Vec::new(),
    }
}

/// How `plan` presents `actor`: blinded, or the test fails.
fn blinding(plan: &PrivatePlan, actor: Actor) -> [u8; 32] {
    let how = plan
        .presented
        .iter()
        .find_map(|(at, how)| (*at == actor).then_some(*how));
    let Some(SenderPresentation::Blinded(factor)) = how else {
        panic!("{actor:?} is not blinded");
    };
    factor
}

#[test]
fn the_deshield_plans_declare_every_touched_actor() {
    let d = deployment();
    let state = ready(31, 0x31);
    let f = state.one_time.account;
    let p = state.from.account();
    let fee = inbox();
    let plans = plan_deshield(&d, &state, fee, fee).expect("the deshields plan");
    let inbox_actor = Actor::native_balance(fee.inbox);
    let in_proof = PrivateFee::InProof {
        payer: p,
        recipient: fee.inbox,
        amount: INBOX_FEE,
    };

    let native = &plans.native;
    assert_eq!(native.asset, Asset::Native);
    assert_eq!(native.entry.destination(), Actor::native_balance(p));
    assert_eq!(
        sent::<native_token::Message>(native),
        native_token::Message::Transfer {
            to: f,
            amount: NATIVE
        }
    );
    assert_eq!(native.public, vec![Actor::native_balance(f), inbox_actor]);
    let evidence = PublicAccountEvidence::Key(initial_key(state.one_time.key()));
    assert_eq!(native.evidence, vec![evidence]);
    let spends = |program| vec![part(p, Role::Spends(vec![program]))];
    assert_eq!(native.private, spends(NATIVE_TOKEN_PROGRAM_ID));
    assert!(native.bound.is_empty());

    let stable = &plans.stable;
    assert_eq!(stable.asset, Asset::Stable);
    assert_eq!(stable.entry.destination(), d.holding(p));
    assert_eq!(
        token_msg(stable),
        Message::Transfer {
            to: f,
            amount: STABLE
        }
    );
    assert_eq!(stable.public, vec![d.holding(f), inbox_actor]);
    assert!(stable.evidence.is_empty(), "F exists by then");
    assert_eq!(stable.private, spends(d.token));

    for plan in [native, stable] {
        assert!(plan.signers.is_empty() && plan.signer_marks.is_empty());
        assert_eq!(plan.admitted, Some(vec![f, fee.inbox]));
        assert_eq!(plan.fee, in_proof);
        assert!(plan.promoted.is_empty());
    }
    // Every private sender is blinded, and no two presentations share a factor.
    let factors = [
        blinding(native, Actor::native_balance(p)),
        blinding(stable, Actor::native_balance(p)),
        blinding(stable, d.holding(p)),
    ];
    let distinct: std::collections::BTreeSet<_> = factors.iter().collect();
    assert_eq!(distinct.len(), factors.len(), "a factor repeats");
}

/// The stablecoin deshield binds the alias the bid names, so `F` never has funds to bid with
/// while the collateral has nowhere to go; the binding opens with the target's viewing key.
#[test]
fn the_stablecoin_deshield_binds_the_alias_the_bid_pays() {
    let d = deployment();
    let state = ready(35, 0x35);
    let target = target_keys(35);
    let plans = plan_deshield(&d, &state, inbox(), inbox()).expect("the deshields plan");
    let opening = state.payout_opening();
    let bound = Binding {
        keys: target.clone(),
        opening,
    };
    assert_eq!(plans.stable.bound, vec![bound]);
    let binding = RecipientEncryption {
        recipient: Recipient {
            npk: target.npk,
            vpk: target.vpk.clone(),
            kind: PrivateAccountKind::Regular,
            opening: Some(opening),
        },
        esk: EphemeralSecretKey([1; 32]),
    }
    .bind_recovery();
    assert_eq!(binding.address, state.bid.collateral_to);
    assert_ne!(state.bid.collateral_to, target.account(), "an alias");

    let bid = plan_private_bid(&d, &state.bid).expect("the bid plans");
    assert!(!bid.actors.contains(&d.holding(state.bid.collateral_to)));
    let declared = sdk::plan_bid(&d, &state.bid).expect("the bid plans");
    assert!(
        declared
            .actors
            .contains(&d.holding(state.bid.collateral_to))
    );
    assert_eq!(
        declared.message, bid.message,
        "only the declaration differs"
    );
}

#[test]
fn opening_the_accounts_names_neither_private_account() {
    let d = deployment();
    let (state, _) = start(36, 0x36, &[]).expect("the flow starts");
    let (p, q) = (state.from.account(), state.target.account());
    let plan = plan_open_target(&d, &state, inbox()).expect("opening the target plans");
    let definition = collateral_def();
    assert_eq!(plan.entry.destination(), d.holding(q));
    assert_eq!(token_msg(&plan), Message::InitializeHolding { definition });
    let inbox_actor = Actor::native_balance(inbox().inbox);
    assert_eq!(plan.public, vec![d.holding(definition), inbox_actor]);
    let expected = vec![part(q, Role::Spends(vec![d.token])), part(p, Role::PaysFee)];
    assert_eq!(plan.private, expected);
    assert!(plan.signers.is_empty());
    let q_factor = blinding(&plan, d.holding(q));
    assert_ne!(q_factor, blinding(&plan, Actor::native_balance(p)));

    // The source can open its own holding the same way: one account, one role.
    let keys = key_set(36).1;
    let own = (&keys, d.stable_def);
    let plan = plan_open_private(&d, own, &keys, &[7; 32], inbox()).expect("plans");
    assert_eq!(plan.private, vec![part(p, Role::Spends(vec![d.token]))]);
    assert_eq!(plan.asset, Asset::Stable);

    let f = state.one_time.account;
    let plan = plan_open_holding(&d, &state).expect("opening F's holding plans");
    assert_eq!(plan.root, d.holding(f));
    assert_eq!(plan.actors, vec![d.holding(f), d.holding(d.stable_def)]);
    assert_eq!(
        (plan.signers, plan.signer_marks),
        (vec![f], vec![plan.root])
    );
}

/// The presentations and the payout alias come from the randomness the flow stored when it
/// started, not from the one-time account's key: flows that differ only in it share neither.
#[test]
fn what_unlinks_a_flow_comes_from_the_stored_randomness() {
    let d = deployment();
    let mut drawn = Vec::new();
    for entropy in [[1; 32], [2; 32]] {
        let mut args = start_args(33, 0x33);
        args.entropy = entropy;
        let (state, _) = FlowState::start(&d, &args, &[]).expect("the flow starts");
        assert_eq!(state.seed, entropy);
        let (state, _) = super::step(
            &state,
            sdk::private::Event::TargetHolds(Some(collateral_def())),
        );
        let plans = plan_deshield(&d, &state, inbox(), inbox()).expect("the deshields plan");
        drawn.push((plans.native.presented, state.bid.collateral_to));
    }
    let [(one, alias), (other, other_alias)] = drawn.as_slice() else {
        panic!("two flows");
    };
    assert_ne!(one, other);
    assert_ne!(alias, other_alias);
    assert_ne!(
        *alias,
        bid().collateral_to,
        "the caller's payee is replaced"
    );
}

#[test]
fn a_zero_deshield_is_never_planned() {
    let d = deployment();
    let state = ready(34, 0x34);
    for funding in [
        Funding {
            stable: 0,
            native: NATIVE,
        },
        Funding {
            stable: STABLE,
            native: 0,
        },
    ] {
        let zeroed = FlowState {
            funding,
            ..state.clone()
        };
        let refused = plan_deshield(&d, &zeroed, inbox(), inbox());
        assert!(
            matches!(refused, Err(SdkError::ZeroAmount(_))),
            "{funding:?}"
        );
    }
}
