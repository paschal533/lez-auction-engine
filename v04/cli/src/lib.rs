//! The 0.4 command line tool. It works nothing out itself: every figure, plan and refusal comes from
//! the `auction_engine` core module, which it reaches through `logosctl`, and the wallet module
//! signs. README.md says how to use it.
#![forbid(unsafe_code)]

pub mod args;
pub mod error;
pub mod module;
pub mod run;
mod send;
mod show;
