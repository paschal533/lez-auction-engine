//! Every message the engine sends the token program, and every token state it reads (Plan 16,
//! T5): the one place that knows the token's message encoding. The token is upstream's
//! (lez-programs, ADR-089): one account holds one definition, so a token actor `(account, T)` is
//! the holding itself. A caller adds the authority (a PDA seed for the engine's own holdings, a
//! lent grant for a user's) to the message it gets.
//!
//! Two rules follow from that token and bind every caller (Plan 16 step 3):
//!
//! - **A payment is never burnt where it is.** `Burn` names no definition: sent to a holding a
//!   caller named, it would burn whatever token that holding holds. A payment is [`transfer`]red
//!   into an engine holding initialised for the expected definition (the credit is refused for
//!   any other token), and [`burn`] is only ever sent to that engine holding under its seed.
//! - **A credited engine holding is pinned.** A transfer's credit is an async message, delivered
//!   in the same transaction only to a declared actor. A handler that credits an engine holding
//!   also sends that holding a sync message (the burn that follows, or [`initialize`], a no-op
//!   on a holding of the same definition), so the holding must be declared and a refused credit
//!   fails the whole transaction.

use auction_engine_params::EngineError;
use borsh::BorshDeserialize;
use engine_core::check::fail;
use lee_core::{
    account::{AccountId, Actor},
    program::{ReceiveInput, StateReply, SyncMessage},
};
use upstream_token_core::{Message, TokenState};

/// The name of the protocol token's definition, created at `Init`.
pub const PROTOCOL_TOKEN_NAME: &str = "protocol";

/// `amount` from the holding `from` to the holding at `to`, which must already hold the same
/// definition (the token refuses the credit otherwise) and be declared by the transaction.
pub fn transfer(from: Actor, to: AccountId, amount: u128) -> SyncMessage {
    SyncMessage::new(from, &Message::Transfer { to, amount })
}

/// `amount` destroyed from the holding `from`, whatever it holds: only for an engine holding
/// initialised for the definition meant, never for a holding a caller named.
pub fn burn(from: Actor, amount: u128) -> SyncMessage {
    SyncMessage::new(from, &Message::Burn { amount })
}

/// `amount` of `definition` minted to the holding at `to`, sent to the mint authority's own
/// token actor `authority`, which must be authorised; the definition checks it is its authority.
pub fn mint(authority: Actor, definition: AccountId, to: AccountId, amount: u128) -> SyncMessage {
    let msg = Message::Mint {
        definition,
        to,
        amount,
    };
    SyncMessage::new(authority, &msg)
}

/// A new definition at `definition` named [`PROTOCOL_TOKEN_NAME`], minted by `authority`, with
/// `supply` in a fresh holding at `holding`. Both `definition` and `(holding, T)` must be
/// authorised: the caller attaches the definition's seed and the grant over the holding.
pub fn new_definition(
    definition: Actor,
    authority: AccountId,
    holding: AccountId,
    supply: u128,
) -> SyncMessage {
    let msg = Message::NewDefinition {
        name: PROTOCOL_TOKEN_NAME.to_owned(),
        total_supply: supply,
        mint_authority: Some(authority),
        holding,
    };
    SyncMessage::new(definition, &msg)
}

/// Makes `holding` a zero holding of `definition`; a no-op on a holding of the same definition,
/// refused by the token on any other state. `holding` must be authorised. Also the pin of a
/// holding about to be credited (see the module comment).
pub fn initialize(holding: Actor, definition: AccountId) -> SyncMessage {
    SyncMessage::new(holding, &Message::InitializeHolding { definition })
}

/// A read of `holding`'s state; the reply is read by [`balance`].
pub fn read(holding: Actor) -> SyncMessage {
    SyncMessage::new(holding, &Message::ReadState)
}

/// A holding's balance of `definition` from its `StateReply`: 0 for an empty state, the balance
/// of a holding of exactly `definition`; a holding of another definition, a definition or bytes
/// that are no token state fail with `err`.
pub fn balance(input: &ReceiveInput, definition: AccountId, err: EngineError) -> u128 {
    let reply = StateReply::try_from_slice(&input.message).unwrap_or_else(|_| fail(err));
    let state = reply.state.as_ref();
    if state.is_empty() {
        return 0;
    }
    // Not `TokenState::decode`: it panics with the token's text, not the engine's error.
    match borsh::from_slice::<TokenState>(state) {
        Ok(TokenState::Holding(holding)) if holding.definition_id == definition => holding.balance,
        Ok(TokenState::Holding(_) | TokenState::Definition(_)) | Err(_) => fail(err),
    }
}
