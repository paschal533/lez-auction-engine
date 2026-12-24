//! Client SDK for the LEZ 0.4 auction engine: build an instruction's [`Plan`] (root, declared
//! actors, signers, admission evidence, message), simulate it against any [`StateSource`], fit
//! its gas, and (in [`live`]) simulate and send it over a sequencer; `session` is the live
//! session the e2e examples share.
#![forbid(unsafe_code)]

pub mod builder;
pub mod decode;
pub mod depth;
pub mod landing;
pub mod live;
pub mod pending;
pub mod private;
pub mod resend;
pub mod scan;
#[cfg(feature = "session")]
pub mod session;
pub mod simulate;
pub mod system;
pub mod upstream;

use std::fmt;

pub use builder::{
    BidArgs, Deployment, InitArgs, LiquidateArgs, OracleBounds, Plan, plan_bid,
    plan_claim_leftover, plan_init, plan_liquidate, plan_set_collateral, plan_set_collateral_with,
    plan_set_pause_level, plan_settle_empty, recommended_clock_granularity, recommended_risk,
    recommended_risk_for, rounded_claim_ms,
};
pub use engine_core::host::HostKind;
pub use engine_core::pending::PendingTarget;
pub use landing::{confirm, settle};
pub use live::{Sent, Snapshot, max_fee, send, send_signed, simulate};
pub use pending::{mint_bucket_room, plan_apply_pending, plan_cancel_pending};
pub use risk_core::EngineExtArgs;
pub use risk_core::args::RiskArgs;
pub use risk_core::presets::{stairstep, stairstep_private};
pub use simulate::{MAX_GAS_EXEC, StateSource, fit_gas, simulate_with};
pub use system::{
    SetEngineParamsArgs, TakeArgs, buffer_evidence, plan_accept_host_oracle, plan_check_solvency,
    plan_close_debt, plan_close_surplus, plan_observe_feed, plan_set_engine_params, plan_set_slack,
    plan_settle_debt, plan_start_debt, plan_start_surplus, plan_take_debt, plan_take_surplus,
};

pub use upstream::upstream_host_actors;

/// What can go wrong building, simulating or sending a plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SdkError {
    /// Simulation says the transaction would fail; LEZ's reason.
    WouldRevert(String),
    /// The fitted gas exceeds the per-transaction cap.
    GasAboveCap { gas: u64, cap: u64 },
    /// The fee ceiling a send would declare is above what the caller allows it; nothing was sent.
    FeeAboveBudget { max_fee: u128, budget: u128 },
    /// A message or transaction does not encode.
    Encode(String),
    /// State the plan needs is absent or does not decode.
    MissingState(String),
    /// The sequencer or wallet failed.
    Rpc(String),
    /// The wallet holds no signing key for a payer or signer.
    MissingKey(lee::AccountId),
    /// The transaction was included (and charged) but its action reverted.
    Reverted(String),
    /// The transaction `hash` was sent, but whether it is in a block is not known (`reason`): it
    /// may still land. Confirm it by its hash before sending it again.
    Unconfirmed { hash: [u8; 32], reason: String },
    /// The node's chain diverged from the scan cursor deeper than the reorg depth, at block `at`.
    ScanFork { at: u64 },
    /// The node did not return a block the scan needs (its id).
    MissingBlock(u64),
    /// A reshield must go to a private target (PRIV2).
    ReshieldTargetPublic,
    /// The collateral's target is the account that funds the bid; an account holds one token.
    TargetIsSource,
    /// The target holds another token: a payment of the collateral to it could never be claimed.
    TargetHoldsAnotherToken,
    /// This one-time account was already used for a flow; it is never used again.
    OneTimeReused(lee::AccountId),
    /// A spend of the same private account is still to settle; a second one waits for it. The
    /// account is not carried, so neither the message nor `Debug` names it.
    PrivateSpendPending,
    /// The one-time account may still hold something, or the collateral is not claimed: its key and
    /// the flow's state are kept.
    OneTimeNotEmpty {
        account: lee::AccountId,
        held: private::Held,
    },
    /// A plan would move nothing (named); the token refuses a zero transfer.
    ZeroAmount(&'static str),
    /// A private bid flow was told something its step does not expect.
    UnexpectedEvent(String),
    /// Random bytes for a private bid were used before (named): an alias or seed would repeat.
    EntropyReused(&'static str),
    /// A private bid was planned on another deployment than the one it started on.
    DeploymentMismatch,
    /// One transaction was asked to claim more payouts than it can carry.
    TooManyClaims { asked: usize, most: usize },
}

impl fmt::Display for SdkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WouldRevert(reason) => write!(f, "the transaction would revert: {reason}"),
            Self::GasAboveCap { gas, cap } => write!(f, "gas {gas} exceeds the cap {cap}"),
            Self::FeeAboveBudget { max_fee, budget } => write!(
                f,
                "not sent: it could be charged up to {max_fee}, and {budget} is all that may be spent"
            ),
            Self::Encode(reason) => write!(f, "encoding failed: {reason}"),
            Self::MissingState(reason) => write!(f, "missing state: {reason}"),
            Self::Rpc(reason) => write!(f, "sequencer: {reason}"),
            Self::MissingKey(account) => write!(f, "no signing key for {account}"),
            Self::Reverted(reason) => write!(f, "reverted on chain: {reason}"),
            Self::Unconfirmed { hash, reason } => write!(
                f,
                "transaction {} was sent and may still land ({reason}); confirm it before sending again",
                common::HashType(*hash)
            ),
            Self::ScanFork { at } => write!(
                f,
                "the chain diverged from the scan cursor at block {at}, deeper than the reorg depth; rescan from block 1"
            ),
            Self::MissingBlock(id) => write!(f, "the node did not return block {id}"),
            Self::ReshieldTargetPublic => write!(f, "a reshield must go to a private target"),
            Self::TargetIsSource => write!(
                f,
                "the collateral needs a private account of its own: an account holds one token"
            ),
            Self::TargetHoldsAnotherToken => write!(
                f,
                "the private target holds another token and could never claim the collateral"
            ),
            Self::OneTimeReused(account) => {
                write!(f, "the one-time account {account} was already used")
            }
            Self::PrivateSpendPending => {
                write!(f, "a spend of the same private account is still to settle")
            }
            Self::OneTimeNotEmpty { account, held } => write!(
                f,
                "the flow of the one-time account {account} left something ({held:?}); keep its state"
            ),
            Self::ZeroAmount(what) => write!(f, "{what} would move nothing"),
            Self::UnexpectedEvent(what) => write!(f, "unexpected in the private bid flow: {what}"),
            Self::EntropyReused(what) => {
                write!(
                    f,
                    "the random bytes for {what} were used before; draw fresh ones"
                )
            }
            Self::DeploymentMismatch => {
                write!(f, "the private bid started on another deployment")
            }
            Self::TooManyClaims { asked, most } => {
                write!(
                    f,
                    "{asked} claims in one transaction; it carries at most {most}"
                )
            }
        }
    }
}

impl std::error::Error for SdkError {}
