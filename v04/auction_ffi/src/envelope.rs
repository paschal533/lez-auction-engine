//! The JSON envelope every `auction_ffi_*` call returns.
//!
//! Success: `{"ok":true,"value":...}`. Failure: `{"ok":false,"error":{"kind":...,"message":...}}`,
//! where `kind` is [`Error::kind`], or `panic` if the library panicked (the panic never crosses the
//! C boundary).

use std::{
    any::Any,
    panic::{AssertUnwindSafe, catch_unwind},
};

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::error::{Error, Result};

pub const KIND_PANIC: &str = "panic";

/// The envelope for one result.
#[must_use]
pub fn to_value(result: Result<Value>) -> Value {
    match result {
        Ok(value) => json!({ "ok": true, "value": value }),
        Err(err) => error_value(err.kind(), &err.to_string()),
    }
}

fn error_value(kind: &str, message: &str) -> Value {
    json!({ "ok": false, "error": { "kind": kind, "message": message } })
}

/// Deserializes part of a request; a mismatch is a `bad_request` naming the problem.
pub fn parse<T: DeserializeOwned>(v: &Value) -> Result<T> {
    T::deserialize(v).map_err(|err| Error::bad(err.to_string()))
}

/// A `bad_request` reply, for a request that never became JSON.
#[must_use]
pub fn reject(message: &str) -> String {
    to_value(Err(Error::bad(message))).to_string()
}

/// Parses the request, runs `op` on it and returns the serialized envelope. `None` is a null
/// request. A panic inside `op` is caught and reported.
pub fn run(req: Option<&str>, op: impl FnOnce(Value) -> Result<Value>) -> String {
    let Some(text) = req else {
        return reject("the request is null");
    };
    let value: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(err) => return reject(&format!("the request is not JSON: {err}")),
    };
    match catch_unwind(AssertUnwindSafe(|| op(value))) {
        Ok(result) => to_value(result).to_string(),
        Err(payload) => error_value(KIND_PANIC, &panic_message(payload.as_ref())).to_string(),
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "the library panicked".to_owned())
}
