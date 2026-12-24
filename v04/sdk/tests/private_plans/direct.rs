//! The one-transaction bid's plans: what is refused before anything moves, what each plan names in
//! public, how earlier payouts are claimed, and that a saved bid finds its payout again.

use lee::{Actor, MessageBody};
use lee_core::native_token::NATIVE_TOKEN_PROGRAM_ID;
use sdk::{
    Deployment, SdkError,
    private::{
        DirectBid, DirectStart, Entry, MAX_CLAIMS, PrivateFee, Role, Target, plan_direct_bid,
        plan_direct_claim,
    },
};
use upstream_token_core::Internal;

use super::{RECEIVED, bid, collateral_def, deployment, id, inbox, key_set, mentions, target_keys};

/// A direct bid from key set `tag` to [`target_keys`], drawn from `entropy`.
fn args(tag: u8, entropy: u8) -> DirectStart {
    DirectStart {
        from: key_set(tag).1,
        target: Target::Private(target_keys(tag)),
        target_holds: Some(collateral_def()),
        bid: bid(),
        entropy: [entropy; 32],
    }
}

fn direct(tag: u8, entropy: u8) -> DirectBid {
    DirectBid::new(&deployment(), &args(tag, entropy), &[]).expect("a direct bid")
}

/// What the engine publishes when it pays `bid` `amount`.
fn payout(d: &Deployment, bid: &DirectBid, amount: u128) -> MessageBody {
    MessageBody {
        from: d.vault(bid.bid.position, bid.bid.nonce),
        to: d.holding(bid.bid.collateral_to),
        message: borsh::to_vec(&Internal::IncreaseBalance {
            definition: bid.bid.collateral_def,
            amount,
        })
        .expect("encodes"),
    }
}

#[test]
fn a_bid_that_cannot_end_well_is_refused_before_anything_moves() {
    let d = deployment();
    let refused = |start: &DirectStart, others: &[DirectBid]| {
        DirectBid::new(&d, start, others).expect_err("refused")
    };
    let good = args(10, 1);
    let public = DirectStart {
        target: Target::Public(id(9)),
        ..good.clone()
    };
    assert_eq!(refused(&public, &[]), SdkError::ReshieldTargetPublic);
    let own = DirectStart {
        target: Target::Private(good.from.clone()),
        ..good.clone()
    };
    assert_eq!(refused(&own, &[]), SdkError::TargetIsSource);
    for held in [None, Some(d.stable_def)] {
        let start = DirectStart {
            target_holds: held,
            ..good.clone()
        };
        assert_eq!(refused(&start, &[]), SdkError::TargetHoldsAnotherToken);
    }
    let mut nothing = good.clone();
    nothing.bid.max_debt_in = 0;
    assert!(matches!(refused(&nothing, &[]), SdkError::ZeroAmount(_)));
    assert!(matches!(
        refused(&good, &[direct(20, 1)]),
        SdkError::EntropyReused(_)
    ));
    assert!(DirectBid::new(&d, &good, &[direct(20, 2)]).is_ok());
}

#[test]
fn the_bid_names_two_aliases_and_no_private_account() {
    let (d, bid) = (deployment(), direct(10, 1));
    let plan = plan_direct_bid(&d, &bid, &[], inbox()).expect("plans");
    let (p, q) = (bid.from.account(), bid.target.account());
    let (bidder, payee) = (bid.bid.bidder, bid.bid.collateral_to);
    let Entry::Call { to, message } = &plan.entry else {
        panic!("the bid is a call")
    };
    assert_eq!(*to, d.collateral(collateral_def()));
    assert!(mentions(message, bidder) && mentions(message, payee));
    for hidden in [p, q] {
        assert!(!mentions(message, hidden));
        assert!(plan.public.iter().all(|actor| actor.account_id != hidden));
    }
    // Neither alias is a public actor: the proof answers for one, the other is paid by publication.
    assert!(!plan.public.contains(&d.holding(bidder)));
    assert!(!plan.public.contains(&d.holding(payee)));
    assert!(plan.public.contains(&Actor::native_balance(inbox().inbox)));
    assert_eq!(plan.private_signers, [d.holding(bidder)]);
    assert!(plan.signers.is_empty() && plan.signer_marks.is_empty());
    let PrivateFee::InProof { payer, .. } = plan.fee else {
        panic!("the fee is paid in the proof")
    };
    assert_eq!(payer, p);
    // Both of P's actors that send are blinded, by different factors.
    let presented: Vec<_> = plan.presented.iter().map(|(actor, _)| *actor).collect();
    assert_eq!(presented, [Actor::native_balance(p), d.holding(p)]);
    let [one, other] = plan.presented.as_slice() else {
        panic!("two presentations")
    };
    assert_ne!(one.1, other.1);
}

#[test]
fn every_factor_opens_the_alias_it_is_for() {
    let (d, bid) = (deployment(), direct(10, 1));
    let plan = plan_direct_bid(&d, &bid, &[], inbox()).expect("plans");
    let [spender] = plan.private.as_slice() else {
        panic!("P alone")
    };
    assert_eq!(spender.role, Role::Spends(vec![d.token]));
    let opened: Vec<_> = spender
        .openings
        .iter()
        .map(|opening| bid.from.account().blinded(opening))
        .collect();
    assert_eq!(opened, [bid.bid.bidder]);
    let [bound] = plan.bound.as_slice() else {
        panic!("one alias is bound")
    };
    assert_eq!(
        bound.keys.account().blinded(&bound.opening),
        bid.bid.collateral_to
    );
}

#[test]
fn two_bids_of_one_bidder_share_no_alias() {
    let (one, other) = (direct(10, 1), direct(10, 2));
    let aliases = |bid: &DirectBid| [bid.bid.bidder, bid.bid.collateral_to];
    for alias in aliases(&one) {
        assert!(!aliases(&other).contains(&alias));
    }
}

#[test]
fn the_next_bid_claims_earlier_payouts_at_their_aliases() {
    let (d, first, second, third) = (deployment(), direct(10, 1), direct(10, 2), direct(10, 3));
    let won = [(&first, RECEIVED), (&second, 7)];
    let plan = plan_direct_bid(&d, &third, &won, inbox()).expect("plans");
    assert_eq!(
        plan.also_claimed,
        [payout(&d, &first, RECEIVED), payout(&d, &second, 7)]
    );
    let [_, payee] = plan.private.as_slice() else {
        panic!("P, and Q once")
    };
    assert_eq!(payee.role, Role::IsPaid);
    assert_eq!(payee.account, third.target.account());
    assert_eq!(
        payee.openings,
        [first.payout_opening(), second.payout_opening()]
    );
}

#[test]
fn the_claim_names_neither_the_auction_nor_the_alias_in_public() {
    let (d, bid) = (deployment(), direct(10, 1));
    let plan = plan_direct_claim(&d, &bid, RECEIVED, &[5; 32], inbox()).expect("plans");
    assert_eq!(plan.entry, Entry::Claim(payout(&d, &bid, RECEIVED)));
    assert_eq!(plan.public, [Actor::native_balance(inbox().inbox)]);
    assert!(plan.bound.is_empty() && plan.also_claimed.is_empty());
    assert!(
        plan.presented
            .iter()
            .all(|(actor, _)| actor.program_account_id == NATIVE_TOKEN_PROGRAM_ID)
    );
}

#[test]
fn claims_of_nothing_or_too_many_are_refused() {
    let (d, bid, next) = (deployment(), direct(10, 1), direct(10, 2));
    assert!(matches!(
        plan_direct_claim(&d, &bid, 0, &[5; 32], inbox()),
        Err(SdkError::ZeroAmount(_))
    ));
    let many = vec![(&bid, 1); MAX_CLAIMS + 1];
    assert_eq!(
        plan_direct_bid(&d, &next, &many, inbox()).err(),
        Some(SdkError::TooManyClaims {
            asked: MAX_CLAIMS + 1,
            most: MAX_CLAIMS
        })
    );
}

#[test]
fn another_deployment_is_refused() {
    let other = Deployment {
        token: id(0x71),
        ..deployment()
    };
    let bid = direct(10, 1);
    for refused in [
        plan_direct_bid(&other, &bid, &[], inbox()).err(),
        plan_direct_claim(&other, &bid, 1, &[5; 32], inbox()).err(),
    ] {
        assert_eq!(refused, Some(SdkError::DeploymentMismatch));
    }
}

#[test]
fn a_saved_bid_finds_its_payout_and_no_other() {
    let (d, bid) = (deployment(), direct(10, 1));
    let saved = bid.encode();
    let read = DirectBid::decode(&saved).expect("decodes");
    assert_eq!(read, bid);
    assert_eq!(read.payout(&d, &payout(&d, &bid, RECEIVED)), Some(RECEIVED));
    // Another bid's payout; a stranger's payment to the alias; another token from the vault.
    let body = payout(&d, &bid, RECEIVED);
    let stranger = MessageBody {
        from: d.holding(id(1)),
        ..body.clone()
    };
    let token = MessageBody {
        message: borsh::to_vec(&Internal::IncreaseBalance {
            definition: d.stable_def,
            amount: 1,
        })
        .expect("encodes"),
        ..body
    };
    for other in [payout(&d, &direct(10, 2), RECEIVED), stranger, token] {
        assert_eq!(read.payout(&d, &other), None);
    }
    let headless = saved.iter().skip(1).copied().collect();
    let cut = saved.split_last().expect("not empty").1.to_vec();
    let mut older = saved.clone();
    *older.first_mut().expect("a tag") ^= 1;
    for broken in [headless, cut, older, Vec::new()] {
        assert!(matches!(
            DirectBid::decode(&broken),
            Err(SdkError::Encode(_))
        ));
    }
}

#[test]
fn nothing_printed_links_a_bid_to_its_bidder() {
    let (d, start) = (deployment(), args(10, 0x3C));
    let bid = DirectBid::new(&d, &start, &[]).expect("a direct bid");
    let plan = plan_direct_bid(&d, &bid, &[], inbox()).expect("plans");
    let error = DirectBid::new(&d, &start, std::slice::from_ref(&bid)).expect_err("reused");
    for printed in [
        format!("{start:?}"),
        format!("{bid:?}"),
        format!("{plan:?}"),
        format!("{error:?} {error}"),
    ] {
        for account in [start.from.account(), bid.target.account()] {
            assert!(!printed.contains(&account.to_string()), "{printed}");
        }
        for secret in [start.entropy, bid.payout_opening()] {
            let head: Vec<String> = secret.iter().take(8).map(u8::to_string).collect();
            assert!(!printed.contains(&head.join(", ")), "{printed}");
        }
    }
}
