//! One moment of a config: what a transaction sent now would observe. Every quote and view starts
//! here, and the pricing is the engine's own (`engine_core::feed`, `engine_core::gate`), called in
//! the order the engine's collateral actor calls it after its reads
//! (`programs/methods/guest/src/bin/engine/observe.rs`).

use auction_core::price::OracleReading;
use clock_core::ClockAccountData;
use engine_core::{
    check::Refusal,
    feed::{self, Observed},
    gate::{self, BidPricing},
    host::{HostKind, HostView},
    state::{CollateralState, ConfigState},
    upstream::{self, EngineHead, OraclePrice},
};
use lee::Actor;
use mock_host_core::Params;
use oracle_core::OracleState;
use sdk::{Deployment, rounded_claim_ms};

use crate::{
    error::{Error, Result},
    node::Node,
};

/// Borsh index of the averaging oracle's `OracleState::Price` (lez-programs, `twap_oracle_core`).
const STORED_PRICE_INDEX: u8 = 2;
/// The mode byte of our test price source (`price_probe`) that answers with what it stores.
const FIXED_PRICE_MODE: u8 = 1;

pub struct Market {
    pub d: Deployment,
    pub config: ConfigState,
    /// The collateral type as stored, before any observation.
    pub stored: CollateralState,
    /// The time a transaction planned now claims: the chain's clock, rounded down as the engine
    /// reads it.
    pub now_ms: u64,
    pub host: HostView,
    /// The oracle's reading as the engine takes it, RAY or the type's own scale.
    pub reading: OracleReading,
    /// The type after this observation, as the engine would write it.
    pub observed: CollateralState,
    pub obs: Observed,
}

/// `actor`'s state decoded by `decode`; absent and undecodable are different errors.
pub fn read<T>(
    node: &dyn Node,
    actor: Actor,
    what: &'static str,
    decode: impl FnOnce(&[u8]) -> Option<T>,
) -> Result<T> {
    let id = || actor.account_id.to_string();
    let bytes = node
        .state(actor)?
        .ok_or_else(|| Error::Missing { what, id: id() })?;
    decode(&bytes).ok_or_else(|| Error::Decode { what, id: id() })
}

/// The chain's clock as this config reads it.
pub fn clock_ms(node: &dyn Node, d: &Deployment) -> Result<u64> {
    let clock = read(node, d.clock, "clock", |bytes| {
        borsh::from_slice::<ClockAccountData>(bytes).ok()
    })?;
    Ok(clock.timestamp)
}

impl Market {
    pub fn load(node: &dyn Node, d: Deployment) -> Result<Self> {
        node.prefetch(&[
            d.clock.account_id,
            d.host.account_id,
            d.oracle.account_id,
            d.accounting.account_id,
        ])?;
        let config = read(node, d.config, "engine config", ConfigState::decode)?;
        let definition = config.collateral_def.ok_or_else(|| {
            Error::Refused("the engine config has no collateral type yet (SetCollateral)".into())
        })?;
        let at = d.collateral(definition);
        let stored = read(node, at, "collateral type", CollateralState::decode)?;
        let now_ms = rounded_claim_ms(clock_ms(node, &d)?, config.clock_granularity_ms);
        let host = host_view(node, &d, now_ms, config.slack_ms)?;
        // What the engine checks of the host's reply before it prices anything.
        if host.collateral_def != definition {
            return Err(auction_engine_params::EngineError::HostMismatch.into());
        }
        if host.oracle != d.oracle {
            return Err(auction_engine_params::EngineError::OracleMismatch.into());
        }
        let reading = oracle_reading(node, &d, &host)?;
        let (obs, observed) = observation(&stored, &reading, &host, now_ms, config.slack_ms)?;
        Ok(Self {
            d,
            config,
            stored,
            now_ms,
            host,
            reading,
            observed,
            obs,
        })
    }

    /// This moment had the oracle just published `price_raw` with no confidence interval.
    pub fn at_price(&self, price_raw: u128) -> Result<Self> {
        let reading = OracleReading {
            price_raw,
            confidence_raw: 0,
            timestamp_ms: self.now_ms,
        };
        let slack_ms = self.config.slack_ms;
        let (obs, observed) =
            observation(&self.stored, &reading, &self.host, self.now_ms, slack_ms)?;
        Ok(Self {
            d: self.d.clone(),
            config: self.config.clone(),
            stored: self.stored.clone(),
            now_ms: self.now_ms,
            host: self.host,
            reading,
            observed,
            obs,
        })
    }

    #[must_use]
    pub const fn collateral_def(&self) -> lee::AccountId {
        self.stored.collateral_definition_id
    }

    /// The price a bid sent now gets, or the engine's refusal.
    pub fn bid_pricing(&self) -> std::result::Result<BidPricing, Refusal> {
        gate::bid_pricing(
            &self.observed,
            &self.obs,
            self.host.redemption_ray,
            self.now_ms,
        )
    }

    /// The price a liquidation sent now is quoted at, or the engine's refusal.
    pub fn liquidation_price(&self) -> std::result::Result<u128, Refusal> {
        gate::liquidation_price(
            &self.observed,
            &self.obs,
            self.host.redemption_ray,
            self.now_ms,
        )
    }

    /// How long an auction has been running at `now_ms`, pauses left out.
    #[must_use]
    pub fn effective_elapsed(&self, start_ms: u64, paused_total_at_start: u64) -> u64 {
        self.observed
            .pause_clock()
            .effective_elapsed(start_ms, paused_total_at_start, self.now_ms)
    }
}

/// One observation of `reading` on the stored type, and the type as it would be written after it.
fn observation(
    stored: &CollateralState,
    reading: &OracleReading,
    host: &HostView,
    now_ms: u64,
    slack_ms: u64,
) -> Result<(Observed, CollateralState)> {
    let obs = feed::observe(stored, reading, host.redemption_ray, now_ms, slack_ms)?;
    let paused = stored.with_pause_clock(obs.clock);
    let observed = feed::record(&paused, reading, &obs, now_ms);
    Ok((obs, observed))
}

/// The host's reply to the engine's read, from the host's stored state.
fn host_view(node: &dyn Node, d: &Deployment, now_ms: u64, slack_ms: u64) -> Result<HostView> {
    match d.host_kind {
        HostKind::Mock => {
            let params = read(node, d.host, "host parameters", Params::decode)?;
            Ok(HostView {
                stable_def: params.stable_def,
                token: params.token,
                collateral_def: params.collateral_def,
                oracle: params.oracle,
                redemption_ray: params.redemption_price_ray,
                min_cr_ray: params.min_cr_ray,
            })
        }
        HostKind::UpstreamStablecoin => {
            let head = read(node, d.host, "stablecoin", EngineHead::decode)?;
            Ok(upstream::host_view(&head, now_ms, slack_ms)?)
        }
    }
}

/// The oracle's reply to the engine's read. Our own oracle, the averaging oracle and the test
/// source answer with what they store; a source that computes its answer when it is asked cannot
/// be read from outside, and is refused by name rather than guessed.
fn oracle_reading(node: &dyn Node, d: &Deployment, host: &HostView) -> Result<OracleReading> {
    match d.host_kind {
        HostKind::Mock => {
            let oracle = read(node, d.oracle, "price oracle", OracleState::decode)?;
            Ok(OracleReading {
                price_raw: oracle.price_ray,
                confidence_raw: oracle.confidence,
                timestamp_ms: oracle.timestamp_ms,
            })
        }
        HostKind::UpstreamStablecoin => {
            let price = read(node, d.oracle, "stored oracle price", stored_price)?;
            Ok(upstream::reading(&price, host.stable_def, host.collateral_def)?.to_core())
        }
    }
}

/// The standard price a source stores and answers with.
fn stored_price(state: &[u8]) -> Option<OraclePrice> {
    let (&index, price) = state.split_first()?;
    matches!(index, STORED_PRICE_INDEX | FIXED_PRICE_MODE)
        .then(|| OraclePrice::decode(price))
        .flatten()
}
