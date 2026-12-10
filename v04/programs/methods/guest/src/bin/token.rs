//! The token program (design note §6, ADR-062): holdings per (owner, definition) and definitions
//! as actor states.
//!
//! - The owner's token actor `(owner, T)` is a stateless proxy: `Transfer`/`Sweep`/`Burn` need its
//!   authorisation (a signature or the caller's PDA seed), then it sends an unseeded `Debit` to
//!   `holding_actor(T, owner, definition)`.
//! - A holding accepts `Debit` only from `(o, T)` whose re-derived holding is the receiver or whose
//!   account is the owner the holding records, and `Credit` only from the token program, at the
//!   holding the credit names or at a private holding the credit's seed authorises. A credit
//!   carries the token program's `HOLDING` seed, so a fresh recipient holding is admitted without
//!   transaction evidence; `Credit` sends nothing (a leaf).
//! - `TransferHeld` is `Transfer` with both holdings named by address, because a private holding
//!   (the token's private PDA bound to the same seed, `docs/spikes/S11.md`) cannot be derived
//!   here: its address takes the holder's keys.
//! - A definition needs its account's authorisation, so nobody can claim a definition address;
//!   credits never write `(X, T)`, so nobody can pre-block one either.
//!
//! Credits are synchronous, so a whole conversation settles in one transaction. The program sends
//! nothing but `Debit`, `Credit`, `SupplyDown` and `StateReply`. Errors are panics
//! `token: <reason>`.

use lee_core::{
    account::{AccountId, Actor},
    program::{ReceiveInput, Response, StateReply, SyncMessage},
};
use token_core::{
    DebitAction, Definition, Holding, TokenMsg, holding_actor, holding_seed, is_holding_owner,
};

lee_core::actor_entrypoint!(handle_message);

fn encode<T: borsh::BorshSerialize>(state: &T) -> Vec<u8> {
    borsh::to_vec(state).expect("state encodes")
}

fn token(input: &ReceiveInput) -> AccountId {
    input.receiver.program_account_id
}

fn load_definition(input: &ReceiveInput) -> Definition {
    Definition::decode(input.pre_state.as_ref()).expect("token: NotADefinition")
}

/// The receiver's holding of `owner` for `definition`; a holding with no state yet holds nothing.
/// An existing state must be that holding.
fn load_holding(input: &ReceiveInput, owner: AccountId, definition: AccountId) -> Holding {
    if input.pre_state.as_ref().is_empty() {
        return Holding::new(owner, definition);
    }
    let holding = Holding::decode(input.pre_state.as_ref()).expect("token: NotAHolding");
    assert!(
        holding.owner == owner && holding.definition == definition,
        "token: WrongHolding"
    );
    holding
}

/// A credit of `amount` of `definition` to `to`'s holding, granting the holding's seed.
fn credit(input: &ReceiveInput, to: AccountId, definition: AccountId, amount: u128) -> SyncMessage {
    credit_at(
        holding_actor(token(input), to, definition),
        to,
        definition,
        amount,
    )
}

/// [`credit`] sent to the named `holding` instead of the derived one. It carries exactly the seed
/// of `(to, definition)`, so `receive_credit` admits it only at `to`'s public holding or at a
/// private holding bound to that seed.
///
/// It must never attach a grant: `receive_credit` admits any authorised receiver, which is safe
/// only because the one authorisation a credit carries is this seed's (ADR-086).
fn credit_at(holding: Actor, to: AccountId, definition: AccountId, amount: u128) -> SyncMessage {
    let msg = TokenMsg::Credit {
        owner: to,
        definition,
        amount,
    };
    SyncMessage::new(holding, &msg).with_pda_seeds([holding_seed(to, definition)])
}

fn handle_message(input: &ReceiveInput, message: TokenMsg) -> Response {
    match message {
        TokenMsg::NewDefinition {
            minter,
            initial_to,
            initial_supply,
        } => new_definition(input, minter, initial_to, initial_supply),
        TokenMsg::Transfer {
            definition,
            to,
            amount,
        } => forward_debit(
            input,
            definition,
            Some(to),
            DebitAction::Transfer { to, amount },
        ),
        TokenMsg::Sweep {
            definition,
            to,
            at_least,
        } => forward_debit(
            input,
            definition,
            Some(to),
            DebitAction::Sweep { to, at_least },
        ),
        TokenMsg::Burn { definition, amount } => {
            forward_debit(input, definition, None, DebitAction::Burn { amount })
        }
        TokenMsg::MintTo { to, amount } => {
            let mut definition = load_definition(input);
            let minter = definition.minter.expect("token: NoMinter");
            assert_eq!(input.from, Some(minter), "token: NotMinter");
            definition.supply = definition
                .supply
                .checked_add(amount)
                .expect("token: SupplyOverflow");
            let mint = credit(input, to, input.receiver.account_id, amount);
            Response::set_state(encode(&definition)).send(mint)
        }
        TokenMsg::Credit {
            owner,
            definition,
            amount,
        } => receive_credit(input, owner, definition, amount),
        TokenMsg::SupplyDown { amount } => {
            assert!(input.from_own_program(), "token: ForeignSupplyDown");
            let mut definition = load_definition(input);
            definition.supply = definition
                .supply
                .checked_sub(amount)
                .expect("token: SupplyUnderflow");
            Response::set_state(encode(&definition))
        }
        TokenMsg::ReadState => {
            let reader = input.from.expect("token: Unroutable");
            Response::keep_state().send_sync(reader, &StateReply::from(input))
        }
        TokenMsg::Debit { definition, action } => debit(input, definition, action),
        TokenMsg::TransferHeld {
            definition,
            from_holding,
            to,
            to_holding,
            amount,
        } => {
            assert!(amount > 0, "token: ZeroAmount");
            forward_debit_at(
                input,
                Actor::new(from_holding, token(input)),
                definition,
                Some(to),
                DebitAction::TransferTo {
                    to,
                    holding: to_holding,
                    amount,
                },
            )
        }
    }
}

fn new_definition(
    input: &ReceiveInput,
    minter: Option<Actor>,
    initial_to: Option<AccountId>,
    initial_supply: u128,
) -> Response {
    assert!(input.is_authorized(), "token: Unauthorized");
    assert!(input.pre_state.as_ref().is_empty(), "token: AlreadyExists");
    let state = Response::set_state(encode(&Definition::new(initial_supply, minter)));
    match initial_to {
        Some(to) => state.send(credit(input, to, input.receiver.account_id, initial_supply)),
        None => {
            assert_eq!(initial_supply, 0, "token: SupplyWithoutRecipient");
            state
        }
    }
}

/// At the owner's token actor: [`forward_debit_at`] the owner's holding of `definition`.
fn forward_debit(
    input: &ReceiveInput,
    definition: AccountId,
    to: Option<AccountId>,
    action: DebitAction,
) -> Response {
    let holding = holding_actor(token(input), input.receiver.account_id, definition);
    forward_debit_at(input, holding, definition, to, action)
}

/// At the owner's token actor: authorisation, no payment to itself, then an unseeded `Debit` to
/// `holding`. Naming the holding grants nothing: the holding itself checks that this actor owns
/// it (`debit`).
fn forward_debit_at(
    input: &ReceiveInput,
    holding: Actor,
    definition: AccountId,
    to: Option<AccountId>,
    action: DebitAction,
) -> Response {
    assert!(input.is_authorized(), "token: Unauthorized");
    let owner = input.receiver.account_id;
    assert_ne!(to, Some(owner), "token: SelfTransfer");
    Response::keep_state().send_sync(holding, &TokenMsg::Debit { definition, action })
}

/// Whether the sender is the owner the receiver's holding of `definition` records: an actor of
/// the token program at the recorded owner's account, which sends a `Debit` only from
/// `forward_debit_at`, after its own authorisation. This admits a debit at a holding whose
/// address the program cannot re-derive (a private holding). The record can be trusted because
/// only this program writes a holding's state: `receive_credit` creates it, at the derived holding
/// or at a private account the credit's `HOLDING` seed authorises, recording the owner whose seed
/// that is, and `debit` and `receive_credit` change only its balance. An empty receiver records
/// nobody.
fn is_recorded_owner(input: &ReceiveInput, definition: AccountId) -> bool {
    input.from_own_program()
        && input.from.is_some_and(|from| {
            Holding::decode(input.pre_state.as_ref()).is_some_and(|holding| {
                holding.owner == from.account_id && holding.definition == definition
            })
        })
}

/// At a holding, from exactly its owner's token actor (the re-derived owner, or the recorded one):
/// debits, then credits or lowers supply.
fn debit(input: &ReceiveInput, definition: AccountId, action: DebitAction) -> Response {
    assert!(
        is_holding_owner(input.receiver, input.from, definition)
            || is_recorded_owner(input, definition),
        "token: NotHoldingOwner"
    );
    let owner = input.from.expect("token: NotHoldingOwner").account_id;
    let mut holding = load_holding(input, owner, definition);
    let amount = match action {
        DebitAction::Transfer { amount, .. }
        | DebitAction::Burn { amount }
        | DebitAction::TransferTo { amount, .. } => amount,
        DebitAction::Sweep { at_least, .. } => {
            assert!(holding.balance >= at_least, "token: BelowAtLeast");
            holding.balance
        }
    };
    holding.balance = holding
        .balance
        .checked_sub(amount)
        .expect("token: InsufficientBalance");
    let state = Response::set_state(encode(&holding));
    match action {
        DebitAction::Transfer { to, .. } | DebitAction::Sweep { to, .. } => {
            state.send(credit(input, to, definition, amount))
        }
        DebitAction::Burn { .. } => state.send_sync(
            Actor::new(definition, token(input)),
            &TokenMsg::SupplyDown { amount },
        ),
        DebitAction::TransferTo { to, holding, .. } => {
            // The proxy refuses `to` equal to its own account, but a holding may record an alias
            // of it (`P.blinded(k)`) the proxy cannot recognise; `owner` is the recorded one.
            assert_ne!(to, owner, "token: SelfTransfer");
            state.send(credit_at(
                Actor::new(holding, token(input)),
                to,
                definition,
                amount,
            ))
        }
    }
}

/// At the holding the credit names, or at a receiver the delivery authorises, from the token
/// program. The receiver is checked first: a credit at any other receiver reports `WrongHolding`
/// whoever sent it, and one at an authorised receiver from outside the token program (a root
/// message whose signer authorises its receiver, say) reports `ForeignCredit`.
///
/// The authorised receiver is what admits a private holding, whose address cannot be re-derived
/// here. Only the token program gets past `ForeignCredit`, and it sends `Credit` only from
/// `credit_at`: no lent grants, and exactly the seed `holding_seed(owner, definition)` of the
/// message's own owner and definition. So the only grant a credit can carry is that seed's, which
/// authorises the public PDA it derives (the holding checked first) or a private account whose
/// witness binds the token program and that same seed: `owner`'s private holding of `definition`.
fn receive_credit(
    input: &ReceiveInput,
    owner: AccountId,
    definition: AccountId,
    amount: u128,
) -> Response {
    assert!(
        input.receiver == holding_actor(token(input), owner, definition) || input.is_authorized(),
        "token: WrongHolding"
    );
    assert!(input.from_own_program(), "token: ForeignCredit");
    let mut holding = load_holding(input, owner, definition);
    holding.balance = holding
        .balance
        .checked_add(amount)
        .expect("token: BalanceOverflow");
    Response::set_state(encode(&holding))
}
