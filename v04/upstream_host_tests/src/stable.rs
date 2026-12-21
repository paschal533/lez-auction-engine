//! Upstream's stablecoin on the [`UpstreamWorld`]: `Initialize`, the admin's seat messages, the
//! binding of a liquidation engine, positions and debt. Every message is upstream's own
//! `stablecoin_core::Message`, and each transaction declares the actors upstream's integration
//! tests declare for it.

use harness::{Chain, Key};
use lee::{AccountId, Actor};
use stablecoin_core::{
    Engine, Message, Position, StablecoinState, compute_engine_pda, compute_position_vault_pda,
    compute_stablecoin_definition_pda, compute_surplus_holding_pda,
};

use crate::{RAY, Sent, Setup, UpstreamWorld, funded};

/// One installed instance of the stablecoin program: its account (the program's address, which
/// signs `Initialize`), its admin and its freeze authority.
#[derive(Clone)]
pub struct Stable {
    /// The program `S`.
    pub program: AccountId,
    pub program_key: Key,
    pub admin: AccountId,
    pub admin_key: Key,
    pub freeze_key: Key,
    /// The token program its tokens live in.
    pub token: AccountId,
}

impl Stable {
    /// The instance installed at `label`'s account, with the admin `"{label}/admin"` and the
    /// freeze authority `"{label}/freeze"`.
    pub(crate) fn new(chain: &mut Chain, label: &str, token: AccountId) -> Self {
        // Never `funded`: the program's account holds the program.
        let (program_key, program) = chain.key(label);
        let (admin_key, admin) = funded(chain, &format!("{label}/admin"));
        let (freeze_key, _) = funded(chain, &format!("{label}/freeze"));
        Self {
            program,
            program_key,
            admin,
            admin_key,
            freeze_key,
            token,
        }
    }

    /// `account`'s actor of this stablecoin.
    #[must_use]
    pub fn at(&self, account: AccountId) -> Actor {
        Actor::new(account, self.program)
    }

    /// The stablecoin's engine actor: what the auction engine's config names as its host.
    #[must_use]
    pub fn engine(&self) -> Actor {
        self.at(compute_engine_pda(self.program))
    }

    /// The stablecoin's token definition.
    #[must_use]
    pub fn definition(&self) -> AccountId {
        compute_stablecoin_definition_pda(self.program)
    }

    /// The surplus holding accrued fees are minted to.
    #[must_use]
    pub fn surplus(&self) -> AccountId {
        compute_surplus_holding_pda(self.program)
    }

    /// The collateral vault of `owner`'s position.
    #[must_use]
    pub fn vault(&self, owner: AccountId) -> AccountId {
        compute_position_vault_pda(self.program, owner)
    }

    fn token_at(&self, account: AccountId) -> Actor {
        Actor::new(account, self.token)
    }

    /// The actors an accrual reaches past the engine: the clock `clock` and, for the fee mint,
    /// the definition and the surplus holding.
    #[must_use]
    pub fn accrual_actors(&self, clock: Actor) -> [Actor; 3] {
        [
            clock,
            self.token_at(self.definition()),
            self.token_at(self.surplus()),
        ]
    }
}

/// A position's owner: the position lives on `account`; its collateral comes from the holding
/// on `collateral`'s account and its debt is minted to the holding on `coins`'s account.
#[derive(Clone)]
pub struct Owner {
    pub key: Key,
    pub account: AccountId,
    pub collateral_key: Key,
    pub collateral: AccountId,
    pub coins_key: Key,
    pub coins: AccountId,
}

impl UpstreamWorld {
    /// `Initialize` of `stable` at its program account, signed by it, with the world's price
    /// actor as its market price oracle.
    pub fn initialize_stable(&mut self, stable: &Stable, setup: Setup) -> Sent {
        let initialize = Message::Initialize {
            initial_admin_account_id: stable.admin,
            freeze_authority_account_id: stable.freeze_key.account(),
            token_program_id: self.token,
            collateral_definition_id: self.collateral_def,
            market_price_oracle_id: self.oracle.account_id,
            market_price_oracle_program_id: self.oracle.program_account_id,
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
        let root = stable.at(stable.program);
        let actors = [
            root,
            self.at_token(stable.definition()),
            self.at_token(stable.program),
            self.at_token(stable.surplus()),
            stable.engine(),
            self.chain.clock(),
        ];
        self.chain
            .send(root, &actors, &[&stable.program_key], &initialize)
    }

    /// A message at `seat`'s own account of `stable`, signed by it, forwarded to the engine. The
    /// fee setter accrues first (the clock and the fee mint).
    pub fn seat(&mut self, stable: &Stable, seat: &Key, message: &Message) -> Sent {
        let root = stable.at(seat.account());
        let mut actors = vec![root, stable.engine()];
        if matches!(message, Message::SetStabilityFeePerMillisecond { .. }) {
            actors.extend(stable.accrual_actors(self.chain.clock()));
        }
        self.chain.send(root, &actors, &[seat], message)
    }

    /// `stable`'s admin sends `message`.
    pub fn stable_admin(&mut self, stable: &Stable, message: &Message) -> Sent {
        let key = stable.admin_key.clone();
        self.seat(stable, &key, message)
    }

    /// `stable`'s admin binds `actor` as the liquidation engine.
    pub fn bind(&mut self, stable: &Stable, actor: Actor) -> Sent {
        self.stable_admin(
            stable,
            &Message::SetLiquidationEngine {
                liquidation_engine_account_id: actor.account_id,
                liquidation_engine_program_id: actor.program_account_id,
            },
        )
    }

    /// The admin of the world's stablecoin sets the minimum ratio to `ratio_ray`: upstream's own
    /// way to make a position unhealthy.
    pub fn set_ratio(&mut self, ratio_ray: u128) {
        let stable = self.stable.clone();
        self.stable_admin(
            &stable,
            &Message::SetMinimumCollateralizationRatio {
                new_ratio: ratio_ray,
            },
        )
        .expect("the admin sets the ratio");
    }

    /// The ratio at which every position the tests open is unhealthy: 4.
    pub fn raise_ratio(&mut self) {
        self.set_ratio(RAY.saturating_mul(4));
    }

    /// The permissionless `UpdateRedemptionRate` poke at the world's stablecoin.
    pub fn update_redemption_rate(&mut self) -> Sent {
        let root = self.stable.engine();
        let actors = [root, self.chain.clock(), self.oracle];
        self.chain
            .send(root, &actors, &[], &Message::UpdateRedemptionRate)
    }

    /// A fresh owner `label` of `stable`: a collateral holding funded with `collateral` by the
    /// whale and an empty holding of `stable`'s coin.
    pub fn owner_in(&mut self, stable: &Stable, label: &str, collateral: u128) -> Owner {
        let (key, account) = self.signer(label);
        let (collateral_key, collateral_holding) = self.signer(&format!("{label}/collateral"));
        let (coins_key, coins) = self.signer(&format!("{label}/coins"));
        self.initialize_holding(&collateral_key, self.collateral_def);
        self.initialize_holding(&coins_key, stable.definition());
        let whale = self.whale_key.clone();
        self.transfer(&whale, collateral_holding, collateral)
            .expect("the whale funds the owner");
        Owner {
            key,
            account,
            collateral_key,
            collateral: collateral_holding,
            coins_key,
            coins,
        }
    }

    /// `owner` opens a position of `stable` with `collateral`.
    pub fn open_in(&mut self, stable: &Stable, owner: &Owner, collateral: u128) -> Sent {
        let root = stable.at(owner.account);
        let actors = [
            root,
            stable.engine(),
            self.at_token(stable.vault(owner.account)),
            self.at_token(self.collateral_def),
            self.at_token(owner.collateral),
        ];
        let open = Message::OpenPosition {
            collateral_holding: owner.collateral,
            initial_collateral_amount: collateral,
        };
        self.chain
            .send(root, &actors, &[&owner.key, &owner.collateral_key], &open)
    }

    /// `owner` generates `amount` of `stable`'s debt, minted to the holding `to`.
    pub fn generate_in(
        &mut self,
        stable: &Stable,
        owner: &Owner,
        amount: u128,
        to: AccountId,
    ) -> Sent {
        let root = stable.at(owner.account);
        let mut actors = vec![root, stable.engine()];
        actors.extend(stable.accrual_actors(self.chain.clock()));
        actors.push(self.at_token(to));
        self.chain.send(
            root,
            &actors,
            &[&owner.key],
            &Message::GenerateDebt { to, amount },
        )
    }

    /// A fresh owner `label` of the world's stablecoin with a position of `collateral` and
    /// `debt`, the debt minted to its own coin holding.
    pub fn open_position(&mut self, label: &str, collateral: u128, debt: u128) -> Owner {
        let stable = self.stable.clone();
        let owner = self.owner_in(&stable, label, collateral);
        self.open_in(&stable, &owner, collateral)
            .expect("the position opens");
        self.generate_in(&stable, &owner, debt, owner.coins)
            .expect("the debt is generated");
        owner
    }

    /// The state of `stable`'s actor on `account`.
    #[must_use]
    pub fn stable_state(&self, stable: &Stable, account: AccountId) -> Option<StablecoinState> {
        let bytes = self.chain.raw_state(stable.at(account))?;
        StablecoinState::decode(&bytes)
    }

    /// The engine state of the world's stablecoin, decoded by upstream's own crate.
    ///
    /// # Panics
    /// If the stablecoin is not initialised.
    #[must_use]
    pub fn stable_engine(&self) -> Engine {
        match self.stable_state(&self.stable, self.stable.engine().account_id) {
            Some(StablecoinState::Engine(engine)) => engine,
            other => panic!("expected the stablecoin's engine, got {other:?}"),
        }
    }

    /// `owner`'s position of the world's stablecoin, if it has one.
    #[must_use]
    pub fn position(&self, owner: AccountId) -> Option<Position> {
        match self.stable_state(&self.stable, owner) {
            Some(StablecoinState::Position(position)) => Some(position),
            Some(StablecoinState::Engine(_)) | None => None,
        }
    }
}
