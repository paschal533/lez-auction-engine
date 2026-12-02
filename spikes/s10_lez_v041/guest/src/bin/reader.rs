//! S10 reader. At the root (`Start`) it sends `ReadTimestamp` to the clock and then `Proceed` to
//! itself, in that order, in one response. It appends every delivery it handles to its state, so
//! the state shows the order the clock's reply and `Proceed` arrived in.

use clock_core::{Message as ClockMessage, Reply, clock_actor};
use lee_core::program::{ReceiveInput, Response, SyncMessage};
use s10_core::{ReaderEvent, ReaderMsg};

lee_core::actor_entrypoint!(raw handle_message);

fn handle_message(input: &ReceiveInput) -> Response {
    let pre: &[u8] = input.pre_state.as_ref();
    let mut log: Vec<ReaderEvent> = if pre.is_empty() {
        Vec::new()
    } else {
        borsh::from_slice(pre).expect("reader: log decodes")
    };
    let me = input.receiver;

    if input.from == Some(clock_actor()) {
        log.push(ReaderEvent::Reply(Reply::from_message(&input.message)));
        return Response::set_state(borsh::to_vec(&log).expect("log encodes"));
    }
    let msg: ReaderMsg = borsh::from_slice(&input.message).expect("reader: message decodes");
    match (input.from, msg) {
        (None, ReaderMsg::Start { granularity }) => {
            log.push(ReaderEvent::Start);
            Response::set_state(borsh::to_vec(&log).expect("log encodes"))
                .send(SyncMessage::new(
                    clock_actor(),
                    &ClockMessage::ReadTimestamp { granularity },
                ))
                .send(SyncMessage::new(me, &ReaderMsg::Proceed))
        }
        (Some(from), ReaderMsg::Proceed) if from == me => {
            log.push(ReaderEvent::Proceed);
            Response::set_state(borsh::to_vec(&log).expect("log encodes"))
        }
        _ => panic!("reader: unexpected delivery"),
    }
}
