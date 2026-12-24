//! The one-transaction bid from the SDK's plans, on the same bench as the flow: proved on a copy
//! of the world an hour ahead, then sent on the real one.

use harness::{
    private::fee_inbox,
    private_wallet::{Proof, REVERTED, names},
    world::{RAY, SLACK_MS},
};
use lee::{AccountId, error::LeeError};
use sdk::{
    BidArgs, SdkError,
    private::{
        DirectBid, DirectStart, InboxFee, PrivatePlan, Target, plan_direct_bid, plan_direct_claim,
    },
};

use crate::{
    PAID,
    bench::{Bench, SHIELDED, SHIELDED_NATIVE, T, TARGET},
    checks::spend_all,
    driver::{INBOX_FEE, fresh},
    prover::prove,
};

const HOUR_MS: u64 = 3_600_000;
const FEE: fn() -> InboxFee = || InboxFee {
    inbox: fee_inbox(),
    amount: INBOX_FEE,
};

/// The bench with `Q` open for the collateral, long before any bid.
fn bench() -> Bench {
    let mut b = Bench::new();
    b.open_private(b.q(), b.w.collateral_def);
    b
}

fn start(b: &Bench, now_ms: u64) -> DirectStart {
    DirectStart {
        from: b.from.clone(),
        target: Target::Private(b.target.clone()),
        target_holds: b
            .wallet
            .holding(b.q(), b.d.token)
            .map(|held| held.definition_id),
        bid: BidArgs {
            bidder: AccountId::new([0; 32]),
            collateral_to: AccountId::new([0; 32]),
            collateral_def: b.w.collateral_def,
            position: b.position,
            nonce: 0,
            max_debt_in: PAID,
            min_collateral_out: 1,
            now_ms,
        },
        entropy: fresh(),
    }
}

fn direct(b: &Bench, now_ms: u64) -> DirectBid {
    DirectBid::new(&b.d, &start(b, now_ms), &[]).expect("a direct bid")
}

/// Proves `plan` as if the clock read `at_ms` and a price had just come: on a copy of the world.
fn prove_at(b: &mut Bench, plan: &PrivatePlan, at_ms: u64) -> Result<Proof, LeeError> {
    let mut then = b.w.clone();
    then.set_now_ms(at_ms);
    then.set_price(RAY / 2);
    prove(&then.chain, &mut b.wallet, plan)
}

/// The clock of the bench at `at_ms`, with a fresh price.
fn tick(b: &mut Bench, at_ms: u64) {
    b.w.set_now_ms(at_ms);
    b.w.set_price(RAY / 2);
}

fn settle(b: &mut Bench, proof: &Proof) -> Result<(), LeeError> {
    b.wallet.settle(&mut b.w.chain, proof)
}

/// What waits for `bid`, unclaimed.
fn won(b: &Bench, bid: &DirectBid) -> Option<u128> {
    b.wallet
        .unclaimed(&b.w.chain, b.q(), &bid.payout_opening())
        .iter()
        .find_map(|waiting| bid.payout(&b.d, &waiting.body))
}

fn stable(b: &Bench) -> u128 {
    b.private_token(b.p(), b.d.stable_def)
}

/// Two proofs, the bid an hour ahead: the collateral ends private, no public account of the
/// bidder's ever appears, and everything can be spent with the key sets alone.
#[test]
fn a_direct_bid_proved_ahead_ends_with_the_collateral_held_privately() {
    let mut b = bench();
    let moment = T + HOUR_MS;
    let bid = direct(&b, moment);
    let plan = plan_direct_bid(&b.d, &bid, &[], FEE()).expect("plans");
    let proof = prove_at(&mut b, &plan, moment).expect("proves ahead");
    tick(&mut b, moment + SLACK_MS / 2);
    settle(&mut b, &proof).expect("fills");
    assert_eq!(stable(&b), SHIELDED - PAID);
    // The process stops here; the saved bid finds what it won.
    let bid = DirectBid::decode(&bid.encode()).expect("saved");
    let received = won(&b, &bid).expect("the payout waits");
    let plan = plan_direct_claim(&b.d, &bid, received, &fresh(), FEE()).expect("plans");
    let claim = prove(&b.w.chain, &mut b.wallet, &plan).expect("proves");
    settle(&mut b, &claim).expect("claims");
    assert_eq!(b.private_token(b.q(), b.w.collateral_def), received);
    assert_eq!(won(&b, &bid), None);
    assert_eq!(b.wallet.native(b.p()), SHIELDED_NATIVE - 2 * INBOX_FEE);
    for (label, public) in [
        ("bid", proof.public_bytes()),
        ("claim", claim.public_bytes()),
    ] {
        for hidden in [b.holder.account(), b.p(), b.q()] {
            assert!(!names(&public, hidden), "the {label} names {hidden}");
        }
    }
    for alias in [bid.bid.bidder, bid.bid.collateral_to, b.position] {
        assert!(names(&proof.public_bytes(), alias));
        assert!(!names(&claim.public_bytes(), alias));
    }
    spend_all(&mut b);
    harness::invariants::check(&b.w);
}

/// One proof a bid: the second brings home what the first won.
#[test]
fn the_next_bid_claims_what_the_last_one_won() {
    let mut b = bench();
    let first = direct(&b, T);
    let plan = plan_direct_bid(&b.d, &first, &[], FEE()).expect("plans");
    let proof = prove_at(&mut b, &plan, T).expect("proves");
    settle(&mut b, &proof).expect("fills");
    let received = won(&b, &first).expect("the payout waits");
    let second = direct(&b, T);
    let plan = plan_direct_bid(&b.d, &second, &[(&first, received)], FEE()).expect("plans");
    let proof = prove_at(&mut b, &plan, T).expect("proves");
    for alias in [first.bid.bidder, first.bid.collateral_to] {
        assert!(!names(&proof.public_bytes(), alias), "links the two bids");
    }
    settle(&mut b, &proof).expect("fills and claims");
    assert_eq!(b.private_token(b.q(), b.w.collateral_def), received);
    assert_eq!(stable(&b), SHIELDED - 2 * PAID);
    assert!(won(&b, &second).is_some());
    harness::invariants::check(&b.w);
}

/// A rival leaves less debt than the proof pays for: the bid reverts, only the fee is paid, and a
/// new bid for what is left fills.
#[test]
fn a_rival_that_leaves_less_costs_the_fee_and_a_new_proof() {
    let mut b = bench();
    let bid = direct(&b, T);
    let plan = plan_direct_bid(&b.d, &bid, &[], FEE()).expect("plans");
    let proof = prove_at(&mut b, &plan, T).expect("proves");
    let left = PAID / 2;
    let (rival, position) = (b.rival.clone(), b.position);
    b.w.bid(&rival, position, 0, (TARGET - left, 1))
        .expect("the rival takes most of it");
    let refused = settle(&mut b, &proof).expect_err("the charge is not what the proof pays");
    assert!(format!("{refused:?}").contains(REVERTED), "{refused:?}");
    assert_eq!(stable(&b), SHIELDED);
    assert_eq!(b.wallet.native(b.p()), SHIELDED_NATIVE - INBOX_FEE);
    assert!(
        !b.w.chain.is_bound(bid.bid.collateral_to),
        "nothing stays bound"
    );

    let mut again = start(&b, T);
    again.bid.max_debt_in = left;
    let again = DirectBid::new(&b.d, &again, &[bid]).expect("a direct bid");
    let plan = plan_direct_bid(&b.d, &again, &[], FEE()).expect("plans");
    let proof = prove_at(&mut b, &plan, T).expect("proves");
    settle(&mut b, &proof).expect("fills");
    assert_eq!(stable(&b), SHIELDED - left);
    harness::invariants::check(&b.w);
}

/// A bid that asks for more than is left cannot even be proved for another amount: the engine
/// charges what is left, and the proof then fixes that.
#[test]
fn a_bid_above_what_is_left_is_proved_for_what_is_left() {
    let mut b = bench();
    let left = PAID / 2;
    let (rival, position) = (b.rival.clone(), b.position);
    b.w.bid(&rival, position, 0, (TARGET - left, 1))
        .expect("the rival takes most of it");
    let bid = direct(&b, T);
    let plan = plan_direct_bid(&b.d, &bid, &[], FEE()).expect("plans");
    let proof = prove_at(&mut b, &plan, T).expect("proves");
    settle(&mut b, &proof).expect("fills");
    assert_eq!(stable(&b), SHIELDED - left);
    harness::invariants::check(&b.w);
}

/// The same random bytes twice name the same aliases. The chain binds an alias once, so the second
/// bid cannot settle, and `DirectBid::new` refuses to make it.
#[test]
fn random_bytes_used_twice_do_not_settle_twice() {
    let mut b = bench();
    let args = start(&b, T);
    let bid = DirectBid::new(&b.d, &args, &[]).expect("a direct bid");
    let plan = plan_direct_bid(&b.d, &bid, &[], FEE()).expect("plans");
    let proof = prove_at(&mut b, &plan, T).expect("proves");
    settle(&mut b, &proof).expect("fills");
    assert!(matches!(
        DirectBid::new(&b.d, &args, std::slice::from_ref(&bid)),
        Err(SdkError::EntropyReused(_))
    ));
    let again = prove_at(&mut b, &plan, T).and_then(|proof| settle(&mut b, &proof));
    assert!(again.is_err(), "an alias is bound once");
    assert_eq!(stable(&b), SHIELDED - PAID);
}

/// A target that never opened, or holds another token, is refused before anything is proved.
#[test]
fn a_target_that_cannot_hold_the_collateral_is_refused() {
    let mut b = Bench::new();
    let refused = |b: &Bench| DirectBid::new(&b.d, &start(b, T), &[]).err();
    assert_eq!(refused(&b), Some(SdkError::TargetHoldsAnotherToken));
    b.open_private(b.q(), b.d.stable_def);
    assert_eq!(refused(&b), Some(SdkError::TargetHoldsAnotherToken));
}
