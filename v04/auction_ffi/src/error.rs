//! One error type for everything behind the C ABI, and the kind each one is reported under.

use engine_core::check::Refusal;
use sdk::SdkError;

/// Why a request could not be answered. The message names accounts and programs, never keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The request is null, not UTF-8, not JSON, or lacks or mistypes a field.
    BadRequest(String),
    /// An account the request or the config names holds nothing of the kind expected.
    Missing { what: &'static str, id: String },
    /// An account holds something else than what the name says.
    Decode { what: &'static str, id: String },
    /// The chain does not hold what the deployment file says: nothing is planned on it.
    Mismatch {
        what: &'static str,
        expected: String,
        found: String,
    },
    /// The engine would refuse this, with its own name and wire code.
    Engine { name: String, code: u32 },
    /// The host would refuse this.
    Host(String),
    /// Refused here, before anything is signed. The message is complete as it stands.
    Refused(String),
    /// The deployment file cannot be used.
    Deployment { path: String, reason: String },
    /// The node did not answer, or not in time.
    Chain(String),
    /// The signer already has a transaction in flight.
    InFlight {
        signer: String,
        lock: String,
        blocks: u64,
    },
    /// The scan could not continue from its cursor.
    Scan(String),
    /// A state file could not be read or written.
    Io { path: String, reason: String },
}

pub type Result<T> = std::result::Result<T, Error>;

/// The first wire code of the engine's refusals; the wire code is this plus the refusal's own.
const REFUSAL_BASE: u32 = 6_000;

impl Error {
    pub fn bad(message: impl Into<String>) -> Self {
        Self::BadRequest(message.into())
    }

    /// The snake_case name the envelope carries. Exhaustive on purpose: a new variant needs one.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::BadRequest(_) => "bad_request",
            Self::Missing { .. } => "missing",
            Self::Decode { .. } => "decode",
            Self::Mismatch { .. } => "mismatch",
            Self::Engine { .. } => "engine",
            Self::Host(_) => "host_reject",
            Self::Refused(_) => "refused",
            Self::Deployment { .. } => "deployment",
            Self::Chain(_) => "chain",
            Self::InFlight { .. } => "in_flight",
            Self::Scan(_) => "scan",
            Self::Io { .. } => "io",
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadRequest(m) | Self::Refused(m) => write!(f, "{m}"),
            Self::Missing { what, id } => write!(f, "account {id} holds no {what}"),
            Self::Decode { what, id } => write!(f, "account {id} is not a valid {what}"),
            Self::Mismatch {
                what,
                expected,
                found,
            } => write!(
                f,
                "{what}: expected {expected}, found {found}; refusing to build a transaction"
            ),
            Self::Engine { name, code } => {
                write!(f, "the engine would reject this: {name} (code {code})")
            }
            Self::Host(m) => write!(f, "the host would reject this: {m}"),
            Self::Deployment { path, reason } => write!(f, "deployment file {path}: {reason}"),
            Self::Chain(m) => write!(f, "chain: {m}"),
            Self::InFlight {
                signer,
                lock,
                blocks,
            } => write!(
                f,
                "signer {signer} already has a transaction in flight (lock {lock}); it resolves \
                 within {blocks} blocks"
            ),
            Self::Scan(m) => write!(f, "scanner: {m}"),
            Self::Io { path, reason } => write!(f, "{path}: {reason}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<Refusal> for Error {
    fn from(refusal: Refusal) -> Self {
        Self::Engine {
            name: refusal.to_string(),
            code: refusal.code().saturating_add(REFUSAL_BASE),
        }
    }
}

impl From<auction_engine_params::EngineError> for Error {
    fn from(err: auction_engine_params::EngineError) -> Self {
        Refusal::from(err).into()
    }
}

impl From<SdkError> for Error {
    fn from(err: SdkError) -> Self {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "the SDK's sending and private-bid errors cannot come from a plan or a scan"
        )]
        match err {
            SdkError::Rpc(m) => Self::Chain(m),
            SdkError::ScanFork { .. } | SdkError::MissingBlock(_) => Self::Scan(err.to_string()),
            other => Self::Refused(other.to_string()),
        }
    }
}
