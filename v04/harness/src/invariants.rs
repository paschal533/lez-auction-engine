//! The engine invariants the tests assert after every transaction (v0.2.4
//! `programs/integration_tests` invariants, design note §4.3 a), over every auction the world's
//! positions have had (found through their liquidation records, so nothing has to be tracked):
//!
//! - **R6 (as a floor, ruling R-5e):** each auction vault's collateral holding holds at least
//!   `collateral_seized − keeper_reward − collateral_sold − leftover_claimed`. Donations into a
//!   host vault before a seizure land in the auction vault unbooked, so equality cannot hold.
//! - **Reservations:** the collateral actor's `type_reserved` and the config's `global_reserved`
//!   both equal the sum of `reserved_amount` over live (`Auctioning`) auctions (inv. 2/7).
//! - **F6:** every auction is `Auctioning` or `Settled`, never `AwaitingSeize`, and no engine
//!   scratch (`pending_read`, `pending_genesis`, `pending_clock`, `pending`, `scratch`, the
//!   accounting's system `pending`) survives a transaction.
//! - **R-F3:** the config's recorded collateral type, if any, has its collateral actor.
//! - **Tier 2 (ADR-073, spec §3.1.1):** the type's `pause_level` is at most 3 and equals the
//!   config's `system_level`; the TWAP ring holds at most 8 samples, timestamps strictly rising.
//! - **Surplus (rows 10-12):** every started surplus auction exists with its close scratch
//!   cleared; one is live iff the accounting's `surplus_live`; a live one's vault holding holds
//!   at least `lot_left` (donations may add to it).
//! - **Debt (rows 13-15, ADR-024):** every started debt auction exists; one is live iff the
//!   accounting's `debt_live`, and then `debt_on_auction == lot_left`; `debt_on_auction == 0`
//!   when none is live; the reservation never exceeds `unbacked_debt`.
//! - **Protocol supply (final review Minor 6):** once the protocol definition exists, its supply
//!   is `genesis + total_protocol_minted − total_protocol_burned` ([`World::protocol_genesis`]),
//!   so a mint or burn without its booking (or a booking without its token move) is caught. A
//!   holder can burn its own protocol tokens through the token program, unbooked; no test does,
//!   except the one that proves this check catches it.

use engine_core::{
    actors::collateral_actor,
    state::{
        AccountingState, AuctionPhase, AuctionState, CollateralState, ConfigState,
        LiquidationRecordState,
    },
    system_state::{DebtAuctionState, SurplusAuctionState, SystemPhase},
};
use lee::Actor;
use risk_core::TWAP_CAPACITY;
use token_core::Definition;

use crate::World;

/// Panics with the broken invariant's name unless every invariant holds in `w`.
pub fn check(w: &World) {
    let mut live_reserved: u128 = 0;
    for owner in &w.owners {
        let Some(record) = decoded(w, w.record(owner.position), LiquidationRecordState::decode)
        else {
            continue;
        };
        assert_eq!(record.position, owner.position, "record: position");
        for nonce in 0..record.count {
            let auction = decoded(w, w.auction(owner.position, nonce), AuctionState::decode)
                .unwrap_or_else(|| panic!("auction {nonce} of a counted record exists"));
            check_auction(w, &auction, owner.position, nonce);
            if auction.phase == AuctionPhase::Auctioning {
                live_reserved = live_reserved
                    .checked_add(auction.reserved_amount)
                    .expect("reservations fit u128");
            }
        }
    }
    let collateral = decoded(w, w.collateral, CollateralState::decode);
    if let Some(collateral) = &collateral {
        assert_eq!(collateral.pending, None, "F6: collateral scratch cleared");
        check_tier2(collateral);
        assert_eq!(
            collateral.type_reserved, live_reserved,
            "reservations: type_reserved == sum over live auctions"
        );
    }
    if let Some(accounting) = decoded(w, w.accounting, AccountingState::decode) {
        assert_eq!(accounting.pending, None, "F6: accounting scratch cleared");
        check_surplus(w, &accounting);
        check_debt(w, &accounting);
        check_booked_identity(&accounting);
        if let Some(collateral) = &collateral {
            assert_eq!(
                collateral.ext.deficit_booked(),
                accounting.total_shortfall_booked,
                "E7: per-type deficit sums to booked"
            );
        }
        check_protocol_supply(w, &accounting);
    }
    if let Some(config) = decoded(w, w.config, ConfigState::decode) {
        assert_eq!(config.pending_read, None, "F6: config scratch cleared");
        assert!(!config.pending_host_read, "F6: config host read answered");
        assert_eq!(config.pending_genesis, None, "F6: config genesis consumed");
        assert_eq!(
            config.pending_clock, None,
            "F6: config clock claim answered"
        );
        if let Some(def) = config.collateral_def {
            let recorded = collateral_actor(w.engine, w.config.account_id, def);
            assert!(
                decoded(w, recorded, CollateralState::decode).is_some(),
                "R-F3: the config's recorded collateral type exists"
            );
        }
        assert_eq!(
            config.global_reserved, live_reserved,
            "reservations: global_reserved == sum over live auctions"
        );
        if let Some(collateral) = &collateral {
            assert_eq!(
                config.ext.system_level, collateral.ext.pause_level,
                "ADR-073: system_level == the type's pause_level"
            );
        }
    }
}

/// The type's Tier 2 state: a stored pause level of at most 3, and a TWAP ring of at most
/// `TWAP_CAPACITY` samples with strictly increasing timestamps.
fn check_tier2(c: &CollateralState) {
    assert!(
        c.ext.pause_level <= 3,
        "ADR-073: pause_level {} > 3",
        c.ext.pause_level
    );
    let samples = &c.ext.ring.samples;
    assert!(
        samples.len() <= TWAP_CAPACITY,
        "ring holds {} > {TWAP_CAPACITY} samples",
        samples.len()
    );
    assert!(
        samples.windows(2).all(|pair| match pair {
            [a, b] => a.ts_ms < b.ts_ms,
            _ => true,
        }),
        "ring timestamps strictly increase"
    );
}

fn check_auction(w: &World, a: &AuctionState, position: lee::AccountId, nonce: u64) {
    assert_eq!(
        (a.config, a.position, a.nonce),
        (w.config.account_id, position, nonce),
        "auction identity"
    );
    assert!(
        matches!(a.phase, AuctionPhase::Auctioning | AuctionPhase::Settled),
        "F6: auction {nonce} is {:?}",
        a.phase
    );
    assert_eq!(a.scratch, None, "F6: auction scratch cleared");
    let booked = a
        .collateral_seized
        .checked_sub(a.keeper_reward)
        .and_then(|left| left.checked_sub(a.collateral_sold))
        .and_then(|left| left.checked_sub(a.leftover_claimed))
        .expect("R6: book never negative");
    let vault = w.vault(position, nonce).account_id;
    let held = w.collateral_balance(vault);
    assert!(
        held >= booked,
        "R6: vault holds {held} < booked {booked} (auction {nonce})"
    );
}

/// Every surplus auction the accounting has started: its close scratch is cleared, a live one
/// exists iff `surplus_live` (at most one), and a live one's vault holds at least its lot.
fn check_surplus(w: &World, acc: &AccountingState) {
    let mut live = 0_u32;
    for nonce in 0..acc.surplus_nonce {
        let s = decoded(w, w.surplus(nonce), SurplusAuctionState::decode)
            .unwrap_or_else(|| panic!("surplus auction {nonce} of a counted nonce exists"));
        assert_eq!(
            (s.config, s.nonce),
            (w.config.account_id, nonce),
            "surplus identity"
        );
        assert_eq!(s.close, None, "F6: surplus {nonce} close scratch cleared");
        if s.phase == SystemPhase::Live {
            live = live.checked_add(1).expect("few auctions");
            let held = w.stable_balance(w.surplus_vault(nonce).account_id);
            assert!(
                held >= s.lot_left,
                "surplus vault holds {held} < lot {} (auction {nonce})",
                s.lot_left
            );
        }
    }
    assert!(live <= 1, "at most one live surplus auction");
    assert_eq!(
        live == 1,
        acc.surplus_live,
        "a live surplus auction iff surplus_live"
    );
}

/// Every debt auction the accounting has started exists; a live one exists iff `debt_live` (at
/// most one) and its lot is exactly the reservation (ADR-024 pairing); none live, none reserved.
fn check_debt(w: &World, acc: &AccountingState) {
    assert!(
        acc.debt_on_auction <= acc.unbacked_debt,
        "debt_on_auction {} > unbacked_debt {}",
        acc.debt_on_auction,
        acc.unbacked_debt
    );
    let mut live = Vec::new();
    for nonce in 0..acc.debt_nonce {
        let d = decoded(w, w.debt(nonce), DebtAuctionState::decode)
            .unwrap_or_else(|| panic!("debt auction {nonce} of a counted nonce exists"));
        assert_eq!(
            (d.config, d.nonce),
            (w.config.account_id, nonce),
            "debt identity"
        );
        if d.phase == SystemPhase::Live {
            live.push(d.lot_left);
        }
    }
    assert!(live.len() <= 1, "at most one live debt auction");
    assert_eq!(
        !live.is_empty(),
        acc.debt_live,
        "a live debt auction iff debt_live"
    );
    assert_eq!(
        acc.debt_on_auction,
        live.first().copied().unwrap_or(0),
        "debt_on_auction == the live debt auction's lot_left, else 0"
    );
}

/// E7: every shortfall the accounting booked is still unbacked, settled, or on its way through a
/// debt auction.
fn check_booked_identity(acc: &AccountingState) {
    let accounted = acc
        .total_debt_settled
        .checked_add(acc.total_debt_auctioned)
        .and_then(|sum| sum.checked_add(acc.unbacked_debt))
        .expect("E7: the accounted debt fits u128");
    assert_eq!(
        acc.total_shortfall_booked, accounted,
        "E7: booked == settled + auctioned + unbacked"
    );
}

/// The protocol definition's supply is the genesis plus what the accounting booked as minted,
/// less what it booked as burned (no-op before `Init` creates the definition).
fn check_protocol_supply(w: &World, acc: &AccountingState) {
    let definition = Actor::new(w.protocol_def(), w.token);
    let Some(def) = decoded(w, definition, Definition::decode) else {
        return;
    };
    let booked = w
        .protocol_genesis
        .checked_add(acc.total_protocol_minted)
        .and_then(|sum| sum.checked_sub(acc.total_protocol_burned))
        .expect("protocol supply: booked burns never exceed genesis + mints");
    assert_eq!(
        def.supply, booked,
        "protocol supply == genesis {} + minted {} − burned {}",
        w.protocol_genesis, acc.total_protocol_minted, acc.total_protocol_burned
    );
}

fn decoded<T>(w: &World, actor: Actor, decode: fn(&[u8]) -> Option<T>) -> Option<T> {
    w.chain.raw_state(actor).map(|bytes| {
        decode(&bytes).unwrap_or_else(|| panic!("state of {actor:?} has the wrong type"))
    })
}
