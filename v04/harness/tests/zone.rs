//! Signatures are bound to the zone: the chain refuses a transaction signed for another zone,
//! and applies the same transaction signed for its own.

use harness::{Chain, expect_revert};
use lee::Actor;

fn echo_chain() -> Chain {
    Chain::new(&[("echo", methods::ECHO_ELF)])
}

#[test]
fn a_transaction_signed_for_another_zone_is_refused() {
    let mut chain = echo_chain();
    assert_eq!(chain.zone(), [0; 32]);
    let (key, target) = chain.key("target");
    chain.fund(target, 1_000);
    let echo = Actor::new(target, chain.program("echo"));

    let result = chain.send_for_zone([7; 32], echo, &[echo], &[&key], &b"hi".to_vec());

    expect_revert(result, "fails authentication");
    assert_eq!(chain.raw_state(echo), None);
}

#[test]
fn a_transaction_signed_for_the_chains_zone_applies() {
    let mut chain = echo_chain();
    let (key, target) = chain.key("target");
    chain.fund(target, 1_000);
    let echo = Actor::new(target, chain.program("echo"));

    let zone = chain.zone();
    chain
        .send_for_zone(zone, echo, &[echo], &[&key], &b"hi".to_vec())
        .expect("signed for the chain's zone, it applies");

    assert_eq!(chain.raw_state(echo).as_deref(), Some(&b"hi"[..]));
}
