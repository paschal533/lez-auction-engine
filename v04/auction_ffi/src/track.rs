//! Following a transaction across separate calls; the library keeps nothing between them. `begin`
//! takes the signer's in-flight lock (a file under `<state_dir>/locks`), the caller sends, `poll`
//! says what became of it, `end` gives the lock back.
//!
//! One transaction at a time per signer, because each takes the signer's next nonce: of two sent
//! with the same nonce at most one can land. That is also what makes a transaction that no block
//! listed within `drop_after_blocks` safe to send again. A lock is stale on chain facts alone, the
//! nonce or the height, never on a process id or a file's age.
//!
//! The answer comes from the transaction's own hash and receipt: on 0.4 a transaction whose
//! action fails is still in a block and still charged, so a nonce that moved proves only a fee.

use std::{
    fs,
    io::{ErrorKind, Write as _},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    ctx::{Ctx, CtxJson},
    envelope::parse,
    error::{Error, Result},
    id::Id,
    node::Landed,
};

const LOCK_DIR: &str = "locks";
/// Tries at taking the lock with a nonce that is still current once it is held.
const LOCK_ATTEMPTS: u32 = 3;

/// What `begin` hands out and the caller brings back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Tracking {
    signer: Id,
    lock_path: PathBuf,
    /// Which call wrote the lock, so that no other's is ever removed.
    owner: String,
    #[serde(with = "crate::dec")]
    nonce_before: u128,
    height_before: u64,
}

/// The lock file's content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    owner: String,
    #[serde(with = "crate::dec")]
    nonce: u128,
    height: u64,
}

fn io_err(path: &Path, reason: impl ToString) -> Error {
    Error::Io {
        path: path.display().to_string(),
        reason: reason.to_string(),
    }
}

fn new_owner() -> String {
    static CALLS: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let call = CALLS.fetch_add(1, Ordering::Relaxed);
    format!("{}-{nanos}-{call}", std::process::id())
}

/// The lock file: `None` if there is none, `Some(None)` if its content is not a record.
fn read_lock(path: &Path) -> Result<Option<Option<Record>>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(serde_json::from_str(&text).ok())),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(io_err(path, err)),
    }
}

/// Writes `record` to `path` unless a file is there; whether it did. The content goes to a private
/// file first and is linked into place, so nobody reads half a lock. Where the disk has no hard
/// links the file is created in place, still exclusively.
fn create_lock(path: &Path, record: &Record) -> Result<bool> {
    let text = serde_json::to_string(record).map_err(|err| io_err(path, err))?;
    let private = path.with_extension(format!("{}.tmp", record.owner));
    fs::write(&private, &text).map_err(|err| io_err(&private, err))?;
    let linked = fs::hard_link(&private, path);
    let _leftover = fs::remove_file(&private);
    match linked {
        Ok(()) => return Ok(true),
        Err(err) if err.kind() == ErrorKind::AlreadyExists => return Ok(false),
        Err(_no_hard_links) => {}
    }
    match fs::File::create_new(path) {
        Ok(mut file) => {
            if let Err(err) = file.write_all(text.as_bytes()) {
                drop(file);
                let _leftover = fs::remove_file(path);
                return Err(io_err(path, err));
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(err) => Err(io_err(path, err)),
    }
}

/// Removes the lock if `owner` still holds it. A lock that can't be removed goes stale by itself.
fn release(path: &Path, owner: &str) {
    if let Ok(Some(Some(held))) = read_lock(path)
        && held.owner == owner
    {
        let _stays_until_stale = fs::remove_file(path);
    }
}

#[derive(Deserialize)]
struct BeginRequest {
    signer: Id,
}

/// `tx_begin {ctx, signer}` -> the tracking, with the signer's lock taken.
pub fn begin(ctx: &Ctx, req: &Value) -> Result<Value> {
    let BeginRequest { signer } = parse(req)?;
    let dir = ctx.state_dir.join(LOCK_DIR);
    fs::create_dir_all(&dir).map_err(|err| io_err(&dir, err))?;
    let path = dir.join(format!("{signer}.lock"));
    let node = ctx.node.as_ref();
    let window = ctx.drop_after_blocks;
    let in_flight = |blocks: u64| Error::InFlight {
        signer: signer.to_string(),
        lock: path.display().to_string(),
        blocks,
    };
    for _ in 0..LOCK_ATTEMPTS {
        let height = node.head()?;
        let nonce = node.nonce(signer.0)?;
        if let Some(held) = read_lock(&path)? {
            if let Some(held) = &held {
                let ends = held.height.saturating_add(window);
                if nonce <= held.nonce && height < ends {
                    return Err(in_flight(ends.saturating_sub(height)));
                }
            }
            // Resolved, or cut short by a crash: take its place, unless it changed meanwhile.
            if read_lock(&path)? != Some(held) {
                return Err(in_flight(window));
            }
            match fs::remove_file(&path) {
                Err(err) if err.kind() != ErrorKind::NotFound => return Err(io_err(&path, err)),
                _ => {}
            }
        }
        let record = Record {
            owner: new_owner(),
            nonce,
            height,
        };
        if !create_lock(&path, &record)? {
            return Err(in_flight(window));
        }
        // Another transaction of the signer may have landed between the read and the lock.
        match node.fresh_nonce(signer.0) {
            Ok(now) if now == nonce => {
                let tracking = Tracking {
                    signer,
                    lock_path: path,
                    owner: record.owner,
                    nonce_before: nonce,
                    height_before: height,
                };
                return serde_json::to_value(&tracking).map_err(|err| Error::bad(err.to_string()));
            }
            Ok(_moved) => release(&path, &record.owner),
            Err(err) => {
                release(&path, &record.owner);
                return Err(err);
            }
        }
    }
    Err(in_flight(window))
}

#[derive(Deserialize)]
struct PollRequest {
    tracking: Tracking,
    /// The sent transaction's hash; absent when the send's own answer was lost.
    #[serde(default)]
    tx_hash: Option<String>,
}

fn parse_hash(text: &str) -> Result<[u8; 32]> {
    let digits = text.strip_prefix("0x").unwrap_or(text);
    hex::decode(digits)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| Error::bad(format!("tx_hash {text:?} is not 32 bytes of hex")))
}

/// `tx_poll {ctx, tracking, tx_hash}` -> `{state}`:
/// - `pending` with `blocks_waited`;
/// - `included` with `block`: its action applied;
/// - `reverted` with `block`: it is in a block and was charged, but its action did not apply;
/// - `dropped` with `height`: no block listed it in time. Quote again before sending again.
///
/// Without a hash the nonce is all there is to go by: once it moves the answer is `included` with
/// `block: null`, which says that something of this signer landed and not that it applied. A
/// failed read is a `chain` error, never a dropped transaction.
pub fn poll(ctx: &Ctx, req: &Value) -> Result<Value> {
    let r: PollRequest = parse(req)?;
    check_lock(&ctx.state_dir, &r.tracking)?;
    let hash = r.tx_hash.as_deref().map(parse_hash).transpose()?;
    let node = ctx.node.as_ref();
    // The height first: a transaction that lands while this reads then shows in the later read,
    // and is not taken for dropped.
    let height = node.head()?;
    let since = r.tracking.height_before;
    let state = match hash {
        Some(hash) => node
            .landed(hash)?
            .map(|Landed { block, reverted }| match reverted {
                false => json!({ "state": "included", "block": block }),
                true => json!({ "state": "reverted", "block": block }),
            }),
        None => (node.nonce(r.tracking.signer.0)? > r.tracking.nonce_before)
            .then(|| json!({ "state": "included", "block": null })),
    };
    Ok(state.unwrap_or_else(|| {
        if height >= since.saturating_add(ctx.drop_after_blocks) {
            json!({ "state": "dropped", "height": height })
        } else {
            json!({ "state": "pending", "blocks_waited": height.saturating_sub(since) })
        }
    }))
}

#[derive(Deserialize)]
struct EndRequest {
    tracking: Tracking,
    outcome: Outcome,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Included,
    Reverted,
    /// No block listed it, or it was never sent.
    Dropped,
    /// It may still land: the lock stays until the chain resolves it.
    Unknown,
}

/// `tx_end {ctx, tracking, outcome}` -> `{}`. Reads no node.
pub fn end(ctx: &CtxJson, req: &Value) -> Result<Value> {
    let r: EndRequest = parse(req)?;
    check_lock(&ctx.state_dir, &r.tracking)?;
    match r.outcome {
        Outcome::Included | Outcome::Reverted | Outcome::Dropped => {
            release(&r.tracking.lock_path, &r.tracking.owner);
        }
        Outcome::Unknown => {}
    }
    Ok(json!({}))
}

/// The tracking comes back from the caller and `end` deletes the path in it, so any path but this
/// signer's lock directly inside `<state_dir>/locks` is refused. Directories are compared resolved,
/// so `..` and links do not get around it.
fn check_lock(state_dir: &Path, t: &Tracking) -> Result<()> {
    let locks = state_dir.join(LOCK_DIR);
    let outside = || {
        Error::bad(format!(
            "tracking.lock_path {} is not a lock file in {}",
            t.lock_path.display(),
            locks.display()
        ))
    };
    let resolved = |dir: &Path| dir.canonicalize().ok();
    let parent = t.lock_path.parent().and_then(resolved);
    let named = t.lock_path.file_name();
    let expected = format!("{}.lock", t.signer);
    let in_place = parent.is_some() && parent == resolved(&locks);
    if in_place && named.is_some_and(|name| name.to_string_lossy() == expected) {
        return Ok(());
    }
    Err(outside())
}
