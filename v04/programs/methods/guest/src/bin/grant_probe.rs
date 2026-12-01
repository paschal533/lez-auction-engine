//! Test probe for grants (design note §4.3 c, guard 5; ADR-084). On LEZ v0.4.1 a delivery carries
//! exactly the grants its sender attached, so a delivery from an actor that carries any grant
//! means a sender lent authority where none was due: the probe panics `probe: authorized`. One
//! program, three roles, chosen by its state:
//!
//! - **Host stand-in** (its state is a mock host `Params`, written by a root message): answers
//!   `HostMsg::ReadState` with its state like the mock host, and on any other message from an
//!   actor sends an empty ping to `params.admin`, attaching nothing.
//! - **Read stand-in** (any other state, e.g. an `OracleState` written by a root message):
//!   answers every message from an actor with its state, like the oracle's `ReadState`.
//! - **Ping target** (no state, typically an actor at an engine PDA's account): sends nothing.

use borsh::BorshDeserialize;
use lee_core::program::{ReceiveInput, Response, StateReply, SyncMessage};
use mock_host_core::{HostMsg, Params};

lee_core::actor_entrypoint!(raw handle_message);

fn handle_message(input: &ReceiveInput) -> Response {
    let Some(from) = input.from else {
        // Root: the message bytes become the state.
        return Response::set_state(input.message.clone());
    };
    assert!(input.grants.is_empty(), "probe: authorized");
    let state = input.pre_state.as_ref();
    let Some(params) = Params::decode(state) else {
        if state.is_empty() {
            return Response::keep_state();
        }
        return Response::keep_state().send_sync(from, &StateReply::from(input));
    };
    if matches!(
        HostMsg::try_from_slice(&input.message),
        Ok(HostMsg::ReadState)
    ) {
        return Response::keep_state().send_sync(from, &StateReply::from(input));
    }
    Response::keep_state().send(SyncMessage {
        to: params.admin,
        message: Vec::new(),
        pda_seeds: Default::default(),
        grants: Default::default(),
    })
}
