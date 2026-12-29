//! Following a transaction over separate calls, on a node whose answers the test sets.
#![expect(
    clippy::indexing_slicing,
    reason = "a member that a JSON reply lacks reads as null"
)]

mod common;

use std::{cell::Cell, path::Path, rc::Rc};

use auction_ffi::{
    ctx::{Ctx, CtxJson},
    deployment::Deployment,
    error::{Error, Result},
    node::{Landed, Node},
    track,
};
use common::{kind, text};
use lee::{AccountId, Actor};
use sdk::scan::BlockSummary;
use serde_json::{Value, json};
use tempfile::TempDir;

#[derive(Default)]
struct Chain {
    head: Cell<u64>,
    nonce: Cell<u128>,
    landed: Cell<Option<Landed>>,
    down: Cell<bool>,
}

struct Scripted(Rc<Chain>);

impl Scripted {
    fn up<T>(&self, value: T) -> Result<T> {
        match self.0.down.get() {
            true => Err(Error::Chain("down".into())),
            false => Ok(value),
        }
    }
}

impl Node for Scripted {
    fn state(&self, _actor: Actor) -> Result<Option<Vec<u8>>> {
        self.up(None)
    }
    fn exists(&self, _account: AccountId) -> Result<bool> {
        self.up(true)
    }
    fn nonce(&self, _account: AccountId) -> Result<u128> {
        self.up(self.0.nonce.get())
    }
    fn head(&self) -> Result<u64> {
        self.up(self.0.head.get())
    }
    fn blocks(&self, _from: u64, _to: u64) -> Result<Vec<BlockSummary>> {
        self.up(Vec::new())
    }
    fn landed(&self, _hash: [u8; 32]) -> Result<Option<Landed>> {
        self.up(self.0.landed.get())
    }
}

struct Desk {
    chain: Rc<Chain>,
    dir: TempDir,
}

const HASH: &str = "0x1111111111111111111111111111111111111111111111111111111111111111";

impl Desk {
    fn new() -> Self {
        let chain = Rc::new(Chain::default());
        chain.head.set(100);
        chain.nonce.set(7);
        Self {
            chain,
            dir: tempfile::tempdir().expect("a directory"),
        }
    }

    fn json(&self) -> CtxJson {
        let ctx = json!({
            "deployment": "unused.json", "state_dir": self.dir.path(), "drop_after_blocks": 5,
        });
        serde_json::from_value(ctx).expect("a context")
    }

    fn ctx(&self) -> Ctx {
        let id = AccountId::new([9; 32]).to_string();
        let file = json!({
            "network": "localnet", "sequencer_url": "http://127.0.0.1:1",
            "engine": { "account": id }, "host": { "account": id }, "token": { "account": id },
        });
        let file = Deployment::from_json(&file.to_string(), "test").expect("a file");
        let node = Scripted(Rc::clone(&self.chain));
        Ctx::over(Box::new(node), file, self.json()).expect("a context")
    }

    fn begin(&self) -> Result<Value> {
        let signer = AccountId::new([1; 32]).to_string();
        track::begin(&self.ctx(), &json!({ "signer": signer }))
    }

    fn poll(&self, tracking: &Value, hash: Option<&str>) -> Result<Value> {
        let req = json!({ "tracking": tracking, "tx_hash": hash });
        track::poll(&self.ctx(), &req)
    }

    fn end(&self, tracking: &Value, outcome: &str) -> Result<Value> {
        track::end(
            &self.json(),
            &json!({ "tracking": tracking, "outcome": outcome }),
        )
    }
}

#[test]
fn one_transaction_at_a_time_until_its_end() {
    let desk = Desk::new();
    let t = desk.begin().expect("begins");
    assert_eq!(kind(desk.begin()), "in_flight");
    desk.end(&t, "included").expect("ends");
    let again = desk.begin().expect("begins again");
    // The first tracking no longer owns the lock and can't take it away.
    desk.end(&t, "dropped").expect("ends");
    assert!(Path::new(&text(&again["lock_path"])).exists());
    // An unknown outcome keeps it until the chain resolves it.
    desk.end(&again, "unknown").expect("ends");
    assert_eq!(kind(desk.begin()), "in_flight");
    desk.chain.head.set(105);
    desk.begin().expect("the window is over");
    desk.chain.nonce.set(8);
    desk.begin().expect("the nonce moved");
}

#[test]
fn the_answer_comes_from_the_transaction_s_own_receipt() {
    let desk = Desk::new();
    let t = desk.begin().expect("begins");
    let state = |landed, head| {
        desk.chain.landed.set(landed);
        desk.chain.head.set(head);
        desk.poll(&t, Some(HASH)).expect("polls")
    };
    assert_eq!(
        state(None, 101),
        json!({ "state": "pending", "blocks_waited": 1 })
    );
    let at = |reverted| {
        Some(Landed {
            block: 102,
            reverted,
        })
    };
    assert_eq!(
        state(at(false), 102),
        json!({ "state": "included", "block": 102 })
    );
    // Charged, in a block, and nothing happened: never reported as done.
    desk.chain.nonce.set(8);
    assert_eq!(
        state(at(true), 102),
        json!({ "state": "reverted", "block": 102 })
    );
    assert_eq!(
        state(None, 105),
        json!({ "state": "dropped", "height": 105 })
    );
    desk.chain.down.set(true);
    assert_eq!(kind(desk.poll(&t, Some(HASH))), "chain", "never dropped");
}

#[test]
fn without_a_hash_the_nonce_answers_and_says_less() {
    let desk = Desk::new();
    let t = desk.begin().expect("begins");
    assert_eq!(desk.poll(&t, None).expect("polls")["state"], "pending");
    desk.chain.nonce.set(8);
    let landed = desk.poll(&t, None).expect("polls");
    assert_eq!(landed, json!({ "state": "included", "block": null }));
}

#[test]
fn a_failed_begin_leaves_no_lock() {
    let desk = Desk::new();
    desk.chain.down.set(true);
    assert_eq!(kind(desk.begin()), "chain");
    desk.chain.down.set(false);
    desk.begin().expect("no lock is in the way");
}

#[test]
fn a_lock_cut_short_by_a_crash_is_replaced() {
    let desk = Desk::new();
    let t = desk.begin().expect("begins");
    std::fs::write(text(&t["lock_path"]), "{\"own").expect("writes");
    desk.begin().expect("begins");
}

#[test]
fn a_tracking_that_was_changed_can_t_name_another_file() {
    let desk = Desk::new();
    let t = desk.begin().expect("begins");
    let other = desk.dir.path().join("deployment.json");
    std::fs::write(&other, "{}").expect("writes");
    let mut elsewhere = t.clone();
    elsewhere["lock_path"] = json!(other);
    let mut above = t.clone();
    above["lock_path"] = json!(desk.dir.path().join("locks/../deployment.json"));
    let mut someone = t.clone();
    someone["signer"] = json!(AccountId::new([2; 32]).to_string());
    for changed in [elsewhere, above, someone] {
        assert_eq!(kind(desk.end(&changed, "included")), "bad_request");
        assert_eq!(kind(desk.poll(&changed, None)), "bad_request");
    }
    assert!(other.exists());
    assert_eq!(kind(desk.end(&t, "perhaps")), "bad_request");
    assert_eq!(kind(desk.poll(&t, Some("0x12"))), "bad_request");
}
