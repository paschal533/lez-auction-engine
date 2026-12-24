//! The engine and private accounts on upstream's token, in dev mode: the collateral of a public
//! bid paid straight to a private alias, and what refuses it.

use harness::{
    Key, World, expect_revert,
    private::fee_inbox,
    private_wallet::{Call, Fee, PrivateWallet, Proof, REVERTED, Role, key_set, names},
    world::RAY,
};
use lee::{AccountId, Actor, error::LeeError, native_token};
use upstream_token_core::Message;

const COLLATERAL: u128 = 500_000;
const DEBT: u128 = 600_000;
const T: u64 = 1_000_000;
const PAID: u128 = 100_000;
const RECEIVED: u128 = 51_020;
const FEE: u128 = 50;
const ALIAS: [u8; 32] = [0xC1; 32];

struct Bench {
    w: World,
    wallet: PrivateWallet,
    position: AccountId,
    /// Native money and stablecoin; the collateral.
    p: AccountId,
    q: AccountId,
    f: Key,
}

impl Bench {
    /// A liquidated position; `P` funded privately; `F` funded by a deshield that binds an alias
    /// of `Q` when `bind` says so.
    fn new(bind: bool, q_ready: bool) -> Self {
        let mut w = World::new_at(RAY / 2);
        w.set_now_ms(T);
        let position = w.open_unsafe_position(COLLATERAL, DEBT);
        w.set_price(RAY / 2);
        w.liquidate(position, 0).expect("the keeper liquidates");
        let holder = w.fund_bidder("holder", 300_000);
        w.chain.fund(fee_inbox(), 0);
        let (native_key, native) = w.chain.key("native-source");
        w.chain.fund(native, 1_000_000);
        let (f, f_account) = w.chain.key("f");
        w.chain.fund(f_account, 100_000);

        let mut wallet = PrivateWallet::default();
        let p = wallet.add(key_set(30));
        let q = wallet.add(key_set(40));
        let from = Actor::native_balance(native);
        let shield = Call::new(
            from,
            &native_token::Message::Transfer {
                to: p,
                amount: 500_000,
            },
        )
        .signed(from)
        .private(p, Role::IsPaid)
        .promote(Actor::native_balance(p));
        wallet
            .send(&mut w.chain, &shield, &[&native_key])
            .expect("the native shield");
        let mut b = Self {
            w,
            wallet,
            position,
            p,
            q,
            f,
        };
        let (sdef, cdef) = (b.w.stable_def, b.w.collateral_def);
        b.initialise(p, sdef);
        if q_ready {
            b.initialise(q, cdef);
        }
        let at = b.at(holder.account);
        let shield = Call::new(
            at,
            &Message::Transfer {
                to: p,
                amount: 300_000,
            },
        )
        .signed(at)
        .private(p, Role::IsPaid)
        .promote(b.at(p));
        b.wallet
            .send(&mut b.w.chain, &shield, &[&holder.key])
            .expect("the stablecoin shield");
        let f = b.f.clone();
        b.w.chain
            .send(
                b.at(f_account),
                &[b.at(f_account), b.at(sdef)],
                &[&f],
                &Message::InitializeHolding { definition: sdef },
            )
            .expect("F's holding");
        let root = b.at(p);
        let mut deshield = Call::new(
            root,
            &Message::Transfer {
                to: f_account,
                amount: 200_000,
            },
        )
        .public([b.at(f_account), Actor::native_balance(fee_inbox())])
        .private(p, Role::Spends)
        .blinded(root, [1; 32])
        .blinded(Actor::native_balance(p), [2; 32])
        .fee(b.in_proof());
        if bind {
            deshield = deshield.bind(q, ALIAS);
        }
        b.wallet
            .send(&mut b.w.chain, &deshield, &[])
            .expect("the deshield");
        b
    }

    fn at(&self, account: AccountId) -> Actor {
        Actor::new(account, self.w.token)
    }

    fn in_proof(&self) -> Fee {
        Fee::InProof {
            payer: self.p,
            inbox: fee_inbox(),
            amount: FEE,
        }
    }

    fn initialise(&mut self, account: AccountId, definition: AccountId) {
        let at = self.at(account);
        let mut call = Call::new(at, &Message::InitializeHolding { definition })
            .public([self.at(definition), Actor::native_balance(fee_inbox())])
            .private(account, Role::Spends)
            .blinded(at, [3; 32])
            .blinded(Actor::native_balance(self.p), [4; 32])
            .fee(self.in_proof());
        if account != self.p {
            call = call.private(self.p, Role::PaysFee);
        }
        self.wallet
            .send(&mut self.w.chain, &call, &[])
            .expect("a private holding");
    }

    fn alias(&self) -> AccountId {
        self.q.blinded(&ALIAS)
    }

    /// `F`'s public bid with the collateral paid to `Q`'s alias, which it does not declare.
    fn bid(&mut self, amounts: (u128, u128)) -> Result<(), LeeError> {
        let f = self.f.account();
        let msg = self
            .w
            .bid_msg_to((f, self.alias()), self.position, 0, amounts, self.w.now_ms);
        let alias = self.at(self.alias());
        let actors: Vec<Actor> = self
            .w
            .bid_actors_to((f, self.alias()), self.position, 0)
            .into_iter()
            .filter(|actor| *actor != alias)
            .collect();
        let root = self.w.collateral;
        self.w
            .chain
            .send(root, &actors, &[&self.f], &msg)
            .map(|_| ())
    }
}

#[test]
fn the_engine_pays_a_private_alias_and_the_owner_claims_it() {
    let mut b = Bench::new(true, true);
    b.bid((PAID, RECEIVED)).expect("the bid pays the alias");
    let f = b.f.account();
    assert_eq!(b.w.stable_balance(f), 200_000 - PAID);
    let waiting = b.w.chain.waiting_for(b.alias());
    assert_eq!(waiting.len(), 1);
    let claim = Call::claim(waiting.first().expect("one payout"))
        .public([Actor::native_balance(fee_inbox())])
        .paid_at_alias(b.q, ALIAS)
        .private(b.p, Role::PaysFee)
        .blinded(Actor::native_balance(b.p), [5; 32])
        .fee(b.in_proof());
    let plain = b.wallet.prove(&b.w.chain, &claim, &[]).expect("the claim");
    let claim = claim.padded();
    let proof = b
        .wallet
        .send(&mut b.w.chain, &claim, &[])
        .expect("the padded claim");
    let held = b.wallet.holding(b.q, b.w.token).expect("a holding");
    assert_eq!(
        (held.definition_id, held.balance),
        (b.w.collateral_def, RECEIVED)
    );
    let bytes = proof.public_bytes();
    for hidden in [b.p, b.q, b.alias(), f, b.w.collateral_def] {
        assert!(!names(&bytes, hidden), "the claim names {hidden}");
    }
    // Padded, its private part looks like any other of the wallet's: seven actions, each with a
    // note of the same length. Unpadded, the two accounts and the message show.
    let shape = |proof: &harness::private_wallet::Proof| -> Vec<usize> {
        proof
            .tx
            .message()
            .execution
            .private_actions
            .iter()
            .map(|action| action.encrypted_post_state.ciphertext.as_bytes().len())
            .collect()
    };
    assert_eq!(shape(&proof), [512; 7]);
    assert_eq!(shape(&plain).len(), 3);
    for (label, proof) in [("claim", &plain), ("padded claim", &proof)] {
        println!(
            "{label}: {} segments, {} cycles, {} bytes",
            proof.segments,
            proof.total_cycles,
            proof.public_bytes().len()
        );
    }
    harness::invariants::check(&b.w);
}

#[test]
fn a_bid_to_an_unbound_alias_is_refused_and_moves_nothing() {
    let mut b = Bench::new(false, true);
    let refused = b.bid((PAID, RECEIVED)).expect_err("no binding");
    assert!(format!("{refused:?}").contains("UnboundAsyncDestination"));
    assert_eq!(b.w.stable_balance(b.f.account()), 200_000);
    harness::invariants::check(&b.w);
}

/// A private account's own bid, proved for a claim `claimed_ms`, then settled after the clock moved
/// `later_ms` past the claim and the price fell by a hundredth of the peg.
fn bid_in_one_transaction(later_ms: u64) -> (Bench, Result<Proof, LeeError>) {
    let mut b = Bench::new(true, true);
    let payer = b.p.blinded(&[7; 32]);
    let at_payer = Actor::new(payer, b.w.token);
    let claimed_ms = b.w.now_ms.saturating_add(30_000);
    let msg =
        b.w.bid_msg_to((payer, b.alias()), b.position, 0, (PAID, 1), claimed_ms);
    let alias = b.at(b.alias());
    let actors: Vec<Actor> =
        b.w.bid_actors_to((payer, b.alias()), b.position, 0)
            .into_iter()
            .filter(|actor| *actor != alias && *actor != at_payer)
            .chain([Actor::native_balance(fee_inbox())])
            .collect();
    let mut call = Call::new(b.w.collateral, &msg)
        .public(actors)
        .private(b.p, Role::Spends)
        .blinded(b.at(b.p), [8; 32])
        .blinded(Actor::native_balance(b.p), [9; 32])
        .fee(b.in_proof());
    call.private.first_mut().expect("the bidder").openings = vec![[7; 32]];
    call.private_signers = vec![at_payer];
    b.w.set_now_ms(claimed_ms);
    b.w.set_price(RAY / 2);
    let proof = b
        .wallet
        .prove(&b.w.chain, &call, &[])
        .unwrap_or_else(|err| panic!("does not prove: {err} | {err:?}"));
    b.w.set_now_ms(claimed_ms.saturating_add(later_ms));
    b.w.set_price(RAY / 2 - RAY / 100);
    let sent = b.wallet.settle(&mut b.w.chain, &proof).map(|()| proof);
    (b, sent)
}

/// One transaction and no one-time account: the root is the engine's public actor, and the proof
/// covers only the payment out of `P`'s holding. The clock and the price are read outside it, so
/// the proof stays good while both move inside the claim's slack.
#[test]
fn a_private_account_bids_in_one_transaction() {
    let (b, sent) = bid_in_one_transaction(harness::world::SLACK_MS - 1_000);
    let proof = sent.expect("the clock and the price moved, the proof still settles");
    println!(
        "one-transaction bid: {} segments, {} cycles",
        proof.segments, proof.total_cycles
    );
    let held = b.wallet.holding(b.p, b.w.token).expect("a holding");
    assert_eq!(held.balance, 100_000 - PAID);
    assert_eq!(
        b.w.chain.waiting_for(b.alias()).len(),
        1,
        "the collateral waits"
    );
    assert!(!proof.names(b.p) && !proof.names(b.q));
    harness::invariants::check(&b.w);
}

/// Past the slack the bid fails and only the fee is paid.
#[test]
fn a_late_one_transaction_bid_pays_only_its_fee() {
    let (b, sent) = bid_in_one_transaction(harness::world::SLACK_MS + 1_000);
    assert!(format!("{:?}", sent.err().expect("too late")).contains(REVERTED));
    let held = b.wallet.holding(b.p, b.w.token).expect("a holding");
    assert_eq!(held.balance, 100_000, "the stablecoin stays");
    assert!(b.w.chain.waiting_for(b.alias()).is_empty());
    harness::invariants::check(&b.w);
}

#[test]
fn a_bid_to_a_public_account_without_a_holding_is_refused() {
    let mut b = Bench::new(true, true);
    let stranger = b.w.chain.key("stranger").1;
    b.w.chain.fund(stranger, 1);
    let f = b.f.account();
    let msg =
        b.w.bid_msg_to((f, stranger), b.position, 0, (PAID, RECEIVED), b.w.now_ms);
    let actors = b.w.bid_actors_to((f, stranger), b.position, 0);
    let root = b.w.collateral;
    let sent = b.w.chain.send(root, &actors, &[&b.f], &msg);
    expect_revert(sent, "recipient has no token holding");
    assert_eq!(b.w.stable_balance(f), 200_000);
}
