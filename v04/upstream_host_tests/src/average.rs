//! Upstream's averaging oracle (`twap_oracle`) as the collateral's price source: its actors and
//! its messages, for the in-process world and for a sequencer alike.
//!
//! The source is a key, which signs the prices it reports. Anyone may record the reported price
//! into the window's ring of entries, and anyone may publish the ring's average to the price
//! actor, which the stablecoin and the engine read. All of these are root messages, so a keeper
//! cannot put one into the transaction of its liquidation or its bid.
//!
//! The coin and the oracle name each other. Every address here derives from the oracle's program,
//! the source's account and the window, so the stablecoin can name the price actor before it
//! exists.

use clock_core::clock_actor;
use lee::{AccountId, Actor};
use twap_oracle_core::{
    CurrentTickState, MAX_TAIL_INTERVALS, Message, OBSERVATIONS_CAPACITY, OraclePrice, OracleState,
    PriceObservations, compute_oracle_price_account_pda, compute_price_observations_pda,
};

/// One window of one key's price.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Average {
    /// The oracle program.
    pub program: AccountId,
    /// The key that reports the price; the current-tick actor lives on its account.
    pub source: AccountId,
    /// The window's length, ms. Upstream takes an entry at most every [`Average::step_ms`].
    pub window_ms: u64,
}

/// A root message of the oracle and what its transaction declares.
#[derive(Debug, Clone)]
pub struct Step {
    pub root: Actor,
    pub actors: Vec<Actor>,
    /// Whether the source signs. Recording and publishing need no signature.
    pub signed: bool,
    pub message: Message,
}

impl Average {
    const fn at(&self, account: AccountId) -> Actor {
        Actor::new(account, self.program)
    }

    /// The source's live price.
    #[must_use]
    pub const fn tick(&self) -> Actor {
        self.at(self.source)
    }

    /// The window's ring of entries.
    #[must_use]
    pub fn observations(&self) -> Actor {
        self.at(compute_price_observations_pda(
            self.program,
            self.source,
            self.window_ms,
        ))
    }

    /// The window's published average: the oracle the stablecoin names and the engine reads.
    #[must_use]
    pub fn price(&self) -> Actor {
        self.at(compute_oracle_price_account_pda(
            self.program,
            self.source,
            self.window_ms,
        ))
    }

    /// The least time between two entries, ms.
    #[must_use]
    pub fn step_ms(&self) -> u64 {
        self.window_ms
            .div_euclid(u64::from(OBSERVATIONS_CAPACITY))
            .max(1)
    }

    /// How old the newest entry may be when the average is published, ms.
    #[must_use]
    pub fn max_tail_ms(&self) -> u64 {
        self.step_ms().saturating_mul(MAX_TAIL_INTERVALS)
    }

    fn step(&self, reached: &[Actor], signed: bool, message: Message) -> Step {
        let root = self.tick();
        let mut actors = vec![root];
        actors.extend_from_slice(reached);
        Step {
            root,
            actors,
            signed,
            message,
        }
    }

    /// The source's first price, `Q64.64`.
    #[must_use]
    pub fn create(&self, price_q64: u128) -> Step {
        let message = Message::CreateCurrentTickAccount {
            initial_price: price_q64,
        };
        self.step(&[], true, message)
    }

    /// The source opens the window for the price of `base` in `quote`. The first published price
    /// is the live one.
    #[must_use]
    pub fn open(&self, base: AccountId, quote: AccountId) -> Step {
        let message = Message::CreatePriceAccounts {
            window_duration: self.window_ms,
            base_asset: base,
            quote_asset: quote,
        };
        let reached = [clock_actor(), self.observations(), self.price()];
        self.step(&reached, true, message)
    }

    /// The source reports a new live price, `Q64.64`.
    #[must_use]
    pub fn report(&self, price_q64: u128) -> Step {
        let message = Message::UpdateCurrentTick { price: price_q64 };
        self.step(&[clock_actor()], true, message)
    }

    /// Anyone puts the live price into the ring, if [`Average::step_ms`] has passed.
    #[must_use]
    pub fn record(&self) -> Step {
        let message = Message::RecordTick {
            window_duration: self.window_ms,
        };
        self.step(&[clock_actor(), self.observations()], false, message)
    }

    /// Anyone publishes the ring's average, stamped with the time of publishing.
    #[must_use]
    pub fn publish(&self) -> Step {
        let message = Message::PublishPrice {
            window_duration: self.window_ms,
        };
        let reached = [clock_actor(), self.observations(), self.price()];
        self.step(&reached, false, message)
    }
}

/// What the oracle's three actors hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prices {
    /// The live price, and when its source last reported.
    pub live: CurrentTickState,
    pub ring: PriceObservations,
    /// The published average.
    pub published: OraclePrice,
}

impl Prices {
    /// Decodes the states of [`Average::tick`], [`Average::observations`] and [`Average::price`],
    /// in that order; `None` if they are not those.
    #[must_use]
    pub fn decode(states: &[Vec<u8>]) -> Option<Self> {
        let [live, ring, published] = states else {
            return None;
        };
        let state = |bytes: &[u8]| borsh::from_slice::<OracleState>(bytes).ok();
        match (state(live)?, state(ring)?, state(published)?) {
            (
                OracleState::CurrentTick(live),
                OracleState::PriceObservations(ring),
                OracleState::Price(published),
            ) => Some(Self {
                live,
                ring,
                published,
            }),
            _ => None,
        }
    }
}
