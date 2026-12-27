//! Replies as text: `name  value` lines, so that a script can take the end of a line, and one line
//! a row in lists.

use std::io::Write;

use serde_json::Value;

/// 1e27 / 1e4: one basis point of a RAY fraction.
const RAY_PER_BPS: u128 = 100_000_000_000_000_000_000_000;

/// The member `name` of `value`; null if it has none.
pub fn at<'a>(value: &'a Value, name: &str) -> &'a Value {
    value.get(name).unwrap_or(&Value::Null)
}

/// `value` without quotes; `-` for null.
pub fn text(value: &Value) -> String {
    match value {
        Value::Null => "-".into(),
        Value::String(text) => text.clone(),
        Value::Bool(yes) => (if *yes { "yes" } else { "no" }).into(),
        Value::Number(_) | Value::Array(_) | Value::Object(_) => value.to_string(),
    }
}

pub fn line(out: &mut (impl Write + ?Sized), name: &str, value: &str) -> std::io::Result<()> {
    writeln!(out, "{name:<20} {value}")
}

/// Every field of `reply` by name; an object inside it under its own.
pub fn fields(reply: &Value, mut out: &mut dyn Write) -> std::io::Result<()> {
    for (name, value) in reply.as_object().into_iter().flatten() {
        match value {
            Value::Object(inner) => {
                writeln!(out, "{}:", spaced(name))?;
                for (name, value) in inner {
                    field(&mut out, &format!("  {}", spaced(name)), name, value)?;
                }
            }
            // Rows have commands of their own.
            Value::Array(_) => {}
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                field(&mut out, &spaced(name), name, value)?
            }
        }
    }
    Ok(())
}

fn field(out: &mut dyn Write, shown: &str, name: &str, value: &Value) -> std::io::Result<()> {
    let value = if name.contains("discount") {
        percent(value)
    } else if name.ends_with("cr_bps") {
        ratio(value)
    } else {
        text(value)
    };
    line(out, shown, &value)
}

fn spaced(name: &str) -> String {
    name.replace('_', " ")
}

/// Hundredths of a percent as a percentage.
fn hundredths(bps: u128) -> String {
    format!("{}.{:02} %", bps.saturating_div(100), bps.wrapping_rem(100))
}

/// A RAY fraction as a percentage, rounded down.
fn percent(ray: &Value) -> String {
    match ray.as_str().and_then(|ray| ray.parse::<u128>().ok()) {
        Some(ray) => hundredths(ray.saturating_div(RAY_PER_BPS)),
        None => text(ray),
    }
}

fn ratio(bps: &Value) -> String {
    bps.as_u64()
        .map_or_else(|| text(bps), |bps| hundredths(bps.into()))
}

pub fn live_line(a: &Value) -> String {
    let mut line = format!(
        "{}  live  {} left of {}  raised {} of {}  discount {}  {} bid(s)",
        text(at(a, "id")),
        text(at(a, "collateral_left")),
        text(at(a, "lot")),
        text(at(a, "raised")),
        text(at(a, "target")),
        percent(at(a, "discount_ray")),
        text(at(a, "bids")),
    );
    if *at(a, "held_at_max") == true {
        line.push_str("  at its largest discount");
    }
    if *at(a, "stale_price") == true {
        line.push_str("  sold at the last good average price");
    }
    if let Some(why) = at(a, "paused").as_str() {
        line.push_str("  a bid would be refused now: ");
        line.push_str(why);
    }
    line
}

pub fn settled_line(a: &Value) -> String {
    format!(
        "{}  settled  sold {} of {}  raised {} of {}  missing {}  left over {} (claimed {})",
        text(at(a, "id")),
        text(at(a, "sold")),
        text(at(a, "lot")),
        text(at(a, "raised")),
        text(at(a, "target")),
        text(at(a, "shortfall")),
        text(at(a, "leftover")),
        text(at(a, "claimed")),
    )
}

pub fn position_line(p: &Value) -> String {
    format!(
        "{}  ratio {} of {}  collateral {}  debt {}  owner {}{}",
        text(at(p, "position")),
        ratio(at(p, "cr_bps")),
        ratio(at(p, "min_cr_bps")),
        text(at(p, "collateral")),
        text(at(p, "nominal_debt")),
        text(at(p, "owner")),
        if *at(p, "liquidatable") == true {
            "  can be liquidated"
        } else {
            ""
        },
    )
}

pub fn account_line(a: &Value) -> String {
    format!(
        "{:<16} {}  stablecoin {}  collateral {}",
        text(at(a, "label")),
        text(at(a, "id")),
        text(at(a, "stable_balance")),
        text(at(a, "coll_balance")),
    )
}
