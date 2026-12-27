//! What can go wrong, and the exit code of each: scripts tell them apart by the code alone.

use std::fmt;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// The command line, the environment or the disk.
    Usage(String),
    /// `logosctl` could not be run, or no daemon with the module answered it.
    Daemon(String),
    /// The module's own error, with the kind it reported.
    Module { kind: String, message: String },
    /// A transaction that did not do what was asked. The text says what is on the chain.
    Transaction { outcome: Outcome, message: String },
}

/// How a transaction that did not apply ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing is on the chain from this step.
    NotApplied,
    /// In a block and charged, but its action did not apply.
    Reverted,
    /// Sent, perhaps. Only the chain can say.
    Unknown,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// 1 usage or any other error, 2 the chain is not what the deployment file says, 3 nothing was
    /// applied, 4 the wallet, 5 reverted, 6 not known.
    #[must_use]
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Module { kind, .. } if kind == "mismatch" => 2,
            Self::Module { kind, .. } if kind == "wallet" => 4,
            Self::Usage(_) | Self::Daemon(_) | Self::Module { .. } => 1,
            Self::Transaction { outcome, .. } => match outcome {
                Outcome::NotApplied => 3,
                Outcome::Reverted => 5,
                Outcome::Unknown => 6,
            },
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage(m) | Self::Daemon(m) => write!(f, "{m}"),
            Self::Module { message, .. } | Self::Transaction { message, .. } => {
                write!(f, "{message}")
            }
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Self::Usage(format!("writing the output: {err}"))
    }
}
