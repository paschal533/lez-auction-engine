//! The process boundary, with a script in place of `logosctl`.
#![cfg(unix)]

use std::{
    cell::RefCell, fs, os::unix::fs::PermissionsExt as _, path::PathBuf, sync::mpsc, thread,
    time::Duration,
};

use auction_cli::module::{Logosctl, Module as _};
use serde_json::{Value, json};
use tempfile::TempDir;

/// A `logosctl` that runs `body` with its arguments, and the directory that holds it.
fn logosctl(body: &str) -> (TempDir, Logosctl) {
    let dir = tempfile::tempdir().expect("a directory");
    let binary = dir.path().join("logosctl");
    fs::write(&binary, format!("#!/bin/sh\n{body}\n")).expect("the script");
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).expect("executable");
    let session = Some(PathBuf::from("/session"));
    (dir, at(binary, session))
}

fn at(binary: PathBuf, session: Option<PathBuf>) -> Logosctl {
    Logosctl {
        binary,
        session,
        turn: RefCell::default(),
    }
}

#[test]
fn two_commands_take_turns_at_one_daemon() {
    let dir = tempfile::tempdir().expect("a session directory");
    let command = |session: PathBuf| at("logosctl".into(), Some(session));
    let first = command(dir.path().into());
    first.begin_turn().expect("the first turn");
    let (session, (done, waited)) = (dir.path().into(), mpsc::channel());
    let second = thread::spawn(move || {
        let second = command(session);
        second.begin_turn().expect("the second turn");
        done.send(()).expect("the test still runs");
    });
    let soon = Duration::from_millis(300);
    assert!(waited.recv_timeout(soon).is_err(), "the second one waits");
    first.end_turn();
    let later = Duration::from_secs(20);
    waited.recv_timeout(later).expect("then it is its turn");
    second.join().expect("the second command ends");
}

#[test]
fn a_session_no_daemon_used_yet_needs_no_turn() {
    let nowhere = at("logosctl".into(), Some("/no/such/session".into()));
    nowhere
        .begin_turn()
        .expect("the call reports what is missing");
}

#[test]
fn a_request_goes_in_by_a_pipe_and_the_result_comes_back() {
    let body = r#"
        request=$(cat "${5#json:@}")
        printf '{"status":"ok","result":{"args":"%s","request":%s}}' "$*" "$request""#;
    let (_dir, module) = logosctl(&body.replace("${5#", "${6#"));
    let reply = module
        .call("openWallet", Some(&json!({ "password": "secret" })))
        .expect("a reply");
    assert_eq!(reply.pointer("/request/password"), Some(&json!("secret")));
    let args = reply.get("args").and_then(Value::as_str).expect("args");
    let expected = "--config-dir /session call auction_engine openWallet json:@/dev/stdin --json";
    assert_eq!(args, expected);
}

#[test]
fn a_method_without_a_request_gets_no_argument() {
    let (_dir, module) = logosctl(r#"printf '{"result":["%s"]}' "$*""#);
    let reply = module.call("accounts", None).expect("a reply");
    let expected = "--config-dir /session call auction_engine accounts --json";
    assert_eq!(reply, json!([expected]));
}

#[test]
fn what_is_missing_is_said_with_the_command_that_helps() {
    let message = |body: &str| {
        let (_dir, module) = logosctl(body);
        let err = module.call("accounts", None).expect_err("a failure");
        assert_eq!(err.exit_code(), 1);
        err.to_string()
    };
    assert!(message("exit 2").contains("logosctl daemon start"));
    let not_loaded = r#"printf '{"status":"error","code":"MODULE_NOT_LOADED"}'; exit 3"#;
    assert!(message(not_loaded).contains("logosctl module load auction_engine"));
    let failed = r#"printf '{"status":"error","code":"RPC_FAILED","message":"timed out"}'; exit 4"#;
    assert!(message(failed).contains("timed out"));
    assert!(message("echo broken >&2; exit 1").contains("broken"));

    let nowhere = at("/no/such/logosctl".into(), None);
    let err = nowhere.call("accounts", None).expect_err("no program");
    assert!(err.to_string().contains("--logosctl"), "{err}");
}
