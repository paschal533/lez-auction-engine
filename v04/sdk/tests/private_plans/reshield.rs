//! The reshield plans: every actor and private account, no plan for an asset not held, no public
//! target, a fresh owner alias and holding for every reshield, and a receipt that names them.

use std::collections::BTreeSet;

use lee::{AccountId, Actor, SenderPresentation, native_token};
use lee_core::native_token::NATIVE_TOKEN_PROGRAM_ID;
use sdk::{
    SdkError,
    private::{
        Asset, FlowState, Held, PrivateAccount, PrivateFee, Reshield, Target, draw_reshields,
        plan_reshield, receipt,
    },
};
use token_core::{TokenMsg, holding_actor, holding_seed, private_holding};

use super::{
    INBOX_FEE, RECEIVED, collateral_def, deployment, id, inbox, key_set, mentions, one_time,
    start_args, token_msg,
};

fn draw(held: &Held, entropy: u8) -> Vec<Reshield> {
    draw_reshields(
        held,
        deployment().stable_def,
        collateral_def(),
        &[entropy; 32],
    )
}

#[test]
fn the_reshield_plans_declare_every_touched_actor() {
    let d = deployment();
    let f_time = one_time(0x33);
    let f = f_time.account;
    let (_, keys) = key_set(33);
    let p = keys.account();
    let held = Held {
        stable: 99_000,
        collateral: RECEIVED,
        native: 2_500,
    };
    let target = Target::Private(keys.clone());
    let reshields = draw(&held, 1);
    let plans =
        plan_reshield(&d, &f_time, &target, &reshields, inbox()).expect("the reshields plan");
    let assets: Vec<Asset> = plans.iter().map(|plan| plan.asset).collect();
    assert_eq!(
        assets,
        vec![Asset::Stable, Asset::Collateral, Asset::Native]
    );
    let [stable, collateral, native] = plans.as_slice() else {
        panic!("three plans");
    };
    let [stable_r, collateral_r, native_r] = reshields.as_slice() else {
        panic!("three reshields");
    };

    for (plan, order, definition, amount) in [
        (stable, stable_r, d.stable_def, held.stable),
        (collateral, collateral_r, collateral_def(), held.collateral),
    ] {
        let f_proxy = Actor::new(f, d.token);
        let f_holding = holding_actor(d.token, f, definition);
        assert_eq!(plan.root, f_proxy);
        assert_eq!(plan.public, vec![f_proxy, f_holding]);
        assert_eq!(plan.signers, vec![f]);
        assert_eq!(plan.signer_marks, vec![f_proxy]);
        assert!(plan.evidence.is_empty() && plan.presented.is_empty() && plan.promoted.is_empty());
        assert_eq!(plan.admitted, None);
        assert_eq!(plan.fee, PrivateFee::Declared { payer: f });
        let TokenMsg::TransferHeld {
            definition: named_def,
            from_holding,
            to,
            to_holding,
            amount: moved,
        } = token_msg(plan)
        else {
            panic!("not a TransferHeld");
        };
        assert_eq!(
            (named_def, from_holding, moved),
            (definition, f_holding.account_id, amount)
        );
        assert_eq!(to, p.blinded(&order.owner_alias), "the stored owner alias");
        assert_ne!(to, f, "never a transfer to the debited holding's owner");
        let alias_holding = private_holding(d.token, to, definition, &keys.npk, &keys.vpk);
        assert_eq!(to_holding, alias_holding.blinded(&order.holding_alias));
        assert_eq!(
            plan.private,
            vec![PrivateAccount::Holding {
                address: alias_holding,
                holder: p,
                binding: (d.token, holding_seed(to, definition)),
                openings: vec![order.holding_alias],
            }]
        );
    }

    let f_native = Actor::native_balance(f);
    assert_eq!(native.root, f_native);
    assert_eq!(
        native.public,
        vec![f_native, Actor::native_balance(inbox().inbox)]
    );
    assert_eq!(
        (native.signers.clone(), native.signer_marks.clone()),
        (vec![f], vec![f_native])
    );
    let alias = p.blinded(&native_r.owner_alias);
    assert_eq!(
        borsh::from_slice::<native_token::Message>(&native.message).expect("a native message"),
        native_token::Message::Transfer {
            to: alias,
            amount: held.native
        }
    );
    assert_eq!(
        native.private,
        vec![PrivateAccount::Regular {
            account: p,
            signer_programs: Vec::new(),
            openings: vec![native_r.owner_alias],
        }]
    );
    assert_eq!(native.promoted, vec![Actor::native_balance(alias)]);
    assert_eq!(
        native.fee,
        PrivateFee::InProof {
            payer: p,
            recipient: inbox().inbox,
            amount: INBOX_FEE,
        }
    );
    assert_eq!(
        native.presented,
        vec![(
            Actor::native_balance(p),
            SenderPresentation::Blinded(native_r.sender)
        )]
    );
}

#[test]
fn reshield_to_a_public_target_is_refused() {
    let d = deployment();
    let held = Held {
        stable: 1,
        collateral: 1,
        native: 1,
    };
    let public = Target::Public(id(0x99));
    assert_eq!(
        plan_reshield(&d, &one_time(0x34), &public, &draw(&held, 2), inbox()),
        Err(SdkError::ReshieldTargetPublic)
    );
    // Refused before anything moves: a flow with a public target does not start.
    let mut args = start_args(34, 0x34);
    args.target = public;
    let refused = FlowState::start(&d, &args, &[]);
    assert_eq!(refused.err(), Some(SdkError::ReshieldTargetPublic));
}

#[test]
fn a_token_with_nothing_held_gets_no_reshield_plan() {
    let d = deployment();
    let held = Held {
        stable: 0,
        collateral: RECEIVED,
        native: 7,
    };
    let reshields = draw(&held, 3);
    let assets: Vec<Asset> = reshields.iter().map(|order| order.asset).collect();
    assert_eq!(assets, vec![Asset::Collateral, Asset::Native]);
    let target = Target::Private(key_set(35).1);
    let plans = plan_reshield(&d, &one_time(0x35), &target, &reshields, inbox())
        .expect("the reshields plan");
    assert_eq!(plans.len(), 2);
    assert!(draw(&Held::default(), 3).is_empty());
    // A zero amount handed in by hand is refused, never planned.
    let zero = Reshield {
        amount: 0,
        ..reshields.first().expect("a reshield").clone()
    };
    assert!(matches!(
        plan_reshield(&d, &one_time(0x35), &target, &[zero], inbox()),
        Err(SdkError::ZeroAmount(_))
    ));
}

/// Each reshield names a fresh owner alias and holding, and none names the bidder's own private
/// account or its canonical holding.
#[test]
fn the_reshield_target_is_blinded() {
    let d = deployment();
    let (_, keys) = key_set(36);
    let p = keys.account();
    let target = Target::Private(keys.clone());
    let held = Held {
        stable: 5,
        collateral: RECEIVED,
        native: 7,
    };
    let canonical = [
        p,
        private_holding(d.token, p, d.stable_def, &keys.npk, &keys.vpk),
        private_holding(d.token, p, collateral_def(), &keys.npk, &keys.vpk),
    ];
    let mut owners = Vec::new();
    let mut holdings = Vec::new();
    // Two rounds of the same one-time account, as a second read would draw: fresh aliases.
    for entropy in [0x36, 0x37] {
        let plans = plan_reshield(&d, &one_time(0x36), &target, &draw(&held, entropy), inbox())
            .expect("the reshields plan");
        for plan in &plans {
            for account in canonical {
                assert!(
                    !mentions(&plan.message, account),
                    "{:?} names {account}",
                    plan.asset
                );
            }
            match plan.asset {
                Asset::Stable | Asset::Collateral => {
                    let TokenMsg::TransferHeld { to, to_holding, .. } = token_msg(plan) else {
                        panic!("not a TransferHeld");
                    };
                    owners.push(to);
                    holdings.push(to_holding);
                }
                Asset::Native => {
                    let native_token::Message::Transfer { to, .. } =
                        borsh::from_slice(&plan.message).expect("a native message")
                    else {
                        panic!("not a native transfer");
                    };
                    owners.push(to);
                }
            }
        }
    }
    let distinct = |ids: &[AccountId]| ids.iter().collect::<BTreeSet<_>>().len() == ids.len();
    assert_eq!(owners.len(), 6);
    assert!(distinct(&owners), "an owner alias repeats: {owners:?}");
    assert!(distinct(&holdings), "a holding alias repeats: {holdings:?}");
}

/// A receipt names what spending the reshielded holding needs: the owner alias the holding
/// records and the holding's address, both as the reshield named them.
#[test]
fn a_receipt_names_the_reshielded_holding() {
    let d = deployment();
    let (_, keys) = key_set(37);
    let p = keys.account();
    let held = Held {
        stable: 0,
        collateral: RECEIVED,
        native: 9,
    };
    for order in &draw(&held, 4) {
        let r = receipt(d.token, &keys, order);
        assert_eq!((r.asset, r.amount), (order.asset, order.amount));
        assert_eq!(
            (r.owner_alias, r.holding_alias),
            (order.owner_alias, order.holding_alias)
        );
        assert_eq!(r.owner, p.blinded(&order.owner_alias));
        match order.asset {
            Asset::Collateral => {
                assert_eq!(r.definition, collateral_def());
                assert_eq!(r.holding, keys.holding(d.token, r.owner, collateral_def()));
            }
            Asset::Native => {
                assert_eq!(r.definition, NATIVE_TOKEN_PROGRAM_ID);
                assert_eq!(r.holding, p, "a native balance merges into the account");
            }
            Asset::Stable => panic!("nothing held"),
        }
    }
}
