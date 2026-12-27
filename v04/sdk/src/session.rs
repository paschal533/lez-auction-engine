//! A live session for the examples that drive a standalone sequencer (`examples/slice.rs`,
//! `examples/system.rs`, `examples/tier2.rs`, run by `v04/scripts/e2e.sh`): the environment,
//! derived signer keys, the simulate-send-confirm loop with its fee record, and the token, oracle and mock-host fixtures
//! the engine runs against.
//!
//! Environment: `SEQUENCER_URL` (default `http://127.0.0.1:3040`); `TOKEN_PROGRAM`,
//! `ORACLE_PROGRAM`, `HOST_PROGRAM`, `RELAY_PROGRAM`, `ENGINE_PROGRAM` (the deployed program
//! accounts); `PAYER`, the fee payer whose key the wallet (`LEE_WALLET_HOME_DIR`) holds; optional
//! `SLACK_MS` and `CLOCK_GRANULARITY_MS`. Every other actor signs with a key derived from the
//! session tag and its label (and, when `SESSION_SECRET_FILE` names a file, the secret in it:
//! required unless the sequencer is on a loopback host, see [`session_secret`]);
//! `INCLUSION_TIMEOUT_S` sets how long a sent transaction is waited for ([`inclusion_timeout`]);
//! `CONFIRM_DEPTH` sets how many later blocks it needs before it counts as landed
//! ([`confirm_depth`], default 0); `TIMED_RESENDS` sets how many times a timed instruction that
//! reverted on its time claim is sent again with a fresh one ([`timed_resends`], default 0);
//! only the payer pays fees, except in the private bid ([`private`], `examples/private.rs`), where
//! the accounts that sign pay for themselves.
//!
//! Plan 16: the engine and the mock host run on upstream's token (ADR-089), and so do these
//! fixtures. There an account is itself the holding of one definition, a holding must be
//! initialised ([`Setup::ensure_holding`]) before it can be paid, and the account that holds signs
//! for it. So a position owner's own account holds the collateral and its debt is minted to
//! another account ([`Setup::open_position`]), and a bidder pays from one account and is paid
//! collateral at another ([`Bidder`]). A private bidder does the same with two key sets
//! ([`private`], ADR-093).

mod holdings;
pub mod private;
mod sending;
mod settings;
mod timed;

pub use holdings::{Bidder, definition_plan, ensure_holding, holding_plan};
pub use settings::{
    confirm_depth, derive_key_with, env_ms, inclusion_timeout, payer_floor, session_secret,
    timed_resends,
};

use std::{collections::BTreeMap, env, error::Error, str::FromStr, time::Duration};

use borsh::BorshSerialize;
use clock_core::ClockAccountData;
use common::HashType;
use lee::{
    AccountId, Actor, PublicAccountEvidence,
    signature::{PublicAccountSecret, initial_key, public_account_id},
};
use lee_core::signing_key::SigningKeyState;
use mock_host_core::{HostMsg, mint_authority_id, position_id, vault_id};
use oracle_core::OracleMsg;
use sequencer_service_rpc::{SequencerClient, SequencerClientBuilder};
use upstream_token_core::Message as UpstreamTokenMsg;

use crate::{Plan, Sent, Snapshot, StateSource, landing::reverted, live::Wallet, rounded_claim_ms};

/// The examples' error type.
pub type Res<T> = Result<T, Box<dyn Error + Send + Sync>>;

/// 1e27.
pub const RAY: u128 = 1_000_000_000_000_000_000_000_000_000;
/// The mock host's minimum collateral ratio, 200 %.
pub const MIN_CR_RAY: u128 = RAY * 2;
/// The mock host's redemption price, 0.5 (`World::bare_at(RAY / 2)`).
pub const REDEMPTION_PRICE_RAY: u128 = RAY / 2;
/// The collateral supply, all minted to the whale that funds position owners.
pub const WHALE_COLLATERAL: u128 = 1_000_000_000_000;
/// The block interval of `networks/local.json` is 15 s; a claim made at the head block must
/// still cover the clock of the block that includes it (ADR-058).
pub const DEFAULT_SLACK_MS: u64 = 60_000;
/// The examples' clock granularity: public transactions only, so a fine step keeps nearly the
/// whole slack as inclusion-lag tolerance (a claim is accepted while the engine's reading is at
/// most `slack_ms - g + 1` past it, ADR-083).
pub const DEFAULT_CLOCK_GRANULARITY_MS: u64 = 1_000;
const POLL: Duration = Duration::from_secs(1);

/// The relay guest's root message: forward `message` to `to`.
#[derive(BorshSerialize)]
pub struct Forward {
    pub to: Actor,
    pub message: Vec<u8>,
}

/// The deployed programs.
pub struct Programs {
    pub token: AccountId,
    pub oracle: AccountId,
    pub host: AccountId,
    pub relay: AccountId,
    pub engine: AccountId,
}

impl Programs {
    /// The five program accounts from the environment.
    ///
    /// # Errors
    /// If a variable is unset or not an account id.
    pub fn from_env() -> Res<Self> {
        Ok(Self {
            token: env_account("TOKEN_PROGRAM")?,
            oracle: env_account("ORACLE_PROGRAM")?,
            host: env_account("HOST_PROGRAM")?,
            relay: env_account("RELAY_PROGRAM")?,
            engine: env_account("ENGINE_PROGRAM")?,
        })
    }
}

/// One signer: its key and account.
#[derive(Clone)]
pub struct Signer {
    pub key: PublicAccountSecret,
    pub account: AccountId,
}

impl Signer {
    /// The account's initial key, which `Key` evidence carries.
    #[must_use]
    pub fn initial_key(&self) -> SigningKeyState {
        initial_key(&self.key)
    }
}

/// One sent transaction, as the summary table prints it.
pub struct Row {
    pub label: String,
    pub sent: Sent,
    pub block: u64,
    pub fee: u128,
}

/// The account in the environment variable `name` (a leading `Public/` is accepted).
///
/// # Errors
/// If `name` is unset or not an account id.
pub fn env_account(name: &str) -> Res<AccountId> {
    let raw = env::var(name).map_err(|_| format!("{name} is not set"))?;
    let raw = raw.trim().trim_start_matches("Public/");
    account_id(raw).map_err(|err| format!("{name}={raw}: {err}").into())
}

/// The longest base58 text of 32 bytes: 58^43 < 2^256 < 58^44.
const MAX_ACCOUNT_ID_CHARS: usize = 44;

/// The account id that `text` spells in base58 (no `Public/`). Use this, not `AccountId::from_str`, on a
/// text from outside: a text longer than any id is refused before it reaches the decoder (`base58`
/// 0.2.0), which can panic on one. The v0.2.4 SDK has the same check (`auction_sdk::parse_account_id`).
///
/// # Errors
/// If `text` is not an account id.
pub fn account_id(text: &str) -> Result<AccountId, String> {
    if text.len() > MAX_ACCOUNT_ID_CHARS {
        return Err(format!(
            "an account id has at most {MAX_ACCOUNT_ID_CHARS} characters, this has {}",
            text.chars().count()
        ));
    }
    AccountId::from_str(text).map_err(|err| err.to_string())
}

/// `SLACK_MS` from the environment, else [`DEFAULT_SLACK_MS`].
///
/// # Errors
/// If `SLACK_MS` is set but not a whole number (an empty value included).
pub fn slack_ms_from_env() -> Res<u64> {
    env_ms("SLACK_MS", DEFAULT_SLACK_MS)
}

/// `CLOCK_GRANULARITY_MS` from the environment, else [`DEFAULT_CLOCK_GRANULARITY_MS`]. The
/// engine's `Init` refuses a value outside `1..=slack_ms + 1`.
///
/// # Errors
/// If `CLOCK_GRANULARITY_MS` is set but not a whole number (an empty value included).
pub fn clock_granularity_ms_from_env() -> Res<u64> {
    env_ms("CLOCK_GRANULARITY_MS", DEFAULT_CLOCK_GRANULARITY_MS)
}

/// The account secret SHA-256 of `tag/label` (any 32 bytes are a valid secret): the local
/// derivation, [`derive_key_with`] without a session secret.
#[must_use]
pub fn derive_key(tag: &str, label: &str) -> PublicAccountSecret {
    derive_key_with(None, tag, label)
}

/// A plan for a non-engine message (token, oracle, host, relay): the SDK simulates, fits and
/// sends any program's message the same way. `marks` are the declared actors marked
/// `Authority::Signer`, each the smallest set its program needs (ruling R13-9); their accounts
/// are the plan's signers.
///
/// # Errors
/// If `msg` does not encode.
pub fn plan(
    root: Actor,
    actors: Vec<Actor>,
    marks: Vec<Actor>,
    evidence: Vec<PublicAccountEvidence>,
    msg: &impl BorshSerialize,
) -> Res<Plan> {
    let mut signers: Vec<AccountId> = Vec::new();
    for actor in &marks {
        if !signers.contains(&actor.account_id) {
            signers.push(actor.account_id);
        }
    }
    Ok(Plan {
        root,
        actors,
        signer_marks: marks,
        signers,
        evidence,
        message: borsh::to_vec(msg)?,
    })
}

/// The clock actor the engine's claims are asserted against.
#[must_use]
pub fn clock() -> Actor {
    clock_core::clock_actor()
}

/// Prints `rows` as a Markdown table, then the total fee.
pub fn print_summary(rows: &[Row]) {
    println!();
    println!(
        "| Transaction | Hash | Block | Simulated cycles | gas_limit | max_fee | Fee charged |"
    );
    println!("|---|---|---|---|---|---|---|");
    for row in rows {
        println!(
            "| {} | `{}` | {} | {} | {} | {} | {} |",
            row.label,
            HashType(row.sent.hash),
            row.block,
            row.sent.cycles,
            row.sent.gas_limit,
            row.sent.max_fee,
            row.fee
        );
    }
    let total: u128 = rows.iter().map(|row| row.fee).fold(0, u128::saturating_add);
    println!("total fees {total} over {} transactions", rows.len());
}

/// The live session: sequencer, wallet, payer, signers and the transactions sent so far.
pub struct Live {
    pub client: SequencerClient,
    pub payer: AccountId,
    pub rows: Vec<Row>,
    /// The granularity the session's engine config reads the clock in, ms: what
    /// [`Live::claim_ms`] rounds to.
    pub clock_granularity_ms: u64,
    /// The balance the payer must keep, from `PAYER_FLOOR` (none if unset): a send whose fee
    /// ceiling could take the payer below it is refused before it is sent.
    pub payer_floor: Option<u128>,
    wallet: Wallet,
    tag: String,
    /// The session secret signer keys derive with; never printed.
    secret: Option<[u8; 32]>,
    keys: BTreeMap<AccountId, PublicAccountSecret>,
}

impl Live {
    /// Connects to `SEQUENCER_URL` with the wallet's key for `PAYER`; signer keys derive from
    /// `tag` and the session secret ([`session_secret`]); engine time claims round to
    /// `clock_granularity_ms`.
    ///
    /// # Errors
    /// If the environment, the session secret, the client or the wallet fails, or the wallet
    /// lacks the payer's key.
    pub fn connect(tag: String, clock_granularity_ms: u64) -> Res<Self> {
        let url = env::var("SEQUENCER_URL").unwrap_or_else(|_| "http://127.0.0.1:3040".into());
        let secret = session_secret(&url)?;
        let client = SequencerClientBuilder::default().build(url.as_str())?;
        let wallet = Wallet::from_env_with_client(client.clone())?;
        let payer = env_account("PAYER")?;
        let payer_key = wallet
            .storage()
            .key_chain()
            .pub_account_secret(payer)
            .cloned()
            .ok_or_else(|| format!("the wallet holds no key for the payer {payer}"))?;
        Ok(Self {
            client,
            payer,
            rows: Vec::new(),
            clock_granularity_ms,
            payer_floor: payer_floor()?,
            wallet,
            tag,
            secret,
            keys: BTreeMap::from([(payer, payer_key)]),
        })
    }

    /// The wallet the session loads programs with and reads key types and the zone from.
    #[must_use]
    pub const fn wallet(&self) -> &Wallet {
        &self.wallet
    }

    /// The signer `label` (key derived from the session tag and secret); it signs every later
    /// send.
    pub fn signer(&mut self, label: &str) -> Signer {
        let key = derive_key_with(self.secret.as_ref(), &self.tag, label);
        let account = public_account_id(&key);
        self.keys.insert(account, key.clone());
        Signer { key, account }
    }

    /// The signer of `account` with the wallet's own key, for an account the wallet made, such as
    /// a deployed program's; it signs every later send.
    ///
    /// # Errors
    /// If the wallet holds no key for `account`.
    pub fn wallet_signer(&mut self, account: AccountId) -> Res<Signer> {
        let key = self
            .wallet
            .storage()
            .key_chain()
            .pub_account_secret(account)
            .cloned()
            .ok_or_else(|| format!("the wallet holds no key for {account}"))?;
        self.keys.insert(account, key.clone());
        Ok(Signer { key, account })
    }

    /// `accounts` read from the sequencer now.
    ///
    /// # Errors
    /// If the sequencer fails.
    pub async fn snapshot(&self, accounts: &[AccountId]) -> Res<Snapshot> {
        Ok(Snapshot::fetch(&self.client, accounts.iter().copied()).await?)
    }

    /// Whether `account` exists.
    ///
    /// # Errors
    /// If the sequencer fails.
    pub async fn exists(&self, account: AccountId) -> Res<bool> {
        Ok(self.snapshot(&[account]).await?.account_exists(account))
    }

    /// The raw state of `actor`, `None` if absent.
    ///
    /// # Errors
    /// If the sequencer fails.
    pub async fn raw_state(&self, actor: Actor) -> Res<Option<Vec<u8>>> {
        Ok(self.snapshot(&[actor.account_id]).await?.actor_state(actor))
    }

    /// The decoded state of `actor`, or an error naming `what`.
    ///
    /// # Errors
    /// If the sequencer fails, or the state is absent or does not decode.
    pub async fn state<T>(
        &self,
        actor: Actor,
        what: &str,
        decode: fn(&[u8]) -> Option<T>,
    ) -> Res<T> {
        let bytes = self
            .raw_state(actor)
            .await?
            .ok_or_else(|| format!("no {what} state"))?;
        decode(&bytes).ok_or_else(|| format!("the {what} does not decode").into())
    }

    /// The balance of `holding`, a holding of `definition` on upstream's token (the account is
    /// the holding); zero while it has no token state.
    ///
    /// # Errors
    /// If the sequencer fails, or the state is a definition or a holding of another definition.
    pub async fn balance(&self, holding: Actor, definition: AccountId) -> Res<u128> {
        let snapshot = self.snapshot(&[holding.account_id]).await?;
        Ok(crate::system::balance(&snapshot, holding, definition)?)
    }

    /// `Key` evidence for `signer`'s account while it does not exist (a fresh non-signer
    /// holding owner, ruling R-3a).
    ///
    /// # Errors
    /// If the sequencer fails.
    pub async fn key_evidence_if_fresh(&self, signer: &Signer) -> Res<Vec<PublicAccountEvidence>> {
        Ok(if self.exists(signer.account).await? {
            Vec::new()
        } else {
            vec![PublicAccountEvidence::Key(signer.initial_key())]
        })
    }

    /// The clock account's timestamp at the head, ms, unrounded: the time of the head block, which
    /// the sequencer's last transaction of each block writes. A transaction included later reads
    /// the clock at the block before its own, so at or after this.
    ///
    /// # Errors
    /// If the sequencer fails or the clock holds no clock state.
    pub async fn now_ms(&self) -> Res<u64> {
        let bytes = self
            .raw_state(clock())
            .await?
            .ok_or("the clock account holds no clock state: wrong clock program id?")?;
        Ok(ClockAccountData::from_bytes(&bytes).timestamp)
    }

    /// The time claim an engine instruction makes now: [`Live::now_ms`] (the clock account, not
    /// the sequencer's block header) rounded down to the session's
    /// [`Live::clock_granularity_ms`] `g`, as the engine reads the clock (ruling R13-1). The
    /// engine's reading `r` (the rounded clock of the block before the one including it) is never
    /// earlier than the claim `c`, and the claim is accepted iff `r - c <= slack_ms - g + 1`
    /// (ADR-083). At `g = 1` that is the full slack; at `g = slack_ms / 2` at most one
    /// rounding boundary may be crossed, so an inclusion lag of `g + 1` ms can already be
    /// refused in the worst case.
    ///
    /// # Errors
    /// As [`Live::now_ms`].
    pub async fn claim_ms(&self) -> Res<u64> {
        Ok(rounded_claim_ms(
            self.now_ms().await?,
            self.clock_granularity_ms,
        ))
    }

    /// Simulates, fits, sends and confirms `plan`, then records the fee the payer was charged.
    ///
    /// # Errors
    /// If any step fails, or the fee charged exceeds the declared `max_fee`.
    pub async fn run(&mut self, label: &str, plan: &Plan) -> Res<()> {
        self.run_moving(label, plan, 0).await
    }

    /// As [`Live::run`], for a plan that itself moves `moved` of the payer's native balance to
    /// another account (a native transfer signed by the payer). The fee is what the payer's
    /// balance fell by beyond `moved`.
    ///
    /// # Errors
    /// As [`Live::run`], or if the payer's balance fell by less than `moved`.
    pub async fn run_moving(&mut self, label: &str, plan: &Plan, moved: u128) -> Res<()> {
        let attempt = self.attempt(label, plan, moved).await?;
        if attempt.sighting.reverted {
            let err = reverted(attempt.sent.hash, attempt.sighting.block);
            // The revert is the error to report, whatever the fee read said.
            let _fee_read = self.record(format!("{label} (reverted)"), attempt);
            return Err(format!("{label}: {err}").into());
        }
        self.record(label.to_owned(), attempt)
    }
}

/// The token, oracle and mock host the engine runs against (`World::bare_at(RAY / 2)`).
pub struct Setup {
    pub p: Programs,
    /// The host params actor; `params_key` signs its admin messages.
    pub params: Actor,
    pub params_key: Signer,
    pub oracle: Actor,
    /// The oracle's publisher, a relay actor at this signer's account.
    pub publisher: Signer,
    pub whale: Signer,
    pub collateral_def: AccountId,
    pub stable_def: AccountId,
}

impl Setup {
    /// Deploys the collateral and stablecoin definitions, the oracle (first publication
    /// `first_price` = `(label, price_ray)`) and the mock host at [`REDEMPTION_PRICE_RAY`].
    ///
    /// # Errors
    /// If a send fails.
    pub async fn deploy(live: &mut Live, p: Programs, first_price: (&str, u128)) -> Res<Self> {
        let (s, cdef, sdef) = Self::keyed(live, p);
        s.define_tokens(live, &cdef, &sdef).await?;
        let init_oracle = OracleMsg::Init {
            publisher: Actor::new(s.publisher.account, s.p.relay),
        };
        // The oracle's own actor, at its signing account.
        let pl = plan(
            s.oracle,
            vec![s.oracle],
            vec![s.oracle],
            vec![],
            &init_oracle,
        )?;
        live.run("oracle: init", &pl).await?;
        let (label, price_ray) = first_price;
        s.publish(live, label, price_ray).await?;
        let init_host = HostMsg::Init {
            admin: s.params,
            token: s.p.token,
            stable_def: s.stable_def,
            collateral_def: s.collateral_def,
            oracle: s.oracle,
            redemption_price_ray: REDEMPTION_PRICE_RAY,
            min_cr_ray: MIN_CR_RAY,
        };
        // The host params actor, at the params key's account.
        let pl = plan(s.params, vec![s.params], vec![s.params], vec![], &init_host)?;
        live.run("host: init", &pl).await?;
        Ok(s)
    }

    /// The fixtures of a session that [`Setup::deploy`] already ran under this session's tag and
    /// secret: the same actors and signers, with nothing sent.
    #[must_use]
    pub fn attach(live: &mut Live, p: Programs) -> Self {
        Self::keyed(live, p).0
    }

    /// The fixture's actors and signers, with the two definitions' signers.
    fn keyed(live: &mut Live, p: Programs) -> (Self, Signer, Signer) {
        let params_key = live.signer("params");
        let cdef = live.signer("collateral-def");
        let sdef = live.signer("stable-def");
        let oracle_key = live.signer("oracle");
        let s = Self {
            params: Actor::new(params_key.account, p.host),
            oracle: Actor::new(oracle_key.account, p.oracle),
            params_key,
            publisher: live.signer("publisher"),
            whale: live.signer("whale"),
            collateral_def: cdef.account,
            stable_def: sdef.account,
            p,
        };
        (s, cdef, sdef)
    }

    /// The collateral definition (fixed supply, all of it in the whale's own account) and the
    /// stablecoin definition (mint authority: the host's `mint_authority_id(H, params)`; its
    /// first, empty holding is an account nobody uses).
    async fn define_tokens(&self, live: &mut Live, cdef: &Signer, sdef: &Signer) -> Res<()> {
        let pl = self.definition_plan(
            cdef.account,
            ("collateral", WHALE_COLLATERAL),
            None,
            self.whale.account,
        )?;
        live.run("token: collateral def", &pl).await?;
        let genesis = live.signer("stable-genesis");
        let authority = mint_authority_id(self.p.host, self.params.account_id);
        let pl = self.definition_plan(
            sdef.account,
            ("stablecoin", 0),
            Some(authority),
            genesis.account,
        )?;
        live.run("token: stablecoin def", &pl).await
    }

    /// The publisher (a relay actor) publishes `price_ray` stamped with the time claim at the
    /// head ([`Live::claim_ms`]), with zero confidence. A stamp after a later instruction's claim
    /// would be clamped to that claim by the engine's TWAP ring, so the publication is stamped
    /// in the engine's own rounded time.
    ///
    /// # Errors
    /// If the send fails.
    pub async fn publish(&self, live: &mut Live, label: &str, price_ray: u128) -> Res<()> {
        self.publish_with_confidence(live, label, price_ray, 0)
            .await
    }

    /// [`Setup::publish`] with `confidence` (raw, in the oracle's scale: RAY for the e2e types).
    ///
    /// # Errors
    /// If the send fails.
    pub async fn publish_with_confidence(
        &self,
        live: &mut Live,
        label: &str,
        price_ray: u128,
        confidence: u128,
    ) -> Res<()> {
        let pl = self.publish_plan(live, price_ray, confidence).await?;
        live.run(label, &pl).await
    }

    /// The publication of `price_ray` stamped with the time claim at the head.
    ///
    /// # Errors
    /// If the sequencer fails or the message does not encode.
    pub async fn publish_plan(&self, live: &Live, price_ray: u128, confidence: u128) -> Res<Plan> {
        let publisher = Actor::new(self.publisher.account, self.p.relay);
        let publish = OracleMsg::Publish {
            price_ray,
            timestamp_ms: live.claim_ms().await?,
            confidence,
        };
        let forward = Forward {
            to: self.oracle,
            message: borsh::to_vec(&publish)?,
        };
        let evidence = live.key_evidence_if_fresh(&self.publisher).await?;
        let actors = vec![publisher, self.oracle];
        // Nobody signs: the oracle checks the sender is the publisher's relay actor.
        plan(publisher, actors, vec![], evidence, &forward)
    }

    /// Binds the host to the engine's config actor `config`.
    ///
    /// # Errors
    /// If the send fails.
    pub async fn bind(&self, live: &mut Live, config: Actor) -> Res<()> {
        let pl = self.bind_plan(config)?;
        live.run("host: bind engine", &pl).await
    }

    /// The host binding `config`, signed by the params key, marking the params actor.
    ///
    /// # Errors
    /// If the message does not encode.
    pub fn bind_plan(&self, config: Actor) -> Res<Plan> {
        let bind = HostMsg::SetLiquidationEngine {
            engine_actor: config,
        };
        plan(
            self.params,
            vec![self.params],
            vec![self.params],
            vec![],
            &bind,
        )
    }

    fn proxied(&self, message: HostMsg) -> HostMsg {
        HostMsg::Proxy {
            params: self.params.account_id,
            message: Box::new(message),
        }
    }

    /// What the mock host touches when it seizes `owner`'s position: the position PDA and the
    /// owner's host vault `(vault_id(H, owner), T)`, the collateral holding itself, which the
    /// host initialises at `OpenPosition`. The SDK takes these from the caller, since they are
    /// host-specific (`plan_liquidate`).
    #[must_use]
    pub fn seized_actors(&self, owner: AccountId) -> [Actor; 2] {
        let (h, t) = (self.p.host, self.p.token);
        [
            Actor::new(position_id(h, owner), h),
            Actor::new(vault_id(h, owner), t),
        ]
    }

    /// `owner` gets `collateral` from the whale, opens a mock-host position with it and generates
    /// `debt`, minted to `owner`'s stablecoin holding ([`Setup::stable_holding_of`], initialised
    /// here): `owner`'s own account holds the collateral. Returns the position account.
    ///
    /// # Errors
    /// If a send fails.
    pub async fn open_position(
        &self,
        live: &mut Live,
        owner: &Signer,
        collateral: u128,
        debt: u128,
    ) -> Res<AccountId> {
        let stable = Self::stable_holding_of(live, owner.account);
        self.ensure_holding(live, &stable, self.stable_def).await?;
        self.open_position_paying(live, owner, collateral, debt, stable.account)
            .await
    }

    /// [`Setup::open_position`] with the debt minted to `debt_to`, which must already be a
    /// stablecoin holding. `owner`'s own account becomes its collateral holding (if it is not one
    /// yet) before the whale funds it.
    ///
    /// # Errors
    /// If a send fails.
    pub async fn open_position_paying(
        &self,
        live: &mut Live,
        owner: &Signer,
        collateral: u128,
        debt: u128,
        debt_to: AccountId,
    ) -> Res<AccountId> {
        self.ensure_holding(live, owner, self.collateral_def)
            .await?;
        let pl = self.fund_plan(owner.account, collateral, vec![])?;
        live.run("token: fund owner", &pl).await?;
        let pl = self.open_plan(owner.account, collateral)?;
        live.run("host: open position", &pl).await?;
        let pl = self.generate_plan(owner.account, debt, debt_to)?;
        live.run("host: generate debt", &pl).await?;
        let [position, _] = self.seized_actors(owner.account);
        Ok(position.account_id)
    }

    /// The whale's transfer of `collateral` to `owner`, signed by the whale, marking the whale's
    /// token actor (the debit). On upstream's token both accounts are collateral holdings
    /// themselves, and `owner` must already be initialised; `evidence` is carried as given.
    ///
    /// # Errors
    /// If the message does not encode.
    pub fn fund_plan(
        &self,
        owner: AccountId,
        collateral: u128,
        evidence: Vec<PublicAccountEvidence>,
    ) -> Res<Plan> {
        let t = self.p.token;
        let whale_actor = Actor::new(self.whale.account, t);
        let fund = UpstreamTokenMsg::Transfer {
            to: owner,
            amount: collateral,
        };
        let actors = vec![whale_actor, Actor::new(owner, t)];
        plan(whale_actor, actors, vec![whale_actor], evidence, &fund)
    }

    /// `owner` opens a mock-host position with `collateral` through its host proxy, signed by
    /// `owner`, marking the proxy `(owner, H)` (the host's caller check) and the owner's token
    /// actor `(owner, T)` (the deposit's debit; on upstream's token the owner's collateral holding
    /// itself). The host initialises its vault, which asks the collateral definition.
    ///
    /// # Errors
    /// If the message does not encode.
    pub fn open_plan(&self, owner: AccountId, collateral: u128) -> Res<Plan> {
        let (proxy, owner_actor) = (
            Actor::new(owner, self.p.host),
            Actor::new(owner, self.p.token),
        );
        let [position, vault] = self.seized_actors(owner);
        let open = self.proxied(HostMsg::OpenPosition { owner, collateral });
        let actors = vec![
            proxy,
            self.params,
            position,
            owner_actor,
            vault,
            Actor::new(self.collateral_def, self.p.token),
        ];
        plan(proxy, actors, vec![proxy, owner_actor], vec![], &open)
    }

    /// `owner` generates `debt` on its position, minted to the stablecoin holding account `to`
    /// (which must already hold the stablecoin) through the host's mint authority, signed by
    /// `owner`, marking only its host proxy `(owner, H)`.
    ///
    /// # Errors
    /// If the message does not encode.
    pub fn generate_plan(&self, owner: AccountId, debt: u128, to: AccountId) -> Res<Plan> {
        let t = self.p.token;
        let proxy = Actor::new(owner, self.p.host);
        let [position, _] = self.seized_actors(owner);
        let generate = self.proxied(HostMsg::GenerateDebt {
            normalized_debt: debt,
            to,
        });
        let authority = mint_authority_id(self.p.host, self.params.account_id);
        let actors = vec![
            proxy,
            self.params,
            position,
            Actor::new(authority, t),
            Actor::new(self.stable_def, t),
            Actor::new(to, t),
        ];
        plan(proxy, actors, vec![proxy], vec![], &generate)
    }
}

#[cfg(test)]
mod tests {
    use super::{account_id, derive_key};
    use lee::AccountId;

    /// `sha256("t/admin")` as `sha256sum` printed it before the secret was added: the local
    /// derivation, and so every local account id, must not move.
    const T_ADMIN_KEY: &str = "9851f4d7b6d2b43bc03a50d6711d530e1851e21f891bf6e9f4249427cf25f9d4";

    #[test]
    fn the_local_derivation_is_pinned() {
        let hex: String = derive_key("t", "admin")
            .value()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(hex, T_ADMIN_KEY);
    }

    #[test]
    fn a_text_that_is_no_account_id_is_refused_and_never_panics() {
        for bytes in [[0; 32], [1; 32], [0xFF; 32]] {
            let id = AccountId::new(bytes);
            assert_eq!(account_id(&id.to_string()), Ok(id));
        }
        // The first is what the v0.2.4 `cursor_json` fuzz target found on 2026-12-27.
        for ones in [147, 0, 31, 32, 44, 45, 132, 133, 300] {
            let text = "1".repeat(ones) + "3";
            assert_eq!(account_id(&text).is_ok(), ones == 31, "{text}");
        }
        assert!(account_id("not base58!").is_err());
    }
}
