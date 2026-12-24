//! The private bid in one transaction, made ahead of time (dev mode): the root is the engine's
//! public `Bid`, the proof covers only the payment out of the bidder's private holding, and
//! nothing in it reads the clock. So the proof can be made for a time that has not come yet and
//! sent when it does, however slow the prover is.

use harness::{
    Key, World,
    private::fee_inbox,
    private_wallet::{Call, Fee, PrivateWallet, Proof, REVERTED, Role, key_set, names},
    world::{RAY, SLACK_MS},
};
use lee::{AccountId, Actor, error::LeeError, native_token};
use upstream_token_core::Message;

const COLLATERAL: u128 = 500_000;
const DEBT: u128 = 600_000;
const T: u64 = 1_000_000;
const PAID: u128 = 100_000;
const FEE: u128 = 50;

struct Bench {
    w: World,
    wallet: PrivateWallet,
    position: AccountId,
    /// Native money and stablecoin; the collateral.
    p: AccountId,
    q: AccountId,
    rival: harness::bidding::Bidder,
}

impl Bench {
    fn new() -> Self {
        let mut w = World::new_at(RAY / 2);
        w.set_now_ms(T);
        let position = w.open_unsafe_position(COLLATERAL, DEBT);
        w.set_price(RAY / 2);
        w.liquidate(position, 0).expect("the keeper liquidates");
        let holder = w.fund_bidder("holder", 300_000);
        let rival = w.fund_bidder("rival", 700_000);
        w.chain.fund(fee_inbox(), 0);
        let (native_key, native) = w.chain.key("native-source");
        w.chain.fund(native, 1_000_000);
        let mut wallet = PrivateWallet::default();
        let (p, q) = (wallet.add(key_set(30)), wallet.add(key_set(40)));
        let mut b = Self {
            w,
            wallet,
            position,
            p,
            q,
            rival,
        };
        b.shield(Actor::native_balance(native), &native_key);
        let (sdef, cdef) = (b.w.stable_def, b.w.collateral_def);
        for (account, definition) in [(p, sdef), (q, cdef)] {
            let proof = b.initialise(account, definition);
            report("open a private holding", &proof);
        }
        let at = b.at(holder.account);
        b.shield(at, &holder.key);
        b
    }

    fn at(&self, account: AccountId) -> Actor {
        Actor::new(account, self.w.token)
    }

    fn fee(&self) -> Fee {
        Fee::InProof {
            payer: self.p,
            inbox: fee_inbox(),
            amount: FEE,
        }
    }

    /// 300,000 of the token `from` belongs to, to `P`.
    fn shield(&mut self, from: Actor, key: &Key) {
        let to = Actor::new(self.p, from.program_account_id);
        let call = if from == Actor::native_balance(from.account_id) {
            let (to, amount) = (self.p, 300_000);
            Call::new(from, &native_token::Message::Transfer { to, amount })
        } else {
            let (to, amount) = (self.p, 300_000);
            Call::new(from, &Message::Transfer { to, amount })
        };
        let call = call.signed(from).private(self.p, Role::IsPaid).promote(to);
        self.wallet
            .send(&mut self.w.chain, &call, &[key])
            .expect("the shield");
    }

    fn initialise(&mut self, account: AccountId, definition: AccountId) -> Proof {
        let at = self.at(account);
        let mut call = Call::new(at, &Message::InitializeHolding { definition })
            .public([self.at(definition), Actor::native_balance(fee_inbox())])
            .private(account, Role::Spends)
            .blinded(at, [3; 32])
            .blinded(Actor::native_balance(self.p), [4; 32])
            .fee(self.fee())
            .padded();
        if account != self.p {
            call = call.private(self.p, Role::PaysFee);
        }
        self.wallet
            .send(&mut self.w.chain, &call, &[])
            .expect("a private holding")
    }

    /// `P`'s own bid of `PAID` for a claim of `claimed_ms`, the collateral to the alias of `Q`
    /// that `tag` picks, which the same transaction registers.
    fn direct_bid(&self, tag: u8, claimed_ms: u64, least: u128) -> Call {
        let alias = self.q.blinded(&[tag; 32]);
        let payer = self.p.blinded(&[tag.wrapping_add(1); 32]);
        let at_payer = self.at(payer);
        let msg = self
            .w
            .bid_msg_to((payer, alias), self.position, 0, (PAID, least), claimed_ms);
        let hidden = [self.at(alias), at_payer];
        let actors: Vec<Actor> = self
            .w
            .bid_actors_to((payer, alias), self.position, 0)
            .into_iter()
            .filter(|actor| !hidden.contains(actor))
            .chain([Actor::native_balance(fee_inbox())])
            .collect();
        let mut call = Call::new(self.w.collateral, &msg)
            .public(actors)
            .private(self.p, Role::Spends)
            .blinded(self.at(self.p), [tag.wrapping_add(2); 32])
            .blinded(Actor::native_balance(self.p), [tag.wrapping_add(3); 32])
            .bind(self.q, [tag; 32])
            .fee(self.fee())
            .padded();
        call.private.first_mut().expect("the bidder").openings = vec![[tag.wrapping_add(1); 32]];
        call.private_signers = vec![at_payer];
        call
    }

    /// Proves `call` now, as if the clock read `at_ms` and a price had just been published: a copy
    /// of the chain is moved there, the chain itself stays where it is.
    fn prove_for(&mut self, call: &Call, at_ms: u64) -> Result<Proof, LeeError> {
        let mut then = self.w.clone();
        then.set_now_ms(at_ms);
        then.set_price(RAY / 2);
        self.wallet.prove(&then.chain, call, &[])
    }

    fn stable(&self) -> u128 {
        let held = self.wallet.holding(self.p, self.w.token);
        held.expect("P's holding").balance
    }

    fn collateral(&self) -> u128 {
        let held = self.wallet.holding(self.q, self.w.token);
        held.expect("Q's holding").balance
    }
}

fn report(label: &str, proof: &Proof) {
    println!(
        "COST {label}: {} segments, {} user cycles, {} cycles, {} bytes",
        proof.segments,
        proof.user_cycles,
        proof.total_cycles,
        proof.public_bytes().len()
    );
}

/// Proved an hour before the moment it claims, sent at that moment: it fills, and one more proof
/// brings the collateral home. No one-time account, no deshield, no reshield.
#[test]
fn a_bid_proved_an_hour_ahead_fills_at_its_moment() {
    let mut b = Bench::new();
    let moment = T + 3_600_000;
    let call = b.direct_bid(0x10, moment, 1);
    let proof = b.prove_for(&call, moment).expect("proves");
    report("direct bid", &proof);
    for hidden in [b.p, b.q] {
        assert!(!proof.names(hidden), "the bid names {hidden}");
    }
    // The hour passes and the price moves.
    b.w.set_now_ms(moment + SLACK_MS - 1_000);
    b.w.set_price(RAY / 2 - RAY / 50);
    b.wallet.settle(&mut b.w.chain, &proof).expect("fills");
    assert_eq!(b.stable(), 300_000 - PAID);
    let waiting = b.w.chain.waiting_for(b.q.blinded(&[0x10; 32]));
    assert_eq!(waiting.len(), 1);
    let claim = Call::claim(waiting.first().expect("one payout"))
        .public([Actor::native_balance(fee_inbox())])
        .paid_at_alias(b.q, [0x10; 32])
        .private(b.p, Role::PaysFee)
        .blinded(Actor::native_balance(b.p), [5; 32])
        .fee(b.fee())
        .padded();
    let claim = b
        .wallet
        .send(&mut b.w.chain, &claim, &[])
        .expect("the claim");
    report("claim", &claim);
    assert!(!claim.names(b.q.blinded(&[0x10; 32])));
    assert!(b.collateral() > 0);
    harness::invariants::check(&b.w);
}

/// Sent before the moment it claims, the engine refuses it and only the fee is paid.
#[test]
fn sent_too_early_it_pays_only_its_fee() {
    let mut b = Bench::new();
    let moment = T + 3_600_000;
    let call = b.direct_bid(0x10, moment, 1);
    let proof = b.prove_for(&call, moment).expect("proves");
    b.w.set_now_ms(moment - 1);
    b.w.set_price(RAY / 2);
    let sent = b.wallet.settle(&mut b.w.chain, &proof);
    assert!(format!("{:?}", sent.expect_err("too early")).contains(REVERTED));
    assert_eq!(b.stable(), 300_000);
    harness::invariants::check(&b.w);
}

/// Somebody else empties the auction while the bid waits: only the fee is paid.
#[test]
fn an_auction_taken_meanwhile_costs_only_the_fee() {
    let mut b = Bench::new();
    let moment = T + 3_600_000;
    let call = b.direct_bid(0x10, moment, 1);
    let proof = b.prove_for(&call, moment).expect("proves");
    b.w.set_price(RAY / 2);
    let (rival, position) = (b.rival.clone(), b.position);
    b.w.bid(&rival, position, 0, (660_000, 1))
        .expect("the rival takes it all");
    b.w.set_now_ms(moment);
    b.w.set_price(RAY / 2);
    let sent = b.wallet.settle(&mut b.w.chain, &proof);
    assert!(format!("{:?}", sent.expect_err("nothing left")).contains(REVERTED));
    assert_eq!(b.stable(), 300_000);
    harness::invariants::check(&b.w);
}

/// A rival's partial bid meanwhile does not disturb it while enough debt is left.
#[test]
fn a_partial_rival_bid_meanwhile_does_not_disturb_it() {
    let mut b = Bench::new();
    let moment = T + 3_600_000;
    let call = b.direct_bid(0x10, moment, 1);
    let proof = b.prove_for(&call, moment).expect("proves");
    b.w.set_price(RAY / 2);
    let (rival, position) = (b.rival.clone(), b.position);
    b.w.bid(&rival, position, 0, (200_000, 1))
        .expect("the rival takes a part");
    b.w.set_now_ms(moment);
    b.w.set_price(RAY / 2);
    b.wallet.settle(&mut b.w.chain, &proof).expect("fills");
    assert_eq!(b.stable(), 300_000 - PAID);
    harness::invariants::check(&b.w);
}

/// The next bid's proof can bring home what the last one won: one proof a bid.
#[test]
fn the_next_bid_claims_the_last_ones_collateral() {
    let mut b = Bench::new();
    let first = b.direct_bid(0x10, T, 1);
    let proof = b.prove_for(&first, T).expect("proves");
    b.wallet.settle(&mut b.w.chain, &proof).expect("fills");
    let waiting = b.w.chain.waiting_for(b.q.blinded(&[0x10; 32]));
    let mut second = b
        .direct_bid(0x20, T, 1)
        .also_claim(waiting.first().expect("the first payout"));
    second = second.paid_at_alias(b.q, [0x10; 32]);
    let sent = b.prove_for(&second, T);
    let proof = sent.unwrap_or_else(|err| panic!("does not prove: {err}"));
    report("direct bid that also claims", &proof);
    assert!(!names(&proof.public_bytes(), b.q.blinded(&[0x10; 32])));
    b.wallet.settle(&mut b.w.chain, &proof).expect("fills");
    assert!(b.collateral() > 0, "the first bid's collateral is home");
    assert_eq!(b.stable(), 300_000 - 2 * PAID);
    harness::invariants::check(&b.w);
}

/// The hour-ahead bid with a real proof. The setup keeps test proofs; dev mode is off from the
/// bid's own proof on, so settlement verifies a real one. Minutes:
/// `RISC0_DEV_MODE=1 HARNESS_REAL_PROOFS=1 cargo test -p harness --test private_direct_bid -- \
/// --ignored --nocapture --exact real_direct_bid`.
#[test]
#[ignore = "a real proof, minutes"]
fn real_direct_bid() {
    let mut b = Bench::new();
    let moment = T + 3_600_000;
    let call = b.direct_bid(0x10, moment, 1);
    dev_mode(false);
    let start = std::time::Instant::now();
    let proof = b.prove_for(&call, moment).expect("proves");
    println!("REAL proved in {:?}", start.elapsed());
    report("direct bid, real", &proof);
    b.w.set_now_ms(moment + SLACK_MS - 1_000);
    b.w.set_price(RAY / 2 - RAY / 50);
    b.wallet
        .settle(&mut b.w.chain, &proof)
        .expect("verified with dev mode off, and fills");
    assert_eq!(b.stable(), 300_000 - PAID);
    println!("REAL settled");
}

#[expect(
    unsafe_code,
    reason = "single-threaded test run, before the prover starts"
)]
fn dev_mode(on: bool) {
    // SAFETY: run alone (`--exact`), no other thread reads the environment.
    unsafe { std::env::set_var("RISC0_DEV_MODE", if on { "1" } else { "0" }) };
}
