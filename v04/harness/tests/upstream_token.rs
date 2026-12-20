//! Plan 16, T5-2: upstream's token program (lez-programs at the pinned commit) builds as a
//! dependency of this workspace and runs on this harness's chain. The engine does not use it yet.

use harness::Chain;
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
