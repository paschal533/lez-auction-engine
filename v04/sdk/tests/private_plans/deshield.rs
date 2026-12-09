//! The deshield plans: every public actor, private account, presentation and fee.

use lee::{Actor, PublicAccountEvidence, SenderPresentation, native_token, signature::initial_key};
use lee_core::native_token::NATIVE_TOKEN_PROGRAM_ID;
use sdk::{
    SdkError,
    private::{
        Asset, FlowState, Funding, PrivateAccount, PrivateFee, PrivateHolder, PrivatePlan,
        plan_deshield,
    },
};
use token_core::{TokenMsg, holding_actor, holding_seed, private_holding};

use super::{INBOX_FEE, NATIVE, STABLE, deployment, inbox, key_set, start, start_args, token_msg};

#[test]
fn the_deshield_plan_declares_every_touched_actor() {
    let d = deployment();
    let (state, _) = start(31, 0x31, &[]).expect("the flow starts");
    let f = state.one_time.account;
    let p = state.from.keys.account();
    let h = private_holding(
        d.token,
        p,
        d.stable_def,
        &state.from.keys.npk,
        &state.from.keys.vpk,
    );
    let fee = inbox();
    let plans = plan_deshield(&d, &state, fee, fee).expect("the deshields plan");

    // Native first by convention; each pays its own fee into the inbox inside its proof.
    let native = &plans.native;
    assert_eq!(native.asset, Asset::Native);
    assert_eq!(native.root, Actor::native_balance(p));
    let msg: native_token::Message = borsh::from_slice(&native.message).expect("a native message");
    assert_eq!(
        msg,
        native_token::Message::Transfer {
            to: f,
            amount: NATIVE
        }
    );
    let inbox_actor = Actor::native_balance(fee.inbox);
    assert_eq!(native.public, vec![Actor::native_balance(f), inbox_actor]);
    assert!(native.signers.is_empty() && native.signer_marks.is_empty());
    assert_eq!(native.admitted, Some(vec![f, fee.inbox]));
    assert_eq!(
        native.evidence,
        vec![PublicAccountEvidence::Key(initial_key(
            state.one_time.key()
        ))]
    );
    assert_eq!(
        native.private,
        vec![PrivateAccount::Regular {
            account: p,
            signer_programs: vec![NATIVE_TOKEN_PROGRAM_ID],
            openings: Vec::new(),
        }]
    );
    let in_proof = PrivateFee::InProof {
        payer: p,
        recipient: fee.inbox,
        amount: INBOX_FEE,
    };
    assert_eq!(native.fee, in_proof);
    assert!(native.promoted.is_empty());

    let stable = &plans.stable;
    assert_eq!(stable.asset, Asset::Stable);
    assert_eq!(stable.root, Actor::new(p, d.token));
    let f_holding = holding_actor(d.token, f, d.stable_def);
    assert_eq!(
        token_msg(stable),
        TokenMsg::TransferHeld {
            definition: d.stable_def,
            from_holding: h,
            to: f,
            to_holding: f_holding.account_id,
            amount: STABLE,
        }
    );
    assert_eq!(stable.public, vec![f_holding, inbox_actor]);
    assert!(stable.signers.is_empty() && stable.signer_marks.is_empty());
    assert!(
        stable.evidence.is_empty(),
        "the holding is granted by its seed"
    );
    assert_eq!(stable.admitted, Some(vec![fee.inbox]));
    assert_eq!(
        stable.private,
        vec![
            PrivateAccount::Regular {
                account: p,
                signer_programs: vec![d.token],
                openings: Vec::new(),
            },
            PrivateAccount::Holding {
                address: h,
                holder: p,
                binding: (d.token, holding_seed(p, d.stable_def)),
                openings: Vec::new(),
            },
        ]
    );
    assert_eq!(stable.fee, in_proof);

    // The owner is presented as the holding records it; every other private sender is blinded,
    // and no two presentations share a factor.
    let presented = |plan: &PrivatePlan, actor: Actor| {
        plan.presented
            .iter()
            .find_map(|(at, how)| (*at == actor).then_some(*how))
    };
    assert_eq!(
        presented(stable, Actor::new(p, d.token)),
        Some(SenderPresentation::Canonical)
    );
    let mut factors = Vec::new();
    for (plan, actor) in [
        (native, Actor::native_balance(p)),
        (stable, Actor::native_balance(p)),
        (stable, Actor::new(h, d.token)),
    ] {
        let Some(SenderPresentation::Blinded(factor)) = presented(plan, actor) else {
            panic!("{actor:?} is not blinded");
        };
        assert!(!factors.contains(&factor), "a presentation factor repeats");
        factors.push(factor);
    }
}

#[test]
fn a_deshield_from_an_alias_holding_presents_the_recorded_owner() {
    let d = deployment();
    let alias = [0x0A; 32];
    let mut args = start_args(32, 0x32);
    args.from = PrivateHolder {
        keys: key_set(32).1,
        owner_alias: Some(alias),
    };
    let (state, _) = FlowState::start(&d, &args, &[]).expect("the flow starts");
    let p = state.from.keys.account();
    let owner = p.blinded(&alias);
    let plans = plan_deshield(&d, &state, inbox(), inbox()).expect("the deshields plan");
    let h = private_holding(
        d.token,
        owner,
        d.stable_def,
        &state.from.keys.npk,
        &state.from.keys.vpk,
    );
    let TokenMsg::TransferHeld { from_holding, .. } = token_msg(&plans.stable) else {
        panic!("not a TransferHeld");
    };
    assert_eq!(from_holding, h);
    assert!(
        plans
            .stable
            .presented
            .contains(&(Actor::new(p, d.token), SenderPresentation::Blinded(alias)))
    );
    assert!(plans.stable.private.contains(&PrivateAccount::Holding {
        address: h,
        holder: p,
        binding: (d.token, holding_seed(owner, d.stable_def)),
        openings: Vec::new(),
    }));
}

/// The deshield presentations come from the randomness the flow stored when it started, not from
/// the one-time account's key: two flows that differ only in that randomness present differently.
#[test]
fn deshield_presentations_come_from_the_stored_randomness() {
    let d = deployment();
    let mut presented = Vec::new();
    for entropy in [[1; 32], [2; 32]] {
        let mut args = start_args(33, 0x33);
        args.entropy = entropy;
        let (state, _) = FlowState::start(&d, &args, &[]).expect("the flow starts");
        assert_eq!(state.deshield_seed, entropy);
        let plans = plan_deshield(&d, &state, inbox(), inbox()).expect("the deshields plan");
        presented.push(plans.native.presented);
    }
    assert_ne!(presented.first(), presented.last());
}

#[test]
fn a_zero_deshield_is_never_planned() {
    let d = deployment();
    let (state, _) = start(34, 0x34, &[]).expect("the flow starts");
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
