//! Data model of the LEZ 0.4 auction engine (design note §3, §4): actor states, the message set,
//! actor/PDA helpers, the checks every handler starts with, and the pure v0.2.4 computations the
//! handlers call (`feed`, `liquidation`). No handler code lives here, so the crate builds for the
//! host and for the riscv guest alike.
#![forbid(unsafe_code)]

pub mod actors;
pub mod assertions;
pub mod bid;
pub mod check;
pub mod classify;
pub mod ext;
pub mod feed;
pub mod gate;
pub mod host;
pub mod liquidation;
#[cfg(test)]
mod liquidation_health_tests;
pub mod msg;
pub mod pending;
pub mod scratch;
pub mod solvency;
pub mod state;
pub mod system;
#[cfg(test)]
mod system_ref_tests;
pub mod system_state;
pub mod upstream;
pub mod upstream_math;

pub use risk_core;
pub use system_state::{RefReading, SystemCtx, SystemOp, SystemPending};
