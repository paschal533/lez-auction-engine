//! What the 0.4 clients read, quote and plan, behind a C ABI. The Basecamp core module calls it;
//! the command line tool and the app reach it through that module.
//!
//! Every function takes a UTF-8 JSON request and returns a heap UTF-8 JSON envelope
//! ([`envelope`]); the caller frees the reply with `auction_ffi_free`. The library reads the chain
//! and builds plans. It never signs and never sees a key: the module signs and sends through
//! `lez_core`. The seven functions and their envelopes are those of the v0.2.4 library
//! (`crates/auction_ffi`), so a caller moves from one to the other by reading the new fields.
#![deny(unsafe_op_in_unsafe_fn)]
#![expect(
    unsafe_code,
    reason = "a C ABI: exported symbols, and strings that cross as raw pointers"
)]

pub mod accounts;
pub mod auctions;
pub mod ctx;
pub mod cursor;
pub mod dec;
pub mod deployment;
pub mod envelope;
pub mod error;
pub mod figures;
pub mod health;
pub mod id;
pub mod market;
pub mod node;
pub mod prepare;
pub mod quotes;
pub mod system;
pub mod track;
pub mod view;

use std::ffi::{CStr, CString, c_char};

use serde_json::{Value, json};

use crate::{
    ctx::{Ctx, CtxJson},
    error::Result,
};

/// The LEZ release this library is built against.
const LEZ_VERSION: &str = "v0.4.1";

/// Reads the request, runs `op` and hands the reply to the caller as a C string.
///
/// # Safety
/// `req` is null or points to a NUL-terminated string valid for the call.
unsafe fn call(req: *const c_char, op: impl FnOnce(Value) -> Result<Value>) -> *mut c_char {
    let reply = if req.is_null() {
        envelope::run(None, op)
    } else {
        // SAFETY: not null, and the caller guarantees a NUL-terminated string.
        match unsafe { CStr::from_ptr(req) }.to_str() {
            Ok(text) => envelope::run(Some(text), op),
            Err(_) => envelope::reject("the request is not valid UTF-8"),
        }
    };
    // `serde_json` escapes NUL inside strings, so the fallback is never taken.
    CString::new(reply).unwrap_or_default().into_raw()
}

/// `{"crate":"0.2.0","lez":"v0.4.1"}`.
///
/// # Safety
/// `req` is null or points to a NUL-terminated string valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn auction_ffi_version(req: *const c_char) -> *mut c_char {
    let version = json!({ "crate": env!("CARGO_PKG_VERSION"), "lez": LEZ_VERSION });
    // SAFETY: forwarded from the caller's guarantee.
    unsafe { call(req, |_| Ok(version)) }
}

/// `{"view":"overview","ctx":{...}}` -> the view.
///
/// # Safety
/// `req` is null or points to a NUL-terminated string valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn auction_ffi_view(req: *const c_char) -> *mut c_char {
    // SAFETY: forwarded from the caller's guarantee.
    unsafe { call(req, |v| view::handle(&v)) }
}

/// `{"action":"bid","ctx":{...},...}` -> `{"steps":[...],"facts":[...],"touched":[...]}`.
///
/// # Safety
/// `req` is null or points to a NUL-terminated string valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn auction_ffi_prepare(req: *const c_char) -> *mut c_char {
    // SAFETY: forwarded from the caller's guarantee.
    unsafe { call(req, |v| prepare::handle(&Ctx::open(&v)?, &v)) }
}

/// `{"ctx":{...},"signer":"<base58>"}` -> the tracking; takes the signer's in-flight lock.
///
/// # Safety
/// `req` is null or points to a NUL-terminated string valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn auction_ffi_tx_begin(req: *const c_char) -> *mut c_char {
    // SAFETY: forwarded from the caller's guarantee.
    unsafe { call(req, |v| track::begin(&Ctx::open(&v)?, &v)) }
}

/// `{"ctx":{...},"tracking":{...},"tx_hash":"<hex>"}` -> pending, included, reverted or dropped.
///
/// # Safety
/// `req` is null or points to a NUL-terminated string valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn auction_ffi_tx_poll(req: *const c_char) -> *mut c_char {
    // SAFETY: forwarded from the caller's guarantee.
    unsafe { call(req, |v| track::poll(&Ctx::open(&v)?, &v)) }
}

/// `{"ctx":{...},"tracking":{...},"outcome":"included|reverted|dropped|unknown"}` -> `{}`.
///
/// # Safety
/// `req` is null or points to a NUL-terminated string valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn auction_ffi_tx_end(req: *const c_char) -> *mut c_char {
    // SAFETY: forwarded from the caller's guarantee.
    unsafe { call(req, |v| track::end(&CtxJson::of(&v)?, &v)) }
}

/// Frees a reply returned by any `auction_ffi_*` function. Null is a no-op.
///
/// # Safety
/// `s` is null or a pointer returned by this library that has not been freed yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn auction_ffi_free(s: *mut c_char) {
    if !s.is_null() {
        // SAFETY: `s` came from `CString::into_raw` in `call` and is freed once.
        drop(unsafe { CString::from_raw(s) });
    }
}
