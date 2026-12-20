//! The [`World`]'s token helpers (`harness::holdings`): tests name an owner and a definition and
//! never the token program's own types, so the token can change under them (Plan 16, T5 step 3).

use harness::{World, world::WHALE_COLLATERAL};

#[test]
fn balance_of_a_never_credited_account_is_zero() {
    let mut w = World::bare();
    let (_, stranger) = w.chain.key("stranger");

    assert_eq!(w.balance(stranger, w.collateral_def), 0);
    assert_eq!(w.balance(w.keeper, w.stable_def), 0);
    assert_eq!(w.balance(w.buffer().account_id, w.stable_def), 0);
}

#[test]
fn transfer_moves_the_amount_and_conserves_the_supply() {
    let mut w = World::bare();
    let (cdef, whale, keeper) = (w.collateral_def, w.whale, w.keeper);
    assert_eq!(w.supply(cdef), WHALE_COLLATERAL);
    assert_eq!(w.supply(w.stable_def), 0);

    w.ensure_holding(keeper, cdef);
    w.transfer(whale, cdef, keeper, 1_000)
        .expect("the whale pays the keeper");

    assert_eq!(w.balance(whale, cdef), WHALE_COLLATERAL - 1_000);
    assert_eq!(w.balance(keeper, cdef), 1_000);
    assert_eq!(w.supply(cdef), WHALE_COLLATERAL, "a transfer mints nothing");
}

#[test]
fn transfer_from_an_account_with_no_key_is_refused() {
    let mut w = World::bare();
    let (cdef, whale) = (w.collateral_def, w.whale);
    let buffer = w.buffer().account_id;
    w.transfer(whale, cdef, buffer, 10)
        .expect("anyone may pay a derived account");

    assert_eq!(w.holding_key(buffer, cdef), None, "nobody signs for a PDA");
    assert!(
        w.transfer(buffer, cdef, whale, 10).is_err(),
        "an unsigned transfer is refused"
    );
    assert_eq!(w.balance(buffer, cdef), 10);
}

#[test]
fn supply_of_an_account_that_is_no_definition_is_none() {
    let w = World::bare();

    assert_eq!(w.try_supply(w.collateral_def), Some(WHALE_COLLATERAL));
    assert_eq!(w.try_supply(w.protocol_def()), None, "created by Init");
    assert_eq!(w.mint_authority(w.collateral_def), None);
    assert_eq!(
        w.mint_authority(w.stable_def),
        Some(w.params.account_id),
        "the host mints the stablecoin"
    );
}

#[test]
fn holding_account_is_the_account_itself_for_a_pda_and_for_a_home_definition() {
    let w = World::bare();
    let (cdef, sdef) = (w.collateral_def, w.stable_def);
    let buffer = w.buffer().account_id;

    assert_eq!(w.home(w.whale), Some(cdef));
    assert_eq!(w.holding_account(w.whale, cdef), w.whale);
    assert_eq!(w.home(buffer), None, "a PDA is no registered identity");
    assert_eq!(w.holding_account(buffer, sdef), buffer);
    assert_eq!(w.holding_account(buffer, cdef), buffer);
}

#[test]
fn holding_key_is_the_key_that_signs_for_the_holding_account() {
    let w = World::bare();
    let cdef = w.collateral_def;

    assert_eq!(w.holding_key(w.whale, cdef), Some(w.whale_key.clone()));
    assert_eq!(w.chain.key_of(w.keeper), Some(w.keeper_key.clone()));
    assert_eq!(w.chain.key_of(w.buffer().account_id), None);
}
