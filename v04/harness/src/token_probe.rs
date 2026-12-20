//! A world whose token program `T` is the `token_probe` stand-in (ADR-084): the host and the
//! engine both name it, so every debit the engine sends lands on the stand-in, which records the
//! grants each one carried ([`debits_seen`]). It moves no balance, so a holding the engine reads
//! is seeded with [`World::seed_holding`], and accounts the real token would have created are
//! funded before each send ([`World::send_funded`]).

use std::borrow::Cow;

use auction_engine_params::args::EngineParamsArgs;
use borsh::BorshSerialize;
use lee::{AccountId, Actor, error::LeeError, program::Program};
use lee_core::program::TransactionEvent;
use mock_host_core::{HostMsg, position_id};
use token_core::{Holding, TAG_HOLDING};

use crate::{Key, World, world::Owner};

/// The `token_probe` program's address, as `Chain::new` installs it.
fn token_probe_program() -> AccountId {
    let program = Program::new(Cow::Borrowed(methods::TOKEN_PROBE_ELF)).expect("a valid guest ELF");
    AccountId::from_builtin_program(program.id())
}

/// The grant sets the stand-in recorded at `actor`, one per debit delivered there, in order.
pub fn debits_seen(w: &World, actor: Actor) -> Vec<Vec<Actor>> {
    w.chain.raw_state(actor).map_or_else(Vec::new, |bytes| {
        borsh::from_slice(&bytes).expect("a token_probe record")
    })
}

impl World {
    /// [`World::bare_at`] with the host's token program, and the world's `token`, the stand-in.
    /// The engine is not initialised.
    pub fn bare_token_probe(redemption_price_ray: u128) -> Self {
        let probe = token_probe_program();
        let mut w = Self::bare_with(redemption_price_ray, |params| params.token = probe);
        assert_eq!(w.chain.program("token_probe"), probe);
        w.token = probe;
        w
    }

    /// The admin's `Init` with `params` (no reference oracle, no protocol genesis) and
    /// `SetCollateral`, then the host bound to the config actor.
    ///
    /// # Panics
    /// If any of these transactions fails.
    pub fn init_token_probe(&mut self, params: EngineParamsArgs) {
        let key = self.admin_key.clone();
        let root = Actor::new(self.admin, self.engine);
        let init = self.init_msg_with(params);
        let actors = self.proxy_actors(self.admin, &init);
        self.send_funded(root, &actors, &[&key], &init)
            .expect("the engine is initialised");
        let set = self.set_collateral_msg(Self::collateral_args());
        let actors = self.proxy_actors(self.admin, &set);
        self.send_funded(root, &actors, &[&key], &set)
            .expect("the collateral is configured");
        self.bind_host().expect("the host binds the config actor");
    }

    /// [`crate::Chain::send`] after funding every declared account that does not exist yet (the
    /// real token would have created its holdings).
    pub fn send_funded(
        &mut self,
        root: Actor,
        actors: &[Actor],
        signers: &[&Key],
        msg: &impl BorshSerialize,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        for actor in actors {
            if !self.chain.account_exists(actor.account_id) {
                self.chain.fund(actor.account_id, 1);
            }
        }
        self.chain.send(root, actors, signers, msg)
    }

    /// A fresh signer `label` opens a host position of `collateral` and generates `debt` through
    /// the host's proxy (the stand-in moves nothing); recorded as an owner. Returns the position.
    ///
    /// # Panics
    /// If either transaction fails.
    pub fn open_probe_position(&mut self, label: &str, collateral: u128, debt: u128) -> AccountId {
        let (key, owner) = self.chain.key(label);
        self.chain.fund(owner, 1);
        let host = self.host_prog;
        let (proxy, params) = (Actor::new(owner, host), self.params);
        let position = Actor::new(position_id(host, owner), host);
        let proxied = |message| HostMsg::Proxy {
            params: params.account_id,
            message: Box::new(message),
        };
        let open = proxied(HostMsg::OpenPosition { owner, collateral });
        let actors = [proxy, params, position, Actor::new(owner, self.token)];
        self.send_funded(proxy, &actors, &[&key], &open)
            .expect("the position opens");
        let generate = proxied(HostMsg::GenerateDebt {
            normalized_debt: debt,
            to: owner,
        });
        let actors = [
            proxy,
            params,
            position,
            Actor::new(self.stable_def, self.token),
        ];
        self.send_funded(proxy, &actors, &[&key], &generate)
            .expect("debt is generated");
        self.owners.push(Owner {
            key,
            account: owner,
            position: position.account_id,
        });
        position.account_id
    }

    /// The stand-in's holding of `definition` for `owner` reads `balance`.
    ///
    /// # Panics
    /// If the root message fails.
    pub fn seed_holding(&mut self, owner: AccountId, definition: AccountId, balance: u128) {
        let holding = self.holding(owner, definition);
        let state = Holding {
            tag: TAG_HOLDING,
            owner,
            definition,
            balance,
        };
        self.send_funded(holding, &[holding], &[], &state)
            .expect("the stand-in stores the holding");
    }
}
