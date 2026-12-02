//! Worlds for the grant tests (ADR-084) whose oracle or host is a `grant_probe` stand-in: the
//! probe panics `probe: authorized` on any delivery that carries a grant, so a transaction that
//! applies (or fails with the engine's own refusal) shows no grant reached it.

use std::borrow::Cow;

use engine_core::msg::EngineMsg;
use lee::{AccountId, Actor, program::Program};
use mock_host_core::{Params, TAG_PARAMS};
use oracle_core::OracleState;
use risk_core::RiskArgs;

use crate::world::{MIN_CR_RAY, RAY, SAFE_PRICE_RAY};
use crate::{Key, World};

/// The account of the probe oracle: any fresh account, since a root message at the probe writes
/// its state without a signature.
const PROBE_ORACLE_ACCOUNT: [u8; 32] = [0x0a; 32];

/// The `grant_probe` program's address, as `Chain::new` installs it.
fn grant_probe_program() -> AccountId {
    let program = Program::new(Cow::Borrowed(methods::GRANT_PROBE_ELF)).expect("a valid guest ELF");
    AccountId::from_builtin_program(program.id())
}

/// A host stand-in bound to the world's config, and the ping target it pings on any message other
/// than a read (the probe actor at the collateral actor's account).
pub struct ProbeHost {
    pub host: Actor,
    pub target: Actor,
}

impl World {
    /// [`World::new_at`] with the oracle replaced by a `grant_probe` read stand-in holding an
    /// `OracleState` (the host's oracle and the engine's are the same actor, ADR-028). The real
    /// oracle stays deployed but nothing reads it; publish with [`World::set_probe_price`].
    pub fn with_probe_oracle(redemption_price_ray: u128) -> Self {
        let oracle = Actor::new(AccountId::new(PROBE_ORACLE_ACCOUNT), grant_probe_program());
        let mut w = Self::bare_with(redemption_price_ray, |params| params.oracle = oracle);
        assert_eq!(w.chain.program("grant_probe"), oracle.program_account_id);
        w.oracle = oracle;
        w.chain.fund(oracle.account_id, 1);
        w.set_probe_price(SAFE_PRICE_RAY);
        let key = w.admin_key.clone();
        let init = w.init_msg();
        w.send_engine(w.admin, &[&key], &init)
            .expect("the engine is initialised");
        let set = w.set_collateral_msg_with(Self::collateral_args(), RiskArgs::legacy());
        w.send_engine(w.admin, &[&key], &set)
            .expect("the collateral is configured");
        w.bind_host().expect("the host binds the config actor");
        w
    }

    /// The probe oracle of [`World::with_probe_oracle`] holds `price_ray` published at the world's
    /// current time.
    pub fn set_probe_price(&mut self, price_ray: u128) {
        let state = OracleState {
            price_ray,
            timestamp_ms: self.now_ms,
            ..OracleState::new(self.publisher)
        };
        let oracle = self.oracle;
        self.chain
            .send(oracle, &[oracle], &[], &state)
            .expect("the probe oracle stores its state");
    }

    /// [`World::bare`] with the engine initialised and configured against a `grant_probe` host
    /// stand-in, signed by `"probe-host"`, that never seizes: a liquidation's `Finish` sentinel
    /// then fails with `NotAuctioning`.
    pub fn with_probe_host() -> (Self, ProbeHost) {
        let mut w = Self::bare();
        let probe = w.chain.program("grant_probe");
        let (host_key, host_account) = w.chain.key("probe-host");
        w.chain.fund(host_account, 1);
        let host = Actor::new(host_account, probe);
        let target = Actor::new(w.collateral.account_id, probe);
        let params = Params {
            tag: TAG_PARAMS,
            admin: target,
            token: w.token,
            stable_def: w.stable_def,
            collateral_def: w.collateral_def,
            oracle: w.oracle,
            redemption_price_ray: RAY,
            min_cr_ray: MIN_CR_RAY,
            engine_actor: Some(w.config),
            pending: None,
            is_frozen: false,
        };
        w.chain
            .send(host, &[host], &[&host_key], &params)
            .expect("the stand-in host stores its params");
        let admin_key = w.admin_key.clone();
        let mut init = w.init_msg();
        if let EngineMsg::Init { host: bound, .. } = &mut init {
            *bound = host;
        }
        w.send_engine(w.admin, &[&admin_key], &init)
            .expect("the engine binds the stand-in host");
        let set = w.set_collateral_msg(Self::collateral_args());
        w.send_with_host(host, &admin_key, &set)
            .expect("the collateral observes through the stand-in host");
        (w, ProbeHost { host, target })
    }

    /// The admin's proxied `msg` with the host params actor replaced by `host` among its actors.
    fn send_with_host(
        &mut self,
        host: Actor,
        admin_key: &Key,
        msg: &EngineMsg,
    ) -> Result<Vec<lee_core::program::TransactionEvent>, lee::error::LeeError> {
        let actors: Vec<Actor> = self
            .proxy_actors(self.admin, msg)
            .into_iter()
            .map(|actor| if actor == self.params { host } else { actor })
            .collect();
        let root = Actor::new(self.admin, self.engine);
        self.chain.send(root, &actors, &[admin_key], msg)
    }
}
