//! Plan 16, T5-2: upstream's token program (lez-programs at the pinned commit) builds as a
//! dependency of this workspace and runs on this harness's chain. The engine and the mock host run
//! on it since Plan 16 step 3 (ADR-089); these tests pin the token's own behaviour.

use harness::{Chain, Key, expect_revert};
use lee_core::account::{AccountId, Actor};
use upstream_token_core::{Message, TokenHolding, TokenState};

const SUPPLY: u128 = 1_000_000;

fn holding(chain: &Chain, token: AccountId, account: AccountId) -> Option<TokenHolding> {
    let bytes = chain.raw_state(Actor::new(account, token))?;
    match TokenState::decode(&bytes)? {
        TokenState::Holding(holding) => Some(holding),
        TokenState::Definition(_) => panic!("a holding, not a definition"),
    }
}

#[test]
fn upstream_token_creates_initialises_and_transfers_on_our_chain() {
    let mut chain = Chain::new(&[("upstream_token", upstream_token_methods::TOKEN_ELF)]);
    let token = chain.program("upstream_token");
    let (definition_key, definition) = chain.key("definition");
    let (holder_key, holder) = chain.key("holder");
    let (receiver_key, receiver) = chain.key("receiver");
    for account in [definition, holder, receiver] {
        chain.fund(account, 1);
    }
    let at = |account| Actor::new(account, token);

    chain
        .send(
            at(definition),
            &[at(definition), at(holder)],
            &[&definition_key, &holder_key],
            &Message::NewDefinition {
                name: "collateral".to_owned(),
                total_supply: SUPPLY,
                mint_authority: None,
                holding: holder,
            },
        )
        .expect("the definition is created");
    assert_eq!(
        holding(&chain, token, holder),
        Some(TokenHolding {
            definition_id: definition,
            balance: SUPPLY,
        })
    );

    // A holding that was never initialised cannot be paid.
    assert!(
        chain
            .send(
                at(holder),
                &[at(holder), at(receiver)],
                &[&holder_key],
                &Message::Transfer {
                    to: receiver,
                    amount: 1,
                },
            )
            .is_err(),
        "a transfer to an uninitialised holding is refused"
    );
    assert_eq!(holding(&chain, token, receiver), None);

    chain
        .send(
            at(receiver),
            &[at(receiver), at(definition)],
            &[&receiver_key],
            &Message::InitializeHolding { definition },
        )
        .expect("the holding is initialised");
    chain
        .send(
            at(holder),
            &[at(holder), at(receiver)],
            &[&holder_key],
            &Message::Transfer {
                to: receiver,
                amount: 400,
            },
        )
        .expect("the transfer applies");
    assert_eq!(
        holding(&chain, token, holder).map(|h| h.balance),
        Some(SUPPLY - 400)
    );
    assert_eq!(
        holding(&chain, token, receiver).map(|h| h.balance),
        Some(400)
    );
}

/// A token-only chain: `name`'s definition with the whole supply at the `"{name}-holder"` key.
struct Token {
    definition: AccountId,
    holder_key: Key,
    holder: AccountId,
}

fn chain() -> (Chain, AccountId) {
    let chain = Chain::new(&[("upstream_token", upstream_token_methods::TOKEN_ELF)]);
    let token = chain.program("upstream_token");
    (chain, token)
}

fn define(chain: &mut Chain, token: AccountId, name: &str) -> Token {
    let (definition_key, definition) = chain.key(name);
    let (holder_key, holder) = chain.key(&format!("{name}-holder"));
    chain.fund(definition, 1);
    chain.fund(holder, 1);
    let at = |account| Actor::new(account, token);
    chain
        .send(
            at(definition),
            &[at(definition), at(holder)],
            &[&definition_key, &holder_key],
            &Message::NewDefinition {
                name: name.to_owned(),
                total_supply: SUPPLY,
                mint_authority: None,
                holding: holder,
            },
        )
        .expect("the definition is created");
    Token {
        definition,
        holder_key,
        holder,
    }
}

fn supply(chain: &Chain, token: AccountId, definition: AccountId) -> u128 {
    let bytes = chain
        .raw_state(Actor::new(definition, token))
        .expect("the definition exists");
    match TokenState::decode(&bytes) {
        Some(TokenState::Definition(definition)) => definition.total_supply,
        Some(TokenState::Holding(_)) | None => panic!("a definition, not a holding"),
    }
}

/// Plan 16 step 3, F1: `Burn` names no definition, so a program that sends it to a holding a
/// caller named burns whatever token that holding holds and cannot tell. The engine therefore
/// never burns at a caller's holding: it pulls the payment into a holding of its own first.
#[test]
fn a_burn_destroys_whatever_token_the_holding_holds() {
    let (mut chain, token) = chain();
    let wanted = define(&mut chain, token, "stable");
    let junk = define(&mut chain, token, "junk");
    let at = |account| Actor::new(account, token);

    chain
        .send(
            at(junk.holder),
            &[at(junk.holder), at(junk.definition)],
            &[&junk.holder_key],
            &Message::Burn { amount: 300 },
        )
        .expect("the same message a stablecoin burn would be applies to the junk holding");

    assert_eq!(supply(&chain, token, junk.definition), SUPPLY - 300);
    assert_eq!(supply(&chain, token, wanted.definition), SUPPLY);
    assert_eq!(
        holding(&chain, token, junk.holder).map(|h| h.balance),
        Some(SUPPLY - 300)
    );
}

/// Plan 16 step 3, F2 and R1: the credit of a transfer is an async message, and one to a holding
/// the transaction does not declare is not delivered: the whole transaction fails, the debit
/// included. A sync message to the holding in the same handler forces it to be declared.
#[test]
fn a_transfer_to_an_undeclared_holding_fails_and_debits_nothing() {
    let (mut chain, token) = chain();
    let t = define(&mut chain, token, "stable");
    let (receiver_key, receiver) = chain.key("receiver");
    chain.fund(receiver, 1);
    let at = |account| Actor::new(account, token);
    chain
        .send(
            at(receiver),
            &[at(receiver), at(t.definition)],
            &[&receiver_key],
            &Message::InitializeHolding {
                definition: t.definition,
            },
        )
        .expect("the receiving holding is initialised");

    let result = chain.send(
        at(t.holder),
        &[at(t.holder)],
        &[&t.holder_key],
        &Message::Transfer {
            to: receiver,
            amount: 400,
        },
    );

    expect_revert(result, "UnboundAsyncDestination");
    assert_eq!(
        holding(&chain, token, t.holder).map(|h| h.balance),
        Some(SUPPLY)
    );
    assert_eq!(holding(&chain, token, receiver).map(|h| h.balance), Some(0));
}

#[test]
fn initialising_a_holding_twice_changes_nothing() {
    let (mut chain, token) = chain();
    let t = define(&mut chain, token, "stable");
    let at = |account| Actor::new(account, token);
    let before = holding(&chain, token, t.holder);

    chain
        .send(
            at(t.holder),
            &[at(t.holder), at(t.definition)],
            &[&t.holder_key],
            &Message::InitializeHolding {
                definition: t.definition,
            },
        )
        .expect("a second initialisation of the same definition applies");

    assert_eq!(holding(&chain, token, t.holder), before);
    assert!(chain.changed_actors().is_empty());
}

/// Plan 16 step 3, F3: the initial holding must authorise, so it must sign the root message (or
/// be lent by a signer); a program cannot name a holding it has no grant over.
#[test]
fn a_definition_whose_initial_holding_did_not_sign_is_refused() {
    let (mut chain, token) = chain();
    let (definition_key, definition) = chain.key("definition");
    let (_, holder) = chain.key("holder");
    chain.fund(definition, 1);
    chain.fund(holder, 1);
    let at = |account| Actor::new(account, token);

    let result = chain.send(
        at(definition),
        &[at(definition), at(holder)],
        &[&definition_key],
        &Message::NewDefinition {
            name: "collateral".to_owned(),
            total_supply: SUPPLY,
            mint_authority: None,
            holding: holder,
        },
    );

    expect_revert(result, "holding account must authorize its initialization");
    assert_eq!(chain.raw_state(at(definition)), None);
    assert_eq!(holding(&chain, token, holder), None);
}
