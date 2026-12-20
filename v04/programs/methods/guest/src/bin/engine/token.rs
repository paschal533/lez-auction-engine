//! Every message the engine sends the token program, and every token state it reads (Plan 16,
//! T5): the one place that knows the token's message encoding. A caller adds the authority (a
//! PDA seed for the engine's own holdings, a lent grant for a user's) to the message it gets.

use auction_engine_params::EngineError;
use borsh::BorshDeserialize;
use engine_core::check::fail;
use lee_core::{
    account::{AccountId, Actor},
    program::{ReceiveInput, StateReply, SyncMessage},
};
use token_core::{Holding, TokenMsg, holding_actor};

/// `amount` of `definition` from `from`'s holding to `to`'s.
pub fn transfer(from: Actor, definition: AccountId, to: AccountId, amount: u128) -> SyncMessage {
    let msg = TokenMsg::Transfer {
        definition,
        to,
        amount,
    };
    SyncMessage::new(from, &msg)
}

/// The whole of `from`'s holding of `definition` to `to`'s; it must be at least `at_least`.
pub fn sweep(from: Actor, definition: AccountId, to: AccountId, at_least: u128) -> SyncMessage {
    let msg = TokenMsg::Sweep {
        definition,
        to,
        at_least,
    };
    SyncMessage::new(from, &msg)
}

/// `amount` of `definition` destroyed from `from`'s holding.
pub fn burn(from: Actor, definition: AccountId, amount: u128) -> SyncMessage {
    SyncMessage::new(from, &TokenMsg::Burn { definition, amount })
}

/// `amount` minted to `to` at `definition`, which checks the sender is its minter.
pub fn mint(definition: Actor, to: AccountId, amount: u128) -> SyncMessage {
    SyncMessage::new(definition, &TokenMsg::MintTo { to, amount })
}

/// A new definition at `definition`, minted by `minter`, with `initial_supply` to `initial_to`.
pub fn new_definition(
    definition: Actor,
    minter: Actor,
    initial_to: Option<AccountId>,
    initial_supply: u128,
) -> SyncMessage {
    let msg = TokenMsg::NewDefinition {
        minter: Some(minter),
        initial_to,
        initial_supply,
    };
    SyncMessage::new(definition, &msg)
}

/// The actor that holds `owner`'s balance of `definition` under the token program `token`.
pub fn holding(token: AccountId, owner: AccountId, definition: AccountId) -> Actor {
    holding_actor(token, owner, definition)
}

/// A read of `holding`'s state; the reply is read by [`balance`].
pub fn read(holding: Actor) -> SyncMessage {
    SyncMessage::new(holding, &TokenMsg::ReadState)
}

/// A holding's balance from its `StateReply`: 0 for an empty state (never credited), else a
/// holding's; anything else fails with `err`.
pub fn balance(input: &ReceiveInput, err: EngineError) -> u128 {
    let reply = StateReply::try_from_slice(&input.message).unwrap_or_else(|_| fail(err));
    let state = reply.state.as_ref();
    if state.is_empty() {
        return 0;
    }
    Holding::decode(state).unwrap_or_else(|| fail(err)).balance
}
