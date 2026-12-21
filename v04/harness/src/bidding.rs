//! Bids and leftover claims on the [`World`] (design note §4.2 rows 5-8).
//!
//! A `Bid` is a root message at the collateral actor, signed by the bidder: the bidder's own
//! account is its stablecoin holding `(bidder, T)`, which pays the charge into the buffer, and
//! the collateral lands in the holding the bid names as `collateral_to`: the bidder's collateral
//! holding (an account derived from the bidder, `World::holding_account`) unless a `*_to` helper
//! names another owner. A `ClaimLeftover` is a root message at the owner's proxy `(owner, E)`,
//! signed by the owner; the leftover lands in the collateral holding of its `to`, the owner's own
//! account likewise. A `SettleEmpty` is a permissionless root message at the config.
//!
//! Every recipient must be an initialised holding (`World::ensure_holding`): upstream's token
//! does not create a holding on its first credit.

use engine_core::{actors::buffer_holding, msg::EngineMsg};
use lee::{AccountId, Actor, error::LeeError};
use lee_core::program::TransactionEvent;

use crate::{Key, World};

/// A funded bidder: a signer whose stablecoin holding holds stablecoin.
#[derive(Clone)]
pub struct Bidder {
    pub key: Key,
    pub account: AccountId,
}

impl World {
    /// The surplus buffer `(pda(E, ["BUFFER", config]), T)`: the stablecoin holding itself,
    /// initialised at `Init`.
    pub fn buffer(&self) -> Actor {
        buffer_holding(self.engine, self.token, self.config.account_id)
    }

    /// `account`'s stablecoin balance.
    pub fn stable_balance(&self, account: AccountId) -> u128 {
        self.balance(account, self.stable_def)
    }

    /// A signer `label` whose stablecoin holding holds `stable` (minted by the host against a
    /// position of the signer `"{label}/position"`), with an empty collateral holding to receive
    /// what it buys. A fresh signer's own account is the stablecoin holding.
    pub fn fund_bidder(&mut self, label: &str, stable: u128) -> Bidder {
        let (key, account) = self.chain.key(label);
        if !self.chain.account_exists(account) {
            self.chain.fund(account, 1);
        }
        // An identity the world already knows (the taker, whose own account holds the protocol
        // token) keeps its home and is paid at its derived stablecoin holding.
        if self.home(account).is_none() {
            self.set_home(account, self.stable_def);
        }
        self.ensure_holding(account, self.stable_def);
        self.open_position_paying(&format!("{label}/position"), stable, stable, account);
        self.ensure_holding(account, self.collateral_def);
        Bidder { key, account }
    }

    /// `bidder`'s `Bid` on auction `nonce` of `position`, claiming `now_ms`; the collateral goes
    /// to the bidder itself.
    pub fn bid_msg(
        &self,
        bidder: AccountId,
        position: AccountId,
        nonce: u64,
        amounts: (u128, u128),
        now_ms: u64,
    ) -> EngineMsg {
        self.bid_msg_to((bidder, bidder), position, nonce, amounts, now_ms)
    }

    /// `bidder`'s `Bid` on auction `nonce` of `position`, claiming `now_ms`; the collateral goes
    /// to `collateral_to`'s collateral holding (`World::holding_account`).
    pub fn bid_msg_to(
        &self,
        (bidder, collateral_to): (AccountId, AccountId),
        position: AccountId,
        nonce: u64,
        (max_debt_in, min_collateral_out): (u128, u128),
        now_ms: u64,
    ) -> EngineMsg {
        EngineMsg::Bid {
            bidder,
            collateral_to: self.holding_account(collateral_to, self.collateral_def),
            config: self.config.account_id,
            collateral_def: self.collateral_def,
            position,
            nonce,
            max_debt_in,
            min_collateral_out,
            now_ms,
        }
    }

    /// Every actor a bid by `bidder` on auction `nonce` of `position` touches: the collateral
    /// actor (root), host params, oracle, clock, the auction, the bidder's stablecoin holding
    /// (its own account, a signer), the collateral holding paid, the stablecoin definition
    /// (burn), the buffer, the auction vault, the accounting and the config.
    pub fn bid_actors(&self, bidder: AccountId, position: AccountId, nonce: u64) -> Vec<Actor> {
        self.bid_actors_to((bidder, bidder), position, nonce)
    }

    /// [`World::bid_actors`] of a bid that pays the collateral to `collateral_to`: its collateral
    /// holding stands where the bidder's did.
    pub fn bid_actors_to(
        &self,
        (bidder, collateral_to): (AccountId, AccountId),
        position: AccountId,
        nonce: u64,
    ) -> Vec<Actor> {
        let (cdef, sdef) = (self.collateral_def, self.stable_def);
        let vault = self.vault(position, nonce);
        vec![
            self.collateral,
            self.params,
            self.oracle,
            self.chain.clock(),
            self.auction(position, nonce),
            Actor::new(bidder, self.token),
            self.holding(collateral_to, cdef),
            Actor::new(sdef, self.token),
            self.buffer(),
            vault,
            self.accounting,
            self.config,
        ]
    }

    /// Sends the `Bid` `msg` at the collateral actor, signed by `signers`.
    ///
    /// # Panics
    /// If `msg` is not a `Bid`.
    pub fn send_bid(
        &mut self,
        msg: &EngineMsg,
        signers: &[&Key],
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let EngineMsg::Bid {
            bidder,
            collateral_to,
            position,
            nonce,
            ..
        } = msg
        else {
            panic!("not a bid: {msg:?}")
        };
        let actors = self.bid_actors_to((*bidder, *collateral_to), *position, *nonce);
        let root = self.collateral;
        self.chain.send(root, &actors, signers, msg)
    }

    /// `bidder` bids `(max_debt_in, min_collateral_out)` on auction `nonce` of `position` at the
    /// world's current time, signing.
    pub fn bid(
        &mut self,
        bidder: &Bidder,
        position: AccountId,
        nonce: u64,
        amounts: (u128, u128),
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let msg = self.bid_msg(bidder.account, position, nonce, amounts, self.now_ms);
        self.send_bid(&msg, &[&bidder.key])
    }

    /// `bidder` bids like [`World::bid`], with the collateral paid to `collateral_to`.
    pub fn bid_to(
        &mut self,
        bidder: &Bidder,
        collateral_to: AccountId,
        position: AccountId,
        nonce: u64,
        amounts: (u128, u128),
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let payer = (bidder.account, collateral_to);
        let msg = self.bid_msg_to(payer, position, nonce, amounts, self.now_ms);
        self.send_bid(&msg, &[&bidder.key])
    }

    /// `ClaimLeftover` of auction `nonce` of `position`, paid to the position's owner.
    pub fn claim_msg(&self, position: AccountId, nonce: u64) -> EngineMsg {
        self.claim_msg_to(position, nonce, self.owner_of(position).account)
    }

    /// `ClaimLeftover` of auction `nonce` of `position`, paid to `to`'s collateral holding.
    pub fn claim_msg_to(&self, position: AccountId, nonce: u64, to: AccountId) -> EngineMsg {
        EngineMsg::ClaimLeftover {
            config: self.config.account_id,
            position,
            nonce,
            to: self.holding_account(to, self.collateral_def),
        }
    }

    /// The claim of auction `nonce` of `position` sent at `claimant`'s proxy, signed by `signers`.
    pub fn claim_as(
        &mut self,
        claimant: AccountId,
        signers: &[&Key],
        position: AccountId,
        nonce: u64,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let msg = self.claim_msg(position, nonce);
        self.send_engine(claimant, signers, &msg)
    }

    /// The owner of `position` claims the leftover of its auction `nonce`, signing.
    pub fn claim(
        &mut self,
        position: AccountId,
        nonce: u64,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let owner = self.owner_of(position);
        let (account, key) = (owner.account, owner.key.clone());
        self.claim_as(account, &[&key], position, nonce)
    }

    /// The owner of `position` claims the leftover of its auction `nonce` for `to`, signing.
    pub fn claim_to(
        &mut self,
        position: AccountId,
        nonce: u64,
        to: AccountId,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let owner = self.owner_of(position);
        let (account, key) = (owner.account, owner.key.clone());
        let msg = self.claim_msg_to(position, nonce, to);
        self.send_engine(account, &[&key], &msg)
    }

    /// `SettleEmpty` of auction `nonce` of `position`.
    pub fn settle_empty_msg(&self, position: AccountId, nonce: u64) -> EngineMsg {
        EngineMsg::SettleEmpty {
            config: self.config.account_id,
            position,
            nonce,
        }
    }

    /// The actors a `SettleEmpty` touches: the config (root), the auction, the accounting and the
    /// collateral actor.
    pub fn settle_empty_actors(&self, position: AccountId, nonce: u64) -> Vec<Actor> {
        vec![
            self.config,
            self.auction(position, nonce),
            self.accounting,
            self.collateral,
        ]
    }

    /// Anyone (no signature) settles the empty-lot auction `nonce` of `position`.
    pub fn settle_empty(
        &mut self,
        position: AccountId,
        nonce: u64,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let msg = self.settle_empty_msg(position, nonce);
        let actors = self.settle_empty_actors(position, nonce);
        let root = self.config;
        self.chain.send(root, &actors, &[], &msg)
    }

    /// The actors a claim at the proxy `(claimant, E)` touches, after the proxy: the auction, its
    /// vault and the collateral holding of the recipient `to`.
    pub(crate) fn claim_actors(
        &self,
        position: AccountId,
        nonce: u64,
        to: AccountId,
    ) -> Vec<Actor> {
        let cdef = self.collateral_def;
        let vault = self.vault(position, nonce);
        vec![self.auction(position, nonce), vault, self.holding(to, cdef)]
    }
}
