//! Every command against a module that answers from a script: what is asked, what is printed, and
//! the exit code.

use std::{cell::RefCell, collections::VecDeque};

use auction_cli::{
    args::Cli,
    error::{Error, Result},
    module::Module,
    run::{Session, run},
};
use clap::Parser as _;
use serde_json::{Value, json};

/// Answers `configure` and `openWallet` with success and everything else in turn, and keeps what it
/// was asked.
struct Script {
    answers: RefCell<VecDeque<Result<Value>>>,
    asked: RefCell<Vec<(String, Value)>>,
}

impl Script {
    fn new(answers: impl IntoIterator<Item = Value>) -> Self {
        Self::with(answers.into_iter().map(Ok))
    }

    fn with(answers: impl IntoIterator<Item = Result<Value>>) -> Self {
        Self {
            answers: RefCell::new(answers.into_iter().collect()),
            asked: RefCell::default(),
        }
    }

    fn note(&self, event: &str) {
        self.asked
            .borrow_mut()
            .push((event.to_owned(), Value::Null));
    }

    /// Every call and turn, in order.
    fn events(&self) -> Vec<String> {
        let asked = self.asked.borrow();
        asked.iter().map(|(name, _)| name.clone()).collect()
    }

    /// The requests to `method`.
    fn asked(&self, method: &str) -> Vec<Value> {
        let asked = self.asked.borrow();
        let to_method = asked.iter().filter(|(name, _)| name == method);
        to_method.map(|(_, request)| request.clone()).collect()
    }
}

impl Module for Script {
    fn call(&self, method: &str, request: Option<&Value>) -> Result<Value> {
        let request = request.cloned().unwrap_or(Value::Null);
        self.asked.borrow_mut().push((method.to_owned(), request));
        if matches!(method, "configure" | "openWallet") {
            return Ok(json!({}));
        }
        let next = self.answers.borrow_mut().pop_front();
        next.unwrap_or_else(|| panic!("{method} was not expected"))
    }

    fn begin_turn(&self) -> Result<()> {
        self.note("begin turn");
        Ok(())
    }

    fn end_turn(&self) {
        self.note("end turn");
    }
}

struct Ran {
    result: Result<()>,
    out: String,
    err: String,
}

impl Ran {
    fn code(&self) -> u8 {
        self.result.as_ref().err().map_or(0, Error::exit_code)
    }

    fn message(&self) -> String {
        self.result.as_ref().expect_err("a failure").to_string()
    }
}

fn cli(script: &Script, line: &str) -> Ran {
    let args = ["auction-cli"].into_iter().chain(line.split_whitespace());
    let cli = Cli::try_parse_from(args).expect("the command line parses");
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let result = run(
        &cli,
        &mut Session {
            module: script,
            password: "secret".into(),
            json: cli.json,
            out: &mut out,
            err: &mut err,
            sleep: |_| {},
        },
    );
    let text = |bytes| String::from_utf8(bytes).expect("UTF-8");
    Ran {
        result,
        out: text(out),
        err: text(err),
    }
}

fn submitted(steps: u64) -> Value {
    json!({
        "txId": "tx1", "hash": "aa", "what": "bid", "step": 0, "steps": steps, "tracking": {},
        "facts": [{ "key": "charged", "value": "100000" }], "check": "list-auctions",
    })
}

fn page(done: bool) -> Value {
    json!({ "scanned_to": 40, "head": 40, "done": done, "restarted": false, "note": null })
}

const BID: &str = "bid --auction A --coin-in-max 100000 --bidder-stable s --bidder-collateral c";

/// The module has one context for everybody: from `configure` to the submit, nobody else may set it.
#[test]
fn a_command_holds_its_turn_until_the_transaction_is_sent() {
    let included = json!({ "state": "included", "block": 9 });
    let script = Script::new([submitted(1), included]);
    assert_eq!(cli(&script, BID).code(), 0);
    let events = script.events();
    let order = [
        "begin turn",
        "configure",
        "openWallet",
        "submit",
        "end turn",
        "txStatus",
    ];
    assert_eq!(events, order);
}

#[test]
fn watch_hands_over_its_context_again_every_round() {
    let empty = || json!({ "items": [] });
    let script = Script::new([page(true), empty(), page(true), empty()]);
    assert_eq!(cli(&script, "watch --iterations 2").code(), 0);
    let round = ["begin turn", "configure", "rescan", "view", "end turn"];
    assert_eq!(script.events(), [round, round].concat());
}

#[test]
fn following_a_transaction_the_daemon_has_forgotten_does_not_say_to_go_on() {
    let script =
        Script::new([json!({ "error": "no transaction in flight", "kind": "unknown_tx" })]);
    let ran = cli(&script, "follow tx3");
    assert_eq!(ran.code(), 6);
    assert!(ran.message().contains("does not follow tx3"));
    assert!(!ran.message().contains("auction-cli follow"));
}

#[test]
fn a_bid_sends_amounts_as_text_and_follows_both_steps() {
    let script = Script::new([
        submitted(2),
        json!({ "state": "pending" }),
        json!({ "state": "next", "step": 1, "steps": 2, "hash": "bb" }),
        json!({ "state": "included", "block": 41 }),
    ]);
    let ran = cli(&script, BID);
    assert_eq!(ran.code(), 0, "{:?}", ran.result);
    assert_eq!(
        script.asked("submit"),
        [json!({
            "action": "bid", "auction": "A", "coin_in_max": "100000", "bidder_stable": "s",
            "bidder_collateral": "c", "slippage_bps": 50, "min_out": null,
        })]
    );
    assert_eq!(
        ran.out,
        "charged              100000\n\
         sent as              tx1\n\
         step 1 of 2          aa\n\
         step 2 of 2          bb\n\
         in block             41\n"
    );
}

#[test]
fn the_context_has_absolute_paths_and_the_password_only_goes_to_the_wallet() {
    let script = Script::new([json!([])]);
    let ran = cli(
        &script,
        "--deployment d.json --state-dir st --wallet-home w --payer me --drop-after-blocks 9 accounts",
    );
    assert_eq!(ran.code(), 0);
    let [ctx] = &script.asked("configure")[..] else {
        panic!("one configure");
    };
    for path in ["deployment", "state_dir", "wallet_home"] {
        let path = ctx.get(path).and_then(Value::as_str).expect("a path");
        assert!(std::path::Path::new(path).is_absolute(), "{path}");
    }
    assert_eq!(ctx.get("payer"), Some(&json!("me")));
    assert_eq!(ctx.get("drop_after_blocks"), Some(&json!(9)));
    assert!(!ctx.to_string().contains("secret"));
    assert_eq!(
        script.asked("openWallet"),
        [json!({ "password": "secret" })]
    );
    assert!(!ran.out.contains("secret") && !ran.err.contains("secret"));
}

#[test]
fn a_read_leaves_the_wallet_closed() {
    let script = Script::new([json!({ "discount_ray": "37777777777777777777777777" })]);
    let ran = cli(&script, "quote-bid --auction A --coin-in-max 5");
    assert_eq!(ran.code(), 0);
    assert!(script.asked("openWallet").is_empty());
    assert_eq!(ran.out, "discount ray         3.77 %\n");
}

#[test]
fn lists_read_every_new_page_first() {
    let live = json!({
        "items": [{
            "id": "A", "collateral_left": "400", "lot": "500", "raised": "10", "target": "90",
            "discount_ray": "20000000000000000000000000", "bids": 1, "paused": null,
        }],
        "skipped": [{ "id": "B", "reason": "another config" }],
    });
    let script = Script::new([page(false), page(true), live]);
    let ran = cli(&script, "list-auctions");
    assert_eq!(ran.code(), 0);
    assert_eq!(
        ran.out,
        "read to block 40\nA  live  400 left of 500  raised 10 of 90  discount 2.00 %  1 bid(s)\n"
    );
    assert_eq!(ran.err, "warning: skipped B: another config\n");
}

#[test]
fn at_risk_shows_what_can_be_liquidated_unless_asked_for_all() {
    let rows = json!({ "items": [
        { "position": "P", "cr_bps": 15_000, "min_cr_bps": 20_000, "liquidatable": true },
        { "position": "Q", "cr_bps": 25_000, "min_cr_bps": 20_000, "liquidatable": false },
    ]});
    let ran = cli(&Script::new([page(true), rows.clone()]), "list-at-risk");
    assert!(ran.out.contains("P  ratio 150.00 % of 200.00 %") && !ran.out.contains("Q  "));
    let ran = cli(&Script::new([page(true), rows]), "list-at-risk --all");
    assert!(ran.out.contains("P  ") && ran.out.contains("Q  "));
}

#[test]
fn each_way_a_transaction_can_fail_has_its_exit_code() {
    let end = |outcome: &str| json!({ "state": outcome, "outcome": outcome, "block": 7, "includedSteps": 1, "step": 1 });
    let ran = cli(&Script::new([submitted(2), end("dropped")]), BID);
    assert_eq!(ran.code(), 3, "{}", ran.message());
    assert!(ran.message().contains("The 1 step(s) before it did apply"));
    let ran = cli(&Script::new([submitted(2), end("reverted")]), BID);
    assert_eq!(ran.code(), 5, "{}", ran.message());
    assert!(ran.message().contains("block 7"), "{}", ran.message());

    let refused = json!({ "error": "the engine would reject this", "kind": "engine" });
    assert_eq!(cli(&Script::new([refused]), BID).code(), 1);
    let mismatch = json!({ "error": "engine: expected", "kind": "mismatch" });
    assert_eq!(cli(&Script::new([mismatch]), BID).code(), 2);
    let not_sent =
        json!({ "error": "no", "kind": "refused", "outcome": "dropped", "includedSteps": 0 });
    assert_eq!(cli(&Script::new([not_sent]), BID).code(), 3);
    let unknown = json!({ "error": "no answer", "kind": "send", "outcome": "unknown" });
    let ran = cli(&Script::new([unknown]), BID);
    assert_eq!(ran.code(), 6);
    assert!(
        ran.message().contains("before sending again"),
        "{}",
        ran.message()
    );
}

#[test]
fn a_node_that_does_not_answer_a_poll_is_asked_again() {
    let trouble = || json!({ "error": "chain: no answer", "kind": "chain" });
    let included = json!({ "state": "included", "block": 9 });
    let script = Script::new([submitted(1), trouble(), trouble(), included]);
    assert_eq!(cli(&script, BID).code(), 0);

    let script = Script::new(std::iter::once(submitted(1)).chain((0..5).map(|_| trouble())));
    let ran = cli(&script, BID);
    assert_eq!(ran.code(), 6);
    assert!(
        ran.message().contains("auction-cli follow tx1"),
        "{}",
        ran.message()
    );
    assert!(ran.message().contains("auction-cli list-auctions"));
    assert_eq!(script.asked("submit").len(), 1, "nothing is sent twice");
}

#[test]
fn a_submit_without_an_answer_is_never_repeated() {
    let script = Script::with([Err(Error::Daemon("timed out".into()))]);
    let ran = cli(&script, BID);
    assert_eq!(ran.code(), 6);
    assert_eq!(script.asked("submit").len(), 1);
}

#[test]
fn watch_goes_round_as_often_as_it_is_told() {
    let empty = || json!({ "items": [] });
    let script = Script::new([page(true), empty(), page(true), empty()]);
    let ran = cli(&script, "watch --iterations 2");
    assert_eq!(ran.code(), 0);
    assert_eq!(ran.out.matches("no live auctions").count(), 2);
}

#[test]
fn json_prints_the_replies_as_they_came() {
    let included = json!({ "state": "included", "block": 9 });
    let ran = cli(
        &Script::new([submitted(1), included.clone()]),
        &format!("--json {BID}"),
    );
    let lines: Vec<Value> = ran
        .out
        .lines()
        .map(|line| serde_json::from_str(line).expect("JSON"))
        .collect();
    assert_eq!(lines, [submitted(1), included]);
}

#[test]
fn slippage_can_not_remove_the_bound() {
    let line = format!("auction-cli {BID} --slippage-bps 10000");
    assert!(Cli::try_parse_from(line.split(' ')).is_err());
}
