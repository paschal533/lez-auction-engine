//! The world of the upstream host kind (Plan 16 step 5): upstream's token, upstream's stablecoin
//! with the four hook patches, a price source that answers the standard price read, and the
//! engine, on one [`harness::Chain`]. [`UpstreamWorld::averaged`] has upstream's averaging oracle
//! in the price source's place.
//!
//! The stablecoin is installed at the account of a key the world holds, because its `Initialize`
//! is a root message at the program's own account, signed by it. Two instances are installed so a
//! test can show that a position of one is out of reach of an engine bound to the other; only
//! the first is initialised by [`UpstreamWorld::bare`].
//!
//! [`UpstreamWorld::bare`] stops before the engine's `Init`; [`UpstreamWorld::new`] also runs
//! `Init` and `SetCollateral` with [`HostKind::UpstreamStablecoin`] and has the stablecoin's
//! admin bind the engine's config actor as the liquidation engine.

pub mod average;
pub mod engine;
pub mod live;
pub mod stable;

use engine_core::{
    actors::{accounting_actor, collateral_actor, config_actor},
    host::HostKind,
};
use harness::{Chain, Key};
use lee::{AccountId, Actor, error::LeeError};
use lee_core::program::TransactionEvent;
use twap_oracle_core::{OraclePrice, PriceReply};
use upstream_token_core::{Message as TokenMessage, TokenHolding, TokenState};

pub use average::Average;
pub use stable::{Owner, Stable};

/// 1e27: the engine's RAY and the stablecoin's `FIXED_POINT_ONE`.
pub const RAY: u128 = 1_000_000_000_000_000_000_000_000_000;
/// One, in the oracle's `Q64.64`.
pub const Q64: u128 = 1 << 64;
/// The chain time the world starts at, ms.
pub const T0: u64 = 1_000_000;
/// The config salt of the world's engine admin.
pub const SALT: u64 = 1;
/// The config's clock slack, ms.
pub const SLACK_MS: u64 = 6_000;
/// The config's clock read step, ms.
pub const CLOCK_GRANULARITY_MS: u64 = 1;
/// The collateral supply, all minted to the whale.
pub const WHALE_COLLATERAL: u128 = 1_000_000_000_000;

/// The price source's modes (`price_probe` guest).
const PROBE_SILENT: u8 = 0;
const PROBE_FIXED: u8 = 1;
const PROBE_VIA: u8 = 2;

pub type Sent = Result<Vec<TransactionEvent>, LeeError>;

/// What the first stablecoin instance is initialised with.
#[derive(Debug, Clone, Copy)]
pub struct Setup {
    /// The initial redemption price, RAY, collateral per coin.
    pub redemption_ray: u128,
    /// The stability fee per millisecond, RAY (`RAY` = no fee).
    pub fee_per_ms: u128,
    /// The minimum collateralization ratio, RAY.
    pub min_ratio_ray: u128,
    /// The controller's proportional gain (0 keeps the redemption rate at one).
    pub proportional_gain: i128,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            redemption_ray: RAY,
            fee_per_ms: RAY,
            min_ratio_ray: RAY.saturating_mul(3) / 2,
            proportional_gain: 0,
        }
    }
}

pub struct UpstreamWorld {
    pub chain: Chain,
    /// The engine program `E`.
    pub engine: AccountId,
    /// The token program `T`.
    pub token: AccountId,
    /// The relay program: a test speaks as any `(account, relay)` actor through it.
    pub relay: AccountId,
    /// The stablecoin the engine is initialised against.
    pub stable: Stable,
    /// A second instance of the same stablecoin program, installed but not initialised.
    pub other: Stable,
    /// The price actor the stablecoin names and the engine reads.
    pub oracle: Actor,
    /// Signs for the price source.
    pub oracle_key: Key,
    /// Upstream's averaging oracle, if the price comes from it ([`UpstreamWorld::averaged`]).
    pub average: Option<Average>,
    pub collateral_def: AccountId,
    /// Holds the collateral supply.
    pub whale: AccountId,
    pub whale_key: Key,
    /// The engine admin.
    pub admin: AccountId,
    pub admin_key: Key,
    /// `config_actor(E, admin, SALT)`.
    pub config: Actor,
    /// `collateral_actor(E, config, collateral_def)`.
    pub collateral: Actor,
    /// `accounting_actor(E, config)`.
    pub accounting: Actor,
    /// The keeper; its own account is its collateral holding.
    pub keeper: AccountId,
    pub keeper_key: Key,
    /// Which host kind [`UpstreamWorld::init_msg`] names.
    pub host_kind: HostKind,
    /// The chain time the world last set, ms.
    pub now_ms: u64,
}

impl UpstreamWorld {
    /// Everything deployed, the collateral token created and the first stablecoin initialised
    /// with the default [`Setup`]; the price source quotes the redemption price. No engine yet.
    #[must_use]
    pub fn bare() -> Self {
        Self::bare_with(Setup::default())
    }

    /// [`UpstreamWorld::bare`] with `setup`.
    #[must_use]
    pub fn bare_with(setup: Setup) -> Self {
        Self::build(setup, None)
    }

    fn build(setup: Setup, window_ms: Option<u64>) -> Self {
        let (stable_key, other_key) = (
            Chain::label_key("stablecoin"),
            Chain::label_key("stablecoin-2"),
        );
        let stablecoin = stablecoin_methods::STABLECOIN_ELF;
        let mut chain = Chain::new_at(
            &[
                ("token", upstream_token_methods::TOKEN_ELF),
                ("price_probe", methods::PRICE_PROBE_ELF),
                ("relay", methods::RELAY_ELF),
                ("engine", methods::ENGINE_ELF),
                ("twap_oracle", twap_oracle_methods::TWAP_ORACLE_ELF),
            ],
            &[
                ("stablecoin", stable_key.account(), stablecoin),
                ("stablecoin-2", other_key.account(), stablecoin),
            ],
        );
        chain.set_now_ms(T0);
        let (engine, token) = (chain.program("engine"), chain.program("token"));
        let (admin_key, admin) = funded(&mut chain, "admin");
        let (whale_key, whale) = funded(&mut chain, "whale");
        let (keeper_key, keeper) = funded(&mut chain, "keeper");
        let (oracle_key, oracle_account) = funded(&mut chain, "oracle");
        let (cdef_key, collateral_def) = funded(&mut chain, "collateral-def");
        let stable = Stable::new(&mut chain, "stablecoin", token);
        let other = Stable::new(&mut chain, "stablecoin-2", token);
        let config = config_actor(engine, admin, SALT);
        let average = window_ms.map(|window_ms| Average {
            program: chain.program("twap_oracle"),
            source: oracle_account,
            window_ms,
        });
        let mut w = Self {
            engine,
            token,
            relay: chain.program("relay"),
            oracle: average.map_or_else(
                || Actor::new(oracle_account, chain.program("price_probe")),
                |average| average.price(),
            ),
            oracle_key,
            average,
            stable,
            other,
            collateral_def,
            whale,
            whale_key,
            admin,
            admin_key,
            config,
            collateral: collateral_actor(engine, config.account_id, collateral_def),
            accounting: accounting_actor(engine, config.account_id),
            keeper,
            keeper_key,
            host_kind: HostKind::UpstreamStablecoin,
            now_ms: T0,
            chain,
        };
        let (cdef, holding) = (w.at_token(collateral_def), w.at_token(whale));
        let create = TokenMessage::NewDefinition {
            name: "collateral".to_owned(),
            total_supply: WHALE_COLLATERAL,
            mint_authority: None,
            holding: whale,
        };
        let whale_signer = w.whale_key.clone();
        w.chain
            .send(cdef, &[cdef, holding], &[&cdef_key, &whale_signer], &create)
            .expect("the collateral definition is created");
        let keeper_signer = w.keeper_key.clone();
        w.initialize_holding(&keeper_signer, collateral_def);
        let first = w.stable.clone();
        w.initialize_stable(&first, setup)
            .expect("the stablecoin is initialised");
        if let Some(average) = w.average {
            let (coin, collateral) = (w.stable.definition(), w.collateral_def);
            w.oracle_step(&average.create(ray_to_q64(setup.redemption_ray)))
                .expect("the source reports its first price");
            w.oracle_step(&average.open(coin, collateral))
                .expect("the window opens");
        } else {
            w.publish_ray(setup.redemption_ray);
        }
        w
    }

    /// [`UpstreamWorld::bare`], then the engine's `Init` and `SetCollateral` on the upstream kind
    /// and the stablecoin bound to the engine's config actor.
    #[must_use]
    pub fn new() -> Self {
        Self::new_with(Setup::default())
    }

    /// [`UpstreamWorld::new`] with `setup`.
    #[must_use]
    pub fn new_with(setup: Setup) -> Self {
        Self::bare_with(setup).with_engine()
    }

    /// [`UpstreamWorld::new_with`], with the collateral's price from upstream's averaging oracle
    /// over a window of `window_ms`. The window opens at the redemption price.
    #[must_use]
    pub fn averaged(setup: Setup, window_ms: u64) -> Self {
        Self::build(setup, Some(window_ms)).with_engine()
    }

    fn with_engine(mut self) -> Self {
        let w = &mut self;
        w.init().expect("the engine is initialised");
        w.set_collateral(Self::collateral_args(), risk_core::RiskArgs::legacy())
            .expect("the collateral is configured");
        let (stable, config) = (w.stable.clone(), w.config);
        w.bind(&stable, config)
            .expect("the stablecoin binds the config actor");
        self
    }

    /// `account`'s actor of the token program.
    #[must_use]
    pub fn at_token(&self, account: AccountId) -> Actor {
        Actor::new(account, self.token)
    }

    /// A signer for `label` whose account exists.
    pub fn signer(&mut self, label: &str) -> (Key, AccountId) {
        funded(&mut self.chain, label)
    }

    /// Sets chain time to `ms`.
    pub fn set_now_ms(&mut self, ms: u64) {
        self.now_ms = ms;
        self.chain.set_now_ms(ms);
    }

    /// A zero holding of `definition` on `holder`'s own account.
    pub fn initialize_holding(&mut self, holder: &Key, definition: AccountId) {
        let root = self.at_token(holder.account());
        let actors = [root, self.at_token(definition)];
        self.chain
            .send(
                root,
                &actors,
                &[holder],
                &TokenMessage::InitializeHolding { definition },
            )
            .expect("the holding is initialised");
    }

    /// A token transfer of `amount` from `from`'s own account to the holding `to`.
    pub fn transfer(&mut self, from: &Key, to: AccountId, amount: u128) -> Sent {
        let root = self.at_token(from.account());
        let actors = [root, self.at_token(to)];
        self.chain.send(
            root,
            &actors,
            &[from],
            &TokenMessage::Transfer { to, amount },
        )
    }

    /// The token holding on `account`, if it holds one.
    #[must_use]
    pub fn holding(&self, account: AccountId) -> Option<TokenHolding> {
        let bytes = self.chain.raw_state(self.at_token(account))?;
        match TokenState::decode(&bytes)? {
            TokenState::Holding(holding) => Some(holding),
            TokenState::Definition(_) => None,
        }
    }

    /// The balance of the holding on `account`; zero if it holds none.
    #[must_use]
    pub fn balance(&self, account: AccountId) -> u128 {
        self.holding(account).map_or(0, |holding| holding.balance)
    }

    // ── The averaging oracle ─────────────────────────────────────────────────────

    /// Sends `step`, signed by the price source if it asks for that.
    pub fn oracle_step(&mut self, step: &average::Step) -> Sent {
        let key = self.oracle_key.clone();
        let signers = if step.signed { vec![&key] } else { vec![] };
        self.chain
            .send(step.root, &step.actors, &signers, &step.message)
    }

    /// What the averaging oracle's actors hold.
    ///
    /// # Panics
    /// If the price does not come from an average.
    #[must_use]
    pub fn prices(&self) -> average::Prices {
        let a = self.average.expect("the averaging oracle");
        let states =
            [a.tick(), a.observations(), a.price()].map(|actor| self.chain.raw_state(actor));
        average::Prices::decode(&states.map(Option::unwrap_or_default)).expect("the oracle's state")
    }

    // ── The price source ─────────────────────────────────────────────────────────

    /// The price source's signer stores `state` on the price actor.
    fn store_at_oracle(&mut self, state: &[u8]) {
        let (oracle, key) = (self.oracle, self.oracle_key.clone());
        self.chain
            .send(oracle, &[oracle], &[&key], &RawBytes(state))
            .expect("the price source stores its reply");
    }

    /// The price source answers `ReadPrice` with exactly `reply`.
    pub fn publish_bytes(&mut self, reply: &[u8]) {
        let mut state = vec![PROBE_FIXED];
        state.extend_from_slice(reply);
        self.store_at_oracle(&state);
    }

    /// The price source answers with `price`, encoded by upstream's own `PriceReply`.
    pub fn publish(&mut self, price: OraclePrice) {
        let reply = borsh::to_vec(&PriceReply { price }).expect("a price reply encodes");
        self.publish_bytes(&reply);
    }

    /// A quote of `price_q64` collateral per coin (the stablecoin is the base asset), stamped
    /// with the world's time, no confidence interval.
    #[must_use]
    pub fn quote(&self, price_q64: u128) -> OraclePrice {
        OraclePrice {
            base_asset: self.stable.definition(),
            quote_asset: self.collateral_def,
            price: price_q64,
            timestamp: self.now_ms,
            source_id: self.oracle.account_id,
            confidence_interval: 0,
        }
    }

    /// The price source quotes `price_ray` collateral per coin, exactly when `price_ray x 2^64`
    /// is a multiple of RAY, rounded up otherwise.
    pub fn publish_ray(&mut self, price_ray: u128) {
        let quote = self.quote(ray_to_q64(price_ray));
        self.publish(quote);
    }

    /// A second price source on `label`'s account, of the same program, answering with `price`.
    pub fn second_source(&mut self, label: &str, price: OraclePrice) -> Actor {
        let (key, account) = self.signer(label);
        let source = Actor::new(account, self.oracle.program_account_id);
        let mut state = vec![PROBE_FIXED];
        state.extend_from_slice(&borsh::to_vec(&PriceReply { price }).expect("a reply encodes"));
        self.chain
            .send(source, &[source], &[&key], &RawBytes(&state))
            .expect("the second price source stores its reply");
        source
    }

    /// A second price source on `label`'s account, of the same program, that answers nothing.
    pub fn silent_source(&mut self, label: &str) -> Actor {
        let (key, account) = self.signer(label);
        let source = Actor::new(account, self.oracle.program_account_id);
        self.chain
            .send(source, &[source], &[&key], &RawBytes(&[PROBE_SILENT]))
            .expect("the silent price source stores its state");
        source
    }

    /// The price source answers nothing.
    pub fn silence(&mut self) {
        self.store_at_oracle(&[PROBE_SILENT]);
    }

    /// The price source has `via` (another actor of its program, which must exist) send `reply`
    /// to the reader instead of answering itself.
    pub fn publish_via(&mut self, via: Actor, reply: &[u8]) {
        let mut state = vec![PROBE_VIA];
        state.extend_from_slice(&borsh::to_vec(&via).expect("an actor encodes"));
        state.extend_from_slice(reply);
        self.store_at_oracle(&state);
    }
}

impl Default for UpstreamWorld {
    fn default() -> Self {
        Self::new()
    }
}

/// Bytes that encode as themselves: a root message that is not a borsh value.
pub struct RawBytes<'a>(pub &'a [u8]);

impl borsh::BorshSerialize for RawBytes<'_> {
    fn serialize<W: std::io::Write>(&self, writer: &mut W) -> std::io::Result<()> {
        writer.write_all(self.0)
    }
}

/// `label`'s key and account, the account created if it does not exist.
fn funded(chain: &mut Chain, label: &str) -> (Key, AccountId) {
    let (key, account) = chain.key(label);
    if !chain.account_exists(account) {
        chain.fund(account, 1);
    }
    (key, account)
}

/// The `Q64.64` quote whose RAY value is `price_ray`, rounded up.
///
/// # Panics
/// If the quote does not fit.
#[must_use]
pub fn ray_to_q64(price_ray: u128) -> u128 {
    stablecoin_core::math::mul_div_ceil(price_ray, Q64, RAY)
}
