//! The `auction_engine` core module, reached through `logosctl`: one process per call.

use std::{
    cell::RefCell,
    fs::File,
    io::Write as _,
    path::PathBuf,
    process::{Command, Output, Stdio},
};

use serde_json::Value;

use crate::error::{Error, Result};

const MODULE: &str = "auction_engine";
/// `logosctl`'s exit code when no daemon runs in the session.
const NO_DAEMON: i32 = 2;
const LOCK_FILE: &str = "auction-cli.lock";

/// The module's methods. A test answers them itself.
pub trait Module {
    /// Calls `method` with `request` as its only argument, or with none.
    ///
    /// # Errors
    /// If the module can't be reached. An error of the module's own is in the reply.
    fn call(&self, method: &str, request: Option<&Value>) -> Result<Value>;

    /// Waits until no other command is between its `configure` and its last request. The module
    /// keeps one context for everybody, so another command's `configure` in between would answer
    /// from another deployment, or have another account pay. A transaction keeps the context it
    /// was sent under, so following one needs no turn.
    ///
    /// # Errors
    /// If the daemon's session directory can't be written to.
    fn begin_turn(&self) -> Result<()> {
        Ok(())
    }

    /// Lets the next command go. Ending the program does so too.
    fn end_turn(&self) {}
}

/// `reply`, or the error the module put in it.
///
/// # Errors
/// The module's error, with its kind.
pub fn accepted(reply: Value) -> Result<Value> {
    let Some(message) = reply.get("error").and_then(Value::as_str) else {
        return Ok(reply);
    };
    let kind = reply.get("kind").and_then(Value::as_str);
    Err(Error::Module {
        kind: kind.unwrap_or("unknown").to_owned(),
        message: message.to_owned(),
    })
}

pub struct Logosctl {
    pub binary: PathBuf,
    /// The daemon's session directory; `logosctl`'s own default if none.
    pub session: Option<PathBuf>,
    /// Locked during this command's turn.
    pub turn: RefCell<Option<File>>,
}

impl Logosctl {
    /// Runs `logosctl args --json` with `input` on its standard input.
    fn run(&self, args: &[&str], input: &str) -> Result<Output> {
        let failed = |err| {
            Error::Daemon(format!(
                "{} did not run: {err}. Name it with --logosctl or LOGOSCTL",
                self.binary.display()
            ))
        };
        let mut command = Command::new(&self.binary);
        if let Some(session) = &self.session {
            command.arg("--config-dir").arg(session);
        }
        let mut child = command
            .args(args)
            .arg("--json")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(failed)?;
        // The request goes in by a pipe, not on the command line, where any local user could read a
        // wallet password. A child that ends without reading it reports why itself.
        if let Some(mut stdin) = child.stdin.take() {
            let _unread = stdin.write_all(input.as_bytes());
        }
        child.wait_with_output().map_err(failed)
    }
}

impl Module for Logosctl {
    fn begin_turn(&self) -> Result<()> {
        let default = || std::env::home_dir().map(|home| home.join(".logosctl"));
        let Some(session) = self.session.clone().or_else(default) else {
            return Ok(());
        };
        if !session.is_dir() {
            // No daemon has run here, which the first call reports with what to do about it.
            return Ok(());
        }
        let path = session.join(LOCK_FILE);
        let failed = |err: std::io::Error| Error::Daemon(format!("{}: {err}", path.display()));
        self.end_turn();
        let file = File::create(&path).map_err(failed)?;
        file.lock().map_err(failed)?;
        *self.turn.borrow_mut() = Some(file);
        Ok(())
    }

    fn end_turn(&self) {
        *self.turn.borrow_mut() = None;
    }

    fn call(&self, method: &str, request: Option<&Value>) -> Result<Value> {
        let input = request.map(Value::to_string).unwrap_or_default();
        let mut args = vec!["call", MODULE, method];
        if request.is_some() {
            args.push("json:@/dev/stdin");
        }
        let output = self.run(&args, &input)?;
        let text = String::from_utf8_lossy(&output.stdout);
        let reply: Option<Value> = serde_json::from_str(text.trim()).ok();
        if output.status.success()
            && let Some(result) = reply.as_ref().and_then(|reply| reply.get("result"))
        {
            return Ok(result.clone());
        }
        Err(Error::Daemon(unreachable(&output, reply.as_ref(), method)))
    }
}

/// Why a call got no result, and what to do about it.
fn unreachable(output: &Output, reply: Option<&Value>, method: &str) -> String {
    let field = |name| {
        reply
            .and_then(|reply| reply.get(name))
            .and_then(Value::as_str)
    };
    if output.status.code() == Some(NO_DAEMON) {
        return "no Logos daemon is running here; start one with `logosctl daemon start --detach`, \
                then `logosctl module load auction_engine`"
            .into();
    }
    if matches!(
        field("code"),
        Some("MODULE_NOT_LOADED" | "MODULE_NOT_FOUND")
    ) {
        return format!(
            "the daemon has no {MODULE} module loaded; run `logosctl module load {MODULE}`"
        );
    }
    let said = field("message").map_or_else(
        || String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        str::to_owned,
    );
    format!("logosctl could not call {method}: {said}")
}
