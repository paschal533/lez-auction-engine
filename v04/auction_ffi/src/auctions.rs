//! One liquidation auction at one moment: its state, how long its discount has run, and what a
//! bid sent now would get.

use engine_core::{
    bid::{BidOutcome, BidQuote, quote},
    state::{AuctionPhase, AuctionState},
};
use lee::{AccountId, Actor};

use crate::{
    error::{Error, Result},
    market::{Market, read},
    node::Node,
};

/// The auction at `id`, which must belong to this config.
pub fn load(node: &dyn Node, m: &Market, id: AccountId) -> Result<AuctionState> {
    let at = Actor::new(id, m.d.engine);
    let a = read(node, at, "auction", AuctionState::decode)?;
    if m.d.auction(a.position, a.nonce) != at || a.config != m.d.config.account_id {
        return Err(Error::Mismatch {
            what: "config of the auction",
            expected: m.d.config.account_id.to_string(),
            found: a.config.to_string(),
        });
    }
    Ok(a)
}

/// How long the auction's discount has run at the market's time, pauses left out.
#[must_use]
pub fn elapsed(m: &Market, a: &AuctionState) -> u64 {
    m.effective_elapsed(a.start_ms, a.type_paused_total_at_start)
}

/// A bid of at most `coin_in_max` on `a`, asking for at least `min_out`, as the engine would fill
/// it now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bid {
    pub price_ray: u128,
    /// The price is the last good average, held at the auction's floor, because the feed is down.
    pub stale_price: bool,
    pub outcome: BidOutcome,
}

pub fn quote_bid(m: &Market, a: &AuctionState, coin_in_max: u128, min_out: u128) -> Result<Bid> {
    let pricing = m.bid_pricing()?;
    let params = m.observed.collateral_params()?;
    let asked = BidQuote {
        max_debt_in: coin_in_max,
        min_collateral_out: min_out,
        price_ray: pricing.price_ray,
        now_ms: m.now_ms,
        paused_total_ms: m.observed.paused_total_ms,
        min_bid: params.min_bid,
        chost: params
            .chost()
            .map_err(auction_engine_params::EngineError::from)?,
        paused_since_ms: pricing.paused_since_ms,
        fallback: pricing.fallback,
    };
    let outcome = quote(a, &asked)?;
    Ok(Bid {
        price_ray: pricing.price_ray,
        stale_price: pricing.fallback,
        outcome,
    })
}

#[must_use]
pub fn is_live(a: &AuctionState) -> bool {
    a.phase != AuctionPhase::Settled
}
