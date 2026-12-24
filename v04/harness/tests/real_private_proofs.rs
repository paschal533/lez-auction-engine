//! Real proofs of the private bid's transactions, made, verified by settlement and timed. Ignored:
//! each takes minutes. Run one at a time:
//! `RISC0_DEV_MODE=0 HARNESS_REAL_PROOFS=1 cargo test --release -p harness --test
//! real_private_proofs -- --ignored --nocapture --exact <name>`.

use std::time::Instant;

use harness::{
    Chain, Key,
    private_wallet::{Call, PrivateWallet, Role, key_set},
};
use lee::{AccountId, Actor};
use upstream_token_core::Message;

/// One token, all of it on a public holder; a private account of its own.
struct Bench {
    chain: Chain,
    wallet: PrivateWallet,
    token: AccountId,
    definition: AccountId,
    holder: Key,
    p: AccountId,
}

impl Bench {
    fn new() -> Self {
        assert!(
            std::env::var("RISC0_DEV_MODE").is_ok_and(|v| v == "0"),
            "run with RISC0_DEV_MODE=0"
        );
        let mut chain = Chain::new(&[("token", upstream_token_methods::TOKEN_ELF)]);
        let token = chain.program("token");
        let at = |account| Actor::new(account, token);
        let (definition_key, definition) = chain.key("definition");
        let (holder, account) = chain.key("holder");
        chain.fund(definition, 1);
        chain.fund(account, 1);
        chain
            .send(
                at(definition),
                &[at(definition), at(account)],
                &[&definition_key, &holder],
                &Message::NewDefinition {
                    name: "coin".to_owned(),
                    total_supply: 1_000,
                    mint_authority: None,
                    holding: account,
                },
            )
            .expect("the definition");
        let mut wallet = PrivateWallet::default();
        let p = wallet.add(key_set(30));
        Self {
            chain,
            wallet,
            token,
            definition,
            holder,
            p,
        }
    }

    fn at(&self, account: AccountId) -> Actor {
        Actor::new(account, self.token)
    }

    /// `p` becomes a holding of the token.
    fn initialise(&self) -> Call {
        let definition = self.definition;
        Call::new(self.at(self.p), &Message::InitializeHolding { definition })
            .public([self.at(definition)])
            .private(self.p, Role::Spends)
            .blinded(self.at(self.p), [1; 32])
    }

    fn balance(&self) -> Option<u128> {
        self.wallet
            .holding(self.p, self.token)
            .map(|holding| holding.balance)
    }
}

/// A public account's token to a private alias in one transaction, after the private holding was
/// initialised: two real proofs.
#[test]
#[ignore = "real proofs, minutes each"]
fn real_initialise_and_reshield() {
    let mut b = Bench::new();
    let initialise = b.initialise();
    timed(&mut b, "initialise", &initialise, &[]);

    let from = b.at(b.holder.account());
    let alias = b.p.blinded(&[2; 32]);
    let msg = Message::Transfer {
        to: alias,
        amount: 700,
    };
    let reshield = Call::new(from, &msg)
        .signed(from)
        .paid_at_alias(b.p, [2; 32])
        .promote(b.at(alias));
    let holder = b.holder.clone();
    timed(&mut b, "reshield", &reshield, &[&holder]);
    assert_eq!(b.balance(), Some(700));
}

/// A public payment to a private alias, claimed: the first proof registers the alias, the second
/// claims, both padded as the SDK's live prover pads them.
#[test]
#[ignore = "real proofs, minutes each"]
fn real_bind_and_claim() {
    let mut b = Bench::new();
    let initialise = b.initialise().bind(b.p, [2; 32]).padded();
    timed(&mut b, "initialise and bind, padded", &initialise, &[]);

    let from = b.at(b.holder.account());
    let alias = b.p.blinded(&[2; 32]);
    let msg = Message::Transfer {
        to: alias,
        amount: 700,
    };
    b.chain
        .send(from, &[from], &[&b.holder], &msg)
        .expect("a public payment to the alias");
    let waiting = b.wallet.unclaimed(&b.chain, b.p, &[2; 32]);
    let claim = Call::claim(waiting.first().expect("the payment waits"))
        .paid_at_alias(b.p, [2; 32])
        .padded();
    timed(&mut b, "claim, padded", &claim, &[]);
    assert_eq!(b.balance(), Some(700));
}

fn timed(b: &mut Bench, name: &str, call: &Call, signers: &[&Key]) {
    let start = Instant::now();
    let proof = b.wallet.prove(&b.chain, call, signers).expect("proves");
    let proved = start.elapsed();
    let start = Instant::now();
    b.wallet
        .settle(&mut b.chain, &proof)
        .expect("verifies and settles");
    println!(
        "{name}: proved in {proved:?}, {} segments, {} cycles, {} proof bytes; verified and settled in {:?}",
        proof.segments,
        proof.total_cycles,
        proof.public_bytes().len(),
        start.elapsed()
    );
}
