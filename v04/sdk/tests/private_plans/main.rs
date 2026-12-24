//! The private bid's plans and its resumable flow, with no chain: the plans name every actor and
//! private account they touch, never a zero transfer or a public target, and never the bidder's
//! own private accounts where the chain can see them; the flow resumes from its saved state,
//! refuses a target that could not hold the collateral, still brings everything back after a
//! refused bid, reports a failed reshield with the one-time account and what is left, and never
//! plans a one-time account or a private spend twice.
//!
//! The key sets are `lee`'s test keys; the SDK takes only their public halves ([`PrivateKeys`]).

mod deshield;
mod direct;
mod flow;
mod printed;
mod reshield;

use lee::{AccountId, Actor, signature::PublicAccountSecret, test_utils::TestPrivateKeys};
use lee_core::AuthorizationSecretKey;
use sdk::{
    BidArgs, Deployment, SdkError,
    private::{
        Action, Asset, Entry, Event, Flight, FlowState, Funding, Held, InboxFee, OneTime,
        PrivateKeys, PrivatePlan, Start, Target, advance,
    },
};
use upstream_token_core::Message;

const STABLE: u128 = 200_000;
const NATIVE: u128 = 3_000;
const INBOX_FEE: u128 = 50;
const PAID: u128 = 100_000;
const RECEIVED: u128 = 51_020;

fn id(byte: u8) -> AccountId {
    AccountId::new([byte; 32])
}

fn deployment() -> Deployment {
    let (engine, config) = (id(0xE0), id(0xC0));
    Deployment {
        engine,
        config: Actor::new(config, engine),
        admin: id(0xAD),
        salt: 7,
        host: Actor::new(id(0x40), id(0x41)),
        host_kind: sdk::HostKind::Mock,
        token: id(0x70),
        stable_def: id(0x51),
        oracle: Actor::new(id(0x0A), id(0x0B)),
        clock: Actor::new(id(0xC1), id(0xC2)),
        accounting: Actor::new(id(0xAC), engine),
        protocol_def: id(0x9D),
        ref_oracle: None,
        ref_oracle_evidence: None,
    }
}

fn collateral_def() -> AccountId {
    id(0xCD)
}

fn inbox() -> InboxFee {
    InboxFee {
        inbox: id(0xFE),
        amount: INBOX_FEE,
    }
}

/// A test key set and its public halves as the SDK takes them.
fn key_set(tag: u8) -> (TestPrivateKeys, PrivateKeys) {
    let keys = TestPrivateKeys {
        ask: AuthorizationSecretKey([tag; 32]),
        d: [tag.wrapping_add(1); 32],
        z: [tag.wrapping_add(2); 32],
    };
    let public = PrivateKeys {
        npk: keys.npk(),
        vpk: keys.vpk(),
    };
    (keys, public)
}

/// The key set the bidder of tag `tag` has its collateral paid to.
fn target_keys(tag: u8) -> PrivateKeys {
    key_set(tag ^ 0x80).1
}

fn one_time(byte: u8) -> OneTime {
    OneTime::from_secret(PublicAccountSecret::new([byte; 32]))
}

fn bid() -> BidArgs {
    BidArgs {
        bidder: id(0),
        collateral_to: id(0),
        collateral_def: collateral_def(),
        position: id(0x50),
        nonce: 1,
        max_debt_in: PAID,
        min_collateral_out: RECEIVED,
        now_ms: 1_000,
    }
}

fn funding() -> Funding {
    Funding {
        stable: STABLE,
        native: NATIVE,
    }
}

/// The arguments of a flow from key set `tag` to [`target_keys`], with one-time account `byte`.
fn start_args(tag: u8, byte: u8) -> Start {
    Start {
        from: key_set(tag).1,
        target: Target::Private(target_keys(tag)),
        one_time: one_time(byte),
        bid: bid(),
        funding: funding(),
        entropy: [byte ^ 0xFF; 32],
    }
}

fn start(tag: u8, byte: u8, others: &[FlowState]) -> Result<(FlowState, Action), SdkError> {
    FlowState::start(&deployment(), &start_args(tag, byte), others)
}

fn step(state: &FlowState, event: Event) -> (FlowState, Action) {
    advance(state, event, &[]).expect("the flow advances")
}

/// A flow whose target already holds the collateral, asking for its native deshield.
fn ready(tag: u8, byte: u8) -> FlowState {
    let (state, action) = start(tag, byte, &[]).expect("the flow starts");
    assert_eq!(action, Action::ReadTarget);
    let (state, action) = step(&state, Event::TargetHolds(Some(collateral_def())));
    assert_eq!(action, Action::Deshield(Asset::Native));
    state
}

/// A flow with `F` funded, asking for the bid.
fn funded(tag: u8, byte: u8) -> FlowState {
    let mut state = ready(tag, byte);
    for flight in [
        Flight::Deshield(Asset::Native),
        Flight::OpenHolding,
        Flight::Deshield(Asset::Stable),
    ] {
        (state, _) = step(&state, Event::Landed(flight));
    }
    state
}

/// A read of what is left, with the randomness for that round's aliases.
fn read(held: Held, round: u8) -> Event {
    Event::Holdings {
        held,
        entropy: [round; 32],
    }
}

fn sent<T: borsh::BorshDeserialize>(plan: &PrivatePlan) -> T {
    let Entry::Call { message, .. } = &plan.entry else {
        panic!("a claim calls nothing");
    };
    borsh::from_slice(message).expect("a message")
}

fn token_msg(plan: &PrivatePlan) -> Message {
    sent(plan)
}

fn mentions(bytes: &[u8], account: AccountId) -> bool {
    bytes.windows(32).any(|window| window == account.value())
}
