//! S10 lender: whoever sends it a `Hop` (the root or another actor), it forwards `hop.message` to
//! `hop.to` as a sync message carrying exactly `hop.grants` (`with_grants`) and `hop.seeds`. With
//! `hop.grants` empty it forwards without attaching anything.

use lee_core::program::{PdaSeed, ReceiveInput, Response, SyncMessage};
use s10_core::Hop;

lee_core::actor_entrypoint!(raw handle_message);

fn handle_message(input: &ReceiveInput) -> Response {
    let hop: Hop = borsh::from_slice(&input.message).expect("lender: hop decodes");
    Response::keep_state().send(forward(hop))
}

fn forward(hop: Hop) -> SyncMessage {
    SyncMessage {
        to: hop.to,
        message: hop.message,
        pda_seeds: Default::default(),
        grants: Default::default(),
    }
    .with_pda_seeds(hop.seeds.into_iter().map(PdaSeed::new))
    .with_grants(hop.grants)
}
