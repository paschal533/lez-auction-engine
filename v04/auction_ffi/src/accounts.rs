//! The account picker: one row per name, from the wallet's label convention. A label
//! `<name>-stable`, `<name>-coll` or `<name>-protocol` is a token holding of `<name>`: it joins
//! that row and is never listed alone.

use std::collections::BTreeMap;

use lee::AccountId;
use serde_json::{Value, json};

use crate::{
    ctx::Ctx,
    error::Result,
    figures::dec_opt,
    id::Id,
    market::Market,
    node::{Node, Source},
    view::market,
};

/// The roles of the test network, in the picker's order. Other names follow in label order.
const ROLES: [&str; 4] = ["keeper", "bidder", "taker", "admin"];
/// Holding suffixes, in the order a row picks its main holding.
const HOLDINGS: [&str; 3] = ["-stable", "-coll", "-protocol"];

#[derive(Default)]
struct Named {
    own: Option<AccountId>,
    /// By suffix.
    holdings: BTreeMap<&'static str, AccountId>,
}

fn grouped(labels: &BTreeMap<String, Id>) -> BTreeMap<&str, Named> {
    let mut groups: BTreeMap<&str, Named> = BTreeMap::new();
    for (label, id) in labels {
        let holding = HOLDINGS.iter().find_map(|suffix| {
            let name = label.strip_suffix(suffix).filter(|name| !name.is_empty())?;
            Some((name, *suffix))
        });
        match holding {
            Some((name, suffix)) => {
                let group = groups.entry(name).or_default();
                group.holdings.insert(suffix, id.0);
            }
            None => groups.entry(label).or_default().own = Some(id.0),
        }
    }
    groups
}

/// `[{label, id, role, stable_balance, coll_balance, holding, accounts: {stable, coll, protocol}}]` for the names in `ctx.labels`.
pub fn view(ctx: &Ctx, _req: &Value) -> Result<Value> {
    let m = market(ctx)?;
    let node = ctx.node.as_ref();
    let every: Vec<AccountId> = ctx.labels.values().map(|id| id.0).collect();
    node.prefetch(&every)?;
    let groups = grouped(&ctx.labels);
    let roles = ROLES.iter().filter_map(|role| groups.get_key_value(role));
    let others = groups.iter().filter(|(name, _)| !ROLES.contains(name));
    let rows: Result<Vec<Value>> = roles
        .chain(others)
        .filter_map(|(name, named)| row(node, &m, name, named).transpose())
        .collect();
    Ok(Value::Array(rows?))
}

fn row(node: &dyn Node, m: &Market, name: &str, named: &Named) -> Result<Option<Value>> {
    let main = HOLDINGS
        .iter()
        .find_map(|suffix| Some((*suffix, *named.holdings.get(suffix)?)));
    let Some(id) = named.own.or(main.map(|(_, id)| id)) else {
        return Ok(None);
    };
    let balance = |suffix: &str, definition: AccountId| match named.holdings.get(suffix) {
        Some(holding) => balance_of(node, m, *holding, definition),
        None => Ok(None),
    };
    // Every account behind the name, so that a transaction's signer can be shown by it.
    let accounts: BTreeMap<&str, Id> = named
        .holdings
        .iter()
        .map(|(suffix, id)| (suffix.trim_start_matches('-'), Id(*id)))
        .collect();
    Ok(Some(json!({
        "label": name,
        "id": Id(id),
        "role": ROLES.contains(&name).then_some(name),
        "stable_balance": dec_opt(balance("-stable", m.d.stable_def)?),
        "coll_balance": dec_opt(balance("-coll", m.collateral_def())?),
        "holding": main.map(|(suffix, _)| format!("{name}{suffix}")),
        "accounts": accounts,
    })))
}

/// What `account` holds of `definition`; `None` if it holds nothing under the token program yet.
fn balance_of(
    node: &dyn Node,
    m: &Market,
    account: AccountId,
    definition: AccountId,
) -> Result<Option<u128>> {
    let holding = m.d.holding(account);
    if node.state(holding)?.is_none() {
        return Ok(None);
    }
    Source::plan(node, |source| {
        sdk::system::balance(source, holding, definition)
    })
    .map(Some)
}
