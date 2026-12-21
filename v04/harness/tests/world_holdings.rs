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
    // The buffer is a stablecoin holding from `Init` on; before that nobody can pay it.
    let mut w = World::new();
    let sdef = w.stable_def;
    let buffer = w.buffer().account_id;
    w.donate_stable(buffer, 10);
    let payee = w.fund_bidder("payee", 1);

    assert_eq!(w.holding_key(buffer, sdef), None, "nobody signs for a PDA");
    assert!(
        w.transfer(buffer, sdef, payee.account, 10).is_err(),
        "an unsigned transfer is refused"
    );
    assert_eq!(w.balance(buffer, sdef), 10);
}

/// Upstream's token creates no holding on a credit: an account that was never initialised
/// cannot be paid, and `ensure_holding` is what initialises it.
#[test]
fn a_holding_must_be_initialised_before_it_is_paid() {
    let mut w = World::bare();
    let (cdef, whale) = (w.collateral_def, w.whale);
    let (_, stranger) = w.chain.key("stranger");
    assert!(w.transfer(whale, cdef, stranger, 10).is_err());
    assert_eq!(w.balance(stranger, cdef), 0);

    w.ensure_holding(stranger, cdef);
    w.transfer(whale, cdef, stranger, 10)
        .expect("an initialised holding is paid");

    assert_eq!(w.balance(stranger, cdef), 10);
    w.ensure_holding(stranger, cdef);
    assert_eq!(
        w.balance(stranger, cdef),
        10,
        "a second call changes nothing"
    );
}

/// An identity's own account holds its home definition; any other definition is held by an
/// account derived from the pair, with its own key.
#[test]
fn a_bidder_holds_stablecoin_itself_and_collateral_in_a_derived_account() {
    let mut w = World::new();
    let (cdef, sdef) = (w.collateral_def, w.stable_def);
    let bidder = w.fund_bidder("bidder", 500);

    assert_eq!(w.home(bidder.account), Some(sdef));
    assert_eq!(w.holding_account(bidder.account, sdef), bidder.account);
    let derived = w.holding_account(bidder.account, cdef);
    assert_ne!(derived, bidder.account);
    assert_eq!(
        w.holding_account(derived, cdef),
        derived,
        "mapping twice changes nothing"
    );
    assert_eq!(
        w.holding_key(bidder.account, cdef).map(|key| key.account()),
        Some(derived)
    );
    assert_eq!(w.signer_for(derived), w.holding_key(bidder.account, cdef));
    assert_eq!(w.balance(bidder.account, sdef), 500);
    assert_eq!(w.balance(bidder.account, cdef), 0);
}

#[test]
fn supply_of_an_account_that_is_no_definition_is_none() {
    let w = World::bare();

    assert_eq!(w.try_supply(w.collateral_def), Some(WHALE_COLLATERAL));
    assert_eq!(w.try_supply(w.protocol_def()), None, "created by Init");
    assert_eq!(w.mint_authority(w.collateral_def), None);
    assert_eq!(
        w.mint_authority(w.stable_def),
        Some(w.mint_authority_actor().account_id),
        "the host mints the stablecoin through its own authority account"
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
