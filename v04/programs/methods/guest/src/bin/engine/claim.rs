//! `ClaimLeftover` (design note §4.2 row 8; v0.2.4 `settle.rs` `claim_leftover`): the owner's
//! proxy `(owner, E)` forwards the claim to the auction, which accepts it only from exactly
//! `(owner recorded at liquidation, E)` (v0.2.4 `NotOwner`), books
//! `leftover_claimed = leftover_claimable` (v0.2.4 `NothingToClaim` unless settled with something
//! left), then transfers exactly `claimable − claimed` from the vault to the holding of the
//! recipient `to` the owner named (its own, or any other account's; VAULT seed, R-8b's token
//! exception). A vault below that amount fails the transfer; a donation stays in the vault
//! (ADR-090, amending ADR-033). There is no vault read (design note §4.3 a). The vault is the
//! auction's collateral holding `(pda(E, VAULT), T)` itself (upstream's token); `to` must
//! already be a collateral holding and be declared, or the token's credit fails the transaction.

use crate::{admin::engine, token};
use auction_engine_params::EngineError;
use engine_core::{
    actors::{vault_holding, vault_seed},
    bid::claim,
    check::{expect_from, fail},
    state::AuctionState,
};
use lee_core::{
    account::{AccountId, Actor},
    program::{ReceiveInput, Response},
};

/// At the auction `(config, position, nonce)`, from its owner's proxy; the leftover goes to `to`.
pub fn on_claim(
    input: &ReceiveInput,
    (config, position, nonce): (AccountId, AccountId, u64),
    to: AccountId,
) -> Response {
    let a = AuctionState::decode(input.pre_state.as_ref())
        .unwrap_or_else(|| fail(EngineError::WrongAccount("auction")));
    if (a.config, a.position, a.nonce) != (config, position, nonce) {
        fail(EngineError::WrongAccount("auction"));
    }
    let e = engine(input);
    expect_from(input, Actor::new(a.owner, e), EngineError::NotOwner);
    let (next, amount) = claim(&a).unwrap_or_else(|err| fail(err));
    let me = input.receiver.account_id;
    let vault = vault_holding(e, a.token, me);
    let payout = token::transfer(vault, to, amount);
    Response::set_state(next.encode()).send(payout.with_pda_seeds([vault_seed(me)]))
}
