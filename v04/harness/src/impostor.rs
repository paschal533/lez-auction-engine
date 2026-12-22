//! The `impostor` test guest (design note §4.3 c) as the security tests drive it: an attacker's
//! program that speaks as whichever actor `(account, Impostor)` it sits at, stands in as a bound
//! host, or replays a script (see `programs/methods/guest/src/bin/impostor.rs`).

use auction_engine_params::args::EngineParamsArgs;
use borsh::BorshSerialize;
use engine_core::{
    actors::{auction_actor, collateral_actor, config_actor, record_actor, vault_holding},
    msg::EngineMsg,
};
use lee::{AccountId, Actor, error::LeeError};
use lee_core::program::{PdaSeed, TransactionEvent};
use mock_host_core::{Params, TAG_PARAMS};
use upstream_token_core::Message as TokenMessage;

use crate::{
    Key, World,
    world::{MIN_CR_RAY, RAY, SALT},
};

/// The leading bytes of an impostor script state.
pub const SCRIPT_TAG: [u8; 8] = *b"IMPSCRPT";
/// The leading bytes of an impostor script state whose messages carry PDA seeds.
pub const SEEDED_SCRIPT_TAG: [u8; 8] = *b"IMPSCRP2";

/// The leading bytes of an impostor read script state.
pub const READ_SCRIPT_TAG: [u8; 8] = *b"IMPREAD1";

/// A read script state: the impostor sends each `(to, message)` when upstream's token
/// `ReadState` arrives, and accepts any other message silently. For a holding stand-in, which
/// the engine both reads and debits or credits.
pub fn read_script(forwards: &[(Actor, Vec<u8>)]) -> Vec<u8> {
    READ_SCRIPT_TAG
        .into_iter()
        .chain(encode(&forwards.to_vec()))
        .collect()
}

/// The impostor guest's root message.
#[derive(BorshSerialize)]
pub enum ImpostorMsg {
    /// Send `message` to `to` as the impostor actor.
    Forward { to: Actor, message: Vec<u8> },
    /// Store these bytes as the impostor actor's state.
    SetState(Vec<u8>),
    /// Send `message` to `to` as the impostor actor, under the impostor program's PDA `seed`.
    ForwardSeeded {
        to: Actor,
        message: Vec<u8>,
        seed: PdaSeed,
    },
}

/// One message of a seeded script: destination, bytes, and the seeds it is sent under.
pub type SeededForward = (Actor, Vec<u8>, Vec<PdaSeed>);

/// A seeded script state: on any message, the impostor sends each forward under its seeds.
pub fn seeded_script(forwards: &[SeededForward]) -> Vec<u8> {
    SEEDED_SCRIPT_TAG
        .into_iter()
        .chain(encode(&forwards.to_vec()))
        .collect()
}

/// `msg`'s borsh bytes.
pub fn encode(msg: &impl BorshSerialize) -> Vec<u8> {
    borsh::to_vec(msg).expect("message encodes")
}

/// A script state: on any message, the impostor sends each `(to, message)`.
pub fn script(forwards: &[(Actor, Vec<u8>)]) -> Vec<u8> {
    SCRIPT_TAG
        .into_iter()
        .chain(encode(&forwards.to_vec()))
        .collect()
}

impl World {
    /// The impostor program at `account`.
    pub fn impostor(&self, account: AccountId) -> Actor {
        Actor::new(account, self.chain.program("impostor"))
    }

    /// One unsigned transaction in which the impostor `from` sends `msg` to `to`.
    pub fn speak(
        &mut self,
        from: Actor,
        to: Actor,
        msg: &impl BorshSerialize,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let forward = ImpostorMsg::Forward {
            to,
            message: encode(msg),
        };
        self.chain.send(from, &[from, to], &[], &forward)
    }

    /// The impostor at the funded signer `label`'s account, and that signer's key.
    pub fn fresh_impostor(&mut self, label: &str) -> (Key, Actor) {
        let (key, account) = self.chain.key(label);
        self.chain.fund(account, 1);
        (key, self.impostor(account))
    }

    /// The impostor at `label`'s account, storing `state`.
    pub fn impostor_with_state(&mut self, label: &str, state: Vec<u8>) -> Actor {
        let (key, actor) = self.fresh_impostor(label);
        self.chain
            .send(actor, &[actor], &[&key], &ImpostorMsg::SetState(state))
            .expect("the impostor stores its state");
        actor
    }

    /// The impostor at `account`, storing `state` if given (unsigned). An actor can only sit at an
    /// existing account, so an absent `account` is force-created first; an existing one is kept.
    pub fn impostor_at(&mut self, account: AccountId, state: Option<Vec<u8>>) -> Actor {
        if !self.chain.account_exists(account) {
            self.chain.fund(account, 1);
        }
        let actor = self.impostor(account);
        if let Some(state) = state {
            self.chain
                .send(actor, &[actor], &[], &ImpostorMsg::SetState(state))
                .expect("the impostor stores its state");
        }
        actor
    }

    /// An attacker's own config of the engine whose token program is the impostor: the signer
    /// `label`'s `Init` (salt [`SALT`]) with `params`, an impostor host (`{label}-host`, naming the
    /// impostor token program, ADR-065), the world's oracle and stablecoin.
    /// Every holding its system ops read is then an impostor actor the attacker scripts
    /// ([`World::impostor_holding`]), which lets a test answer the engine's reads at will.
    /// The rogue config binds its own stand-in host, so the victim sets' `w.params`
    /// (security_surplus.rs, security_system.rs) stay unchanged trivially: those tests never reach
    /// a host.
    /// Returns the config actor.
    pub fn impostor_token_config(&mut self, label: &str, params: EngineParamsArgs) -> Actor {
        let (key, admin) = self.chain.key(label);
        if !self.chain.account_exists(admin) {
            self.chain.fund(admin, 1);
        }
        let mut init = self.init_msg_with(params);
        // The host must agree with the config (ADR-065), so it names the impostor token program;
        // and `Init` refuses a token that is the host's own program, so the stand-in host is a
        // `grant_probe` actor holding the `Params` (it answers a read like the mock host).
        let impostor_program = self.chain.program("impostor");
        let host = self.probe_host_for(&format!("{label}-host"), impostor_program);
        if let EngineMsg::Init {
            token, host: bound, ..
        } = &mut init
        {
            *token = impostor_program;
            *bound = host;
        }
        self.send_engine(admin, &[&key], &init)
            .expect("the attacker's config with an impostor token");
        config_actor(self.engine, admin, SALT)
    }

    /// `owner`'s holding under the impostor token program: its own token actor
    /// `(owner, Impostor)`, as on upstream's token.
    pub fn impostor_holding(&self, owner: AccountId) -> Actor {
        Actor::new(owner, self.chain.program("impostor"))
    }

    /// An impostor host stand-in at `label`'s account: mock `Params` with the world's token,
    /// definitions and oracle and redemption price 1 RAY. On `LiquidatePosition` it pings `admin`;
    /// with `admin = None` it pings nobody (a host that never replies).
    pub fn impostor_host(&mut self, label: &str, admin: Option<Actor>) -> Actor {
        self.impostor_host_for(label, admin, self.token)
    }

    /// A `grant_probe` host stand-in at `label`'s account: mock `Params` naming the token program
    /// `token`, with the world's definitions and oracle. It answers reads and never seizes.
    fn probe_host_for(&mut self, label: &str, token: AccountId) -> Actor {
        let (key, account) = self.chain.key(label);
        if !self.chain.account_exists(account) {
            self.chain.fund(account, 1);
        }
        let host = Actor::new(account, self.chain.program("grant_probe"));
        let params = Params {
            tag: TAG_PARAMS,
            admin: host,
            token,
            stable_def: self.stable_def,
            collateral_def: self.collateral_def,
            oracle: self.oracle,
            redemption_price_ray: RAY,
            min_cr_ray: MIN_CR_RAY,
            engine_actor: None,
            pending: None,
            is_frozen: false,
        };
        self.chain
            .send(host, &[host], &[&key], &params)
            .expect("the stand-in host stores its params");
        host
    }

    /// [`World::impostor_host`] whose `Params` name the token program `token`.
    fn impostor_host_for(&mut self, label: &str, admin: Option<Actor>, token: AccountId) -> Actor {
        let (_, account) = self.chain.key(label);
        let host = self.impostor(account);
        let params = Params {
            tag: TAG_PARAMS,
            admin: admin.unwrap_or(host),
            token,
            stable_def: self.stable_def,
            collateral_def: self.collateral_def,
            oracle: self.oracle,
            redemption_price_ray: RAY,
            min_cr_ray: MIN_CR_RAY,
            engine_actor: None,
            pending: None,
            is_frozen: false,
        };
        self.impostor_with_state(label, encode(&params))
    }

    /// `admin`'s `Init` (salt [`SALT`]) and `SetCollateral` of the world's collateral at its proxy,
    /// with the engine bound to `host`. Returns the config actor.
    pub fn configure_with_host(&mut self, admin: AccountId, admin_key: &Key, host: Actor) -> Actor {
        let init = self.init_msg();
        self.configure_init_with_host(admin, admin_key, host, init)
    }

    /// [`World::configure_with_host`] with the given `Init` (its host replaced by `host`), e.g.
    /// one that enables the protocol token.
    pub fn configure_init_with_host(
        &mut self,
        admin: AccountId,
        admin_key: &Key,
        host: Actor,
        mut init: EngineMsg,
    ) -> Actor {
        if let EngineMsg::Init { host: bound, .. } = &mut init {
            *bound = host;
        }
        self.send_engine(admin, &[admin_key], &init)
            .expect("the engine binds the host");
        let set = self.set_collateral_msg(Self::collateral_args());
        let params = self.params;
        let actors: Vec<Actor> = self
            .proxy_actors(admin, &set)
            .into_iter()
            .map(|actor| if actor == params { host } else { actor })
            .collect();
        let root = Actor::new(admin, self.engine);
        self.chain
            .send(root, &actors, &[admin_key], &set)
            .expect("the collateral observes through the host");
        config_actor(self.engine, admin, SALT)
    }

    /// The `Seized` an impostor position reports for itself.
    pub fn impostor_seized(position: AccountId, collateral: u128, debt: u128) -> EngineMsg {
        EngineMsg::Seized {
            position,
            owner: position,
            collateral,
            normalized_debt: debt,
            nominal_debt: debt,
        }
    }

    /// An impostor "position" at `label`'s account whose script reports
    /// `Seized { collateral, debt }` to auction 0 of `config` whenever it is pinged.
    pub fn scripted_position(
        &mut self,
        label: &str,
        config: AccountId,
        collateral: u128,
        debt: u128,
    ) -> Actor {
        let (_, account) = self.chain.key(label);
        let auction = auction_actor(self.engine, config, account, 0);
        let seized = Self::impostor_seized(account, collateral, debt);
        self.impostor_with_state(label, script(&[(auction, encode(&seized))]))
    }

    /// The vault's token actor of auction 0 of `(config, position)`.
    pub fn vault_of(&self, config: AccountId, position: AccountId) -> Actor {
        let auction = auction_actor(self.engine, config, position, 0);
        vault_holding(self.engine, self.token, auction.account_id)
    }

    /// The seed of the collateral holding the impostor program owns for the scripted position
    /// `position`, and that holding's account `pda(Impostor, seed)`.
    fn custody_of(&self, position: AccountId) -> (PdaSeed, AccountId) {
        let seed = PdaSeed::new(*position.value());
        let impostor = self.chain.program("impostor");
        (seed, AccountId::for_public_pda(&impostor, &seed))
    }

    /// Makes the scripted position `position` really deliver `amount` collateral to the vault of
    /// auction 0 of `(config, position)` when it reports its seizure. Upstream's token cannot
    /// pay a vault before the engine initialises it (inside `Liquidate`), so the collateral
    /// waits in a holding the impostor program owns, funded by the whale, and the position's
    /// script transfers it to the vault before its other messages, as the mock host's seizure
    /// does.
    ///
    /// # Panics
    /// If `position` holds no script, or a transaction fails.
    pub fn fund_vault(&mut self, config: AccountId, position: AccountId, amount: u128) {
        let (cdef, token) = (self.collateral_def, self.token);
        let (seed, custody) = self.custody_of(position);
        let holding = Actor::new(custody, token);
        let at = self.impostor(position);
        let initialise = ImpostorMsg::ForwardSeeded {
            to: holding,
            message: encode(&TokenMessage::InitializeHolding { definition: cdef }),
            seed,
        };
        self.chain.fund(custody, 1);
        self.chain
            .send(
                at,
                &[at, holding, Actor::new(cdef, token)],
                &[],
                &initialise,
            )
            .expect("the impostor's custody holding is initialised");
        self.transfer(self.whale, cdef, custody, amount)
            .expect("the custody holding is funded");

        let state = self.chain.raw_state(at).expect("a scripted position");
        let script = state.strip_prefix(&SCRIPT_TAG).expect("a script state");
        let reports: Vec<(Actor, Vec<u8>)> = borsh::from_slice(script).expect("a script");
        let deliver = TokenMessage::Transfer {
            to: self.vault_of(config, position).account_id,
            amount,
        };
        let forwards: Vec<SeededForward> = std::iter::once((holding, encode(&deliver), vec![seed]))
            .chain(reports.into_iter().map(|(to, msg)| (to, msg, Vec::new())))
            .collect();
        self.impostor_at(position, Some(seeded_script(&forwards)));
    }

    /// The impostor program's custody holding for the scripted position `position`
    /// ([`World::fund_vault`]); a liquidation through it must declare this actor.
    pub fn impostor_custody(&self, position: AccountId) -> Actor {
        Actor::new(self.custody_of(position).1, self.token)
    }

    /// The keeper liquidates the impostor `position` as auction 0 of `config`, whose bound host
    /// is `host`, claiming the world's time.
    pub fn liquidate_through(
        &mut self,
        config: AccountId,
        host: Actor,
        position: Actor,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let (e, p) = (self.engine, position.account_id);
        let msg = EngineMsg::Liquidate {
            config,
            collateral_def: self.collateral_def,
            position: p,
            nonce: 0,
            now_ms: self.now_ms,
        };
        let keeper_root = Actor::new(self.keeper, e);
        let actors = [
            keeper_root,
            collateral_actor(e, config, self.collateral_def),
            host,
            self.oracle,
            self.chain.clock(),
            Actor::new(config, e),
            record_actor(e, config, p),
            auction_actor(e, config, p, 0),
            position,
            self.impostor_custody(p),
            self.vault_of(config, p),
            Actor::new(self.collateral_def, self.token),
            self.holding(self.keeper, self.collateral_def),
        ];
        let key = self.keeper_key.clone();
        self.chain.send(keeper_root, &actors, &[&key], &msg)
    }
}
