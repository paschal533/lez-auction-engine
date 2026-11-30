//! The twin's seed helpers produce the frozen crate's bytes (ruling R13-11). The expected values
//! were computed once by running the FROZEN `crates/auction_engine_params` (risc0-zkvm 3.0.5, the
//! root workspace's `Cargo.lock` and toolchain) from a throwaway binary, 2026-11-30.

use auction_engine_params::seeds::{combine_seeds, seed_from_str, u64_seed};

fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn seed_from_str_matches_the_frozen_crate() {
    assert_eq!(
        hex(&seed_from_str("config")),
        "636f6e6669670000000000000000000000000000000000000000000000000000"
    );
}

#[test]
fn u64_seed_matches_the_frozen_crate() {
    assert_eq!(
        hex(&u64_seed(7)),
        "0700000000000000000000000000000000000000000000000000000000000000"
    );
    assert_eq!(
        hex(&u64_seed(1 << 40)),
        "0000000000010000000000000000000000000000000000000000000000000000"
    );
}

#[test]
fn combine_seeds_matches_the_frozen_crate() {
    let a = seed_from_str("config");
    let b = u64_seed(7);
    let c = [0xab_u8; 32];
    let cases: [(Vec<&[u8; 32]>, &str); 4] = [
        (
            vec![&a],
            "636f6e6669670000000000000000000000000000000000000000000000000000",
        ),
        (
            vec![&a, &b],
            "3e0e93b823ab44152ee889a9519221b5a46ff0293f131ab8ece8ed7950ea181b",
        ),
        (
            vec![&a, &b, &c],
            "da5fc8104b21edfeb17fa7a16ed4609eec7ee617e7d7b2ae43e3052088b6662f",
        ),
        (
            vec![&c, &c],
            "ec65c8798ecf95902413c40f7b9e6d4b0068885f5f324aba1f9ba1c8e14aea61",
        ),
    ];
    for (parts, expected) in cases {
        assert_eq!(hex(&combine_seeds(&parts)), expected);
    }
}
