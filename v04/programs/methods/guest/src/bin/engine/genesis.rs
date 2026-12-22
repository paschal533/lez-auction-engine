//! The token side of `Init` on upstream's token (Plan 16 step 3, F1-F3): the config `K` creates
//! the protocol token's definition and the two holdings every later payment is pulled into. All
//! three sends are leaves of the engine's conversation (their descendants are token actors).
//!
//! 1. `NewDefinition` at `(protocol_def(E, K), T)` with the PROTOCOL seed: mint authority `K`'s
//!    account (the engine mints by a message to `(K, T)` under its CONFIG seed), the genesis
//!    supply in a fresh holding at [`holder`]. The token writes that holding only if it is empty
//!    and authorises, and a seed grants only the actor a message is addressed to, so the engine
//!    can never authorise a holding it merely names: the holder signs `Init` with its token
//!    actor marked, the proxy lends exactly that grant to `InitReads`, and `K` lends it on here.
//!    An unsigned holder meets the token's refusal.
//! 2. `InitializeHolding` at the buffer `(pda(E, BUFFER), T)` for the stablecoin (BUFFER seed):
//!    stablecoin payments are pulled into it, so it must exist before the first one, and the
//!    token refuses a credit of any other definition to it.
//! 3. `InitializeHolding` at the protocol sink `(pda(E, PSINK), T)` for the protocol token
//!    (PSINK seed), after the definition exists: protocol-token payments are pulled into it and
//!    burnt there.

use auction_engine_params::EngineError;
use engine_core::{
    actors::{
        buffer_holding, buffer_seed, protocol_def, protocol_def_seed, protocol_sink_holding,
        protocol_sink_seed,
    },
    check::fail,
    msg::ProtocolGenesis,
};
use lee_core::{
    account::{AccountId, Actor},
    program::{ReceiveInput, Response},
};

use crate::{admin::engine, grants, token};

/// `Init` refuses a token program that is the engine itself or the host's program
/// (`WrongAccount("token")`). `Init` sends token messages, one carrying a lent grant, to actors
/// of the program the config names; under either of these they would be delivered to engine or
/// host actors, which must never be handed another program's message bytes or a signer's grant.
pub fn check_token(input: &ReceiveInput, token: AccountId, host: Actor) {
    if token == engine(input) || token == host.program_account_id {
        fail(EngineError::WrongAccount("token"));
    }
}

/// The account whose token actor becomes the protocol token's first holding: the genesis
/// recipient, or with no genesis the admin itself (supply 0). It must sign `Init`.
pub fn holder(genesis: Option<ProtocolGenesis>, admin: AccountId) -> AccountId {
    genesis.map_or(admin, |g| g.to)
}

/// At the config `K`, appended to `response`: the protocol definition, then the buffer and the
/// protocol sink (see the module comment). `token` and `stable_def` are the config's own.
pub fn sends(
    input: &ReceiveInput,
    response: Response,
    (token, stable_def): (AccountId, AccountId),
    (holder, supply): (AccountId, u128),
) -> Response {
    let (e, k) = (engine(input), input.receiver.account_id);
    let definition = protocol_def(e, k);
    // Exactly the holder's token actor, if the proxy lent it; never anything else `K` was lent.
    let lent = grants::lend_actor(input, Actor::new(holder, token));
    let create = token::new_definition(Actor::new(definition, token), k, holder, supply)
        .with_pda_seeds([protocol_def_seed(k)])
        .with_grants(lent);
    let buffer =
        token::initialize(buffer_holding(e, token, k), stable_def).with_pda_seeds([buffer_seed(k)]);
    let sink = token::initialize(protocol_sink_holding(e, token, k), definition)
        .with_pda_seeds([protocol_sink_seed(k)]);
    response.send(create).send(buffer).send(sink)
}
