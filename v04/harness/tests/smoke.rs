//! The harness runs a real guest in-process and keeps the clock actor at `now`.

use harness::Chain;
use lee::Actor;

fn echo_chain() -> Chain {
    Chain::new(&[("echo", methods::ECHO_ELF)])
}

#[test]
fn echo_guest_writes_its_message() {
    let mut chain = echo_chain();
    let (key, target) = chain.key("target");
    chain.fund(target, 1_000);
    let echo = Actor::new(target, chain.program("echo"));
    let msg = b"hi".to_vec();

    let (cycles, simulated) = chain.cycles(echo, &[echo], &[&key], &msg);
    assert!(simulated.is_ok(), "simulation reverted: {simulated:?}");
    assert!(cycles > 0);

    chain
        .send(echo, &[echo], &[&key], &msg)
        .expect("echo applies");

    assert_eq!(chain.raw_state(echo).as_deref(), Some(&b"hi"[..]));
}

#[test]
fn state_is_none_for_an_actor_without_state() {
    let mut chain = echo_chain();
    let (_key, target) = chain.key("target");
    let echo = Actor::new(target, chain.program("echo"));
    assert_eq!(chain.state::<Vec<u8>>(echo), None);
}

#[test]
fn signer_nonces_advance_between_sends() {
    let mut chain = echo_chain();
    let (key, target) = chain.key("target");
    chain.fund(target, 1_000);
    let echo = Actor::new(target, chain.program("echo"));

    chain
        .send(echo, &[echo], &[&key], &b"a".to_vec())
        .expect("first send");
    chain
        .send(echo, &[echo], &[&key], &b"b".to_vec())
        .expect("second send");

    assert_eq!(chain.raw_state(echo).as_deref(), Some(&b"ab"[..]));
}

#[test]
fn keys_are_deterministic_per_label() {
    let mut a = echo_chain();
    let mut b = echo_chain();
    assert_eq!(a.key("alice").1, b.key("alice").1);
    assert_ne!(a.key("alice").1, a.key("bob").1);
}

/// After `set_now_ms(ms)` the one clock account holds `ms`, and an actor that reads the clock
/// (the relay, forwarding `ReadTimestamp`; it stores the reply) gets `ClockReply::Timestamp(ms)`,
/// rounded down to the read's granularity.
#[test]
fn clock_actor_holds_now_after_set_now_ms() {
    use clock_core::{CLOCK_PROGRAM_ACCOUNT_ID, ClockAccountData};
    use engine_core::msg::{ClockMsg, ClockReply};
    use harness::world::Forward;

    const NOW: u64 = 1_700_000_000_123;
    let mut chain = Chain::new(&[("relay", methods::RELAY_ELF)]);
    chain.set_now_ms(NOW);
    let clock = chain.clock();
    assert_eq!(clock.account_id, CLOCK_PROGRAM_ACCOUNT_ID);
    let data = ClockAccountData::from_bytes(&chain.raw_state(clock).expect("the clock's state"));
    assert_eq!(data.timestamp, NOW);

    let (_key, reader) = chain.key("reader");
    chain.fund(reader, 1);
    let relay = Actor::new(reader, chain.program("relay"));
    for (granularity, reading) in [(1, NOW), (1_000, 1_700_000_000_000)] {
        let read = Forward::new(clock, &ClockMsg::ReadTimestamp { granularity });
        chain
            .send(relay, &[relay, clock], &[], &read)
            .expect("the relay reads the clock");
        let reply = chain.raw_state(relay).expect("the relay stored the reply");
        assert_eq!(
            borsh::from_slice::<ClockReply>(&reply).expect("a clock reply"),
            ClockReply::Timestamp(reading)
        );
    }
}
