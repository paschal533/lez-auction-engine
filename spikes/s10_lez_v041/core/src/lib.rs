//! Message and state types shared by the S10 guests and tests.

use borsh::{BorshDeserialize, BorshSerialize};
use clock_core::Reply;
use lee_core::account::Actor;

/// The reader's messages: `Start` at the root, `Proceed` to itself.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum ReaderMsg {
    /// Sends `ReadTimestamp { granularity }` to the clock, then `Proceed` to itself, both in this
    /// one response (clock first).
    Start { granularity: u64 },
    Proceed,
}

/// What the reader saw, in the order it saw it (its state is a `Vec<ReaderEvent>`).
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum ReaderEvent {
    Start,
    Reply(Reply),
    Proceed,
}

/// One forwarding hop: send `message` to `to`, attaching exactly `grants` and `seeds`.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Hop {
    pub to: Actor,
    pub message: Vec<u8>,
    pub grants: Vec<Actor>,
    pub seeds: Vec<[u8; 32]>,
}

impl Hop {
    pub fn new(to: Actor, message: &impl BorshSerialize) -> Self {
        Self {
            to,
            message: borsh::to_vec(message).expect("message encodes"),
            grants: Vec::new(),
            seeds: Vec::new(),
        }
    }

    #[must_use]
    pub fn grant(mut self, actor: Actor) -> Self {
        self.grants.push(actor);
        self
    }

    #[must_use]
    pub fn seed(mut self, seed: [u8; 32]) -> Self {
        self.seeds.push(seed);
        self
    }
}

/// The probe's messages. Both record what the delivery carried; `Forward` then sends a hop.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum ProbeMsg {
    Record,
    Forward(Hop),
}

/// The probe's state: the last delivery's sender, authorization and grants.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Seen {
    pub from: Option<Actor>,
    pub is_authorized: bool,
    pub grants: Vec<Actor>,
}
