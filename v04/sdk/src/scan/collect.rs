//! Turning a block into discoveries (ADR-066): which auctions, positions and system auctions the
//! transactions of one block name. Only root calls to the engine are read; whether a candidate
//! really exists is for the caller to confirm by reading its state.

use borsh::BorshDeserialize;
use engine_core::msg::EngineMsg;
use lee::{AccountId, Actor};
use mock_host_core::{HostMsg, position_id};

use super::{BlockSummary, Found, HostTarget, ScanTargets, TxSummary};
use crate::HostKind;

/// `found` plus what `block` discovers; `found` itself is not touched.
///
/// A transaction counts when it did not revert, its root call went to the engine program and its
/// message decodes as an [`EngineMsg`] that names `t.config`. `Liquidate` yields an auction
/// `(position, nonce)` and the position; `Bid`, `ClaimLeftover` and `SettleEmpty` yield the auction;
/// `StartSurplus` and `StartDebt` yield the system auction's nonce. With `t.host`, a root call that
/// opens a position at that host yields the position. Everything else is ignored.
#[must_use]
pub fn collect(found: &Found, block: &BlockSummary, t: &ScanTargets) -> Found {
    let mut next = found.clone();
    collect_into(&mut next, block, t);
    next
}

/// [`collect`] on a value the caller owns, so a scan does not copy the sets once per block.
pub(super) fn collect_into(found: &mut Found, block: &BlockSummary, t: &ScanTargets) {
    for tx in &block.txs {
        let Some(root) = tx.root_to.filter(|_| !tx.reverted) else {
            continue;
        };
        if root.program_account_id == t.engine {
            if let Ok(msg) = EngineMsg::try_from_slice(&tx.message) {
                note(found, &msg, t.config);
                note_bid(found, &msg, (t.config, tx.hash));
            }
        } else if let Some(position) = t.host.and_then(|host| opened(&host, root, tx)) {
            found.opened.insert(position);
        }
    }
}

/// The position a root call to the host opens, if it opens one.
///
/// On the mock host that is an owner's `Proxy` around `OpenPosition` for the bound params actor.
/// On upstream's stablecoin a position lives on its owner's own account, so every root call
/// there except one to the engine actor names a position; the caller reads whether it holds one.
fn opened(host: &HostTarget, root: Actor, tx: &TxSummary) -> Option<AccountId> {
    let program = host.actor.program_account_id;
    if root.program_account_id != program || root == host.actor {
        return None;
    }
    match host.kind {
        HostKind::UpstreamStablecoin => Some(root.account_id),
        HostKind::Mock => {
            let HostMsg::Proxy { params, message } = HostMsg::try_from_slice(&tx.message).ok()?
            else {
                return None;
            };
            let opens =
                matches!(*message, HostMsg::OpenPosition { owner, .. } if owner == root.account_id);
            (opens && params == host.actor.account_id)
                .then(|| position_id(program, root.account_id))
        }
    }
}

/// Counts an applied `Bid` on `config` by its transaction hash.
fn note_bid(found: &mut Found, msg: &EngineMsg, (config, hash): (AccountId, [u8; 32])) {
    if let EngineMsg::Bid {
        config: c,
        position,
        nonce,
        ..
    } = msg
        && *c == config
    {
        found
            .bids
            .entry((*position, *nonce))
            .or_default()
            .insert(hash);
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "only the five discovery variants matter; every other message is ignored by design"
)]
fn note(found: &mut Found, msg: &EngineMsg, config: AccountId) {
    match msg {
        EngineMsg::Liquidate {
            config: c,
            position,
            nonce,
            ..
        } if *c == config => {
            found.auctions.insert((*position, *nonce));
            found.positions.insert(*position);
        }
        EngineMsg::Bid {
            config: c,
            position,
            nonce,
            ..
        }
        | EngineMsg::ClaimLeftover {
            config: c,
            position,
            nonce,
            ..
        }
        | EngineMsg::SettleEmpty {
            config: c,
            position,
            nonce,
        } if *c == config => {
            found.auctions.insert((*position, *nonce));
        }
        EngineMsg::StartSurplus {
            config: c, nonce, ..
        } if *c == config => {
            found.surplus.insert(*nonce);
        }
        EngineMsg::StartDebt {
            config: c, nonce, ..
        } if *c == config => {
            found.debt.insert(*nonce);
        }
        _ => {}
    }
}
