//! Plans: the root actor, declared actors, signers, admission evidence and message bytes of one
//! engine instruction, built from `engine_core::actors` and the deployment read from state.
//!
//! Token actors (ADR-089, Plan 16): the engine runs on upstream's token, where one account holds
//! one definition and the holding is the account's own token actor `(account, T)`
//! ([`Deployment::holding`]). A plan declares the holding that pays (its account signs), every
//! holding the run credits, the definition a burn, a mint or an initialisation asks, and the
//! engine's own holdings (buffer, protocol sink, vaults). Every recipient a plan names (a bid's
//! `collateral_to`, a claim's `to`, a take's `pay_to`, the keeper of a liquidation) is a *holding
//! account* that already holds the right definition: the token does not create a holding on its
//! first credit, and a credit to an account that holds nothing, or another definition, fails the
//! whole transaction. A recipient the plan did not declare is refused at settlement
//! (`UnboundAsyncDestination`), which simulation does not see: the token's credit is an async
//! message.
//!
//! Evidence rule (settlement admits signers ∪ accounts that exist ∪ accounts a message's PDA seed
//! grants ∪ accounts proven public by evidence): no plan in this module carries evidence (the
//! timed system plans in [`crate::system`] carry the caller-supplied evidence for an absent
//! reference-oracle account). The engine's holdings sit at PDAs its own seeds grant on the
//! messages that initialise or debit them; the buffer and the protocol sink exist from `Init` on;
//! engine actors written by their own seed-granted messages need none (S9). No plan here touches
//! a fresh non-signer plain account, so none here carries `PublicAccountEvidence::Key`.
//!
//! Authority (ruling R13-9, least privilege): a plan marks [`Authority::Signer`] only on its
//! signer's engine proxy `(signer, E)` (the root of an admin, keeper or owner instruction) and, for
//! a payer whose tokens the engine debits, on that payer's token actor `(payer, T)`; `Init` also
//! marks the holding the protocol token's first supply is written to, whose account signs too;
//! every other declared actor is [`Authority::None`]. A root holds a grant only over the actors
//! marked `Signer`, and LEZ refuses a `Signer` mark on an account that does not sign, so a plan
//! marks only its own signers' actors. Fee payment is separate: LEZ reserves the fee from the declared
//! payer in its own settlement invocation, authorised by the fee declaration and the payer's
//! signature, never by a mark on the plan's actors.
//!
//! Time claims (ruling R13-1): the engine reads the clock rounded down to the config's
//! `clock_granularity_ms` `g` and accepts a claim `now_ms` iff `now_ms <= r` and
//! `r + (g - 1) <= now_ms + slack_ms`, where `r` is the rounded reading of the previous block's
//! time. A claim `c` = [`rounded_claim_ms`] of a clock reading at or before that block satisfies
//! `c <= r`, and is accepted iff `r - c <= slack_ms - g + 1` (ADR-083): at `g = 1` the
//! full slack, at `g = slack_ms / 2` at most one rounding boundary crossed (an inclusion lag of
//! `g + 1` ms can already be refused in the worst case).

use auction_engine_params::args::{CollateralArgs, EngineParamsArgs};
use engine_core::{
    actors::{
        accounting_actor, auction_actor, buffer_holding, collateral_actor, config_actor,
        debt_actor, protocol_def, protocol_sink_holding, record_actor, surplus_actor,
        surplus_vault_holding, vault_holding,
    },
    host::HostKind,
    msg::{EngineMsg, ProtocolGenesis},
    state::ConfigState,
};
use lee::{AccountId, Actor, Authority, PublicAccountEvidence};
use risk_core::{EngineExtArgs, RiskArgs};
use token_core::holding_actor;

use crate::{SdkError, simulate::StateSource};

/// One engine instruction ready to simulate and send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The actor the root message is delivered to.
    pub root: Actor,
    /// Every actor the conversation touches, the root first.
    pub actors: Vec<Actor>,
    /// The declared actors marked [`Authority::Signer`] (ruling R13-9), each at an account in
    /// [`Plan::signers`]; a mark on an actor that is not declared marks nothing.
    pub signer_marks: Vec<Actor>,
    /// The accounts that must sign besides the fee payer.
    pub signers: Vec<AccountId>,
    /// Admission evidence for fresh accounts settlement would otherwise not admit.
    pub evidence: Vec<PublicAccountEvidence>,
    /// The borsh encoding of the root [`EngineMsg`].
    pub message: Vec<u8>,
}

impl Plan {
    pub(crate) fn new(
        root: Actor,
        actors: Vec<Actor>,
        authority: Marks,
        evidence: Vec<PublicAccountEvidence>,
        msg: &EngineMsg,
    ) -> Result<Self, SdkError> {
        let message = borsh::to_vec(msg).map_err(|err| SdkError::Encode(err.to_string()))?;
        let (signers, signer_marks) = authority.split();
        Ok(Self {
            root,
            actors,
            signer_marks,
            signers,
            evidence,
            message,
        })
    }

    /// Every declared actor with its authority, in declaration order: [`Authority::Signer`]
    /// exactly on [`Plan::signer_marks`], [`Authority::None`] on the rest.
    #[must_use]
    pub fn actors(&self) -> Vec<(Actor, Authority)> {
        self.actors
            .iter()
            .map(|actor| {
                let authority = if self.signer_marks.contains(actor) {
                    Authority::Signer
                } else {
                    Authority::None
                };
                (*actor, authority)
            })
            .collect()
    }
}

/// Who signs an engine plan and which of its actors it marks [`Authority::Signer`] (R13-9).
pub(crate) enum Marks {
    /// Permissionless: no signer besides the fee payer, nothing marked.
    Nobody,
    /// The proxy's account signs; the plan marks the proxy `(signer, E)`, its root.
    Proxy(Actor),
    /// The payer's account signs; the plan marks its token actor `(payer, T)`, the one actor the
    /// engine forwards the payer's grant to for the token debit.
    Payer(Actor),
    /// `Init`: the admin's account signs and the plan marks its proxy; the account that receives
    /// the protocol token's first supply signs too (once, if it is the admin itself) and the plan
    /// marks its token actor `holding`, which the token writes only if it authorises.
    Init { proxy: Actor, holding: Actor },
}

impl Marks {
    /// The signers and the marked actors.
    fn split(self) -> (Vec<AccountId>, Vec<Actor>) {
        match self {
            Self::Nobody => (Vec::new(), Vec::new()),
            Self::Proxy(actor) | Self::Payer(actor) => (vec![actor.account_id], vec![actor]),
            Self::Init { proxy, holding } => {
                let mut signers = vec![proxy.account_id];
                if holding.account_id != proxy.account_id {
                    signers.push(holding.account_id);
                }
                (signers, vec![proxy, holding])
            }
        }
    }
}

/// The clock granularity the SDK recommends for any `slack_ms`: 1 ms. It lies in the engine's
/// `1..=slack_ms + 1` for every slack.
///
/// A claim `c` is accepted while the engine's reading `r` satisfies `r - c <= slack_ms - g + 1`
/// (ADR-083). No private transaction reads the clock (a private bid is a deshield, an ordinary
/// public bid and a reshield, ADR-087), so nothing needs a coarse step to stay valid while it is
/// proved; a fine step (`g = 1`) tolerates the whole slack.
#[must_use]
pub const fn recommended_clock_granularity(_slack_ms: u64) -> u64 {
    1
}

/// The time claim for the clock reading `reading_ms`: the reading rounded down to
/// `clock_granularity_ms`, as the engine reads the clock (ruling R13-1). A granularity of 0,
/// which the engine's config refuses, leaves the reading as it is.
#[must_use]
pub const fn rounded_claim_ms(reading_ms: u64, clock_granularity_ms: u64) -> u64 {
    match reading_ms.checked_rem(clock_granularity_ms) {
        Some(rest) => reading_ms.saturating_sub(rest),
        None => reading_ms,
    }
}

/// An initialised engine configuration as its config actor records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deployment {
    /// The engine program `E`.
    pub engine: AccountId,
    /// The config actor `K = config_actor(E, admin, salt)`.
    pub config: Actor,
    pub admin: AccountId,
    pub salt: u64,
    /// The bound host actor: on the mock kind its params actor, on upstream's kind the
    /// stablecoin's engine actor ([`crate::upstream::stablecoin_engine`]).
    pub host: Actor,
    /// Which program the host is, as the config recorded it at `Init`.
    pub host_kind: HostKind,
    /// The token program `T`.
    pub token: AccountId,
    pub stable_def: AccountId,
    pub oracle: Actor,
    pub clock: Actor,
    /// `accounting_actor(E, config)`.
    pub accounting: Actor,
    /// The protocol token's definition `protocol_def(E, config)` (the config names it only while
    /// the protocol token is enabled).
    pub protocol_def: AccountId,
    /// The reference oracle the config names, if any.
    pub ref_oracle: Option<Actor>,
    /// Admission evidence for the reference oracle's account, attached by the timed system plans
    /// while that account is absent (it then reads as unpublished: the admin price). An oracle
    /// sits at a key account, so this is `Key(public key)`, which the chain does not record: the
    /// caller supplies it ([`Deployment::with_ref_oracle_evidence`]). `None` after
    /// [`Deployment::load`].
    pub ref_oracle_evidence: Option<PublicAccountEvidence>,
}

impl Deployment {
    /// Reads the config state at `(config, engine)` from `source`.
    ///
    /// # Errors
    /// [`SdkError::MissingState`] if the config is absent, does not decode, or is not the config
    /// actor its own admin and salt derive.
    pub fn load(
        source: &impl StateSource,
        engine: AccountId,
        config: AccountId,
    ) -> Result<Self, SdkError> {
        let actor = Actor::new(config, engine);
        let bytes = source
            .actor_state(actor)
            .ok_or_else(|| SdkError::MissingState(format!("no engine config at {config}")))?;
        let state = ConfigState::decode(&bytes)
            .ok_or_else(|| SdkError::MissingState(format!("{config} holds no engine config")))?;
        if config_actor(engine, state.admin, state.salt) != actor {
            return Err(SdkError::MissingState(format!(
                "{config} is not the config of its admin and salt"
            )));
        }
        Ok(Self {
            engine,
            config: actor,
            admin: state.admin,
            salt: state.salt,
            host: state.host,
            host_kind: state.host_kind,
            token: state.token,
            stable_def: state.stablecoin_definition_id,
            oracle: state.oracle,
            clock: state.clock,
            accounting: accounting_actor(engine, config),
            protocol_def: protocol_def(engine, config),
            ref_oracle: state.protocol_token_oracle,
            ref_oracle_evidence: None,
        })
    }

    /// This deployment with `evidence` for its reference oracle's account (see
    /// [`Deployment::ref_oracle_evidence`]).
    #[must_use]
    pub fn with_ref_oracle_evidence(self, evidence: PublicAccountEvidence) -> Self {
        Self {
            ref_oracle_evidence: Some(evidence),
            ..self
        }
    }

    /// The collateral actor of `collateral_def`.
    #[must_use]
    pub fn collateral(&self, collateral_def: AccountId) -> Actor {
        collateral_actor(self.engine, self.config.account_id, collateral_def)
    }

    /// The auction `nonce` of `position`.
    #[must_use]
    pub fn auction(&self, position: AccountId, nonce: u64) -> Actor {
        auction_actor(self.engine, self.config.account_id, position, nonce)
    }

    /// The vault of auction `nonce` of `position`: the collateral holding itself, which the
    /// engine initialises at `Liquidate`.
    #[must_use]
    pub fn vault(&self, position: AccountId, nonce: u64) -> Actor {
        let auction = self.auction(position, nonce).account_id;
        vault_holding(self.engine, self.token, auction)
    }

    /// The surplus buffer: the stablecoin holding itself, which the engine initialises at `Init`.
    #[must_use]
    pub fn buffer(&self) -> Actor {
        buffer_holding(self.engine, self.token, self.config.account_id)
    }

    /// The surplus auction `surplus_actor(E, config, nonce)`.
    #[must_use]
    pub fn surplus(&self, nonce: u64) -> Actor {
        surplus_actor(self.engine, self.config.account_id, nonce)
    }

    /// The surplus auction `nonce`'s vault: the stablecoin holding itself, which the engine
    /// initialises at `StartSurplus`.
    #[must_use]
    pub fn surplus_vault(&self, nonce: u64) -> Actor {
        surplus_vault_holding(self.engine, self.token, self.surplus(nonce).account_id)
    }

    /// The debt auction `debt_actor(E, config, nonce)`.
    #[must_use]
    pub fn debt(&self, nonce: u64) -> Actor {
        debt_actor(self.engine, self.config.account_id, nonce)
    }

    /// `account`'s own token actor `(account, T)`: on upstream's token the holding itself, of
    /// the one definition the account holds (or the definition's own actor).
    #[must_use]
    pub fn holding(&self, account: AccountId) -> Actor {
        Actor::new(account, self.token)
    }

    /// The protocol sink: the engine's protocol-token holding, into which a surplus take's
    /// payment is pulled and burnt.
    #[must_use]
    pub fn protocol_sink(&self) -> Actor {
        protocol_sink_holding(self.engine, self.token, self.config.account_id)
    }

    /// The protocol token's mint authority: the config's own token actor `(K, T)`, through which
    /// a debt take mints. It keeps no state.
    #[must_use]
    pub fn mint_authority(&self) -> Actor {
        Actor::new(self.config.account_id, self.token)
    }

    /// `owner`'s holding of `definition` on *our* token, `holding_actor(T, owner, definition)`
    /// (ADR-062). Used only by the private path ([`crate::private`]); it names nothing on
    /// upstream's token, which the engine runs on (Plan 16 step 7).
    #[must_use]
    pub fn holding_of(&self, owner: AccountId, definition: AccountId) -> Actor {
        holding_actor(self.token, owner, definition)
    }

    /// The signer's proxy `(signer, E)`.
    #[must_use]
    pub fn proxy(&self, signer: AccountId) -> Actor {
        Actor::new(signer, self.engine)
    }
}

/// The fields of `Init` (the config does not exist yet, so nothing is read from state).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitArgs {
    pub salt: u64,
    pub params: EngineParamsArgs,
    pub host: Actor,
    pub token: AccountId,
    pub stable_def: AccountId,
    pub oracle: Actor,
    pub clock: Actor,
    pub slack_ms: u64,
    /// The reference oracle, present iff `params.ref_oracle_enabled`.
    pub ref_oracle: Option<Actor>,
    /// The protocol token's genesis supply and recipient, if any. The recipient's own account
    /// becomes the protocol holding: it must hold nothing under the token program, and it signs.
    pub protocol_genesis: Option<ProtocolGenesis>,
    /// The engine's reference-oracle and relist parameters (Plan 10, R10-1).
    pub ext: EngineExtArgs,
    /// The step the engine reads the clock in, ms (ruling R13-2), in `1..=slack_ms + 1`; see
    /// [`recommended_clock_granularity`].
    pub clock_granularity_ms: u64,
    /// Which program `host` is. The config keeps it for its life, and `Init` is refused unless
    /// the host and the oracle answer as that kind. On [`HostKind::UpstreamStablecoin`] the
    /// other fields are those [`crate::upstream`] describes, and `clock` must be the chain's
    /// clock actor.
    pub host_kind: HostKind,
}

/// The keeper's `Liquidate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiquidateArgs {
    /// Signs; its own account is the collateral holding the keeper reward is paid to.
    pub keeper: AccountId,
    pub collateral_def: AccountId,
    pub position: AccountId,
    /// The expected auction number.
    pub nonce: u64,
    /// The clock claim, ms.
    pub now_ms: u64,
}

/// A bidder's `Bid`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BidArgs {
    /// The stablecoin holding account that pays the charge, and signs.
    pub bidder: AccountId,
    /// The collateral holding account that is paid; it must already hold the collateral
    /// definition, and is never the bidder (one account holds one definition).
    pub collateral_to: AccountId,
    pub collateral_def: AccountId,
    pub position: AccountId,
    pub nonce: u64,
    pub max_debt_in: u128,
    pub min_collateral_out: u128,
    /// The clock claim, ms.
    pub now_ms: u64,
}

/// `Init` at the admin's proxy `(admin, E)`: proxy, config, oracle, host params (whose parameters
/// the config checks, ADR-065), accounting, the protocol definition `(protocol_def(E, K), T)`,
/// the holding its first supply is written to, the stablecoin definition (the buffer's
/// initialisation asks it), the buffer and the protocol sink.
///
/// The first holding is the genesis recipient's own account, or with no genesis the admin's
/// (left an empty protocol holding). It must hold nothing under the token program. Its account
/// signs beside the admin, and the plan marks its token actor beside the admin's proxy.
///
/// # Errors
/// [`SdkError::Encode`] if the message does not encode.
pub fn plan_init(engine: AccountId, admin: AccountId, args: InitArgs) -> Result<Plan, SdkError> {
    let config = config_actor(engine, admin, args.salt);
    let accounting = accounting_actor(engine, config.account_id);
    let proxy = Actor::new(admin, engine);
    let definition = protocol_def(engine, config.account_id);
    let first = args.protocol_genesis.map_or(admin, |genesis| genesis.to);
    let holding = Actor::new(first, args.token);
    let actors = vec![
        proxy,
        config,
        args.oracle,
        args.host,
        accounting,
        Actor::new(definition, args.token),
        holding,
        Actor::new(args.stable_def, args.token),
        buffer_holding(engine, args.token, config.account_id),
        protocol_sink_holding(engine, args.token, config.account_id),
    ];
    let msg = EngineMsg::Init {
        salt: args.salt,
        params: Box::new(args.params),
        host: args.host,
        token: args.token,
        stable_def: args.stable_def,
        oracle: args.oracle,
        clock: args.clock,
        slack_ms: args.slack_ms,
        ref_oracle: args.ref_oracle,
        protocol_genesis: args.protocol_genesis,
        ext: Box::new(args.ext),
        clock_granularity_ms: args.clock_granularity_ms,
        host_kind: args.host_kind,
    };
    let marks = Marks::Init { proxy, holding };
    Plan::new(proxy, actors, marks, Vec::new(), &msg)
}

/// `SetCollateral` at the admin's proxy, signed by the admin: proxy, config, collateral actor,
/// and what the collateral actor observes (host params, oracle, clock).
///
/// Sends the legacy (Tier 2 off) risk parameters; see [`plan_set_collateral_with`].
///
/// # Errors
/// [`SdkError::Encode`] if the message does not encode.
pub fn plan_set_collateral(
    d: &Deployment,
    collateral_def: AccountId,
    args: CollateralArgs,
    now_ms: u64,
) -> Result<Plan, SdkError> {
    plan_set_collateral_with(d, collateral_def, args, RiskArgs::legacy(), now_ms)
}

/// [`plan_set_collateral`] with the type's Tier 2 risk parameters `risk` (ADR-082); the same
/// actors and signer.
///
/// # Errors
/// [`SdkError::Encode`] if the message does not encode.
pub fn plan_set_collateral_with(
    d: &Deployment,
    collateral_def: AccountId,
    args: CollateralArgs,
    risk: RiskArgs,
    now_ms: u64,
) -> Result<Plan, SdkError> {
    let proxy = d.proxy(d.admin);
    let actors = admin_observe_actors(d, collateral_def);
    let msg = EngineMsg::SetCollateral {
        salt: d.salt,
        collateral_def,
        args,
        now_ms,
        risk: Box::new(risk),
    };
    Plan::new(proxy, actors, Marks::Proxy(proxy), Vec::new(), &msg)
}

/// What the caller knows of the oracle's own answer bounds (ruling R10-8): a feed that answers at
/// either bound is pinned there, not priced (E3, code 6076).
///
/// The unit is the reading as the engine takes it. On the mock kind that is the oracle's raw
/// number. On upstream's kind it is RAY, collateral per coin, after the pair's order is
/// resolved: an oracle bound stated in `Q64.64`, or for the inverse pair, must be converted
/// first (and for the inverse pair the oracle's largest answer is the smallest reading).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OracleBounds {
    /// The oracle states no bounds: the pinned check stays off.
    Undeclared,
    /// The oracle's smallest and largest raw answer.
    Declared { min_raw: u128, max_raw: u128 },
}

/// [`RiskArgs::recommended`] with the oracle's answer bounds (ruling R10-8): the SDK's entry
/// point for the recommended config, which makes the caller state the bounds, even when the
/// answer is [`OracleBounds::Undeclared`]. [`RiskArgs::recommended`] stays public and leaves the
/// pin bounds off. `SetCollateral` refuses bounds with `min_raw >= max_raw`.
#[must_use]
pub const fn recommended_risk(bounds: OracleBounds) -> RiskArgs {
    let recommended = RiskArgs::recommended();
    match bounds {
        OracleBounds::Undeclared => recommended,
        OracleBounds::Declared { min_raw, max_raw } => RiskArgs {
            feed_min_raw: min_raw,
            feed_max_raw: max_raw,
            ..recommended
        },
    }
}

/// Basis points in one whole.
const BPS: u128 = 10_000;

/// [`recommended_risk`] with the chunk size for one collateral type (Plan 11, R11-7): half the
/// collateral value-in-debt the type's cap can hold once the penalty is added,
/// `floor(type_cap * 10_000 / (10_000 + penalty_bps) / 2)`, or 0 (chunking off) when that is below
/// `debt_floor`. The product saturates, so a huge cap gives a smaller chunk, never a panic.
#[must_use]
pub fn recommended_risk_for(
    bounds: OracleBounds,
    type_cap: u128,
    penalty_bps: u16,
    debt_floor: u128,
) -> RiskArgs {
    let divisor = BPS.saturating_add(u128::from(penalty_bps));
    let scaled = type_cap.saturating_mul(BPS);
    let half = scaled
        .checked_div(divisor)
        .and_then(|debt| debt.checked_div(2))
        .unwrap_or(0);
    let chunk = if half < debt_floor { 0 } else { half };
    RiskArgs {
        max_liquidation_debt: chunk,
        ..recommended_risk(bounds)
    }
}

/// The actors of an admin message the collateral actor observes after: the admin's proxy, the
/// config, the collateral actor, and what it observes (host params, oracle, clock).
fn admin_observe_actors(d: &Deployment, collateral_def: AccountId) -> Vec<Actor> {
    vec![
        d.proxy(d.admin),
        d.config,
        d.collateral(collateral_def),
        d.host,
        d.oracle,
        d.clock,
    ]
}

/// `SetPauseLevel` (ADR-073) at the admin's proxy, signed by the admin: the same actors as
/// [`plan_set_collateral`], since the level change is followed by an `Observe`.
///
/// # Errors
/// [`SdkError::Encode`] if the message does not encode.
pub fn plan_set_pause_level(
    d: &Deployment,
    collateral_def: AccountId,
    level: u8,
    now_ms: u64,
) -> Result<Plan, SdkError> {
    let proxy = d.proxy(d.admin);
    let msg = EngineMsg::SetPauseLevel {
        salt: d.salt,
        collateral_def,
        level,
        now_ms,
    };
    let actors = admin_observe_actors(d, collateral_def);
    Plan::new(proxy, actors, Marks::Proxy(proxy), Vec::new(), &msg)
}

/// `Liquidate` at the keeper's proxy, signed by the keeper. `host_actors` are the actors the
/// bound host touches when it seizes the position (host-specific; for the mock host: the
/// position `(position, H)` and the owner's host vault, a collateral holding; for upstream's
/// stablecoin, where `position` is the owner's account:
/// [`upstream_host_actors`](crate::upstream::upstream_host_actors)). The plan adds the
/// auction vault (initialised here, credited the seizure, debited the keeper reward), the
/// collateral definition (the vault's initialisation asks it) and the keeper's own token actor,
/// which must be an initialised collateral holding: the reward is paid there.
///
/// # Errors
/// [`SdkError::Encode`] if the message does not encode.
pub fn plan_liquidate(
    d: &Deployment,
    args: &LiquidateArgs,
    host_actors: &[Actor],
) -> Result<Plan, SdkError> {
    let proxy = d.proxy(args.keeper);
    let auction = d.auction(args.position, args.nonce);
    let mut actors = vec![
        proxy,
        d.collateral(args.collateral_def),
        d.host,
        d.oracle,
        d.clock,
        d.config,
        record_actor(d.engine, d.config.account_id, args.position),
        auction,
    ];
    actors.extend_from_slice(host_actors);
    let vault = d.vault(args.position, args.nonce);
    actors.extend([
        vault,
        d.holding(args.collateral_def),
        d.holding(args.keeper),
    ]);
    let msg = EngineMsg::Liquidate {
        config: d.config.account_id,
        collateral_def: args.collateral_def,
        position: args.position,
        nonce: args.nonce,
        now_ms: args.now_ms,
    };
    Plan::new(proxy, actors, Marks::Proxy(proxy), Vec::new(), &msg)
}

/// `Bid` at the collateral actor, signed by the bidder, whose token actor `(bidder, T)` it marks
/// `Signer` (ruling R13-9): collateral actor, host params, oracle, clock, auction, the bidder's
/// stablecoin holding (pays the charge), the collateral holding `collateral_to`, the stablecoin
/// definition (the burn of the debt part), the buffer (the charge is pulled into it and the debt
/// part burnt there), the auction vault, accounting, config.
///
/// # Errors
/// [`SdkError::Encode`] if the message does not encode.
pub fn plan_bid(d: &Deployment, args: &BidArgs) -> Result<Plan, SdkError> {
    let root = d.collateral(args.collateral_def);
    let actors = vec![
        root,
        d.host,
        d.oracle,
        d.clock,
        d.auction(args.position, args.nonce),
        d.holding(args.bidder),
        d.holding(args.collateral_to),
        d.holding(d.stable_def),
        d.buffer(),
        d.vault(args.position, args.nonce),
        d.accounting,
        d.config,
    ];
    let msg = EngineMsg::Bid {
        bidder: args.bidder,
        collateral_to: args.collateral_to,
        config: d.config.account_id,
        collateral_def: args.collateral_def,
        position: args.position,
        nonce: args.nonce,
        max_debt_in: args.max_debt_in,
        min_collateral_out: args.min_collateral_out,
        now_ms: args.now_ms,
    };
    Plan::new(
        root,
        actors,
        Marks::Payer(d.holding(args.bidder)),
        Vec::new(),
        &msg,
    )
}

/// `ClaimLeftover` at the owner's proxy, signed by the owner, paid to the collateral holding
/// account `to` (the owner's own account if it holds the collateral, or any other initialised
/// collateral holding): proxy, auction, its vault, the holding `to`.
///
/// # Errors
/// [`SdkError::Encode`] if the message does not encode.
pub fn plan_claim_leftover(
    d: &Deployment,
    (owner, to): (AccountId, AccountId),
    position: AccountId,
    nonce: u64,
) -> Result<Plan, SdkError> {
    let proxy = d.proxy(owner);
    let actors = vec![
        proxy,
        d.auction(position, nonce),
        d.vault(position, nonce),
        d.holding(to),
    ];
    let msg = EngineMsg::ClaimLeftover {
        config: d.config.account_id,
        position,
        nonce,
        to,
    };
    Plan::new(proxy, actors, Marks::Proxy(proxy), Vec::new(), &msg)
}

/// `SettleEmpty` at the config, permissionless (no signer besides the payer): config, auction,
/// accounting, collateral actor.
///
/// # Errors
/// [`SdkError::Encode`] if the message does not encode.
pub fn plan_settle_empty(
    d: &Deployment,
    collateral_def: AccountId,
    position: AccountId,
    nonce: u64,
) -> Result<Plan, SdkError> {
    let actors = vec![
        d.config,
        d.auction(position, nonce),
        d.accounting,
        d.collateral(collateral_def),
    ];
    let msg = EngineMsg::SettleEmpty {
        config: d.config.account_id,
        position,
        nonce,
    };
    Plan::new(d.config, actors, Marks::Nobody, Vec::new(), &msg)
}
