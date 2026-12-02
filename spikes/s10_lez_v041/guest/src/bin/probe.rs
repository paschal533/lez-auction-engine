//! S10 probe: records each delivery's sender, `is_authorized()` and grants as its state; on
//! `Forward(hop)` it then forwards like the lender, attaching exactly the hop's grants.

use lee_core::program::{PdaSeed, ReceiveInput, Response, SyncMessage};
use s10_core::{ProbeMsg, Seen};

lee_core::actor_entrypoint!(raw handle_message);

fn handle_message(input: &ReceiveInput) -> Response {
    let seen = Seen {
        from: input.from,
        is_authorized: input.is_authorized(),
        grants: input.grants.iter().copied().collect(),
    };
    let response = Response::set_state(borsh::to_vec(&seen).expect("seen encodes"));
    match borsh::from_slice(&input.message).expect("probe: message decodes") {
        ProbeMsg::Record => response,
        ProbeMsg::Forward(hop) => response.send(
            SyncMessage {
                to: hop.to,
                message: hop.message,
                pda_seeds: Default::default(),
                grants: Default::default(),
            }
            .with_pda_seeds(hop.seeds.into_iter().map(PdaSeed::new))
            .with_grants(hop.grants),
        ),
    }
}
