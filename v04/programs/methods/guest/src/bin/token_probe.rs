//! Test stand-in for the token program (ADR-084): a world whose host and engine name this program
//! as `T` delivers every debit to it, and it records the grants each debit carried, so a test can
//! read back exactly what the engine lent to `(payer, T)`. It speaks upstream's token messages
//! (ADR-089) and moves no balance.
//!
//! On upstream's token one actor is both the holding that is read and the actor that is debited,
//! so the stand-in's state is a borsh [`Record`]: the holding bytes a read replies with, and the
//! debits seen.
//!
//! - Root: the message bytes become `holding` (a test seeds a `TokenState::Holding` this way);
//!   `seen` is kept.
//! - `ReadState` from an actor: replies `StateReply` with `holding`, like the token (an actor
//!   never seeded replies with an empty state).
//! - `Transfer` / `Burn` from an actor: appends the delivery's grants to `seen`, one entry per
//!   debit; no credit is sent.
//! - Anything else (`NewDefinition`, `InitializeHolding`, `Mint`, `SetAuthority`, bytes that are
//!   no token message): keeps the state.

use borsh::{BorshDeserialize, BorshSerialize};
use lee_core::{
    account::{Actor, ActorState},
    program::{ReceiveInput, Response, StateReply},
};
use upstream_token_core::Message;

lee_core::actor_entrypoint!(raw handle_message);

/// The stand-in's state at one actor. The harness decodes the same layout.
#[derive(Default, BorshSerialize, BorshDeserialize)]
struct Record {
    /// What `ReadState` replies with: empty, or the bytes a root message seeded.
    holding: Vec<u8>,
    /// The grants each debit delivered here carried, in order.
    seen: Vec<Vec<Actor>>,
}

fn load(input: &ReceiveInput) -> Record {
    let state = input.pre_state.as_ref();
    if state.is_empty() {
        return Record::default();
    }
    borsh::from_slice(state).expect("token_probe: NotARecord")
}

fn store(record: &Record) -> Response {
    Response::set_state(borsh::to_vec(record).expect("the record encodes"))
}

fn handle_message(input: &ReceiveInput) -> Response {
    let mut record = load(input);
    let Some(from) = input.from else {
        record.holding = input.message.clone();
        return store(&record);
    };
    match Message::try_from_slice(&input.message) {
        Ok(Message::ReadState) => {
            let reply = StateReply {
                state: ActorState::from(record.holding),
            };
            Response::keep_state().send_sync(from, &reply)
        }
        Ok(Message::Transfer { .. } | Message::Burn { .. }) => {
            record.seen.push(input.grants.iter().copied().collect());
            store(&record)
        }
        Ok(
            Message::NewDefinition { .. }
            | Message::InitializeHolding { .. }
            | Message::Mint { .. }
            | Message::SetAuthority { .. },
        )
        | Err(_) => Response::keep_state(),
    }
}
