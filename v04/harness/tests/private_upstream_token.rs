//! Private holdings on upstream's token (ADR-089): the holding is the token state of the private
//! account itself. The smallest moves the private bid is built from, each proved in dev mode
//! (`RISC0_DEV_MODE=1`) and really settled, and the ways each can fail.

use harness::{
    Chain, Key,
    private::fee_inbox,
    private_wallet::{Call, Fee, PrivateWallet, Role, key_set, names},
};
use lee::{AccountId, Actor, error::LeeError, native_token};
use upstream_token_core::{Message, TokenHolding, TokenState};

const SUPPLY: u128 = 1_000_000;
const FEE: u128 = 50;
const SENDER: [u8; 32] = [0xA1; 32];
const PAYER: [u8; 32] = [0xA2; 32];
const ALIAS: [u8; 32] = [0xA3; 32];
const RESERVE: u128 = 1_000;
const GAS: u64 = 10_409_764;

struct Bench {
    chain: Chain,
    token: AccountId,
    /// Two definitions, each with its whole supply at a holder's public account.
    coin: AccountId,
    other: AccountId,
    coin_holder: Key,
    other_holder: Key,
    wallet: PrivateWallet,
    /// The bidder's private accounts: native money and coin; the other token.
    p: AccountId,
    q: AccountId,
}

fn text(err: &LeeError) -> String {
    format!("{err} {err:?}")
}

fn refused<T>(result: Result<T, LeeError>, why: &str) {
    let Err(err) = result else {
        panic!("not refused, expected: {why}")
    };
    assert!(
        text(&err).contains(why),
        "refused for another reason: {err:?}"
    );
}

impl Bench {
    fn new() -> Self {
        let mut chain = Chain::new(&[("token", upstream_token_methods::TOKEN_ELF)]);
        let token = chain.program("token");
        chain.fund(fee_inbox(), 0);
        let mut definitions = Vec::new();
        for name in ["coin", "other"] {
            let (key, definition) = chain.key(name);
            let (holder_key, holder) = chain.key(&format!("{name}-holder"));
            chain.fund(definition, 1);
            chain.fund(holder, 1_000_000);
            let at = |account| Actor::new(account, token);
            chain
                .send(
                    at(definition),
                    &[at(definition), at(holder)],
                    &[&key, &holder_key],
                    &Message::NewDefinition {
                        name: name.to_owned(),
                        total_supply: SUPPLY,
                        mint_authority: None,
                        holding: holder,
                    },
                )
                .expect("the definition is created");
            definitions.push((definition, holder_key));
        }
        let (other, other_holder) = definitions.pop().expect("two");
        let (coin, coin_holder) = definitions.pop().expect("two");
        let mut wallet = PrivateWallet::default();
        let p = wallet.add(key_set(30));
        let q = wallet.add(key_set(40));
        let mut bench = Self {
            chain,
            token,
            coin,
            other,
            coin_holder,
            other_holder,
            wallet,
            p,
            q,
        };
        bench.shield_native(500_000);
        bench
    }

    fn at(&self, account: AccountId) -> Actor {
        Actor::new(account, self.token)
    }

    fn public_holding(&self, account: AccountId) -> Option<TokenHolding> {
        match TokenState::decode(&self.chain.raw_state(self.at(account))?)? {
            TokenState::Holding(holding) => Some(holding),
            TokenState::Definition(_) => panic!("a definition"),
        }
    }

    fn balance(&self, account: AccountId) -> u128 {
        self.public_holding(account).map_or(0, |h| h.balance)
    }

    fn private_balance(&self, account: AccountId) -> u128 {
        self.wallet
            .holding(account, self.token)
            .map_or(0, |h| h.balance)
    }

    /// The coin holder's native money to `P`, in one transaction.
    fn shield_native(&mut self, amount: u128) {
        let holder = self.coin_holder.clone();
        let from = Actor::native_balance(holder.account());
        let to = Actor::native_balance(self.p);
        let call = Call::new(
            from,
            &native_token::Message::Transfer { to: self.p, amount },
        )
        .signed(from)
        .private(self.p, Role::IsPaid)
        .promote(to);
        self.wallet
            .send(&mut self.chain, &call, &[&holder])
            .expect("the native shield settles");
    }

    fn in_proof(&self) -> Fee {
        Fee::InProof {
            payer: self.p,
            inbox: fee_inbox(),
            amount: FEE,
        }
    }

    /// `InitializeHolding` of `definition` at the private `account`, shown as an alias.
    fn initialise_call(&self, account: AccountId, definition: AccountId) -> Call {
        let at = self.at(account);
        let mut call = Call::new(at, &Message::InitializeHolding { definition })
            .public([self.at(definition), Actor::native_balance(fee_inbox())])
            .private(account, Role::Spends)
            .blinded(at, SENDER)
            .blinded(Actor::native_balance(self.p), PAYER)
            .fee(self.in_proof());
        if account != self.p {
            call = call.private(self.p, Role::PaysFee);
        }
        call
    }

    fn initialise(&mut self, account: AccountId, definition: AccountId) {
        let call = self.initialise_call(account, definition);
        self.wallet
            .send(&mut self.chain, &call, &[])
            .expect("the private holding is initialised");
    }

    /// `amount` from the public account of `from` to `account` under the alias `alias`, in one
    /// transaction: the credit is promoted into the proof.
    fn reshield_call(&self, from: &Key, account: AccountId, alias: [u8; 32], amount: u128) -> Call {
        let root = self.at(from.account());
        let to = account.blinded(&alias);
        Call::new(root, &Message::Transfer { to, amount })
            .signed(root)
            .paid_at_alias(account, alias)
            .promote(self.at(to))
    }

    fn fund_private(&mut self, account: AccountId, definition: AccountId, amount: u128) {
        self.initialise(account, definition);
        let holder = if definition == self.coin {
            self.coin_holder.clone()
        } else {
            self.other_holder.clone()
        };
        let call = self.reshield_call(&holder, account, [0xB0; 32], amount);
        self.wallet
            .send(&mut self.chain, &call, &[&holder])
            .expect("the private account is funded");
    }

    /// `amount` from `account`'s private holding to the public account `to`.
    fn deshield_call(&self, account: AccountId, to: AccountId, amount: u128) -> Call {
        let root = self.at(account);
        let mut call = Call::new(root, &Message::Transfer { to, amount })
            .public([self.at(to), Actor::native_balance(fee_inbox())])
            .private(account, Role::Spends)
            .blinded(root, SENDER)
            .blinded(Actor::native_balance(self.p), PAYER)
            .fee(self.in_proof());
        if account != self.p {
            call = call.private(self.p, Role::PaysFee);
        }
        call
    }

    fn public_initialised(&mut self, label: &str, definition: AccountId) -> (Key, AccountId) {
        let (key, account) = self.chain.key(label);
        self.chain.fund(account, 100_000);
        self.chain
            .send(
                self.at(account),
                &[self.at(account), self.at(definition)],
                &[&key],
                &Message::InitializeHolding { definition },
            )
            .expect("the public holding is initialised");
        (key, account)
    }
}

// P1

#[test]
fn a_private_holding_is_initialised_and_names_only_an_alias() {
    let mut b = Bench::new();
    let call = b.initialise_call(b.q, b.other);
    let proof = b
        .wallet
        .send(&mut b.chain, &call, &[])
        .expect("the private holding is initialised");
    assert_eq!(
        b.wallet.holding(b.q, b.token),
        Some(TokenHolding {
            definition_id: b.other,
            balance: 0
        })
    );
    assert!(!proof.names(b.q) && !proof.names(b.p), "no private account");
    assert!(proof.names(b.other), "the asset is public");
    println!(
        "initialise: {} segments, {} cycles",
        proof.segments, proof.total_cycles
    );
}

// P2, P3

#[test]
fn a_deshield_pays_a_public_holding_and_names_only_an_alias() {
    let mut b = Bench::new();
    b.fund_private(b.p, b.coin, 300);
    let (_, f) = b.public_initialised("f", b.coin);
    let call = b.deshield_call(b.p, f, 120);
    let proof = b
        .wallet
        .send(&mut b.chain, &call, &[])
        .expect("the deshield");
    assert_eq!((b.balance(f), b.private_balance(b.p)), (120, 180));
    assert_eq!(
        b.chain.native_balance(fee_inbox()),
        2 * FEE,
        "two fees paid in proofs"
    );
    assert!(!proof.names(b.p), "the payer is not named");
    assert!(proof.names(f), "the recipient is");
    println!(
        "deshield: {} segments, {} cycles",
        proof.segments, proof.total_cycles
    );
}

#[test]
fn a_deshield_to_a_holding_that_does_not_exist_is_refused_and_moves_nothing() {
    let mut b = Bench::new();
    b.fund_private(b.p, b.coin, 300);
    let (_, f) = b.chain.key("f");
    b.chain.fund(f, 1);
    let call = b.deshield_call(b.p, f, 120);
    refused(
        b.wallet.send(&mut b.chain, &call, &[]),
        "recipient has no token holding",
    );
    assert_eq!((b.balance(f), b.private_balance(b.p)), (0, 300));
}

// P4

#[test]
fn a_reshield_takes_one_transaction_and_names_only_an_alias() {
    let mut b = Bench::new();
    b.initialise(b.q, b.other);
    let holder = b.other_holder.clone();
    let mut call = b.reshield_call(&holder, b.q, ALIAS, 700);
    call.fee = Fee::Declared {
        payer: holder.account(),
        gas_limit: GAS,
        reserve: RESERVE,
    };
    let proof = b
        .wallet
        .send(&mut b.chain, &call, &[&holder])
        .expect("the reshield");
    assert_eq!(b.private_balance(b.q), 700);
    assert_eq!(b.balance(holder.account()), SUPPLY - 700);
    assert!(proof.names(b.q.blinded(&ALIAS)) && !proof.names(b.q));
    println!(
        "reshield: {} segments, {} cycles",
        proof.segments, proof.total_cycles
    );
}

#[test]
fn a_reshield_to_an_account_without_a_holding_is_refused() {
    let mut b = Bench::new();
    let holder = b.other_holder.clone();
    let call = b.reshield_call(&holder, b.q, ALIAS, 700);
    refused(
        b.wallet.send(&mut b.chain, &call, &[&holder]),
        "recipient has no token holding",
    );
    assert_eq!(b.balance(holder.account()), SUPPLY);
}

#[test]
fn a_reshield_to_a_holding_of_another_token_is_refused() {
    let mut b = Bench::new();
    b.initialise(b.q, b.coin);
    let holder = b.other_holder.clone();
    let call = b.reshield_call(&holder, b.q, ALIAS, 700);
    refused(
        b.wallet.send(&mut b.chain, &call, &[&holder]),
        "recipient holds another token",
    );
    assert_eq!(b.balance(holder.account()), SUPPLY);
}

/// One private account holds one token: the bidder needs a key set per asset (F12).
#[test]
fn a_private_account_holds_one_token() {
    let mut b = Bench::new();
    b.initialise(b.q, b.coin);
    let call = b.initialise_call(b.q, b.other);
    refused(
        b.wallet.send(&mut b.chain, &call, &[]),
        "account already holds another token state",
    );
}

// P5, F7 to F10: a public payment to a private alias, published and claimed.

/// Binds `Q.blinded(ALIAS)` in a deshield of one coin unit to `to`.
fn bind(b: &mut Bench, to: AccountId) {
    let call = b.deshield_call(b.p, to, 1).bind(b.q, ALIAS);
    b.wallet
        .send(&mut b.chain, &call, &[])
        .expect("the binding settles with the deshield");
}

fn pay_alias(b: &mut Bench, amount: u128) -> Result<(), LeeError> {
    let holder = b.other_holder.clone();
    let at = b.at(holder.account());
    let to = b.q.blinded(&ALIAS);
    b.chain
        .send(at, &[at], &[&holder], &Message::Transfer { to, amount })
        .map(|_| ())
}

fn claim_call(b: &Bench, which: usize) -> Call {
    let waiting = b.chain.waiting_for(b.q.blinded(&ALIAS));
    Call::claim(waiting.get(which).expect("a waiting credit"))
        .public([Actor::native_balance(fee_inbox())])
        .paid_at_alias(b.q, ALIAS)
        .private(b.p, Role::PaysFee)
        .blinded(Actor::native_balance(b.p), PAYER)
        .fee(b.in_proof())
}

#[test]
fn a_public_payment_to_a_bound_alias_waits_and_is_claimed_once() {
    let mut b = Bench::new();
    b.fund_private(b.p, b.coin, 300);
    b.initialise(b.q, b.other);
    let (_, f) = b.public_initialised("f", b.coin);

    refused(pay_alias(&mut b, 700), "UnboundAsyncDestination");
    assert_eq!(b.balance(b.other_holder.account()), SUPPLY, "nothing left");

    bind(&mut b, f);
    let alias = b.q.blinded(&ALIAS);
    assert!(b.chain.is_bound(alias));
    pay_alias(&mut b, 700).expect("a bound alias can be paid by a public transaction");
    assert_eq!(b.balance(b.other_holder.account()), SUPPLY - 700);
    assert_eq!(b.private_balance(b.q), 0, "not there until it is claimed");

    let call = claim_call(&b, 0);
    let proof = b.wallet.send(&mut b.chain, &call, &[]).expect("the claim");
    assert_eq!(b.private_balance(b.q), 700);
    assert!(
        !proof.names(b.q) && !proof.names(alias) && !proof.names(b.p),
        "a claim names neither the account nor the alias"
    );
    println!(
        "claim: {} segments, {} cycles",
        proof.segments, proof.total_cycles
    );

    let again = b.wallet.send(&mut b.chain, &call, &[]);
    assert!(again.is_err(), "a credit is claimed once");
    assert_eq!(b.private_balance(b.q), 700);
}

/// The binding lets the owner find the alias from the chain and its keys alone, and nobody else.
#[test]
fn the_binding_gives_the_alias_back_to_its_owner_only() {
    let mut b = Bench::new();
    b.fund_private(b.p, b.coin, 300);
    let (_, f) = b.public_initialised("f", b.coin);
    bind(&mut b, f);
    let alias = b.q.blinded(&ALIAS);
    let found = b
        .chain
        .recover(alias, b.wallet.keys(b.q))
        .expect("the owner reads it");
    assert_eq!((found.account_id(), found.opening), (b.q, Some(ALIAS)));
    assert!(b.chain.recover(alias, b.wallet.keys(b.p)).is_none());
}

#[test]
fn an_alias_is_bound_once() {
    let mut b = Bench::new();
    b.fund_private(b.p, b.coin, 300);
    let (_, f) = b.public_initialised("f", b.coin);
    bind(&mut b, f);
    let call = b.deshield_call(b.p, f, 1).bind(b.q, ALIAS);
    let again = b.wallet.send(&mut b.chain, &call, &[]);
    let err = again
        .err()
        .expect("a second binding of one alias is refused");
    println!("second binding: {}", text(&err));
    assert_eq!(b.balance(f), 1);
}

/// F4: a credit to an account without a holding waits; F5: one to a holding of another token can
/// never be claimed.
#[test]
fn a_waiting_credit_needs_a_holding_of_its_token() {
    let mut b = Bench::new();
    b.fund_private(b.p, b.coin, 300);
    let (_, f) = b.public_initialised("f", b.coin);
    bind(&mut b, f);
    pay_alias(&mut b, 700).expect("paid");
    let call = claim_call(&b, 0);
    refused(
        b.wallet.send(&mut b.chain, &call, &[]),
        "recipient has no token holding",
    );
    b.initialise(b.q, b.other);
    let call = claim_call(&b, 0);
    b.wallet
        .send(&mut b.chain, &call, &[])
        .expect("claimed once the holding exists");
    assert_eq!(b.private_balance(b.q), 700);
}

#[test]
fn a_waiting_credit_to_a_holding_of_another_token_is_lost() {
    let mut b = Bench::new();
    b.fund_private(b.p, b.coin, 300);
    b.initialise(b.q, b.coin);
    let (_, f) = b.public_initialised("f", b.coin);
    bind(&mut b, f);
    pay_alias(&mut b, 700).expect("the chain cannot see that the account holds another token");
    let call = claim_call(&b, 0);
    refused(
        b.wallet.send(&mut b.chain, &call, &[]),
        "recipient holds another token",
    );
    let call = b.initialise_call(b.q, b.other);
    refused(
        b.wallet.send(&mut b.chain, &call, &[]),
        "account already holds another token state",
    );
}

/// What a claim needs is the nullifier key: a stranger who reads the clear message cannot take it.
#[test]
fn a_stranger_cannot_claim() {
    let mut b = Bench::new();
    b.fund_private(b.p, b.coin, 300);
    b.initialise(b.q, b.other);
    let (_, f) = b.public_initialised("f", b.coin);
    bind(&mut b, f);
    pay_alias(&mut b, 700).expect("paid");
    let mut call = claim_call(&b, 0);
    // The stranger's own account, under the same factor.
    let stranger = b.wallet.add(key_set(90));
    call.private.first_mut().expect("the payee").account = stranger;
    assert!(b.wallet.send(&mut b.chain, &call, &[]).is_err());
}

/// F11: two proofs that spend one private account: the second is refused.
#[test]
fn two_proofs_of_one_private_account_do_not_both_settle() {
    let mut b = Bench::new();
    b.fund_private(b.p, b.coin, 300);
    let (_, f) = b.public_initialised("f", b.coin);
    let one = b.deshield_call(b.p, f, 10);
    let two = b.deshield_call(b.p, f, 20);
    let one = b.wallet.prove(&b.chain, &one, &[]).expect("proves");
    let two = b.wallet.prove(&b.chain, &two, &[]).expect("proves");
    b.wallet.settle(&mut b.chain, &one).expect("the first");
    let before = b.balance(f);
    assert!(b.wallet.settle(&mut b.chain, &two).is_err());
    assert_eq!((before, b.balance(f)), (10, 10));
}

/// A binding shows the alias and a note only its owner reads.
#[test]
fn a_binding_names_neither_private_account() {
    let mut b = Bench::new();
    b.fund_private(b.p, b.coin, 300);
    let (_, f) = b.public_initialised("f", b.coin);
    let call = b.deshield_call(b.p, f, 1).bind(b.q, ALIAS);
    let proof = b.wallet.send(&mut b.chain, &call, &[]).expect("settles");
    let bytes = proof.public_bytes();
    assert!(names(&bytes, b.q.blinded(&ALIAS)));
    assert!(!names(&bytes, b.q) && !names(&bytes, b.p));
}
