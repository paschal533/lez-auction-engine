//! Test stand-in for the token program (ADR-084): a world whose host and engine name this program
//! as `T` delivers every debit to it, and it records the grants each debit carried, so a test can
//! read back exactly what the engine lent to `(payer, T)`. It moves no balance.
//!
//! - Root: the message bytes become the state (a test seeds a holding's `Holding` this way).
//! - `ReadState` from an actor: replies `StateReply` with the state, like the token.
//! - `Transfer` / `Sweep` / `Burn` from an actor: appends the delivery's grants to the state, a
//!   borsh `Vec<Vec<Actor>>`, one entry per debit.
//! - Anything else (`NewDefinition`, `MintTo`, `TransferHeld`, ...): keeps the state.

use borsh::BorshDeserialize;
use lee_core::{
    account::Actor,
    program::{ReceiveInput, Response, StateReply},
};
use token_core::TokenMsg;

lee_core::actor_entrypoint!(raw handle_message);

fn handle_message(input: &ReceiveInput) -> Response {
    let Some(from) = input.from else {
        return Response::set_state(input.message.clone());
    };
    match TokenMsg::try_from_slice(&input.message) {
        Ok(TokenMsg::ReadState) => Response::keep_state().send_sync(from, &StateReply::from(input)),
        Ok(TokenMsg::Transfer { .. } | TokenMsg::Sweep { .. } | TokenMsg::Burn { .. }) => {
            let state = input.pre_state.as_ref();
            let mut seen: Vec<Vec<Actor>> = if state.is_empty() {
                Vec::new()
            } else {
                borsh::from_slice(state).expect("token_probe: NotARecord")
            };
            seen.push(input.grants.iter().copied().collect());
            Response::set_state(borsh::to_vec(&seen).expect("the record encodes"))
        }
        Ok(
            TokenMsg::NewDefinition { .. }
            | TokenMsg::MintTo { .. }
            | TokenMsg::Credit { .. }
            | TokenMsg::SupplyDown { .. }
            | TokenMsg::Debit { .. }
            | TokenMsg::TransferHeld { .. },
        )
        | Err(_) => Response::keep_state(),
    }
}
