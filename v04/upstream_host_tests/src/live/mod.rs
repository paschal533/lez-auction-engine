//! The patched Logos stablecoin on a live sequencer: what [`crate::UpstreamWorld`] does on the
//! in-process chain, sent through the SDK's session (`sdk::session::Live`). The examples of this
//! crate run on it (`v04/scripts/e2e.sh logos`).
//!
//! Three things a sequencer needs that the in-process chain does not:
//! - `Initialize` is a root message at the stablecoin's own program account, signed by it. On a
//!   sequencer that account is the one the loader wrote the program to, and its key is in the
//!   wallet that deployed it ([`Live::wallet_signer`]). A deployed stablecoin is initialised once.
//! - Every transaction names a fee payer and marks only the actors its signers speak for.
//! - Time passes by itself. The stablecoin accrues fees against the chain's clock at every
//!   operation on debt, so a debt read before a transaction is not the debt the transaction sees.
//!
//! The collateral's price has two sources. The `price_probe` guest answers the standard price
//! read with the price its signer stored: a test source, and nothing averages the price. With
//! [`Logos::deploy_priced`] and a window, it is upstream's averaging oracle ([`Average`]).

mod lot;

pub use lot::Lot;

use auction_engine_params::args::{CollateralArgs, EngineParamsArgs};
use borsh::BorshDeserialize as _;
use engine_core::{actors::config_actor, host::HostKind};
use lee::{AccountId, Actor};
use risk_core::EngineExtArgs;
use sdk::{
    Deployment, InitArgs, LiquidateArgs, Plan, SdkError,
    session::{
        Live, Res, Signer, clock, definition_plan, ensure_holding, env_account, holding_plan, plan,
    },
    upstream::{position_vault, stablecoin_definition, stablecoin_engine, surplus_holding},
    upstream_host_actors,
};
use stablecoin_core::{Engine, Message, Position, StablecoinState};
use twap_oracle_core::{OraclePrice, PriceReply};
use upstream_token_core::{Message as TokenMessage, TokenState};

use crate::{
    Average, PROBE_FIXED, RawBytes, Setup, WHALE_COLLATERAL,
    average::{Prices, Step},
    ray_to_q64,
};

/// The deployed programs a run needs.
#[derive(Debug, Clone, Copy)]
pub struct Programs {
    pub token: AccountId,
    pub engine: AccountId,
    /// The patched stablecoin; one instance, initialised by the run.
    pub stablecoin: AccountId,
    /// The `price_probe` guest, or upstream's averaging oracle.
    pub price: AccountId,
}

impl Programs {
    /// The four program accounts from the environment.
    ///
    /// # Errors
    /// If a variable is unset or not an account id.
    pub fn from_env() -> Res<Self> {
        Ok(Self {
            token: env_account("TOKEN_PROGRAM")?,
            engine: env_account("ENGINE_PROGRAM")?,
            stablecoin: env_account("STABLECOIN_PROGRAM")?,
            price: env_account("PRICE_PROGRAM")?,
        })
    }
}

/// One initialised stablecoin on the chain, its collateral token and its price source.
pub struct Logos {
    pub p: Programs,
    /// The stablecoin's admin, who sets its ratio and binds the liquidation engine.
    pub admin: Signer,
    /// The one account that can lift a freeze.
    pub freeze_authority: Signer,
    /// The price source's account; its signer publishes, or reports to the averaging oracle.
    pub price: Signer,
    /// The averaging oracle, if the price comes from it.
    pub average: Option<Average>,
    pub whale: Signer,
    pub collateral_def: AccountId,
    pub stable_def: AccountId,
}

/// A position's owner: the position lives on `key`'s account, its collateral comes from the holding
/// `collateral`, and its debt is minted to the holding `coins`.
#[derive(Clone)]
pub struct Borrower {
    pub key: Signer,
    pub collateral: Signer,
    pub coins: Signer,
}

impl Logos {
    /// Creates the collateral token, stores the first price (the redemption price) and initialises
    /// the stablecoin with `setup`.
    ///
    /// # Errors
    /// If the wallet does not hold the stablecoin's key, or a send fails.
    pub async fn deploy(live: &mut Live, p: Programs, setup: Setup) -> Res<Self> {
        Self::deploy_priced(live, p, setup, None).await
    }

    /// [`Logos::deploy`], with the price averaged over `window_ms` by upstream's oracle if that
    /// is set; the program `p.price` is then that oracle.
    ///
    /// # Errors
    /// As [`Logos::deploy`].
    pub async fn deploy_priced(
        live: &mut Live,
        p: Programs,
        setup: Setup,
        window_ms: Option<u64>,
    ) -> Res<Self> {
        let definition = live.signer("collateral-def");
        let program = live.wallet_signer(p.stablecoin)?;
        let price = live.signer("price");
        let s = Self {
            p,
            admin: live.signer("stable-admin"),
            freeze_authority: live.signer("stable-freeze"),
            average: window_ms.map(|window_ms| Average {
                program: p.price,
                source: price.account,
                window_ms,
            }),
            price,
            whale: live.signer("whale"),
            collateral_def: definition.account,
            stable_def: stablecoin_definition(p.stablecoin),
        };
        let supply = ("collateral", WHALE_COLLATERAL);
        let create = definition_plan(p.token, s.collateral_def, supply, None, s.whale.account)?;
        live.run("token: collateral def", &create).await?;
        let initialize = s.initialize_plan(program.account, setup)?;
        live.run("stablecoin: Initialize", &initialize).await?;
        if let Some(average) = s.average {
            let first = average.create(ray_to_q64(setup.redemption_ray));
            live.run("oracle: the first price", &step_plan(&first)?)
                .await?;
            let open = average.open(s.stable_def, s.collateral_def);
            live.run("oracle: open the window", &step_plan(&open)?)
                .await?;
        } else {
            s.publish(live, "price: at redemption", setup.redemption_ray)
                .await?;
        }
        Ok(s)
    }

    fn at(&self, account: AccountId) -> Actor {
        Actor::new(account, self.p.stablecoin)
    }

    fn at_token(&self, account: AccountId) -> Actor {
        Actor::new(account, self.p.token)
    }

    /// The stablecoin's engine actor: the auction engine's host.
    #[must_use]
    pub fn engine(&self) -> Actor {
        stablecoin_engine(self.p.stablecoin)
    }

    /// The price source: the oracle the stablecoin names.
    #[must_use]
    pub fn oracle(&self) -> Actor {
        let stored = Actor::new(self.price.account, self.p.price);
        self.average.map_or(stored, |average| average.price())
    }

    /// What the stablecoin's fee accrual reaches past its engine.
    fn accrual_actors(&self) -> [Actor; 3] {
        [
            clock(),
            self.at_token(self.stable_def),
            self.at_token(surplus_holding(self.p.stablecoin)),
        ]
    }

    /// `Initialize`, with the limits of [`crate::UpstreamWorld`]. The program's account is marked
    /// twice: for the stablecoin, and for the token, where it becomes the first, empty holding.
    fn initialize_plan(&self, program: AccountId, setup: Setup) -> Res<Plan> {
        let message = Message::Initialize {
            initial_admin_account_id: self.admin.account,
            freeze_authority_account_id: self.freeze_authority.account,
            token_program_id: self.p.token,
            collateral_definition_id: self.collateral_def,
            market_price_oracle_id: self.oracle().account_id,
            market_price_oracle_program_id: self.oracle().program_account_id,
            initial_stability_fee_per_millisecond: setup.fee_per_ms,
            initial_controller_proportional_gain: setup.proportional_gain,
            initial_controller_integral_gain: 0,
            initial_minimum_collateralization_ratio: setup.min_ratio_ray,
            minimum_milliseconds_between_rate_updates: 1_000,
            maximum_oracle_price_age_milliseconds: 3_600_000,
            initial_redemption_price: setup.redemption_ray,
            stablecoin_name: "Stable".to_owned(),
            minimum_debt_amount: 1,
            debt_ceiling: 1_000_000_000_000,
        };
        let (root, first) = (self.at(program), self.at_token(program));
        let actors = vec![
            root,
            self.at_token(self.stable_def),
            first,
            self.at_token(surplus_holding(self.p.stablecoin)),
            self.engine(),
            clock(),
        ];
        plan(root, actors, vec![root, first], vec![], &message)
    }

    /// The price source's signer stores a quote of `price_ray` collateral per coin, stamped with
    /// the time claim at the head.
    ///
    /// # Errors
    /// If the sequencer fails or the reply does not encode.
    pub async fn publish_plan(&self, live: &Live, price_ray: u128) -> Res<Plan> {
        let price = OraclePrice {
            base_asset: self.stable_def,
            quote_asset: self.collateral_def,
            price: ray_to_q64(price_ray),
            timestamp: live.claim_ms().await?,
            source_id: self.price.account,
            confidence_interval: 0,
        };
        let mut state = vec![PROBE_FIXED];
        state.extend_from_slice(&borsh::to_vec(&PriceReply { price })?);
        let oracle = self.oracle();
        plan(
            oracle,
            vec![oracle],
            vec![oracle],
            vec![],
            &RawBytes(&state),
        )
    }

    /// Sends [`Logos::publish_plan`]. On the averaging oracle the source reports `price_ray`, which
    /// is then recorded, and the average is published.
    ///
    /// # Errors
    /// If a send fails.
    pub async fn publish(&self, live: &mut Live, label: &str, price_ray: u128) -> Res<()> {
        if let Some(average) = self.average {
            for step in [
                average.report(ray_to_q64(price_ray)),
                average.record(),
                average.publish(),
            ] {
                live.run(label, &step_plan(&step)?).await?;
            }
            return Ok(());
        }
        let pl = self.publish_plan(live, price_ray).await?;
        live.run(label, &pl).await
    }

    /// `message` at the own account of `seat`, signed by it: an admin's or a freeze authority's
    /// message, which the stablecoin forwards to its engine.
    ///
    /// # Errors
    /// If the message does not encode.
    pub fn seat_plan(&self, seat: &Signer, message: &Message) -> Res<Plan> {
        let root = self.at(seat.account);
        plan(root, vec![root, self.engine()], vec![root], vec![], message)
    }

    /// The stablecoin's admin sets the minimum collateral ratio.
    ///
    /// # Errors
    /// If the send fails.
    pub async fn set_ratio(&self, live: &mut Live, ratio_ray: u128) -> Res<()> {
        let message = Message::SetMinimumCollateralizationRatio {
            new_ratio: ratio_ray,
        };
        let pl = self.seat_plan(&self.admin, &message)?;
        live.run("stablecoin: set minimum ratio", &pl).await
    }

    /// The freeze authority lifts a freeze.
    ///
    /// # Errors
    /// If the send fails.
    pub async fn unfreeze(&self, live: &mut Live) -> Res<()> {
        let pl = self.seat_plan(&self.freeze_authority, &Message::Unfreeze)?;
        live.run("stablecoin: Unfreeze", &pl).await
    }

    /// `Init` of the config `salt` against this stablecoin and `SetCollateral` of its collateral,
    /// signed by the engine's admin, then the stablecoin's admin binds that config as its
    /// liquidation engine (in place of any it had).
    ///
    /// # Errors
    /// If a send fails or the config does not load.
    pub async fn engine_up(
        &self,
        live: &mut Live,
        salt: u64,
        (params, collateral): (EngineParamsArgs, CollateralArgs),
        genesis: Option<engine_core::msg::ProtocolGenesis>,
        slack_ms: u64,
    ) -> Res<Deployment> {
        // An admin of its own per config: `Init` makes the admin's own token account the protocol
        // token's first holding, which it can be once.
        let admin = live.signer(&format!("engine-admin/{salt}"));
        let args = InitArgs {
            salt,
            params,
            host: self.engine(),
            token: self.p.token,
            stable_def: self.stable_def,
            oracle: self.oracle(),
            clock: clock(),
            slack_ms,
            ref_oracle: None,
            protocol_genesis: genesis,
            ext: EngineExtArgs::legacy(),
            clock_granularity_ms: live.clock_granularity_ms,
            host_kind: HostKind::UpstreamStablecoin,
        };
        let init = sdk::plan_init(self.p.engine, admin.account, args)?;
        live.run("engine: Init", &init).await?;
        let config = config_actor(self.p.engine, admin.account, salt);
        let snapshot = live.snapshot(&[config.account_id]).await?;
        let d = Deployment::load(&snapshot, self.p.engine, config.account_id)?;
        let set_at =
            |now_ms| sdk::plan_set_collateral(&d, self.collateral_def, collateral.clone(), now_ms);
        live.run_timed("engine: SetCollateral", slack_ms, set_at)
            .await?;
        let bind = Message::SetLiquidationEngine {
            liquidation_engine_account_id: config.account_id,
            liquidation_engine_program_id: config.program_account_id,
        };
        let pl = self.seat_plan(&self.admin, &bind)?;
        live.run("stablecoin: SetLiquidationEngine", &pl).await?;
        Ok(d)
    }

    // ── Positions ────────────────────────────────────────────────────────────────

    /// The borrower `label`'s three accounts, with nothing sent.
    pub fn borrower(live: &mut Live, label: &str) -> Borrower {
        Borrower {
            key: live.signer(label),
            collateral: live.signer(&format!("{label}/collateral")),
            coins: live.signer(&format!("{label}/coins")),
        }
    }

    /// `holder`'s own account becomes a holding of `definition`, if it is not one yet.
    ///
    /// # Errors
    /// If the send fails, or it holds something else.
    pub async fn ensure_holding(
        &self,
        live: &mut Live,
        holder: &Signer,
        definition: AccountId,
    ) -> Res<()> {
        ensure_holding(live, self.p.token, holder, definition).await
    }

    /// [`holding_plan`] on this stablecoin's token.
    ///
    /// # Errors
    /// If the message does not encode.
    pub fn holding_plan(&self, holder: AccountId, definition: AccountId) -> Res<Plan> {
        holding_plan(self.p.token, holder, definition)
    }

    /// `amount` from `from`'s own holding to the holding `to`, signed by `from`.
    ///
    /// # Errors
    /// If the message does not encode.
    pub fn transfer_plan(&self, from: &Signer, to: AccountId, amount: u128) -> Res<Plan> {
        let root = self.at_token(from.account);
        let message = TokenMessage::Transfer { to, amount };
        plan(
            root,
            vec![root, self.at_token(to)],
            vec![root],
            vec![],
            &message,
        )
    }

    /// `owner` opens its position with `collateral` from its collateral holding: both accounts
    /// sign, the position for itself and the holding for its debit.
    ///
    /// # Errors
    /// If the message does not encode.
    pub fn open_plan(&self, owner: &Borrower, collateral: u128) -> Res<Plan> {
        let (root, paid_from) = (
            self.at(owner.key.account),
            self.at_token(owner.collateral.account),
        );
        let message = Message::OpenPosition {
            collateral_holding: owner.collateral.account,
            initial_collateral_amount: collateral,
        };
        let actors = vec![
            root,
            self.engine(),
            self.at_token(position_vault(self.p.stablecoin, owner.key.account)),
            self.at_token(self.collateral_def),
            paid_from,
        ];
        plan(root, actors, vec![root, paid_from], vec![], &message)
    }

    /// `owner` borrows `amount`, minted to the holding `to`.
    ///
    /// # Errors
    /// If the message does not encode.
    pub fn generate_plan(&self, owner: &Borrower, amount: u128, to: AccountId) -> Res<Plan> {
        let root = self.at(owner.key.account);
        let mut actors = vec![root, self.engine()];
        actors.extend(self.accrual_actors());
        actors.push(self.at_token(to));
        let message = Message::GenerateDebt { to, amount };
        plan(root, actors, vec![root], vec![], &message)
    }

    /// The borrower `label` gets `collateral` from the whale, opens a position with it and borrows
    /// `debt`, minted to its own coin holding.
    ///
    /// # Errors
    /// If a send fails.
    pub async fn open_position(
        &self,
        live: &mut Live,
        label: &str,
        collateral: u128,
        debt: u128,
    ) -> Res<Borrower> {
        let owner = Self::borrower(live, label);
        self.ensure_holding(live, &owner.collateral, self.collateral_def)
            .await?;
        self.ensure_holding(live, &owner.coins, self.stable_def)
            .await?;
        self.open_position_paying(live, &owner, (collateral, debt), owner.coins.account)
            .await?;
        Ok(owner)
    }

    /// [`Logos::open_position`] of `owner`, whose collateral holding exists, with the debt minted to
    /// the stablecoin holding `to`.
    ///
    /// # Errors
    /// If a send fails.
    pub async fn open_position_paying(
        &self,
        live: &mut Live,
        owner: &Borrower,
        (collateral, debt): (u128, u128),
        to: AccountId,
    ) -> Res<()> {
        let fund = self.transfer_plan(&self.whale, owner.collateral.account, collateral)?;
        live.run("token: fund owner", &fund).await?;
        let open = self.open_plan(owner, collateral)?;
        live.run("stablecoin: OpenPosition", &open).await?;
        let generate = self.generate_plan(owner, debt, to)?;
        live.run("stablecoin: GenerateDebt", &generate).await
    }

    /// `Liquidate` of `owner`'s position as auction `nonce`, by `keeper`, whose own account is the
    /// collateral holding its reward is paid to.
    ///
    /// # Errors
    /// If the message does not encode.
    pub fn liquidate_plan(
        &self,
        d: &Deployment,
        (keeper, owner): (AccountId, AccountId),
        nonce: u64,
        now_ms: u64,
    ) -> Result<Plan, SdkError> {
        let args = LiquidateArgs {
            keeper,
            collateral_def: self.collateral_def,
            position: owner,
            nonce,
            now_ms,
        };
        sdk::plan_liquidate(d, &args, &upstream_host_actors(d, owner))
    }

    // ── Reading the chain ────────────────────────────────────────────────────────

    /// What the averaging oracle's actors hold.
    ///
    /// # Errors
    /// If the sequencer fails, or the price does not come from an average.
    pub async fn prices(&self, live: &Live) -> Res<Prices> {
        let average = self.average.ok_or("the price is not an average")?;
        let mut states = Vec::new();
        for actor in [average.tick(), average.observations(), average.price()] {
            states.push(live.raw_state(actor).await?.unwrap_or_default());
        }
        Ok(Prices::decode(&states).ok_or("the oracle's actors hold something else")?)
    }

    async fn stable_state(&self, live: &Live, actor: Actor) -> Res<Option<StablecoinState>> {
        let Some(bytes) = live
            .raw_state(actor)
            .await?
            .filter(|bytes| !bytes.is_empty())
        else {
            return Ok(None);
        };
        Ok(Some(StablecoinState::try_from_slice(&bytes)?))
    }

    /// The stablecoin's engine state, decoded by upstream's own crate.
    ///
    /// # Errors
    /// If the sequencer fails or the stablecoin is not initialised.
    pub async fn engine_state(&self, live: &Live) -> Res<Engine> {
        match self.stable_state(live, self.engine()).await? {
            Some(StablecoinState::Engine(engine)) => Ok(engine),
            _ => Err("the stablecoin has no engine state".into()),
        }
    }

    /// The position on `owner`'s account.
    ///
    /// # Errors
    /// If the sequencer fails or there is none.
    pub async fn position(&self, live: &Live, owner: AccountId) -> Res<Position> {
        match self.stable_state(live, self.at(owner)).await? {
            Some(StablecoinState::Position(position)) => Ok(position),
            _ => Err(format!("{owner} has no position").into()),
        }
    }

    /// The stablecoin's supply.
    ///
    /// # Errors
    /// If the sequencer fails or there is no definition.
    pub async fn supply(&self, live: &Live) -> Res<u128> {
        let definition = self.at_token(self.stable_def);
        match live
            .state(definition, "stablecoin definition", TokenState::decode)
            .await?
        {
            TokenState::Definition(definition) => Ok(definition.total_supply),
            TokenState::Holding(_) => Err("the stablecoin definition is a holding".into()),
        }
    }

    /// The balance of the stablecoin holding `account`.
    ///
    /// # Errors
    /// If the sequencer fails or it holds something else.
    pub async fn coins(&self, live: &Live, account: AccountId) -> Res<u128> {
        live.balance(self.at_token(account), self.stable_def).await
    }

    /// The balance of the collateral holding `account`.
    ///
    /// # Errors
    /// As [`Logos::coins`].
    pub async fn collateral(&self, live: &Live, account: AccountId) -> Res<u128> {
        live.balance(self.at_token(account), self.collateral_def)
            .await
    }

    /// The fees the stablecoin has minted to its surplus holding.
    ///
    /// # Errors
    /// As [`Logos::coins`].
    pub async fn fees_minted(&self, live: &Live) -> Res<u128> {
        self.coins(live, surplus_holding(self.p.stablecoin)).await
    }
}

/// The plan of a message to the averaging oracle.
///
/// # Errors
/// If the message does not encode.
pub fn step_plan(step: &Step) -> Res<Plan> {
    let marks = if step.signed { vec![step.root] } else { vec![] };
    plan(step.root, step.actors.clone(), marks, vec![], &step.message)
}

/// The averaging window from `LOGOS_AVERAGE_WINDOW_MS`, if the price is to be an average.
///
/// # Errors
/// If it is set to something that is not a number.
pub fn average_window_from_env() -> Res<Option<u64>> {
    match std::env::var("LOGOS_AVERAGE_WINDOW_MS") {
        Ok(value) => {
            let ms = value.parse();
            Ok(Some(ms.map_err(|err| {
                format!("LOGOS_AVERAGE_WINDOW_MS: {err}")
            })?))
        }
        Err(_) => Ok(None),
    }
}

/// Checks that `plan` would revert on the live state now, and that the reason names `reason`.
/// Nothing is sent.
///
/// # Errors
/// If it would apply, or revert for another reason, or the sequencer fails.
pub async fn expect_refused(live: &Live, what: &str, plan: &Plan, reason: &str) -> Res<()> {
    match sdk::simulate(&live.client, live.wallet(), plan, live.payer).await {
        Err(SdkError::WouldRevert(why)) if why.contains(reason) => {
            println!("refused as it should be: {what} ({reason})");
            Ok(())
        }
        Err(err) => Err(format!("{what}: expected \"{reason}\", got {err}").into()),
        Ok(_) => Err(format!("{what}: expected \"{reason}\", and it would apply").into()),
    }
}

/// `Ok` if `holds`, else an error naming `what`.
///
/// # Errors
/// If `holds` is false.
pub fn check(holds: bool, what: &str) -> Res<()> {
    if holds {
        Ok(())
    } else {
        Err(format!("the chain disagrees: {what}").into())
    }
}
