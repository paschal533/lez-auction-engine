//! Signer authority by explicit grants (ADR-084, rulings R13-6 and R13-6a). On LEZ v0.4.1 a
//! handler holds only the grants its sender attached (a root message: one per declared actor
//! marked `Authority::Signer`), and a sync message carries exactly the grants its sender attaches
//! with `SyncMessage::with_grants`; nothing is inherited. Attaching a grant the sender does not
//! hold fails the transaction (`UnheldGrant`), so both helpers lend only held grants.
//!
//! The engine lends a signer's authority only where a later hop debits that signer's token actor
//! `(payer, T)`, and what it lends is that token actor, never the payer's whole account:
//!
//! - `Bid`: the collateral actor does not know `T`, so its root `Proceed` and its `BidCtx` carry
//!   [`lend`]`(bidder)`; the auction knows `T` and narrows to [`lend_actor`]`((bidder, T))` on its
//!   `Burn` and `Transfer` at `(bidder, T)`.
//! - `TakeSurplus` / `TakeDebt`: the config knows `T`, so its `SurplusTake` / `DebtTake` carry
//!   [`lend_actor`]`((taker, T))`, and so does the auction's `Burn` at `(taker, T)`.
//!
//! No other send carries a grant; seeded sends are unchanged.

use lee_core::{
    account::{AccountId, Actor},
    program::ReceiveInput,
};

/// The grants `input` holds over actors of `account`: for a hop that does not know the token
/// program and passes the payer's grants on to the hop that does.
pub fn lend(input: &ReceiveInput, account: AccountId) -> Vec<Actor> {
    input
        .grants
        .iter()
        .filter(|grant| grant.account_id == account)
        .copied()
        .collect()
}

/// The grant over exactly `actor` if `input` holds it, else none: an unheld grant is never
/// attached, so a payer that did not mark its token actor meets the token's own refusal.
pub fn lend_actor(input: &ReceiveInput, actor: Actor) -> Option<Actor> {
    input.grants.get(&actor).copied()
}
