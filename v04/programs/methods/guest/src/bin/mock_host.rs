//! The mock CDP host (design note §5, option B): the engine-facing interface of the stablecoin,
//! built only from the design's blocks (§4.1).
//!
//! The token is upstream's (ADR-089): one account holds one definition, a holding exists only
//! once initialised, and a transfer credits only a holding of the same definition.
//!
//! - Owner actions use the **Proxy** block: root at `(owner, H)`, forwarded to the params actor
//!   `P` only if the owner signed; `P` takes the owner from the proxy's account. `OpenPosition`'s
//!   forward and its deposit are the only sends that lend a grant, and the deposit carries only
//!   the owner's token actor `(owner, T)` (ADR-084; LEZ v0.4.1 hands no grant down unless its
//!   sender attaches it).
//! - `OpenPosition` at `P`, in order: `CreatePosition` (POSITION seed), `InitializeHolding
//!   { collateral }` at the position's vault `(pda(H, VAULT), T)` (VAULT seed; it creates the
//!   vault as a collateral holding and makes the transaction declare it), then `Transfer` of
//!   the deposit from the owner's own token actor `(owner, T)`, which must hold the collateral
//!   token: the token refuses the credit of any other.
//! - `GenerateDebt { normalized_debt, to }` at `P`: `AddDebt` to the owner's position, then the
//!   token's `Mint` of the stablecoin to `to` at this params actor's mint authority
//!   `(pda(H, ["MINT", params]), T)` (its own MINT seed), the account the stablecoin definition
//!   names as its mint authority. The seed names the params account, so a params actor somebody
//!   else initialised under `H` cannot mint this one's stablecoin. One account holds one
//!   definition, so the stablecoin goes to the holding the owner names.
//! - `P` **Relays** to positions (POSITION seed granted on creation); a position obeys only the
//!   `P` that created it. The position debits its vault with the VAULT seed.
//! - `LiquidatePosition` is accepted only from exactly the bound engine actor. `P` **Reads** the
//!   oracle (pending request in its own state), relays `Seize` on the reply, and ends with a
//!   **Sentinel** `Finish` that fails the transaction if the read never completed.
//! - `Seize`: exactly the seized part of the vault is transferred to custody first (a donation
//!   to the vault stays there, ADR-090), then `Seized` goes to `reply_to`. Custody must already
//!   be a collateral holding; the engine initialises its auction vault before it asks.
//! - `EngineFreezeNewDebt`, only from exactly the bound engine actor, freezes new debt:
//!   `GenerateDebt` then fails `host: Frozen`. There is no unfreeze message.
//!
//! The mock sends nothing to caller-chosen code except the `Seized` report and `StateReply`.
//! Errors are panics `host: <reason>`.

use borsh::BorshDeserialize;
use lee_core::{
    account::{AccountId, Actor},
    program::{ReceiveInput, Response, StateReply, SyncMessage},
};
use mock_host_core::{
    HostMsg, Params, PendingLiquidation, Position, SeizeOrder, Seized, TAG_PARAMS, TAG_POSITION,
    is_unsafe, mint_authority_id, mint_authority_seed, position_id, position_seed, seize_parts,
    vault_id, vault_seed,
};
use oracle_core::{OracleMsg, OracleState};
use upstream_token_core::Message as TokenMsg;

lee_core::actor_entrypoint!(raw handle_message);

fn encode<T: borsh::BorshSerialize>(state: &T) -> Vec<u8> {
    borsh::to_vec(state).expect("state encodes")
}

fn host_actor(input: &ReceiveInput, account: AccountId) -> Actor {
    Actor::new(account, input.receiver.program_account_id)
}

fn load_params(input: &ReceiveInput) -> Params {
    Params::decode(input.pre_state.as_ref()).expect("host: NotParams")
}

fn load_position(input: &ReceiveInput) -> Position {
    Position::decode(input.pre_state.as_ref()).expect("host: NoPosition")
}

fn handle_message(input: &ReceiveInput) -> Response {
    // At `P`, anything from the configured oracle is the reply to our read.
    if let Some(params) = Params::decode(input.pre_state.as_ref())
        && input.from == Some(params.oracle)
    {
        return on_oracle_reply(input, params);
    }
    let message = HostMsg::try_from_slice(&input.message).expect("host: BadMessage");
    match message {
        HostMsg::Init {
            admin,
            token,
            stable_def,
            collateral_def,
            oracle,
            redemption_price_ray,
            min_cr_ray,
        } => {
            assert!(input.is_authorized(), "host: Unauthorized");
            assert!(
                input.pre_state.as_ref().is_empty(),
                "host: AlreadyInitialized"
            );
            assert_eq!(admin, input.receiver, "host: AdminNotParams");
            Response::set_state(encode(&Params {
                tag: TAG_PARAMS,
                admin,
                token,
                stable_def,
                collateral_def,
                oracle,
                redemption_price_ray,
                min_cr_ray,
                engine_actor: None,
                pending: None,
                is_frozen: false,
            }))
        }
        HostMsg::SetLiquidationEngine { engine_actor } => {
            assert!(input.from.is_none(), "host: NotRoot");
            assert!(input.is_authorized(), "host: Unauthorized");
            let mut params = load_params(input);
            params.engine_actor = Some(engine_actor);
            Response::set_state(encode(&params))
        }
        HostMsg::OpenPosition { owner, collateral } => open_position(input, owner, collateral),
        HostMsg::GenerateDebt {
            normalized_debt,
            to,
        } => generate_debt(input, normalized_debt, to),
        HostMsg::LiquidatePosition {
            position,
            custody,
            reply_to,
            max_debt,
            min_remainder,
        } => liquidate(
            input,
            PendingLiquidation {
                position,
                custody,
                reply_to,
                max_debt,
                min_remainder,
            },
        ),
        HostMsg::ReadState => {
            let reader = input.from.expect("host: Unroutable");
            Response::keep_state().send_sync(reader, &StateReply::from(input))
        }
        HostMsg::Proxy { params, message } => proxy(input, params, *message),
        HostMsg::CreatePosition {
            owner,
            vault,
            collateral,
        } => create_position(input, owner, vault, collateral),
        HostMsg::AddDebt { normalized_debt } => {
            let mut position = load_position(input);
            assert_eq!(input.from, Some(position.params), "host: NotItsParams");
            position.normalized_debt = position
                .normalized_debt
                .checked_add(normalized_debt)
                .expect("host: DebtOverflow");
            Response::set_state(encode(&position))
        }
        HostMsg::Seize(order) => seize(input, &order),
        HostMsg::Finish => {
            assert_eq!(input.from, Some(input.receiver), "host: NotSelf");
            assert!(load_params(input).pending.is_none(), "host: ReadIncomplete");
            Response::keep_state()
        }
        HostMsg::EngineFreezeNewDebt => engine_freeze(input),
    }
}

/// Proxy block: the owner's root message at `(owner, H)`, forwarded only if the owner signed.
///
/// `OpenPosition` deposits from the owner's token actor, so it carries the grants the owner's
/// signature gave the root over the owner's actors (ADR-084; the proxy does not know `T`, `P`
/// narrows to `(owner, T)`). `GenerateDebt` debits nothing and carries no grant.
fn proxy(input: &ReceiveInput, params: AccountId, message: HostMsg) -> Response {
    assert!(input.from.is_none(), "host: NotRoot");
    assert!(input.is_authorized(), "host: Unauthorized");
    let lent: Vec<Actor> = match &message {
        HostMsg::OpenPosition { .. } => {
            let owner = input.receiver.account_id;
            input
                .grants
                .iter()
                .filter(|grant| grant.account_id == owner)
                .copied()
                .collect()
        }
        HostMsg::GenerateDebt { .. } => Vec::new(),
        HostMsg::Init { .. }
        | HostMsg::SetLiquidationEngine { .. }
        | HostMsg::LiquidatePosition { .. }
        | HostMsg::ReadState
        | HostMsg::Proxy { .. }
        | HostMsg::CreatePosition { .. }
        | HostMsg::AddDebt { .. }
        | HostMsg::Seize(_)
        | HostMsg::Finish
        | HostMsg::EngineFreezeNewDebt => panic!("host: NotAnOwnerAction"),
    };
    Response::keep_state()
        .send(SyncMessage::new(host_actor(input, params), &message).with_grants(lent))
}

/// The owner of a forwarded owner action: the account of the host-program proxy that sent it.
fn proxied_owner(input: &ReceiveInput) -> AccountId {
    let from = input
        .from
        .filter(|_| input.from_own_program())
        .expect("host: NotProxied");
    from.account_id
}

/// The position, then its vault as a collateral holding (VAULT seed), then the deposit from the
/// owner's own holding.
fn open_position(input: &ReceiveInput, owner: AccountId, collateral: u128) -> Response {
    let params = load_params(input);
    assert_eq!(proxied_owner(input), owner, "host: OwnerMismatch");
    let host = input.receiver.program_account_id;
    let vault = vault_id(host, owner);
    let create = HostMsg::CreatePosition {
        owner,
        vault,
        collateral,
    };
    let custody = TokenMsg::InitializeHolding {
        definition: params.collateral_def,
    };
    let deposit = TokenMsg::Transfer {
        to: vault,
        amount: collateral,
    };
    // The deposit carries exactly the owner's token-actor grant, if the proxy lent it.
    let payer = Actor::new(owner, params.token);
    let lent = input.grants.get(&payer).copied();
    Response::keep_state()
        .send(
            SyncMessage::new(host_actor(input, position_id(host, owner)), &create)
                .with_pda_seeds([position_seed(owner)]),
        )
        .send(
            SyncMessage::new(Actor::new(vault, params.token), &custody)
                .with_pda_seeds([vault_seed(owner)]),
        )
        .send(SyncMessage::new(payer, &deposit).with_grants(lent))
}

/// The debt is added to the position of the proxied owner; the stablecoin is minted to `to`
/// through this params actor's own mint authority `(pda(H, ["MINT", params]), T)`, under its
/// seed: another params actor of the program cannot reach it.
fn generate_debt(input: &ReceiveInput, normalized_debt: u128, to: AccountId) -> Response {
    let params = load_params(input);
    assert!(!params.is_frozen, "host: Frozen");
    let owner = proxied_owner(input);
    let host = input.receiver.program_account_id;
    let add = HostMsg::AddDebt { normalized_debt };
    // Accumulator = 1: the minted (nominal) debt equals the normalized debt.
    let mint = TokenMsg::Mint {
        definition: params.stable_def,
        to,
        amount: normalized_debt,
    };
    let admin = input.receiver.account_id;
    let authority = Actor::new(mint_authority_id(host, admin), params.token);
    Response::keep_state()
        .send(
            SyncMessage::new(host_actor(input, position_id(host, owner)), &add)
                .with_pda_seeds([position_seed(owner)]),
        )
        .send(SyncMessage::new(authority, &mint).with_pda_seeds([mint_authority_seed(admin)]))
}

fn create_position(
    input: &ReceiveInput,
    owner: AccountId,
    vault: AccountId,
    collateral: u128,
) -> Response {
    let params = input
        .from
        .filter(|_| input.from_own_program())
        .expect("host: NotFromHost");
    assert!(input.pre_state.as_ref().is_empty(), "host: PositionExists");
    let host = input.receiver.program_account_id;
    assert_eq!(
        input.receiver.account_id,
        position_id(host, owner),
        "host: NotThePosition"
    );
    assert_eq!(vault, vault_id(host, owner), "host: WrongVault");
    Response::set_state(encode(&Position {
        tag: TAG_POSITION,
        params,
        owner,
        collateral,
        normalized_debt: 0,
        vault,
    }))
}

/// The engine's freeze (`check_solvency`, ADR-017): only from exactly the bound engine actor;
/// sets `is_frozen` (idempotent) and sends nothing. Nothing in the mock unfreezes.
fn engine_freeze(input: &ReceiveInput) -> Response {
    let params = load_params(input);
    assert!(
        params.engine_actor.is_some() && input.from == params.engine_actor,
        "host: NotEngine"
    );
    Response::set_state(encode(&Params {
        is_frozen: true,
        ..params
    }))
}

/// Read block, first half: only the bound engine actor; store the request, read the oracle,
/// then the Sentinel.
fn liquidate(input: &ReceiveInput, request: PendingLiquidation) -> Response {
    let mut params = load_params(input);
    assert!(
        params.engine_actor.is_some() && input.from == params.engine_actor,
        "host: NotEngine"
    );
    assert!(params.pending.is_none(), "host: Busy");
    assert!(request.max_debt > 0, "host: BadMaxDebt");
    params.pending = Some(request);
    let oracle = params.oracle;
    Response::set_state(encode(&params))
        .send_sync(oracle, &OracleMsg::ReadState)
        .send_sync(input.receiver, &HostMsg::Finish)
}

/// Read block, second half: the oracle's `StateReply`, only while a request is pending.
fn on_oracle_reply(input: &ReceiveInput, mut params: Params) -> Response {
    let pending = params.pending.take().expect("host: UnexpectedReply");
    let reply = StateReply::try_from_slice(&input.message).expect("host: BadReply");
    let oracle = OracleState::decode(reply.state.as_ref()).expect("host: NotAnOracle");
    assert!(oracle.price_ray > 0, "host: NoPrice");
    let seize = HostMsg::Seize(SeizeOrder {
        custody: pending.custody,
        reply_to: pending.reply_to,
        token: params.token,
        collateral_def: params.collateral_def,
        price_ray: oracle.price_ray,
        min_cr_ray: params.min_cr_ray,
        max_debt: pending.max_debt,
        min_remainder: pending.min_remainder,
    });
    let position = host_actor(input, pending.position);
    Response::set_state(encode(&params)).send_sync(position, &seize)
}

/// At the position: refuse a safe position; move exactly the seized part of the vault to
/// custody first (also for a whole seizure, ADR-090: a donation stays in the vault), take the
/// part's debt, then report `Seized` to `reply_to` (Transfer first, then Seized).
fn seize(input: &ReceiveInput, order: &SeizeOrder) -> Response {
    let position = load_position(input);
    assert_eq!(input.from, Some(position.params), "host: NotItsParams");
    assert!(
        is_unsafe(
            position.collateral,
            position.normalized_debt,
            order.price_ray,
            order.min_cr_ray
        ),
        "host: PositionSafe"
    );
    let parts = seize_parts(
        position.collateral,
        position.normalized_debt,
        order.max_debt,
        order.min_remainder,
    );
    let seized = Seized {
        position: input.receiver.account_id,
        owner: position.owner,
        collateral: parts.collateral,
        normalized_debt: parts.debt,
        nominal_debt: parts.debt,
    };
    let remaining = Position {
        collateral: position
            .collateral
            .checked_sub(parts.collateral)
            .expect("host: SeizeExceedsCollateral"),
        normalized_debt: position
            .normalized_debt
            .checked_sub(parts.debt)
            .expect("host: SeizeExceedsDebt"),
        ..position
    };
    let vault = Actor::new(position.vault, order.token);
    let to_custody = TokenMsg::Transfer {
        to: order.custody,
        amount: parts.collateral,
    };
    Response::set_state(encode(&remaining))
        .send(SyncMessage::new(vault, &to_custody).with_pda_seeds([vault_seed(position.owner)]))
        .send(SyncMessage {
            to: order.reply_to,
            message: seized.encode(),
            pda_seeds: Default::default(),
            grants: Default::default(),
        })
}
