//! Client SDK of the RFP-014 auction engine (spec §6.1): own instruction encoders keyed by enum index,
//! PDAs and decoders, quotes on the program's own pricing path, plan builders, program-id
//! verification, nonce-based confirmation and block-scan discovery. Public transactions only.
#![forbid(unsafe_code)]

pub mod account_id;
pub mod addresses;
pub mod chain;
pub mod confirm;
pub mod dec;
pub mod decode;
pub mod demo;
pub mod deployment;
pub mod encode;
pub mod error;
pub mod keystore;
pub mod ops;
pub mod oracle;
pub mod params;
pub mod plan;
pub mod plan_host;
pub mod quote;
#[cfg(feature = "rpc")]
pub mod rpc;
pub mod scan;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod tx;
pub mod verify;
pub mod views;

/// Version of this crate, reported by the FFI (`auction_ffi_version`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub use account_id::{parse_account_id, ParseAccountIdError};
pub use chain::{BlockSummary, Chain, TxSummary};
pub use error::{SdkError, SdkResult};
pub use plan::Plan;
