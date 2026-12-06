//! The per-type deficit ledger (spec §3.7) and the accounting identity E7: a `Release` carries
//! the shortfall its chain end booked, the collateral actor adds it to `ext.ledger`, and the
//! per-type total equals the accounting's `total_shortfall_booked` (one type per config, R-F3).
//! `harness::invariants::check` asserts both after every send.

use auction_engine_params::args::EngineParamsArgs;
use harness::{World, invariants};

/// The chain time the test starts at, ms.
const T0: u64 = 1_000_000;
/// What the test donates to the buffer.
const DONATION: u128 = 4_000;
/// What the test settles.
const SETTLED: u128 = 100;

#[test]
fn per_type_deficit_sums_to_booked() {
    let mut w = World::with_system(EngineParamsArgs {
        protocol_token_enabled: true,
        ..World::engine_params()
    });
    w.set_now_ms(T0);
    let unbacked = w.book_shortfall();
    invariants::check(&w);
    assert_eq!(w.collateral_state().ext.deficit_booked(), unbacked);

    let again = w.book_shortfall();
    invariants::check(&w);
    assert_eq!(w.collateral_state().ext.deficit_booked(), again);
    assert_eq!(w.accounting_state().total_shortfall_booked, again);

    // Settling moves unbacked into settled, never the ledger.
    let buffer = w.buffer().account_id;
    w.donate_stable(buffer, DONATION);
    let msg = w.settle_debt_msg(SETTLED);
    w.send_system(&msg, "settler", &[]).expect("settles");
    invariants::check(&w);
    let acc = w.accounting_state();
    assert_eq!(acc.total_debt_settled, SETTLED);
    assert_eq!(w.collateral_state().ext.deficit_booked(), again);
}
