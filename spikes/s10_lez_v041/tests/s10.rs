//! Spike S10: in-process facts about LEZ v0.4.1 (`lee` with `test-utils`). Run with
//! `cargo test -- --nocapture --test-threads=1`; every refusal prints its error text as
//! `S10 <case>: <Display> | <Debug>` for docs/spikes/S10.md.

use std::borrow::Cow;

use borsh::BorshSerialize;
use clock_core::{CLOCK_PROGRAM_ACCOUNT_ID, ClockAccountData, Message as ClockMessage, Reply};
use lee::{
    Account, AccountId, Actor, Authority, PublicTransaction, V03State,
    error::LeeError,
    native_token::Message as NativeMessage,
    program::Program,
    public_transaction::Message,
    signature::PublicAccountSecret,
    test_utils::{TestSigner, signed_by, signer_nonces, witness_for, witness_for_zone},
};
use lee_core::{account::Nonce, program::PdaSeed};
use s10_core::{Hop, ProbeMsg, ReaderEvent, ReaderMsg, Seen};

fn program(elf: &'static [u8]) -> Program {
    Program::new(Cow::Borrowed(elf)).expect("a valid guest ELF")
}

fn id(elf: &'static [u8]) -> AccountId {
    AccountId::from_builtin_program(program(elf).id())
}

fn reader_id() -> AccountId {
    id(s10::READER_ELF)
}
fn lender_id() -> AccountId {
    id(s10::LENDER_ELF)
}
fn probe_id() -> AccountId {
    id(s10::PROBE_ELF)
}

/// Question 5: user programs at their builtin (image-id) addresses, the clock at its
/// name-derived address, and the one clock account holding `clock`.
fn genesis(clock: ClockAccountData) -> V03State {
    let mut state = V03State::new()
        .with_programs([
            program(s10::READER_ELF),
            program(s10::LENDER_ELF),
            program(s10::PROBE_ELF),
        ])
        .with_programs_at([(lez_programs::clock_account_id(), lez_programs::clock(), true)]);
    state.force_insert_account(
        CLOCK_PROGRAM_ACCOUNT_ID,
        Account::default()
            .with_actor_state(lez_programs::clock_account_id(), clock.to_bytes().into()),
    );
    state
}

const CLOCK: ClockAccountData = ClockAccountData {
    block_id: 57,
    timestamp: 125_400,
};

/// A transaction with explicit authorities, signed for zone `zone` by `signers` (nonce 0 each).
fn tx_in_zone(
    root: Actor,
    actors: Vec<(Actor, Authority)>,
    signers: &[&TestSigner],
    zone: [u8; 32],
    msg: impl BorshSerialize,
) -> PublicTransaction {
    let nonces = signer_nonces(signers, vec![Nonce(0); signers.len()]);
    let message = Message::try_new(root, actors, nonces, msg).expect("message builds");
    let witness = if zone == [0; 32] {
        witness_for(&message, signers)
    } else {
        witness_for_zone(&message, &zone, signers)
    };
    PublicTransaction::new(message, witness)
}

fn tx(
    root: Actor,
    actors: Vec<(Actor, Authority)>,
    signers: &[&TestSigner],
    msg: impl BorshSerialize,
) -> PublicTransaction {
    tx_in_zone(root, actors, signers, [0; 32], msg)
}

fn unsigned(actors: &[Actor]) -> Vec<(Actor, Authority)> {
    signed_by(actors.iter().copied(), [])
}

/// The error's Display, each source's Display after `: `, then its Debug after ` | `.
fn error_text(err: &LeeError) -> String {
    let mut text = err.to_string();
    let mut source = std::error::Error::source(err);
    while let Some(inner) = source {
        text.push_str(&format!(": {inner}"));
        source = inner.source();
    }
    format!("{text} | {err:?}")
}

fn report(case: &str, result: &Result<impl std::fmt::Debug, LeeError>) {
    match result {
        Ok(ok) => eprintln!("S10 {case}: Ok {ok:?}"),
        Err(err) => eprintln!("S10 {case}: {}", error_text(err)),
    }
}

fn expect_err(case: &str, result: Result<impl std::fmt::Debug, LeeError>, needle: &str) {
    report(case, &result);
    let err = result.expect_err(case);
    let text = error_text(&err);
    assert!(text.contains(needle), "{case}: {text} lacks {needle:?}");
}

fn state_of<T: borsh::BorshDeserialize>(state: &V03State, actor: Actor) -> T {
    let account = state.get_account_by_id(actor.account_id);
    borsh::from_slice(account.data.actor_state(actor.program_account_id).as_ref())
        .expect("state decodes")
}

// ---- Questions 1 and 2: the clock read -------------------------------------------------------

fn read(granularity: u64, block_timestamp: u64) -> (V03State, Result<(), LeeError>) {
    let mut state = genesis(CLOCK);
    let reader = Actor::new(AccountId::new([7; 32]), reader_id());
    state.force_insert_account(reader.account_id, Account::default());
    let t = tx(
        reader,
        unsigned(&[reader, clock_core::clock_actor()]),
        &[],
        ReaderMsg::Start { granularity },
    );
    let result = state
        .transition_from_public_transaction(&t, CLOCK.block_id + 1, block_timestamp)
        .map(|_| ());
    (state, result)
}

#[test]
fn q1_q2_the_reply_arrives_before_the_next_sibling_and_is_rounded_down() {
    let reader = Actor::new(AccountId::new([7; 32]), reader_id());
    for (granularity, expected) in [(1, 125_400), (1_000, 125_000), (60_000, 120_000)] {
        // The block's own timestamp (999_999) differs from the clock account's (125_400): the
        // reply is computed from the account.
        let (state, result) = read(granularity, 999_999);
        report(&format!("q1/q2 granularity {granularity}"), &result);
        result.expect("the read applies");
        let log: Vec<ReaderEvent> = state_of(&state, reader);
        eprintln!("S10 q1/q2 granularity {granularity}: reader log {log:?}");
        assert_eq!(
            log,
            vec![
                ReaderEvent::Start,
                ReaderEvent::Reply(Reply::Timestamp(expected)),
                ReaderEvent::Proceed,
            ]
        );
    }
}

#[test]
fn q2_a_zero_granularity_is_refused() {
    let (_, result) = read(0, 999_999);
    expect_err("q2 granularity 0", result, "Clock granularity must be positive");
}

#[test]
fn q2_the_clock_actor_must_be_declared() {
    let mut state = genesis(CLOCK);
    let reader = Actor::new(AccountId::new([7; 32]), reader_id());
    state.force_insert_account(reader.account_id, Account::default());
    let t = tx(
        reader,
        unsigned(&[reader]),
        &[],
        ReaderMsg::Start { granularity: 1 },
    );
    expect_err(
        "q2 clock actor undeclared",
        state.transition_from_public_transaction(&t, 58, 0),
        "UndeclaredActor",
    );
}

#[test]
fn q2_a_root_read_of_the_clock_is_refused() {
    let mut state = genesis(CLOCK);
    let clock = clock_core::clock_actor();
    let t = tx(
        clock,
        unsigned(&[clock]),
        &[],
        ClockMessage::ReadTimestamp { granularity: 1 },
    );
    expect_err(
        "q2 root read",
        state.transition_from_public_transaction(&t, 58, 0),
        "a root call cannot read it",
    );
}

// ---- Question 3: grants through three hops to a native-token debit ---------------------------

struct Grants {
    state: V03State,
    signer: TestSigner,
    payer: AccountId,
    to: AccountId,
    l1: Actor,
    l2: Actor,
}

fn grants_world() -> Grants {
    let mut state = genesis(CLOCK);
    let signer = TestSigner::new(1);
    let payer = signer.account_id();
    let to = AccountId::new([9; 32]);
    state.force_insert_account(payer, Account::funded(100));
    state.force_insert_account(to, Account::default());
    let l1 = Actor::new(AccountId::new([11; 32]), lender_id());
    let l2 = Actor::new(AccountId::new([12; 32]), lender_id());
    for actor in [l1, l2] {
        state.force_insert_account(actor.account_id, Account::default());
    }
    Grants {
        state,
        signer,
        payer,
        to,
        l1,
        l2,
    }
}

/// Root -> L1 -> L2 -> native_balance(payer) `Transfer`. `attach1`: L1 attaches the grant to
/// its message to L2; `attach2`: L2 attaches it to the debit. `authority`: how the payer's
/// native-balance actor is declared. `sign`: whether the payer signs.
fn three_hops(
    attach1: bool,
    attach2: bool,
    authority: Authority,
    sign: bool,
) -> (Grants, Result<(), LeeError>) {
    let mut w = grants_world();
    let debitee = Actor::native_balance(w.payer);
    let debit = NativeMessage::Transfer { to: w.to, amount: 10 };
    let mut hop2 = Hop::new(debitee, &debit);
    if attach2 {
        hop2 = hop2.grant(debitee);
    }
    let mut hop1 = Hop::new(w.l2, &hop2);
    if attach1 {
        hop1 = hop1.grant(debitee);
    }
    let actors = vec![
        (w.l1, Authority::None),
        (w.l2, Authority::None),
        (debitee, authority),
        (Actor::native_balance(w.to), Authority::None),
    ];
    let signers: Vec<&TestSigner> = if sign { vec![&w.signer] } else { vec![] };
    let t = tx(w.l1, actors, &signers, hop1);
    let result = w
        .state
        .transition_from_public_transaction(&t, 58, 0)
        .map(|_| ());
    (w, result)
}

#[test]
fn q3_a_grant_attached_at_every_hop_reaches_the_debit() {
    let (w, result) = three_hops(true, true, Authority::Signer, true);
    report("q3 both hops attach", &result);
    result.expect("the debit applies");
    assert_eq!(
        w.state.get_account_by_id(w.payer).data.native_balance(),
        Ok(90)
    );
    assert_eq!(w.state.get_account_by_id(w.payer).nonce, Nonce(1));
}

#[test]
fn q3_a_grant_is_not_inherited_by_the_next_hop() {
    let (_, result) = three_hops(true, false, Authority::Signer, true);
    expect_err("q3 only L1 attaches", result, "UnauthorizedSender");
}

#[test]
fn q3_an_unheld_grant_fails() {
    let (_, result) = three_hops(false, true, Authority::Signer, true);
    expect_err("q3 only L2 attaches (unheld)", result, "UnheldGrant");
}

#[test]
fn q3_r13_8_a_signer_unmarked_actor_gives_the_root_no_grant() {
    let (_, result) = three_hops(true, true, Authority::None, true);
    expect_err("q3 signed but declared Authority::None", result, "UnheldGrant");
}

#[test]
fn q3_a_signer_mark_without_the_accounts_signature_is_refused() {
    let (_, result) = three_hops(true, true, Authority::Signer, false);
    expect_err("q3 marked Signer but not signed", result, "does not sign for");
}

// ---- Question 4: a PDA seed on a message to another program's actor --------------------------

const SEED: [u8; 32] = [44; 32];

fn pda_world() -> (V03State, Actor, AccountId) {
    let mut state = genesis(CLOCK);
    let l1 = Actor::new(AccountId::new([11; 32]), lender_id());
    let pda = AccountId::for_public_pda(&lender_id(), &PdaSeed::new(SEED));
    state.force_insert_account(l1.account_id, Account::default());
    state.force_insert_account(pda, Account::funded(50));
    state.force_insert_account(AccountId::new([9; 32]), Account::default());
    (state, l1, pda)
}

#[test]
fn q4_a_seed_from_program_a_authorizes_exactly_the_destination_actor_of_program_b() {
    let (mut state, l1, pda) = pda_world();
    let target = Actor::new(pda, probe_id());
    let hop = Hop::new(target, &ProbeMsg::Record).seed(SEED);
    let t = tx(l1, unsigned(&[l1, target]), &[], hop);
    let result = state.transition_from_public_transaction(&t, 58, 0);
    report("q4 seed to (pda(A), B)", &result);
    result.expect("applies");
    let seen: Seen = state_of(&state, target);
    eprintln!("S10 q4 seed to (pda(A), B): probe saw {seen:?}");
    assert_eq!(
        seen,
        Seen {
            from: Some(l1),
            is_authorized: true,
            grants: vec![target],
        }
    );
}

#[test]
fn q4_the_seeded_actor_holds_no_grant_over_the_accounts_other_actors() {
    let (mut state, l1, pda) = pda_world();
    let target = Actor::new(pda, probe_id());
    let pda_balance = Actor::native_balance(pda);
    let debit = NativeMessage::Transfer {
        to: AccountId::new([9; 32]),
        amount: 1,
    };
    let onward = Hop::new(pda_balance, &debit).grant(pda_balance);
    let hop = Hop::new(target, &ProbeMsg::Forward(onward)).seed(SEED);
    let actors = unsigned(&[
        l1,
        target,
        pda_balance,
        Actor::native_balance(AccountId::new([9; 32])),
    ]);
    let t = tx(l1, actors, &[], hop);
    expect_err(
        "q4 seeded probe attaches native_balance(pda)",
        state.transition_from_public_transaction(&t, 58, 0),
        "UnheldGrant",
    );

    // Same, but the seeded probe sends the debit without attaching: the native token refuses.
    let (mut state, l1, pda) = pda_world();
    let target = Actor::new(pda, probe_id());
    let onward = Hop::new(Actor::native_balance(pda), &debit);
    let hop = Hop::new(target, &ProbeMsg::Forward(onward)).seed(SEED);
    let actors = unsigned(&[
        l1,
        target,
        Actor::native_balance(pda),
        Actor::native_balance(AccountId::new([9; 32])),
    ]);
    let t = tx(l1, actors, &[], hop);
    expect_err(
        "q4 seeded probe debits native_balance(pda) without a grant",
        state.transition_from_public_transaction(&t, 58, 0),
        "UnauthorizedSender",
    );
}

#[test]
fn q4_a_seed_only_matches_the_senders_own_program_pda() {
    // L1 (program A = lender) sends seed SEED to an actor at pda(B = probe, SEED): no match.
    let mut state = genesis(CLOCK);
    let l1 = Actor::new(AccountId::new([11; 32]), lender_id());
    let other_pda = AccountId::for_public_pda(&probe_id(), &PdaSeed::new(SEED));
    state.force_insert_account(l1.account_id, Account::default());
    state.force_insert_account(other_pda, Account::default());
    let target = Actor::new(other_pda, probe_id());
    let hop = Hop::new(target, &ProbeMsg::Record).seed(SEED);
    let t = tx(l1, unsigned(&[l1, target]), &[], hop);
    let result = state.transition_from_public_transaction(&t, 58, 0);
    report("q4 seed to pda(B) from A", &result);
    result.expect("applies");
    let seen: Seen = state_of(&state, target);
    eprintln!("S10 q4 seed to pda(B) from A: probe saw {seen:?}");
    assert!(!seen.is_authorized);
    assert!(seen.grants.is_empty());
}

// ---- Question 5: genesis calls and PublicAccountSecret ---------------------------------------

#[test]
fn q5_genesis_installs_user_programs_and_the_clock() {
    let state = genesis(CLOCK);
    for (name, elf) in [
        ("reader", s10::READER_ELF),
        ("lender", s10::LENDER_ELF),
        ("probe", s10::PROBE_ELF),
    ] {
        let at = id(elf);
        assert_eq!(state.get_program_image_id(at), Some(program(elf).id()));
        eprintln!("S10 q5 {name} installed at {at}");
    }
    assert_eq!(
        state.get_program_image_id(lez_programs::clock_account_id()),
        Some(lez_programs::clock().id())
    );
    eprintln!(
        "S10 q5 clock program at {}, clock account {}",
        lez_programs::clock_account_id(),
        CLOCK_PROGRAM_ACCOUNT_ID
    );
}

#[test]
fn q5_any_32_bytes_make_a_working_public_account_secret() {
    for bytes in [[0_u8; 32], [0xFF; 32], [0xAB; 32], {
        let mut b = [0_u8; 32];
        b[31] = 1;
        b
    }] {
        let signer = TestSigner::from(&PublicAccountSecret::new(bytes));
        let payer = signer.account_id();
        let to = AccountId::new([9; 32]);
        let mut state = V03State::new()
            .with_public_accounts([(payer, Account::funded(10)), (to, Account::default())]);
        let debitee = Actor::native_balance(payer);
        let t = tx(
            debitee,
            signed_by([debitee, Actor::native_balance(to)], [payer]),
            &[&signer],
            NativeMessage::Transfer { to, amount: 1 },
        );
        let result = state.transition_from_public_transaction(&t, 1, 0);
        report(&format!("q5 secret {:02x}..{:02x}", bytes[0], bytes[31]), &result);
        result.expect("a transfer signed with this secret applies");
        assert_eq!(state.get_account_by_id(payer).data.native_balance(), Ok(9));
    }
}

// ---- Question 6: signatures are bound to the zone --------------------------------------------

fn zone_transfer(sign_zone: [u8; 32], state_zone: [u8; 32]) -> Result<(), LeeError> {
    let signer = TestSigner::new(3);
    let payer = signer.account_id();
    let to = AccountId::new([9; 32]);
    let mut state = V03State::new()
        .with_zone(state_zone)
        .with_public_accounts([(payer, Account::funded(10)), (to, Account::default())]);
    let debitee = Actor::native_balance(payer);
    let t = tx_in_zone(
        debitee,
        signed_by([debitee, Actor::native_balance(to)], [payer]),
        &[&signer],
        sign_zone,
        NativeMessage::Transfer { to, amount: 1 },
    );
    state.transition_from_public_transaction(&t, 1, 0).map(|_| ())
}

#[test]
fn q6_a_transaction_signed_for_one_zone_is_refused_in_another() {
    expect_err(
        "q6 signed zone 0, state zone [1;32]",
        zone_transfer([0; 32], [1; 32]),
        "fails authentication",
    );
    expect_err(
        "q6 signed zone [2;32], state zone [1;32]",
        zone_transfer([2; 32], [1; 32]),
        "fails authentication",
    );
    let same = zone_transfer([1; 32], [1; 32]);
    report("q6 signed zone [1;32], state zone [1;32]", &same);
    same.expect("the same zone applies");
}
