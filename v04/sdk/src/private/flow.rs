//! The private bid as a resumable state machine with no I/O: [`advance`] takes the saved
//! [`FlowState`], what happened ([`Event`]) and the caller's other saved flows, and returns the
//! next state and what to do ([`Action`]). The caller proves, sends and reads the chain, and saves
//! the state before every send, so a stopped process resumes where it was ([`Event::Resume`]).
//! Randomness enters only as bytes the caller passes ([`super::Start::entropy`] and
//! [`Event::Holdings`]), so the flow is deterministic for a given input.
//!
//! Order (`docs/specs/2026-12-07-private-bid-design.md` 5.3): the native deshield, then the token
//! deshield, the bid from `F`, then rounds of reshields: each round starts with a read of what `F`
//! holds and reshields the tokens it holds; the native balance is reshielded only in a round whose
//! read finds no token left, so its amount is read after `F` paid the token reshields' fees. The
//! flow is complete only when a read finds `F` empty. A refused bid, or a flow abandoned while
//! deshielding, still leads to the reshield; a reshield that does not land stops the flow with
//! [`FlowResult::ReshieldPending`], which names `F` and what it holds.
//!
//! A transaction is "in flight" from the action that asks for it until the caller reports whether
//! it landed. On a resume the flow asks about it ([`Action::Confirm`]) instead of sending again,
//! so a deshield or a bid is never sent twice. One spend of a private account is in flight at a
//! time across all the caller's flows: where a flow would ask for a deshield or a native reshield
//! while another flow's spend of the same account is in flight, [`advance`] returns
//! [`SdkError::PrivateSpendPending`]; the caller keeps its state (or its [`Start`], which
//! [`FlowState::start`] borrows) and reports the same event again, or starts again, once that
//! spend has settled.

use std::fmt;

use borsh::{BorshDeserialize, BorshSerialize};
use lee::{AccountId, signature::PublicAccountSecret};

use super::{
    Action, Asset, BidOutcome, Completed, Event, Flight, FlowResult, Funding, Held, OneTime,
    PrivateHolder, PrivateKeys, Receipt, Reshield, Start, Step, Target, draw_reshields, receipt,
};
use crate::{BidArgs, Deployment, SdkError};

/// Leads every encoded [`FlowState`]; a change of the layout changes it.
const FLOW_TAG: [u8; 8] = *b"PRVBID02";
/// The deshields, in the order the flow sends them.
const DESHIELD_ORDER: [Asset; 2] = [Asset::Native, Asset::Stable];

/// The saved state of one private bid.
///
/// The encoding ([`FlowState::encode`]) contains `F`'s key, which a resumed flow signs with, and
/// the factors that unlink `F` from the bidder (the deshields' sender presentations, the
/// reshields' aliases, the receipts): whoever holds a saved state can sign for `F` and can tell
/// which private owner funded it and who holds what it reshielded. Store it as a secret for as
/// long as those holdings exist. `Debug` prints only `F` and the step.
#[derive(Clone, PartialEq, Eq)]
pub struct FlowState {
    /// `F`, and its key.
    pub one_time: OneTime,
    pub step: Step,
    /// The bid, with `bidder` = `collateral_to` = `F`.
    pub bid: BidArgs,
    /// What the bid did, once known.
    pub outcome: Option<BidOutcome>,
    /// Where the stablecoin and the native money come from.
    pub from: PrivateHolder,
    /// The key set the reshields go to.
    pub target: PrivateKeys,
    /// The token program and the stablecoin of the deployment.
    pub token: AccountId,
    pub stable_def: AccountId,
    pub funding: Funding,
    /// The random seed the deshields' sender presentations are drawn from.
    pub deshield_seed: [u8; 32],
    /// The deshields that landed.
    pub deshielded: Vec<Asset>,
    /// The transaction asked for and not yet reported.
    pub in_flight: Option<Flight>,
    /// What `F` should hold now: each deshield as it lands, then what the caller last read, less
    /// each reshield that landed.
    pub held: Held,
    /// This round's reshields not yet landed, with their stored aliases.
    pub round: Vec<Reshield>,
    /// A receipt for every reshield that landed.
    pub receipts: Vec<Receipt>,
}

impl fmt::Debug for FlowState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FlowState")
            .field("one_time", &self.one_time)
            .field("step", &self.step)
            .finish_non_exhaustive()
    }
}

impl FlowState {
    /// A new flow on deployment `d` (see [`Start`]). `others` are the caller's other saved flows.
    /// Returns the first action, the native deshield.
    ///
    /// # Errors
    /// [`SdkError::ReshieldTargetPublic`] for a public target (before anything moves);
    /// [`SdkError::ZeroAmount`] for a zero funding amount; [`SdkError::OneTimeReused`] if one of
    /// `others` used the one-time account; [`SdkError::PrivateSpendPending`] if one of `others`
    /// has a spend of the source's private account in flight; [`SdkError::EntropyReused`] if
    /// `start.entropy` is the seed of one of `others`. On an error the caller keeps `start`.
    pub fn start(
        d: &Deployment,
        start: &Start,
        others: &[Self],
    ) -> Result<(Self, Action), SdkError> {
        let target = match &start.target {
            Target::Private(keys) => keys.clone(),
            Target::Public(_) => return Err(SdkError::ReshieldTargetPublic),
        };
        if start.funding.stable == 0 {
            return Err(SdkError::ZeroAmount("the stablecoin deshield"));
        }
        if start.funding.native == 0 {
            return Err(SdkError::ZeroAmount("the native deshield"));
        }
        let f = start.one_time.account;
        if others.iter().any(|other| other.one_time.account == f) {
            return Err(SdkError::OneTimeReused(f));
        }
        if others
            .iter()
            .any(|other| other.deshield_seed == start.entropy)
        {
            return Err(SdkError::EntropyReused("a new flow"));
        }
        let state = Self {
            bid: BidArgs {
                bidder: f,
                collateral_to: f,
                ..start.bid
            },
            one_time: start.one_time.clone(),
            step: Step::Deshield,
            outcome: None,
            from: start.from.clone(),
            target,
            token: d.token,
            stable_def: d.stable_def,
            funding: start.funding,
            deshield_seed: start.entropy,
            deshielded: Vec::new(),
            in_flight: None,
            held: Held::default(),
            round: Vec::new(),
            receipts: Vec::new(),
        };
        send_deshield(state, others)
    }

    /// The private account whose spend this flow has in flight: the source's while a deshield is,
    /// the target's while the native reshield is (its proof witnesses and pays from it).
    #[must_use]
    pub fn pending_spend(&self) -> Option<AccountId> {
        match self.in_flight {
            Some(Flight::Deshield(_)) => Some(self.from.keys.account()),
            Some(Flight::Reshield(Asset::Native)) => Some(self.target.account()),
            Some(Flight::Bid | Flight::Reshield(Asset::Stable | Asset::Collateral)) | None => None,
        }
    }

    /// The stored reshield of `asset` in this round, what [`Action::Reshield`] asks to send.
    #[must_use]
    pub fn reshield(&self, asset: Asset) -> Option<&Reshield> {
        self.round.iter().find(|order| order.asset == asset)
    }

    /// What a finished flow did, with its receipts, once `F` is empty. `held` is what `F` holds
    /// now. The state stays the caller's.
    ///
    /// # Errors
    /// [`SdkError::OneTimeNotEmpty`] unless the flow is done and `held` is empty: `F`'s key is
    /// kept until `F` is empty.
    pub fn release(&self, held: &Held) -> Result<Completed, SdkError> {
        match (self.step, self.completed()) {
            (Step::Done, Ok(completed)) if held.is_empty() => Ok(completed),
            _ => Err(SdkError::OneTimeNotEmpty {
                account: self.one_time.account,
                held: *held,
            }),
        }
    }

    /// The saved form of this state. It contains `F`'s key and the unlinking factors.
    ///
    /// # Panics
    /// Never: encoding into memory does not fail.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        borsh::to_vec(&Wire::from(self)).expect("a flow state encodes into memory")
    }

    /// A state saved by [`FlowState::encode`].
    ///
    /// # Errors
    /// [`SdkError::Encode`] if `bytes` are not a saved flow state.
    pub fn decode(bytes: &[u8]) -> Result<Self, SdkError> {
        if bytes.get(..FLOW_TAG.len()) != Some(FLOW_TAG.as_slice()) {
            return Err(SdkError::Encode("not a saved private bid".to_owned()));
        }
        let wire: Wire = borsh::from_slice(bytes)
            .map_err(|err| SdkError::Encode(format!("not a saved private bid: {err}")))?;
        Ok(wire.into())
    }

    fn completed(&self) -> Result<Completed, SdkError> {
        let outcome = self
            .outcome
            .ok_or_else(|| SdkError::UnexpectedEvent("the flow has no bid outcome".to_owned()))?;
        Ok(Completed {
            outcome,
            receipts: self.receipts.clone(),
        })
    }
}

/// The next step of the flow `state` after `event`, given the caller's `others` flows. On an
/// error nothing changes: the caller still holds `state`.
///
/// # Errors
/// [`SdkError::OneTimeReused`] for any event but [`Event::Resume`] on a finished flow;
/// [`SdkError::PrivateSpendPending`] for a deshield reported landed while another is in flight
/// (the second is never taken as landed), or where the next action would spend a private account
/// whose spend another flow has in flight; [`SdkError::UnexpectedEvent`] for an event the step
/// does not expect; [`SdkError::EntropyReused`] for a read whose random bytes draw an alias this
/// flow or one of `others` already stored.
pub fn advance(
    state: &FlowState,
    event: Event,
    others: &[FlowState],
) -> Result<(FlowState, Action), SdkError> {
    let state = state.clone();
    match state.step {
        Step::Done => done(state, event),
        Step::Deshield => deshield(state, event, others),
        Step::Bid => bid(state, event),
        Step::Reshield => reshield(state, event, others),
    }
}

fn unexpected(state: &FlowState, event: Event) -> SdkError {
    SdkError::UnexpectedEvent(format!(
        "{} at {:?} with {:?} in flight",
        event.kind(),
        state.step,
        state.in_flight
    ))
}

/// Refuses an action that spends `account` while another of `others` has a spend of it in flight.
fn guard(state: &FlowState, account: AccountId, others: &[FlowState]) -> Result<(), SdkError> {
    let busy = others.iter().any(|other| {
        other.one_time.account != state.one_time.account && other.pending_spend() == Some(account)
    });
    if busy {
        return Err(SdkError::PrivateSpendPending);
    }
    Ok(())
}

fn done(state: FlowState, event: Event) -> Result<(FlowState, Action), SdkError> {
    match event {
        Event::Resume => {
            let completed = state.completed()?;
            Ok((state, Action::AlreadyDone(completed)))
        }
        Event::Landed(_)
        | Event::NotLanded(_)
        | Event::BidSettled(_)
        | Event::Holdings { .. }
        | Event::Abandon => Err(SdkError::OneTimeReused(state.one_time.account)),
    }
}

fn send_deshield(state: FlowState, others: &[FlowState]) -> Result<(FlowState, Action), SdkError> {
    let next = DESHIELD_ORDER
        .into_iter()
        .find(|asset| !state.deshielded.contains(asset));
    let Some(asset) = next else {
        let args = state.bid;
        let state = FlowState {
            step: Step::Bid,
            in_flight: Some(Flight::Bid),
            ..state
        };
        return Ok((state, Action::Bid(args)));
    };
    guard(&state, state.from.keys.account(), others)?;
    let state = FlowState {
        in_flight: Some(Flight::Deshield(asset)),
        ..state
    };
    Ok((state, Action::Deshield(asset)))
}

fn deshield(
    state: FlowState,
    event: Event,
    others: &[FlowState],
) -> Result<(FlowState, Action), SdkError> {
    match event {
        Event::Resume => match state.in_flight {
            Some(flight) => Ok((state, Action::Confirm(flight))),
            None => send_deshield(state, others),
        },
        Event::Landed(flight @ Flight::Deshield(asset)) if state.in_flight == Some(flight) => {
            let mut deshielded = state.deshielded.clone();
            deshielded.push(asset);
            let amount = match asset {
                Asset::Native => state.funding.native,
                Asset::Stable => state.funding.stable,
                Asset::Collateral => 0,
            };
            let held = state.held.with(asset, amount);
            let state = FlowState {
                deshielded,
                held,
                in_flight: None,
                ..state
            };
            send_deshield(state, others)
        }
        Event::Landed(Flight::Deshield(_)) => Err(SdkError::PrivateSpendPending),
        Event::NotLanded(flight @ Flight::Deshield(_)) if state.in_flight == Some(flight) => {
            let state = FlowState {
                in_flight: None,
                ..state
            };
            send_deshield(state, others)
        }
        Event::Abandon => {
            let state = FlowState {
                step: Step::Reshield,
                outcome: Some(BidOutcome::NotMade),
                in_flight: None,
                ..state
            };
            Ok((state, Action::ReadHoldings))
        }
        Event::Landed(Flight::Bid | Flight::Reshield(_))
        | Event::NotLanded(_)
        | Event::BidSettled(_)
        | Event::Holdings { .. } => Err(unexpected(&state, event)),
    }
}

fn bid(state: FlowState, event: Event) -> Result<(FlowState, Action), SdkError> {
    let outcome = match event {
        Event::Resume => {
            let flight = state.in_flight.unwrap_or(Flight::Bid);
            let args = state.bid;
            let action = if state.in_flight.is_some() {
                Action::Confirm(flight)
            } else {
                Action::Bid(args)
            };
            let state = FlowState {
                in_flight: Some(flight),
                ..state
            };
            return Ok((state, action));
        }
        Event::BidSettled(outcome) if state.in_flight == Some(Flight::Bid) => outcome,
        Event::NotLanded(Flight::Bid) if state.in_flight == Some(Flight::Bid) => {
            BidOutcome::Refused { code: None }
        }
        Event::Landed(_)
        | Event::NotLanded(_)
        | Event::BidSettled(_)
        | Event::Holdings { .. }
        | Event::Abandon => return Err(unexpected(&state, event)),
    };
    let held = match outcome {
        BidOutcome::Filled { paid, received } => Held {
            stable: state.held.stable.saturating_sub(paid),
            collateral: received,
            ..state.held
        },
        BidOutcome::Refused { .. } | BidOutcome::NotMade => state.held,
    };
    let state = FlowState {
        step: Step::Reshield,
        outcome: Some(outcome),
        in_flight: None,
        held,
        ..state
    };
    Ok((state, Action::ReadHoldings))
}

fn reshield(
    state: FlowState,
    event: Event,
    others: &[FlowState],
) -> Result<(FlowState, Action), SdkError> {
    match event {
        Event::Resume => match state.in_flight {
            Some(flight) => Ok((state, Action::Confirm(flight))),
            None => Ok((state, Action::ReadHoldings)),
        },
        Event::Holdings { held, entropy } if state.in_flight.is_none() => {
            // What is left of a round that stopped: a reshield reported not landed whose asset is
            // gone from `F` landed after all, and gets its receipt; the rest is drawn again.
            let mut receipts = state.receipts.clone();
            receipts.extend(
                state
                    .round
                    .iter()
                    .filter(|order| held.of(order.asset) == 0)
                    .map(|order| receipt(state.token, &state.target, order)),
            );
            let state = FlowState {
                receipts,
                round: Vec::new(),
                ..state
            };
            if held.is_empty() {
                let done = FlowState {
                    step: Step::Done,
                    held,
                    round: Vec::new(),
                    ..state
                };
                let completed = done.completed()?;
                return Ok((done, Action::Finish(FlowResult::Complete(completed))));
            }
            // The native balance waits for a read with no token left: the token reshields' fees
            // come out of it.
            let tokens = Held { native: 0, ..held };
            let drawn = if tokens.is_empty() { held } else { tokens };
            let round =
                draw_reshields(&drawn, state.stable_def, state.bid.collateral_def, &entropy);
            refuse_reused(&state, &round, others)?;
            send_reshield(
                FlowState {
                    held,
                    round,
                    ..state
                },
                others,
            )
        }
        Event::Landed(flight @ Flight::Reshield(asset)) if state.in_flight == Some(flight) => {
            let (landed, round): (Vec<Reshield>, Vec<Reshield>) = state
                .round
                .iter()
                .cloned()
                .partition(|order| order.asset == asset);
            let mut receipts = state.receipts.clone();
            receipts.extend(
                landed
                    .iter()
                    .map(|order| receipt(state.token, &state.target, order)),
            );
            let state = FlowState {
                held: state.held.with(asset, 0),
                in_flight: None,
                round,
                receipts,
                ..state
            };
            send_reshield(state, others)
        }
        Event::NotLanded(flight @ Flight::Reshield(_)) if state.in_flight == Some(flight) => {
            let state = FlowState {
                in_flight: None,
                ..state
            };
            let pending = FlowResult::ReshieldPending(Box::new(state.clone()));
            Ok((state, Action::Finish(pending)))
        }
        Event::Landed(_)
        | Event::NotLanded(_)
        | Event::BidSettled(_)
        | Event::Holdings { .. }
        | Event::Abandon => Err(unexpected(&state, event)),
    }
}

/// Refuses a round that draws an owner alias already stored by `state` or one of `others`: the
/// read's random bytes were used before.
fn refuse_reused(
    state: &FlowState,
    round: &[Reshield],
    others: &[FlowState],
) -> Result<(), SdkError> {
    let stored = |flow: &FlowState, alias: &[u8; 32]| {
        flow.round.iter().any(|order| order.owner_alias == *alias)
            || flow.receipts.iter().any(|r| r.owner_alias == *alias)
    };
    let reused = round.iter().any(|order| {
        std::iter::once(state)
            .chain(others)
            .any(|flow| stored(flow, &order.owner_alias))
    });
    if reused {
        return Err(SdkError::EntropyReused("a read of the one-time account"));
    }
    Ok(())
}

/// The next reshield of this round, or a fresh read once the round is done.
fn send_reshield(state: FlowState, others: &[FlowState]) -> Result<(FlowState, Action), SdkError> {
    let Some(asset) = state.round.first().map(|order| order.asset) else {
        return Ok((state, Action::ReadHoldings));
    };
    if asset == Asset::Native {
        guard(&state, state.target.account(), others)?;
    }
    let state = FlowState {
        in_flight: Some(Flight::Reshield(asset)),
        ..state
    };
    Ok((state, Action::Reshield(asset)))
}

/// The encoded layout of a [`FlowState`].
#[derive(BorshSerialize, BorshDeserialize)]
struct Wire {
    tag: [u8; 8],
    key: [u8; 32],
    step: Step,
    bid: BidWire,
    outcome: Option<BidOutcome>,
    from: PrivateHolder,
    target: PrivateKeys,
    token: AccountId,
    stable_def: AccountId,
    funding: Funding,
    deshield_seed: [u8; 32],
    deshielded: Vec<Asset>,
    in_flight: Option<Flight>,
    held: Held,
    round: Vec<Reshield>,
    receipts: Vec<Receipt>,
}

/// [`BidArgs`] without its bidder and its collateral recipient, which are both `F`.
#[derive(BorshSerialize, BorshDeserialize)]
struct BidWire {
    collateral_def: AccountId,
    position: AccountId,
    nonce: u64,
    max_debt_in: u128,
    min_collateral_out: u128,
    now_ms: u64,
}

impl From<&FlowState> for Wire {
    fn from(state: &FlowState) -> Self {
        let bid = &state.bid;
        Self {
            tag: FLOW_TAG,
            key: *state.one_time.key().value(),
            step: state.step,
            bid: BidWire {
                collateral_def: bid.collateral_def,
                position: bid.position,
                nonce: bid.nonce,
                max_debt_in: bid.max_debt_in,
                min_collateral_out: bid.min_collateral_out,
                now_ms: bid.now_ms,
            },
            outcome: state.outcome,
            from: state.from.clone(),
            target: state.target.clone(),
            token: state.token,
            stable_def: state.stable_def,
            funding: state.funding,
            deshield_seed: state.deshield_seed,
            deshielded: state.deshielded.clone(),
            in_flight: state.in_flight,
            held: state.held,
            round: state.round.clone(),
            receipts: state.receipts.clone(),
        }
    }
}

impl From<Wire> for FlowState {
    fn from(wire: Wire) -> Self {
        let one_time = OneTime::from_secret(PublicAccountSecret::new(wire.key));
        let bid = BidArgs {
            bidder: one_time.account,
            collateral_to: one_time.account,
            collateral_def: wire.bid.collateral_def,
            position: wire.bid.position,
            nonce: wire.bid.nonce,
            max_debt_in: wire.bid.max_debt_in,
            min_collateral_out: wire.bid.min_collateral_out,
            now_ms: wire.bid.now_ms,
        };
        Self {
            one_time,
            step: wire.step,
            bid,
            outcome: wire.outcome,
            from: wire.from,
            target: wire.target,
            token: wire.token,
            stable_def: wire.stable_def,
            funding: wire.funding,
            deshield_seed: wire.deshield_seed,
            deshielded: wire.deshielded,
            in_flight: wire.in_flight,
            held: wire.held,
            round: wire.round,
            receipts: wire.receipts,
        }
    }
}
