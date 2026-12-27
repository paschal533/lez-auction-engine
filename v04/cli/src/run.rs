//! One command: hand the module its context, open the wallet where names or signatures are needed,
//! then ask, or send and follow.

use std::{io::Write, path::Path, time::Duration};

use serde_json::{Map, Value, json};

use crate::{
    args::{Cli, Command, Dev, QuoteTake, Read, Send, Take},
    error::{Error, Result},
    module::{Module, accepted},
    send,
    show::{self, at},
};

/// What a command works with. A test puts its own module, output and clock here.
pub struct Session<'a> {
    pub module: &'a dyn Module,
    /// Handed to the wallet module, printed nowhere.
    pub password: String,
    /// Print replies as they came.
    pub json: bool,
    pub out: &'a mut dyn Write,
    pub err: &'a mut dyn Write,
    pub sleep: fn(Duration),
}

impl Session<'_> {
    pub fn call(&self, method: &str, request: &Value) -> Result<Value> {
        accepted(self.module.call(method, Some(request))?)
    }

    fn view(&self, name: &str, mut fields: Value) -> Result<Value> {
        if let Value::Object(fields) = &mut fields {
            fields.insert("view".into(), name.into());
        }
        self.call("view", &fields)
    }

    /// Names and signatures need the wallet; one that is open already stays open.
    fn open_wallet(&self) -> Result<()> {
        self.call("openWallet", &json!({ "password": self.password }))
            .map(drop)
    }

    /// Prints `reply` as it came, or by `text`.
    pub fn show(
        &mut self,
        reply: &Value,
        text: impl FnOnce(&Value, &mut dyn Write) -> std::io::Result<()>,
    ) -> Result<()> {
        if self.json {
            writeln!(self.out, "{reply}")?;
        } else {
            text(reply, self.out)?;
        }
        Ok(())
    }

    /// Reads the new blocks, one page at a time, and returns the last one read.
    fn scan(&mut self) -> Result<u64> {
        loop {
            let page = self.call("rescan", &json!({}))?;
            if let Some(note) = at(&page, "note").as_str() {
                writeln!(self.err, "note: {note}")?;
            }
            if *at(&page, "done") == true {
                return Ok(at(&page, "scanned_to").as_u64().unwrap_or(0));
            }
        }
    }

    fn list(&mut self, view: &str, text: fn(&Value) -> String) -> Result<Vec<Value>> {
        let reply = self.view(view, json!({}))?;
        for skipped in at(&reply, "skipped").as_array().into_iter().flatten() {
            let (id, reason) = (
                show::text(at(skipped, "id")),
                show::text(at(skipped, "reason")),
            );
            writeln!(self.err, "warning: skipped {id}: {reason}")?;
        }
        let items = at(&reply, "items").as_array().cloned().unwrap_or_default();
        for item in &items {
            self.show(item, |item, out| writeln!(out, "{}", text(item)))?;
        }
        Ok(items)
    }

    fn list_auctions(&mut self, all: bool) -> Result<()> {
        let scanned_to = self.scan()?;
        if !self.json {
            writeln!(self.out, "read to block {scanned_to}")?;
        }
        let mut none = self.list("live", show::live_line)?.is_empty();
        if all {
            none &= self.list("settled", show::settled_line)?.is_empty();
        }
        if none && !self.json {
            writeln!(self.out, "no {}auctions", if all { "" } else { "live " })?;
        }
        Ok(())
    }
}

fn absolute(path: &Path) -> Result<Value> {
    // The daemon has a working directory of its own.
    std::path::absolute(path)
        .map(|path| path.to_string_lossy().into())
        .map_err(|err| Error::Usage(format!("{}: {err}", path.display())))
}

/// Takes a turn at the module (`Module::begin_turn`) and hands it this command's context.
fn configure(cli: &Cli, s: &Session<'_>) -> Result<()> {
    s.module.begin_turn()?;
    let mut ctx = Map::from_iter([
        ("deployment".to_owned(), absolute(&cli.deployment)?),
        ("state_dir".into(), absolute(&cli.state_dir)?),
        ("drop_after_blocks".into(), cli.drop_after_blocks.into()),
    ]);
    if let Some(home) = &cli.wallet_home {
        ctx.insert("wallet_home".into(), absolute(home)?);
    }
    for (name, value) in [("config", &cli.config), ("payer", &cli.payer)] {
        if let Some(value) = value {
            ctx.insert(name.into(), value.as_str().into());
        }
    }
    s.call("configure", &ctx.into()).map(drop)
}

/// The action `command` stands for. Amounts travel as decimal text.
fn action(command: &Send) -> Value {
    let take = |action: &str, take: &Take| {
        json!({
            "action": action,
            "payer": take.payer_account,
            "receiver": take.receiver,
            "amount": take.amount.to_string(),
            "slippage_bps": take.slippage.slippage_bps,
        })
    };
    let plain = |action: &str, caller: &str| json!({ "action": action, "caller": caller });
    match command {
        Send::Liquidate { position, keeper } => {
            json!({ "action": "liquidate", "position": position, "keeper": keeper })
        }
        Send::Bid {
            auction,
            coin_in_max,
            bidder_stable,
            bidder_collateral,
            slippage,
            min_out,
        } => json!({
            "action": "bid",
            "auction": auction,
            "coin_in_max": coin_in_max.to_string(),
            "bidder_stable": bidder_stable,
            "bidder_collateral": bidder_collateral,
            "slippage_bps": slippage.slippage_bps,
            "min_out": min_out.map(|out| out.to_string()),
        }),
        Send::ClaimLeftover {
            owner,
            owner_holding,
            auction,
        } => json!({
            "action": "claim_leftover",
            "owner": owner,
            "owner_holding": owner_holding.as_ref().unwrap_or(owner),
            "auction": auction,
        }),
        Send::SettleEmpty { auction, caller } => {
            json!({ "action": "settle_empty", "auction": auction, "caller": caller.caller })
        }
        Send::SettleDebt { amount, caller } => json!({
            "action": "settle_debt",
            "caller": caller.caller,
            "amount": amount.map(|amount| amount.to_string()),
        }),
        Send::ObserveFeed(c) => plain("observe_feed", &c.caller),
        Send::CheckSolvency(c) => plain("check_solvency", &c.caller),
        Send::StartSurplus(c) => plain("start_surplus", &c.caller),
        Send::CloseSurplus(c) => plain("close_surplus", &c.caller),
        Send::StartDebt(c) => plain("start_debt", &c.caller),
        Send::CloseDebt(c) => plain("close_debt", &c.caller),
        Send::TakeSurplus(t) => take("take_surplus", t),
        Send::TakeDebt(t) => take("take_debt", t),
        Send::Dev(Dev::TokenTransfer { from, to, amount }) => json!({
            "action": "token_transfer",
            "from": from,
            "to": to,
            "amount": amount.to_string(),
        }),
        Send::Dev(Dev::OraclePublish { price, caller }) => json!({
            "action": "oracle_publish",
            "price": price.to_string(),
            "caller": caller.caller,
        }),
        Send::Dev(Dev::DisableProtocolToken { admin }) => {
            json!({ "action": "disable_protocol_token", "admin": admin })
        }
    }
}

fn quote(s: &mut Session<'_>, view: &str, fields: Value) -> Result<()> {
    let reply = s.view(view, fields)?;
    s.show(&reply, show::fields)
}

fn quote_take(s: &mut Session<'_>, view: &str, q: &QuoteTake) -> Result<()> {
    let slippage_bps = q.slippage.slippage_bps;
    quote(
        s,
        view,
        json!({ "amount": q.amount.to_string(), "slippage_bps": slippage_bps }),
    )
}

fn at_risk(s: &mut Session<'_>, all: bool) -> Result<()> {
    let scanned_to = s.scan()?;
    let reply = s.view("at_risk", json!({}))?;
    if !s.json {
        writeln!(s.out, "read to block {scanned_to}")?;
    }
    let rows = at(&reply, "items").as_array().into_iter().flatten();
    let shown: Vec<&Value> = rows
        .filter(|row| all || *at(row, "liquidatable") == true)
        .collect();
    for row in &shown {
        s.show(row, |row, out| {
            writeln!(out, "{}", show::position_line(row))
        })?;
    }
    if shown.is_empty() && !s.json {
        writeln!(
            s.out,
            "no {}",
            if all {
                "positions"
            } else {
                "position can be liquidated"
            }
        )?;
    }
    Ok(())
}

/// Runs `cli.command`.
///
/// # Errors
/// Whatever stopped it, with the exit code it stands for.
pub fn run(cli: &Cli, s: &mut Session<'_>) -> Result<()> {
    match &cli.command {
        Command::Send(command) => {
            configure(cli, s)?;
            s.open_wallet()?;
            send::send(s, &action(command))
        }
        Command::Read(command) => read(cli, command, s),
    }
}

/// Lists the live auctions round after round. Other commands get their turn in between, so each
/// round hands over the context again.
fn watch(
    cli: &Cli,
    s: &mut Session<'_>,
    interval: Duration,
    iterations: Option<u32>,
    observe_with: Option<&str>,
) -> Result<()> {
    let mut round: u32 = 0;
    while iterations.is_none_or(|last| round < last) {
        if round > 0 {
            (s.sleep)(interval);
        }
        if let Some(caller) = observe_with {
            configure(cli, s)?;
            s.open_wallet()?;
            send::send(s, &json!({ "action": "observe_feed", "caller": caller }))?;
        }
        configure(cli, s)?;
        s.list_auctions(false)?;
        s.module.end_turn();
        round = round.saturating_add(1);
    }
    Ok(())
}

fn read(cli: &Cli, command: &Read, s: &mut Session<'_>) -> Result<()> {
    // `watch` does this every round, and the module follows a transaction under the context it was
    // sent with.
    if !matches!(command, Read::Watch { .. } | Read::Follow { .. }) {
        configure(cli, s)?;
    }
    match command {
        Read::Config => {
            let reply = s.view("overview", json!({}))?;
            s.show(&reply, show::fields)
        }
        Read::Accounts => {
            s.open_wallet()?;
            let reply = s.module.call("accounts", None)?;
            for row in reply.as_array().into_iter().flatten() {
                let row = accepted(row.clone())?;
                s.show(&row, |row, out| {
                    writeln!(out, "{}", show::account_line(row))
                })?;
            }
            Ok(())
        }
        Read::ListAuctions { all } => s.list_auctions(*all),
        Read::ListAtRisk { all } => at_risk(s, *all),
        Read::Rescan => {
            let scanned_to = s.scan()?;
            s.show(&json!({ "scanned_to": scanned_to }), show::fields)
        }
        Read::QuoteLiquidation { position } => {
            quote(s, "quote_liquidation", json!({ "position": position }))
        }
        Read::QuoteBid {
            auction,
            coin_in_max,
            slippage,
        } => {
            let (coin, bps) = (coin_in_max.to_string(), slippage.slippage_bps);
            let fields = json!({ "auction": auction, "coin_in_max": coin, "slippage_bps": bps });
            quote(s, "quote_bid", fields)
        }
        Read::QuoteTakeSurplus(q) => quote_take(s, "quote_take_surplus", q),
        Read::QuoteTakeDebt(q) => quote_take(s, "quote_take_debt", q),
        Read::Watch {
            interval_ms,
            iterations,
            observe_with,
        } => watch(
            cli,
            s,
            Duration::from_millis(*interval_ms),
            *iterations,
            observe_with.as_deref(),
        ),
        Read::Follow { id } => send::follow(s, id, None),
    }
}
