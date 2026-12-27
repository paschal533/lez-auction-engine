//! Sending: one submit, then a poll every two seconds until the last step has ended. Nothing is
//! ever sent again by itself.

use std::time::Duration;

use serde_json::{Value, json};

use crate::{
    error::{Error, Outcome, Result},
    run::Session,
    show::{self, at},
};

const POLL: Duration = Duration::from_secs(2);
/// Polls in a row that may fail to read the node before the command gives up watching.
const READ_FAILURES: u32 = 5;

/// Sends `action` and follows it to its end.
pub fn send(s: &mut Session<'_>, action: &Value) -> Result<()> {
    let sent = s
        .module
        .call("submit", Some(action))
        .map_err(|err| Error::Transaction {
            outcome: Outcome::Unknown,
            message: format!("{err}. It may or may not have been sent; look before sending again"),
        })?;
    s.module.end_turn();
    if sent.get("error").is_some() {
        return Err(ended(&sent));
    }
    let id = show::text(at(&sent, "txId"));
    if s.json {
        writeln!(s.out, "{sent}")?;
    } else {
        for fact in at(&sent, "facts").as_array().into_iter().flatten() {
            show::line(
                s.out,
                &show::text(at(fact, "key")),
                &show::text(at(fact, "value")),
            )?;
        }
        show::line(s.out, "sent as", &id)?;
        step(s, &sent)?;
    }
    follow(s, &id, at(&sent, "check").as_str())
}

/// Which step is on its way: `sent` counts from zero.
fn step(s: &mut Session<'_>, sent: &Value) -> Result<()> {
    let number = |name| at(sent, name).as_u64();
    let (index, of) = (number("step").unwrap_or(0), number("steps").unwrap_or(1));
    let name = format!("step {} of {of}", index.saturating_add(1));
    show::line(s.out, &name, &show::text(at(sent, "hash")))?;
    Ok(())
}

/// Follows the module's transaction `id`. `check` is the command that shows what it did.
pub fn follow(s: &mut Session<'_>, id: &str, check: Option<&str>) -> Result<()> {
    let mut failures: u32 = 0;
    loop {
        (s.sleep)(POLL);
        let status = s.module.call("txStatus", Some(&json!({ "txId": id })));
        let status = match status {
            // Only reading the node failed: the transaction is as it was.
            Ok(reply) if reply.get("error").is_some() && reply.get("outcome").is_none() => {
                failures = failures.saturating_add(1);
                if *at(&reply, "kind") == "unknown_tx" {
                    return Err(forgotten(id, check));
                }
                if failures >= READ_FAILURES {
                    return Err(lost(id, &show::text(at(&reply, "error")), check));
                }
                continue;
            }
            Err(err) => {
                failures = failures.saturating_add(1);
                if failures >= READ_FAILURES {
                    return Err(lost(id, &err.to_string(), check));
                }
                continue;
            }
            Ok(reply) => reply,
        };
        failures = 0;
        if s.json {
            writeln!(s.out, "{status}")?;
        }
        if status.get("error").is_some() {
            return Err(ended(&status));
        }
        match at(&status, "state").as_str() {
            Some("included") => {
                if !s.json {
                    show::line(s.out, "in block", &show::text(at(&status, "block")))?;
                }
                return Ok(());
            }
            Some("next") => {
                if !s.json {
                    step(s, &status)?;
                }
            }
            Some("dropped" | "reverted") => return Err(ended(&status)),
            _ => {}
        }
    }
}

/// The error of a sequence that ended early, from the module's own report of it.
fn ended(report: &Value) -> Error {
    let before = match at(report, "includedSteps").as_u64() {
        Some(steps) if steps > 0 => format!(" The {steps} step(s) before it did apply."),
        _ => String::new(),
    };
    let why = at(report, "error").as_str();
    let (outcome, message) = match at(report, "outcome").as_str() {
        Some("reverted") => (
            Outcome::Reverted,
            format!(
                "the transaction is in block {} and was charged, but the engine refused its action",
                show::text(at(report, "block"))
            ),
        ),
        Some("unknown") => (
            Outcome::Unknown,
            format!(
                "{}. Look before sending again",
                why.unwrap_or("its fate is not known")
            ),
        ),
        Some("dropped") if why.is_none() => (
            Outcome::NotApplied,
            "no block took the transaction in time, so nothing was applied".to_owned(),
        ),
        Some(_) => (Outcome::NotApplied, why.unwrap_or("not sent").to_owned()),
        // Refused before there was a plan: the module's plain error, with its own exit code.
        None => {
            return Error::Module {
                kind: show::text(at(report, "kind")),
                message: why.unwrap_or("not sent").to_owned(),
            };
        }
    };
    Error::Transaction {
        outcome,
        message: format!("{message}.{before}"),
    }
}

/// The module keeps a transaction until it has told its end once, and only as long as it runs.
fn forgotten(id: &str, check: Option<&str>) -> Error {
    let check = check.unwrap_or("config");
    Error::Transaction {
        outcome: Outcome::Unknown,
        message: format!(
            "the daemon does not follow {id}. Either its end was told already, or the daemon was restarted. \
             See what it did with `auction-cli {check}` before sending again"
        ),
    }
}

fn lost(id: &str, why: &str, check: Option<&str>) -> Error {
    let look = check.map_or_else(String::new, |check| {
        format!(", or see what it did with `auction-cli {check}`")
    });
    Error::Transaction {
        outcome: Outcome::Unknown,
        message: format!(
            "{why}. {id} may still be on its way; go on with `auction-cli follow {id}`{look}"
        ),
    }
}
