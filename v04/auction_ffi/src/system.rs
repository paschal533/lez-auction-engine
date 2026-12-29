//! The engine's own books and its surplus and debt auctions, as its accounting decides them
//! (`engine_core::system`).

use engine_core::{
    state::AccountingState,
    system::{take_debt_op, take_surplus_op},
    system_state::{DebtAuctionState, SurplusAuctionState, SystemCtx},
};

use crate::{
    error::{Error, Result},
    market::{Market, read},
    node::{Node, Source},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Surplus,
    Debt,
}

impl Kind {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Surplus => "surplus",
            Self::Debt => "debt",
        }
    }
}

pub struct Books {
    pub acc: AccountingState,
    pub ctx: SystemCtx,
    /// The stablecoin in the engine's buffer.
    pub buffer: u128,
}

impl Books {
    pub fn load(node: &dyn Node, m: &Market) -> Result<Self> {
        let acc = read(node, m.d.accounting, "accounting", AccountingState::decode)?;
        let buffer = Source::plan(node, |source| {
            sdk::system::balance(source, m.d.buffer(), m.d.stable_def)
        })?;
        Ok(Self {
            acc,
            ctx: SystemCtx::from_config(m.d.config.account_id, &m.config),
            buffer,
        })
    }

    #[must_use]
    pub const fn live(&self, kind: Kind) -> bool {
        match kind {
            Kind::Surplus => self.acc.surplus_live,
            Kind::Debt => self.acc.debt_live,
        }
    }

    /// The nonce the next auction of `kind` takes.
    #[must_use]
    pub const fn next_nonce(&self, kind: Kind) -> u64 {
        match kind {
            Kind::Surplus => self.acc.surplus_nonce,
            Kind::Debt => self.acc.debt_nonce,
        }
    }

    /// The nonce of the latest auction of `kind`.
    pub fn latest(&self, kind: Kind) -> Result<u64> {
        self.next_nonce(kind)
            .checked_sub(1)
            .ok_or_else(|| Error::Refused(format!("no {} auction has been started", kind.name())))
    }

    /// When the next debt auction may start, if one has ended before (ADR-039).
    #[must_use]
    pub fn earliest_debt_start(&self) -> Option<u64> {
        let ended = self.acc.last_debt_end_ms;
        (ended > 0).then(|| ended.saturating_add(self.ctx.ext.debt_relist_delay_ms))
    }

    /// What is left of the live auction of `kind`, `None` if none is live.
    pub fn lot_left(&self, node: &dyn Node, m: &Market, kind: Kind) -> Result<Option<u128>> {
        if !self.live(kind) {
            return Ok(None);
        }
        let nonce = self.latest(kind)?;
        Ok(Some(match kind {
            Kind::Surplus => surplus(node, m, nonce)?.lot_left,
            Kind::Debt => debt(node, m, nonce)?.lot_left,
        }))
    }
}

fn surplus(node: &dyn Node, m: &Market, nonce: u64) -> Result<SurplusAuctionState> {
    read(
        node,
        m.d.surplus(nonce),
        "surplus auction",
        SurplusAuctionState::decode,
    )
}

fn debt(node: &dyn Node, m: &Market, nonce: u64) -> Result<DebtAuctionState> {
    read(
        node,
        m.d.debt(nonce),
        "debt auction",
        DebtAuctionState::decode,
    )
}

/// A take of the latest auction of one kind, now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Take {
    pub nonce: u64,
    /// Stablecoin filled, at most what was asked for.
    pub filled: u128,
    /// Protocol tokens paid (surplus) or minted (debt).
    pub tokens: u128,
    pub lot_left_after: u128,
}

pub fn quote_take(
    node: &dyn Node,
    m: &Market,
    books: &Books,
    kind: Kind,
    amount: u128,
) -> Result<Take> {
    let nonce = books.latest(kind)?;
    let (filled, tokens, lot_left_after) = match kind {
        Kind::Surplus => {
            let auction = surplus(node, m, nonce)?;
            let unlimited = (amount, u128::MAX);
            let (next, tokens, filled) =
                take_surplus_op(&auction, &books.ctx, unlimited, m.now_ms)?;
            (filled, tokens, next.lot_left)
        }
        Kind::Debt => {
            let auction = debt(node, m, nonce)?;
            let (next, tokens, filled) = take_debt_op(&auction, &books.ctx, (amount, 0), m.now_ms)?;
            (filled, tokens, next.lot_left)
        }
    };
    Ok(Take {
        nonce,
        filled,
        tokens,
        lot_left_after,
    })
}
