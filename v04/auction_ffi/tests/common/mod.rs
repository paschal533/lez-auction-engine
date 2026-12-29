//! The in-process chain behind [`Node`], so that the views, quotes and plans run against the real
//! guest programs. A plan is sent from its JSON alone, as the module would send it.
#![allow(
    dead_code,
    clippy::allow_attributes,
    reason = "each test file uses its own part of this"
)]

use std::{cell::RefCell, collections::BTreeMap, io, rc::Rc};

use auction_ffi::{
    ctx::{Ctx, CtxJson},
    deployment::{Deployment, Program},
    error::{Error, Result},
    id::Id,
    node::{Landed, Node},
    prepare, view,
};
use borsh::BorshSerialize;
use harness::{Key, World, world::Forward};
use lee::{AccountId, Actor, Authority};
use mock_host_core::HostMsg;
use sdk::scan::{BlockSummary, TxSummary};
use serde_json::{Value, json};
use tempfile::TempDir;

/// Message bytes as they are.
struct Raw(Vec<u8>);

impl BorshSerialize for Raw {
    fn serialize<W: io::Write>(&self, writer: &mut W) -> io::Result<()> {
        writer.write_all(&self.0)
    }
}

#[derive(Clone)]
pub struct Bench {
    pub world: Rc<RefCell<World>>,
    pub blocks: Rc<RefCell<Vec<BlockSummary>>>,
    pub labels: BTreeMap<String, Id>,
    keys: Vec<Key>,
    pub file: Deployment,
    pub dir: Rc<TempDir>,
}

struct InProcess {
    world: Rc<RefCell<World>>,
    blocks: Rc<RefCell<Vec<BlockSummary>>>,
}

impl Node for InProcess {
    fn state(&self, actor: Actor) -> Result<Option<Vec<u8>>> {
        let state = self.world.borrow().chain.raw_state(actor);
        Ok(state.filter(|bytes| !bytes.is_empty()))
    }

    fn exists(&self, account: AccountId) -> Result<bool> {
        Ok(self.world.borrow().chain.account_exists(account))
    }

    fn nonce(&self, _account: AccountId) -> Result<u128> {
        Err(Error::Chain("the bench has no nonces".into()))
    }

    fn head(&self) -> Result<u64> {
        Ok(self.blocks.borrow().last().map_or(0, |b| b.id))
    }

    fn blocks(&self, from: u64, to: u64) -> Result<Vec<BlockSummary>> {
        let blocks = self.blocks.borrow();
        let asked = blocks.iter().filter(|b| (from..=to).contains(&b.id));
        Ok(asked.cloned().collect())
    }

    fn landed(&self, _hash: [u8; 32]) -> Result<Option<Landed>> {
        Err(Error::Chain("the bench has no receipts".into()))
    }
}

fn block_hash(id: u64) -> [u8; 32] {
    let mut hash = [0xb1; 32];
    hash[..8].copy_from_slice(&id.to_le_bytes());
    hash
}

impl Bench {
    pub fn new(world: World) -> Self {
        let pinned = |account: AccountId| Program {
            account: Id(account),
            image_id: None,
        };
        let file = Deployment {
            network: "localnet".into(),
            sequencer_url: "http://127.0.0.1:1".into(),
            engine: pinned(world.engine),
            host: pinned(world.host_prog),
            token: pinned(world.token),
            config: Some(Id(world.config.account_id)),
            engine_admin: Some(Id(world.admin)),
            chain_anchor: Some(hex::encode(block_hash(2))),
        };
        let mut bench = Self {
            keys: vec![world.keeper_key.clone(), world.admin_key.clone()],
            labels: BTreeMap::from([
                ("keeper-coll".to_owned(), Id(world.keeper)),
                ("admin".to_owned(), Id(world.admin)),
            ]),
            world: Rc::new(RefCell::new(world)),
            blocks: Rc::default(),
            file,
            dir: Rc::new(tempfile::tempdir().expect("a directory")),
        };
        // Blocks 1 and 2: the second is the chain's anchor.
        bench.block(None);
        bench.block(None);
        bench
    }

    /// Names `key`'s account and lets [`Bench::send`] sign with it.
    pub fn name(&mut self, label: &str, key: &Key) -> AccountId {
        self.labels.insert(label.to_owned(), Id(key.account()));
        self.keys.push(key.clone());
        key.account()
    }

    /// Appends a block, with `tx` in it if given.
    fn block(&mut self, tx: Option<(Actor, Vec<u8>, bool)>) {
        let mut blocks = self.blocks.borrow_mut();
        let last = blocks.last().map_or(0, |b| b.id);
        let id = last.saturating_add(1);
        let txs = tx.into_iter().map(|(root, message, reverted)| TxSummary {
            hash: block_hash(id.saturating_add(1_000_000)),
            root_to: Some(root),
            message,
            reverted,
        });
        blocks.push(BlockSummary {
            id,
            hash: block_hash(id),
            prev_hash: block_hash(last),
            timestamp_ms: 0,
            txs: txs.collect(),
        });
    }

    /// Puts the host's `OpenPosition` of `owner` in a block, for a position the world opened
    /// itself.
    pub fn show_opening(&mut self, owner: AccountId) {
        let (host, params) = {
            let w = self.world.borrow();
            (w.host_prog, w.params.account_id)
        };
        let open = HostMsg::OpenPosition {
            owner,
            collateral: 1,
        };
        let message = HostMsg::Proxy {
            params,
            message: Box::new(open),
        };
        let bytes = borsh::to_vec(&message).expect("encodes");
        self.block(Some((Actor::new(owner, host), bytes, false)));
    }

    pub fn ctx(&self) -> Ctx {
        self.ctx_with(&self.file)
    }

    pub fn ctx_json(&self) -> CtxJson {
        CtxJson {
            deployment: self.dir.path().join("deployment.json"),
            state_dir: self.dir.path().join("state"),
            config: None,
            labels: self.labels.clone(),
            payer: None,
            drop_after_blocks: None,
            budget_ms: None,
        }
    }

    pub fn ctx_with(&self, file: &Deployment) -> Ctx {
        let node = InProcess {
            world: Rc::clone(&self.world),
            blocks: Rc::clone(&self.blocks),
        };
        Ctx::over(Box::new(node), file.clone(), self.ctx_json()).expect("a context")
    }

    pub fn view(&self, req: Value) -> Result<Value> {
        view::dispatch(&self.ctx(), &req)
    }

    /// The view, which must answer.
    pub fn see(&self, req: Value) -> Value {
        let asked = req.to_string();
        self.view(req)
            .unwrap_or_else(|err| panic!("{asked}: {err}"))
    }

    pub fn scan(&self) {
        let page = self.see(json!({ "view": "scan", "max_blocks": 500 }));
        assert_eq!(page["done"], true, "{page}");
    }

    pub fn prepare(&self, req: &Value) -> Result<Value> {
        prepare::handle(&self.ctx(), req)
    }

    /// Prepares `req` and sends its steps in order, each signed by exactly the accounts it names.
    pub fn act(&mut self, req: Value) -> Value {
        let prepared = self
            .prepare(&req)
            .unwrap_or_else(|err| panic!("{req}: {err}"));
        for step in prepared["steps"].as_array().expect("steps") {
            self.send(step).unwrap_or_else(|err| panic!("{req}: {err}"));
        }
        prepared
    }

    /// Sends a step from its JSON, the payer standing in for a signer as on a real chain.
    pub fn send(&mut self, step: &Value) -> std::result::Result<(), String> {
        let text = |v: &Value| v.as_str().expect("a string").to_owned();
        let id = |v: &Value| {
            let bytes: [u8; 32] = hex::decode(text(v))
                .expect("hex")
                .try_into()
                .expect("32 bytes");
            AccountId::new(bytes)
        };
        let actors: Vec<(Actor, Authority)> = step["accounts"]
            .as_array()
            .expect("accounts")
            .iter()
            .map(|a| {
                let authority = match a["signer"].as_bool().expect("a flag") {
                    true => Authority::Signer,
                    false => Authority::None,
                };
                (Actor::new(id(&a["id"]), id(&a["program"])), authority)
            })
            .collect();
        let root = usize::try_from(step["root"].as_u64().expect("an index")).expect("fits");
        let root = actors.get(root).expect("one of the actors").0;
        let message = hex::decode(text(&step["message"])).expect("hex");
        let signers: Vec<Id> = step["signers"]
            .as_array()
            .expect("signers")
            .iter()
            .map(|s| text(s).parse::<AccountId>().expect("an id").into())
            .collect();
        assert_eq!(
            signers.first(),
            Some(&Id(id(&step["payer"]))),
            "payer first"
        );
        let keys: Vec<&Key> = signers
            .iter()
            .map(|s| {
                let held = self.keys.iter().find(|key| key.account() == s.0);
                held.unwrap_or_else(|| panic!("no key for {s} in {}", step["what"]))
            })
            .collect();
        let sent = self
            .world
            .borrow_mut()
            .chain
            .send_marked(root, &actors, &keys, &Raw(message.clone()))
            .map(|_events| ())
            .map_err(|err| err.to_string());
        self.block(Some((root, message, sent.is_err())));
        sent
    }

    pub fn advance(&self, ms: u64) {
        let mut w = self.world.borrow_mut();
        let now = w.now_ms.saturating_add(ms);
        w.set_now_ms(now);
    }
}

/// The world's relay message, for comparing what `oracle_publish` sends.
pub fn forward(to: Actor, message: &impl BorshSerialize) -> Vec<u8> {
    borsh::to_vec(&Forward::new(to, message)).expect("encodes")
}

pub fn amount(v: &Value) -> u128 {
    v.as_str()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("{v} is not an amount"))
}

pub fn text(v: &Value) -> String {
    v.as_str()
        .unwrap_or_else(|| panic!("{v} is not text"))
        .to_owned()
}

pub fn kind<T: std::fmt::Debug>(result: Result<T>) -> &'static str {
    result.expect_err("refused").kind()
}
