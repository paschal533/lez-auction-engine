//! What brings everything back: the claim and the two reshields declare every actor and private
//! account, nothing is planned for an asset not held, a public target is refused, every reshield
//! goes to a fresh alias, and only the auction's own payment is claimed.

use std::collections::BTreeSet;

use lee::{Actor, MessageBody, SenderPresentation, native_token};
use lee_core::native_token::NATIVE_TOKEN_PROGRAM_ID;
use sdk::{
    SdkError,
    private::{
        Asset, BidOutcome, Entry, Event, FlowState, Held, PrivateAccount, PrivateFee, Role, Target,
        draw_reshields, payout, plan_reshield, receipt,
    },
};
use upstream_token_core::{Internal, Message};

use super::{
    INBOX_FEE, PAID, RECEIVED, collateral_def, deployment, funded, id, inbox, mentions, read, sent,
    start_args, step, token_msg,
};

const HELD: Held = Held {
    stable: 99_000,
    collateral: RECEIVED,
    native: 2_500,
};

/// A flow that bid and read `held`, with its round drawn.
fn holding(tag: u8, byte: u8, held: Held) -> FlowState {
    let filled = BidOutcome::Filled {
        paid: PAID,
        received: RECEIVED,
    };
    let (state, _) = step(&funded(tag, byte), Event::BidSettled(filled));
    step(&state, read(held, 1)).0
}

#[test]
fn the_reshields_declare_every_touched_actor() {
    let d = deployment();
    let state = holding(33, 0x33, HELD);
    let f = state.one_time.account;
    let p = state.from.account();
    let inbox_actor = Actor::native_balance(inbox().inbox);
    for asset in [Asset::Stable, Asset::Native] {
        let order = state.reshield(asset).expect("drawn").clone();
        let plan = plan_reshield(&d, &state, asset, inbox()).expect("plans");
        let alias = p.blinded(&order.alias);
        let (from, to) = if asset == Asset::Stable {
            let msg = Message::Transfer {
                to: alias,
                amount: HELD.stable,
            };
            assert_eq!(token_msg(&plan), msg);
            (d.holding(f), d.holding(alias))
        } else {
            let msg = native_token::Message::Transfer {
                to: alias,
                amount: HELD.native,
            };
            assert_eq!(sent::<native_token::Message>(&plan), msg);
            (Actor::native_balance(f), Actor::native_balance(alias))
        };
        assert_eq!(plan.entry.destination(), from);
        assert_eq!(plan.public, vec![from, inbox_actor]);
        assert_eq!((plan.signers, plan.signer_marks), (vec![f], vec![from]));
        assert_eq!(plan.promoted, vec![to], "one transaction: nothing waits");
        assert_eq!(plan.admitted, None);
        let account = PrivateAccount {
            account: p,
            role: Role::PaysFee,
            openings: vec![order.alias],
        };
        assert_eq!(plan.private, vec![account]);
        let blinded = SenderPresentation::Blinded(order.sender);
        assert_eq!(plan.presented, vec![(Actor::native_balance(p), blinded)]);
        let in_proof = PrivateFee::InProof {
            payer: p,
            recipient: inbox().inbox,
            amount: INBOX_FEE,
        };
        assert_eq!(plan.fee, in_proof, "F needs no money for it");
    }
}

/// The claim starts from exactly the message the engine published and touches no public actor but
/// the fee inbox: nothing it declares names the alias, the one-time account or the auction.
#[test]
fn the_claim_declares_nothing_but_its_fee() {
    let d = deployment();
    let state = holding(34, 0x34, HELD);
    let plan = plan_reshield(&d, &state, Asset::Collateral, inbox()).expect("the claim plans");
    let Entry::Claim(body) = &plan.entry else {
        panic!("not a claim");
    };
    assert_eq!(body.from, d.vault(state.bid.position, state.bid.nonce));
    assert_eq!(body.to, d.holding(state.bid.collateral_to));
    assert_eq!(payout(&d, &state, body), Some(RECEIVED));
    assert_eq!(plan.public, vec![Actor::native_balance(inbox().inbox)]);
    assert!(plan.signers.is_empty() && plan.evidence.is_empty());
    let roles: Vec<_> = plan
        .private
        .iter()
        .map(|part| (part.account, part.role.clone(), part.openings.clone()))
        .collect();
    let expected = [
        (
            state.target.account(),
            Role::IsPaid,
            vec![state.payout_opening()],
        ),
        (state.from.account(), Role::PaysFee, Vec::new()),
    ];
    assert_eq!(roles, expected);
}

/// Only a credit of the collateral from the auction's own vault to the bound alias is the payout.
#[test]
fn only_the_auctions_own_payment_is_the_payout() {
    let d = deployment();
    let state = holding(35, 0x35, HELD);
    let plan = plan_reshield(&d, &state, Asset::Collateral, inbox()).expect("the claim plans");
    let Entry::Claim(body) = plan.entry else {
        panic!("not a claim");
    };
    let credit = |definition| {
        let credit = Internal::IncreaseBalance {
            definition,
            amount: 5,
        };
        borsh::to_vec(&credit).expect("encodes")
    };
    let others = [
        MessageBody {
            from: d.holding(id(0x99)),
            ..body.clone()
        },
        MessageBody {
            from: d.vault(state.bid.position, state.bid.nonce.wrapping_add(1)),
            ..body.clone()
        },
        MessageBody {
            to: d.holding(id(0x99)),
            ..body.clone()
        },
        MessageBody {
            message: credit(d.stable_def),
            ..body.clone()
        },
        MessageBody {
            message: vec![0xFF],
            ..body.clone()
        },
    ];
    for other in &others {
        assert_eq!(payout(&d, &state, other), None, "{other:?}");
    }
    let paid = MessageBody {
        message: credit(collateral_def()),
        ..body
    };
    assert_eq!(payout(&d, &state, &paid), Some(5));
}

/// Refused before anything moves: a flow with a public target, or with one account for both
/// tokens, does not start.
#[test]
fn a_public_target_or_the_source_itself_is_refused() {
    let d = deployment();
    let mut args = start_args(34, 0x34);
    args.target = Target::Public(id(0x99));
    let refused = FlowState::start(&d, &args, &[]);
    assert_eq!(refused.err(), Some(SdkError::ReshieldTargetPublic));
    args.target = Target::Private(args.from.clone());
    let refused = FlowState::start(&d, &args, &[]);
    assert_eq!(refused.err(), Some(SdkError::TargetIsSource));
}

#[test]
fn an_asset_with_nothing_held_gets_no_reshield() {
    let d = deployment();
    let held = Held { stable: 0, ..HELD };
    let mut state = holding(36, 0x36, held);
    let assets: Vec<Asset> = state.round.iter().map(|order| order.asset).collect();
    assert_eq!(assets, vec![Asset::Collateral, Asset::Native]);
    assert!(matches!(
        plan_reshield(&d, &state, Asset::Stable, inbox()),
        Err(SdkError::MissingState(_))
    ));
    // A zero amount put in by hand is refused, never planned.
    if let Some(order) = state.round.first_mut() {
        order.amount = 0;
    }
    assert!(matches!(
        plan_reshield(&d, &state, Asset::Collateral, inbox()),
        Err(SdkError::ZeroAmount(_))
    ));
}

/// Two rounds never share an alias, and no reshield's message names a private account.
#[test]
fn every_reshield_goes_to_a_fresh_alias() {
    let d = deployment();
    let state = holding(37, 0x37, HELD);
    let payee = (collateral_def(), state.payout_opening());
    let mut aliases = Vec::new();
    for entropy in [[0x36; 32], [0x37; 32]] {
        let round = draw_reshields(&HELD, d.stable_def, payee, &entropy);
        assert_eq!(round.len(), 3);
        for order in &round {
            let back = receipt(&state.from, &state.target, order);
            assert_eq!((back.asset, back.amount), (order.asset, order.amount));
            if order.asset == Asset::Collateral {
                assert_eq!(order.alias, state.payout_opening(), "the one the bid paid");
                assert_eq!(back.account, state.target.account());
                assert_eq!(back.definition, collateral_def());
                continue;
            }
            assert_eq!(back.account, state.from.account());
            aliases.push(order.alias);
            let drawn = FlowState {
                round: round.clone(),
                ..state.clone()
            };
            let plan = plan_reshield(&d, &drawn, order.asset, inbox()).expect("plans");
            let Entry::Call { message, .. } = &plan.entry else {
                panic!("not a call");
            };
            for account in [state.from.account(), state.target.account()] {
                assert!(!mentions(message, account), "{:?}", order.asset);
            }
        }
        let native = round.last().expect("the native reshield");
        assert_eq!(native.definition, NATIVE_TOKEN_PROGRAM_ID);
    }
    let distinct: BTreeSet<_> = aliases.iter().collect();
    assert_eq!((aliases.len(), distinct.len()), (4, 4), "an alias repeats");
    let nothing = draw_reshields(&Held::default(), d.stable_def, payee, &[1; 32]);
    assert!(nothing.is_empty());
}
