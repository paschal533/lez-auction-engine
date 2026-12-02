//! The v04 twin of `crates/auction_engine_params` (ruling R13-11): it compiles the FROZEN crate's
//! sources unchanged. The frozen manifest pins risc0-zkvm =3.0.5 for the v0.2.4 guest's image id,
//! while LEZ v0.4.1 needs 3.1.0, so only the manifest differs; every public path of the frozen
//! crate (`args`, `error`, `seeds`, `EngineError`) is re-exported here unchanged.

#[path = "../../../crates/auction_engine_params/src/lib.rs"]
#[allow(
    clippy::chunks_exact_to_as_chunks,
    reason = "frozen v0.2.4 source (ADR-069), linted by the root workspace's older toolchain; not ours to change"
)]
mod frozen;

pub use frozen::*;
