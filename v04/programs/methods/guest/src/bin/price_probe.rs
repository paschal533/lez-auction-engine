//! Test price source for the standard price read (`ReadPrice`, lez-programs): it answers with
//! whatever bytes its signer stored, so a test can give the engine an exact price, a wrong pair,
//! a reply that is not a price, or no reply. Deployed only by `e2e.sh`, on a local sequencer.
//!
//! - A root message its account signed is stored as the state. The first byte is the mode:
//!   [`SILENT`] answers nothing; [`FIXED`] answers the read with the bytes after it;
//!   [`VIA`], followed by an actor, has that actor (another probe) send the bytes after it to the
//!   reader, so the reply comes from an actor the reader did not ask.
//! - `ReadPrice` from another actor: as the mode says.
//! - [`DELIVER`], an actor and bytes, from another actor: the bytes are sent to that actor.

use borsh::BorshDeserialize;
use engine_core::upstream::READ_PRICE;
use lee_core::{
    account::Actor,
    program::{ReceiveInput, Response, SyncMessage},
};

lee_core::actor_entrypoint!(raw handle_message);

const SILENT: u8 = 0;
const FIXED: u8 = 1;
const VIA: u8 = 2;
const DELIVER: u8 = 0xD1;

fn raw(to: Actor, message: Vec<u8>) -> SyncMessage {
    SyncMessage {
        to,
        message,
        pda_seeds: Default::default(),
        grants: Default::default(),
    }
}

/// An actor at the head of `bytes`, and what follows it.
fn actor_then(mut bytes: &[u8]) -> (Actor, Vec<u8>) {
    let actor = Actor::deserialize(&mut bytes).expect("price_probe: an actor");
    (actor, bytes.to_vec())
}

fn handle_message(input: &ReceiveInput) -> Response {
    let Some(reader) = input.from else {
        assert!(input.is_authorized(), "price_probe: Unauthorized");
        return Response::set_state(input.message.clone());
    };
    if let Some((&DELIVER, rest)) = input.message.split_first() {
        let (to, bytes) = actor_then(rest);
        return Response::keep_state().send(raw(to, bytes));
    }
    assert!(input.message == READ_PRICE, "price_probe: BadMessage");
    let state = input.pre_state.as_ref();
    let (&mode, stored) = state.split_first().expect("price_probe: no state");
    match mode {
        SILENT => Response::keep_state(),
        FIXED => Response::keep_state().send(raw(reader, stored.to_vec())),
        VIA => {
            let (via, bytes) = actor_then(stored);
            let mut deliver = vec![DELIVER];
            deliver.extend_from_slice(&borsh::to_vec(&reader).expect("an actor encodes"));
            deliver.extend_from_slice(&bytes);
            Response::keep_state().send(raw(via, deliver))
        }
        _ => panic!("price_probe: unknown mode"),
    }
}
