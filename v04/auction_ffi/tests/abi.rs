//! The C boundary itself: pointers in, one freed string out, and the header the module includes.
#![expect(
    unsafe_code,
    reason = "calls the exported C functions as the module does"
)]
#![expect(
    clippy::indexing_slicing,
    reason = "a member that a JSON reply lacks reads as null"
)]

use std::{
    ffi::{CStr, CString, c_char},
    fs,
    path::Path,
    ptr,
};

use auction_ffi::{
    auction_ffi_free, auction_ffi_prepare, auction_ffi_tx_begin, auction_ffi_tx_end,
    auction_ffi_tx_poll, auction_ffi_version, auction_ffi_view,
};
use serde_json::{Value, json};

type Call = unsafe extern "C" fn(*const c_char) -> *mut c_char;

fn ask(call: Call, req: Option<&CStr>) -> Value {
    // SAFETY: null or a live NUL-terminated string; the reply is read before it is freed, once.
    unsafe {
        let reply = call(req.map_or(ptr::null(), CStr::as_ptr));
        let text = CStr::from_ptr(reply).to_str().expect("UTF-8").to_owned();
        auction_ffi_free(reply);
        serde_json::from_str(&text).expect("JSON")
    }
}

const CALLS: [Call; 5] = [
    auction_ffi_view,
    auction_ffi_prepare,
    auction_ffi_tx_begin,
    auction_ffi_tx_poll,
    auction_ffi_tx_end,
];

#[test]
fn bad_input_is_an_answer_and_never_a_crash() {
    let not_utf8 = CString::new(vec![0xff, 0xfe]).expect("no NUL");
    for call in CALLS {
        for req in [
            None,
            Some(c""),
            Some(c"{"),
            Some(c"{}"),
            Some(not_utf8.as_c_str()),
        ] {
            let reply = ask(call, req);
            assert_eq!(reply["ok"], false);
            assert_eq!(reply["error"]["kind"], "bad_request", "{reply}");
        }
    }
    // SAFETY: null is documented as a no-op.
    unsafe { auction_ffi_free(ptr::null_mut()) };
}

#[test]
fn the_version_names_the_lez_release() {
    let reply = ask(auction_ffi_version, Some(c"{}"));
    assert_eq!(reply["value"]["lez"], "v0.4.1");
    assert_eq!(reply["value"]["crate"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn a_node_that_does_not_answer_is_a_chain_error_within_the_budget() {
    let dir = tempfile::tempdir().expect("a directory");
    let id = lee::AccountId::new([9; 32]).to_string();
    let file = dir.path().join("deployment.json");
    let content = json!({
        // Port 1 refuses at once.
        "network": "localnet", "sequencer_url": "http://127.0.0.1:1",
        "engine": { "account": id }, "host": { "account": id }, "token": { "account": id },
        "config": id,
    });
    fs::write(&file, content.to_string()).expect("writes");
    let req = json!({
        "view": "overview",
        "ctx": { "deployment": file, "state_dir": dir.path(), "budget_ms": 2_000 },
    });
    let req = CString::new(req.to_string()).expect("no NUL");
    let reply = ask(auction_ffi_view, Some(&req));
    assert_eq!(reply["error"]["kind"], "chain", "{reply}");
}

/// The header the module compiles against is the one these sources generate.
/// `UPDATE_HEADER=1 cargo test -p auction_ffi --test abi` rewrites it.
#[test]
fn the_committed_header_is_current() {
    let generated = include_str!(concat!(env!("OUT_DIR"), "/auction_ffi.h"));
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("include/auction_ffi.h");
    if std::env::var_os("UPDATE_HEADER").is_some() {
        fs::create_dir_all(path.parent().expect("a directory")).expect("creates");
        fs::write(&path, generated).expect("writes");
    }
    let committed = fs::read_to_string(&path).expect("the header is committed");
    assert_eq!(
        committed.replace("\r\n", "\n"),
        generated,
        "run with UPDATE_HEADER=1"
    );
}
