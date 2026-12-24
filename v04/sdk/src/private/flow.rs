//! The private bid as a resumable state machine with no I/O: [`advance`] takes the saved
//! [`FlowState`], what happened ([`Event`]) and the caller's other saved flows, and returns the
//! next state and what to do ([`Action`]). The caller proves, sends and reads the chain, and saves
//! the state before every send, so a stopped process resumes where it was ([`Event::Resume`]).
//! Randomness enters only as bytes the caller passes ([`super::Start::entropy`] and
//! [`Event::Holdings`]), so the flow is deterministic for a given input.
//!
//! Order: the target is read and, if it holds no token yet, made a collateral holding; the native
//! deshield, `F`'s own stablecoin holding, the stablecoin deshield, the bid from `F`; then rounds:
//! each starts with a read of what is left and brings it back, the claim of the collateral first.
//! The flow is complete only when a read finds nothing left. A refused bid, or a flow abandoned
//! while deshielding, still leads there; a claim or a reshield that does not land stops the flow
//! with [`FlowResult::ReshieldPending`], which names `F` and what is left.
//!
//! A transaction is "in flight" from the action that asks for it until the caller reports whether
//! it landed. On a resume the flow asks about it ([`Action::Confirm`]) instead of sending again,
//! so a deshield or a bid is never sent twice. Every proof spends the note of each private account it
//! touches, and one such spend of an account is in flight at a time across all the caller's flows:
//! where a flow would ask for a proof while another flow's spend of one of its accounts is in
//! flight, [`advance`] returns
//! [`SdkError::PrivateSpendPending`]; the caller keeps its state (or its [`Start`], which
//! [`FlowState::start`] borrows) and reports the same event again, or starts again, once that
//! spend has settled.

use std::fmt;

use borsh::{BorshDeserialize, BorshSerialize};
use lee::{AccountId, signature::PublicAccountSecret};

use super::{
    Action, Asset, BidOutcome, Completed, Event, Flight, FlowResult, Funding, Held, OneTime,
    PrivateKeys, Receipt, Reshield, Start, Step, Target, draw_reshields, plan::payout_alias,
    receipt,
};
use crate::{BidArgs, Deployment, SdkError};

/// Leads every encoded [`FlowState`]; a change of the layout changes it.
const FLOW_TAG: [u8; 8] = *b"PRVBID03";
/// The deshields, in the order the flow sends them.
const DESHIELD_ORDER: [Asset; 2] = [Asset::Native, Asset::Stable];

/// The saved state of one private bid.
///
/// The encoding ([`FlowState::encode`]) contains `F`'s key, which a resumed flow signs with, and
/// the seed and aliases that unlink `F` from the bidder: whoever holds a saved state can sign for
/// `F` and can tell which private owner funded it and who was paid. Store it as a secret until
/// the flow is done, then erase it: nothing in it is needed to spend what came back. `Debug`
/// prints only `F` and the step.
#[derive(Clone, PartialEq, Eq)]
pub struct FlowState {
    /// `F`, and its key.
    pub one_time: OneTime,
    pub step: Step,
    /// The bid, with `bidder` = `F` and `collateral_to` = the target's bound alias.
    pub bid: BidArgs,
    /// What the bid did, once known.
    pub outcome: Option<BidOutcome>,
    /// `P`: funds the flow, pays its proofs' fees and is paid back.
    pub from: PrivateKeys,
    /// `Q`: is paid the collateral.
    pub target: PrivateKeys,
    /// The token program and the stablecoin of the deployment.
    pub token: AccountId,
    pub stable_def: AccountId,
    pub funding: Funding,
    /// The random seed the payout alias and the sender presentations are drawn from.
    pub seed: [u8; 32],
    /// The deshields that landed.
    pub deshielded: Vec<Asset>,
    /// Whether `F` is a stablecoin holding.
    pub opened: bool,
    /// The transaction asked for and not yet reported.
    pub in_flight: Option<Flight>,
    /// What should be left now: each deshield as it lands, then what the caller last read, less
    /// each reshield that landed.
    pub held: Held,
    /// This round's reshields not yet landed, with their stored aliases.
    pub round: Vec<Reshield>,
    /// A receipt for everything that came back.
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
    /// Returns the first action, a read of the target.
    ///
    /// # Errors
    /// [`SdkError::ReshieldTargetPublic`] for a public target, [`SdkError::TargetIsSource`] for a
    /// target that is the source (both before anything moves);
    /// [`SdkError::ZeroAmount`] for a zero funding amount; [`SdkError::OneTimeReused`] if one of
    /// `others` used the one-time account; [`SdkError::EntropyReused`] if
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
        if target.account() == start.from.account() {
            return Err(SdkError::TargetIsSource);
        }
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
        if others.iter().any(|other| other.seed == start.entropy) {
            return Err(SdkError::EntropyReused("a new flow"));
        }
        let alias = payout_alias(&start.entropy, start.bid.collateral_def);
        let state = Self {
            bid: BidArgs {
                bidder: f,
                collateral_to: target.account().blinded(&alias),
                ..start.bid
            },
            one_time: start.one_time.clone(),
            step: Step::Prepare,
            outcome: None,
            from: start.from.clone(),
            target,
            token: d.token,
            stable_def: d.stable_def,
            funding: start.funding,
            seed: start.entropy,
            deshielded: Vec::new(),
            opened: false,
            in_flight: None,
            held: Held::default(),
            round: Vec::new(),
            receipts: Vec::new(),
        };
        Ok((state, Action::ReadTarget))
    }

    /// This flow, bidding on the auction `bid` names instead, with its limits and time claim. The
    /// bidder and the payee stay the flow's own. This is what lets a bidder fund `F` before it
    /// knows the auction: every step up to the bid is a proof that takes minutes, and a deshield
    /// made ahead of time is harder to match to a bid.
    ///
    /// Only before the bid is sent: afterwards the flow would look for its payout at another
    /// auction's vault.
    ///
    /// # Errors
    /// [`SdkError::UnexpectedEvent`] once the bid has settled or the flow was abandoned;
    /// [`SdkError::TargetHoldsAnotherToken`] for an auction of another collateral, which the target
    /// could not hold.
    pub fn aim(&self, bid: BidArgs) -> Result<Self, SdkError> {
        match self.step {
            Step::Prepare | Step::Deshield | Step::Bid => {}
            Step::Reshield | Step::Done => {
                return Err(SdkError::UnexpectedEvent(format!(
                    "another auction at {:?}",
                    self.step
                )));
            }
        }
        if bid.collateral_def != self.bid.collateral_def {
            return Err(SdkError::TargetHoldsAnotherToken);
        }
        Ok(Self {
            bid: BidArgs {
                bidder: self.bid.bidder,
                collateral_to: self.bid.collateral_to,
                ..bid
            },
            ..self.clone()
        })
    }

    /// The factor of the target's alias the collateral is paid to.
    #[must_use]
    pub fn payout_opening(&self) -> [u8; 32] {
        payout_alias(&self.seed, self.bid.collateral_def)
    }

    /// The private accounts whose notes `flight` spends: every proof spends the source's, which
    /// pays its fee, and one that touches the target spends the target's too.
    fn spends(&self, flight: Flight) -> Vec<AccountId> {
        match flight {
            Flight::OpenHolding | Flight::Bid => Vec::new(),
            Flight::Deshield(_) | Flight::Reshield(Asset::Stable | Asset::Native) => {
                vec![self.from.account()]
            }
            Flight::OpenTarget | Flight::Reshield(Asset::Collateral) => {
                vec![self.from.account(), self.target.account()]
            }
        }
    }

    /// The private accounts whose spend this flow has in flight.
    #[must_use]
    pub fn pending_spends(&self) -> Vec<AccountId> {
        self.in_flight
            .map_or_else(Vec::new, |flight| self.spends(flight))
    }

    /// The stored reshield of `asset` in this round, what [`Action::Reshield`] asks to send.
    #[must_use]
    pub fn reshield(&self, asset: Asset) -> Option<&Reshield> {
        self.round.iter().find(|order| order.asset == asset)
    }

    /// What a finished flow did, with its receipts, once nothing is left. `held` is what a read
    /// finds now. The state stays the caller's.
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
/// [`SdkError::TargetHoldsAnotherToken`] for a target that could never claim the collateral;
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
        Step::Prepare => prepare(state, event, others),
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

/// `state` with `flight` in flight, unless one of `others` has a spend in flight of a private
/// account `flight` spends.
fn launch(state: FlowState, flight: Flight, others: &[FlowState]) -> Result<FlowState, SdkError> {
    let wanted = state.spends(flight);
    let busy = others.iter().any(|other| {
        other.one_time.account != state.one_time.account
            && other
                .pending_spends()
                .iter()
                .any(|account| wanted.contains(account))
    });
    if busy {
        return Err(SdkError::PrivateSpendPending);
    }
    Ok(FlowState {
        in_flight: Some(flight),
        ..state
    })
}

fn done(state: FlowState, event: Event) -> Result<(FlowState, Action), SdkError> {
    match event {
        Event::Resume => {
            let completed = state.completed()?;
            Ok((state, Action::AlreadyDone(completed)))
        }
        Event::TargetHolds(_)
        | Event::Landed(_)
        | Event::NotLanded(_)
        | Event::BidSettled(_)
        | Event::Holdings { .. }
        | Event::Abandon => Err(SdkError::OneTimeReused(state.one_time.account)),
    }
}

/// Nothing has moved yet: the target is read, opened if it holds nothing, and refused if it holds
/// another token.
fn prepare(
    state: FlowState,
    event: Event,
    others: &[FlowState],
) -> Result<(FlowState, Action), SdkError> {
    let ready = |state: FlowState| {
        let state = FlowState {
            step: Step::Deshield,
            in_flight: None,
            ..state
        };
        send_deshield(state, others)
    };
    match (event, state.in_flight) {
        (Event::Resume, Some(flight)) => Ok((state, Action::Confirm(flight))),
        (Event::Resume, None) => Ok((state, Action::ReadTarget)),
        (Event::TargetHolds(Some(held)), None) if held == state.bid.collateral_def => ready(state),
        (Event::TargetHolds(Some(_)), None) => Err(SdkError::TargetHoldsAnotherToken),
        (Event::TargetHolds(None), None) => {
            let state = launch(state, Flight::OpenTarget, others)?;
            Ok((state, Action::OpenTarget))
        }
        (Event::Landed(Flight::OpenTarget), Some(Flight::OpenTarget)) => ready(state),
        (Event::NotLanded(Flight::OpenTarget), Some(Flight::OpenTarget)) => {
            let state = FlowState {
                in_flight: None,
                ..state
            };
            Ok((state, Action::ReadTarget))
        }
        (
            Event::TargetHolds(_)
            | Event::Landed(_)
            | Event::NotLanded(_)
            | Event::BidSettled(_)
            | Event::Holdings { .. }
            | Event::Abandon,
            _,
        ) => Err(unexpected(&state, event)),
    }
}

fn send_deshield(state: FlowState, others: &[FlowState]) -> Result<(FlowState, Action), SdkError> {
    let next = DESHIELD_ORDER
        .into_iter()
        .find(|asset| !state.deshielded.contains(asset));
    match next {
        // `F` has the money for its fees and must be a holding before it is paid the stablecoin.
        Some(Asset::Stable) if !state.opened => {
            let state = launch(state, Flight::OpenHolding, others)?;
            Ok((state, Action::OpenHolding))
        }
        Some(asset) => {
            let state = launch(state, Flight::Deshield(asset), others)?;
            Ok((state, Action::Deshield(asset)))
        }
        None => {
            let args = state.bid;
            let state = FlowState {
                step: Step::Bid,
                in_flight: Some(Flight::Bid),
                ..state
            };
            Ok((state, Action::Bid(args)))
        }
    }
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
        Event::Landed(Flight::OpenHolding) if state.in_flight == Some(Flight::OpenHolding) => {
            let state = FlowState {
                opened: true,
                in_flight: None,
                ..state
            };
            send_deshield(state, others)
        }
        Event::NotLanded(flight @ (Flight::Deshield(_) | Flight::OpenHolding))
            if state.in_flight == Some(flight) =>
        {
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
        Event::TargetHolds(_)
        | Event::Landed(_)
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
        Event::TargetHolds(_)
        | Event::Landed(_)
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
            let held = settled_claims(&state, held);
            // What is left of a round that stopped: a reshield reported not landed whose asset is
            // gone landed after all, and gets its receipt; the rest is drawn again.
            let mut receipts = state.receipts.clone();
            receipts.extend(
                state
                    .round
                    .iter()
                    .filter(|order| held.of(order.asset) == 0)
                    .map(|order| receipt(&state.from, &state.target, order)),
            );
            let state = FlowState {
                outcome: late_fill(&state, &held),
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
            let payout = (state.bid.collateral_def, state.payout_opening());
            let round = draw_reshields(&held, state.stable_def, payout, &entropy);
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
                    .map(|order| receipt(&state.from, &state.target, order)),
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
        Event::TargetHolds(_)
        | Event::Landed(_)
        | Event::NotLanded(_)
        | Event::BidSettled(_)
        | Event::Holdings { .. }
        | Event::Abandon => Err(unexpected(&state, event)),
    }
}

/// `held` without a payout this flow already claimed: the publication log keeps a claimed
/// message, so a caller that reads only the log reports it again.
fn settled_claims(state: &FlowState, held: Held) -> Held {
    let claimed = state
        .receipts
        .iter()
        .any(|receipt| receipt.asset == Asset::Collateral);
    if claimed {
        held.with(Asset::Collateral, 0)
    } else {
        held
    }
}

/// The outcome, corrected if the bid was reported as never landed and its payout is there: it
/// landed after the report.
const fn late_fill(state: &FlowState, held: &Held) -> Option<BidOutcome> {
    match state.outcome {
        Some(BidOutcome::Refused { code: None }) if held.collateral > 0 => {
            Some(BidOutcome::Filled {
                paid: state.funding.stable.saturating_sub(held.stable),
                received: held.collateral,
            })
        }
        outcome => outcome,
    }
}

/// Refuses a round that draws an alias already stored by `state` or one of `others`: the read's
/// random bytes were used before. The collateral's alias was drawn at the start and stays.
fn refuse_reused(
    state: &FlowState,
    round: &[Reshield],
    others: &[FlowState],
) -> Result<(), SdkError> {
    let stored = |flow: &FlowState, alias: &[u8; 32]| {
        flow.round.iter().any(|order| order.alias == *alias)
            || flow.receipts.iter().any(|r| r.alias == *alias)
    };
    let fresh = round
        .iter()
        .filter(|order| order.asset != Asset::Collateral);
    let reused = fresh.into_iter().any(|order| {
        std::iter::once(state)
            .chain(others)
            .any(|flow| stored(flow, &order.alias))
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
    let state = launch(state, Flight::Reshield(asset), others)?;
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
    from: PrivateKeys,
    target: PrivateKeys,
    token: AccountId,
    stable_def: AccountId,
    funding: Funding,
    seed: [u8; 32],
    deshielded: Vec<Asset>,
    opened: bool,
    in_flight: Option<Flight>,
    held: Held,
    round: Vec<Reshield>,
    receipts: Vec<Receipt>,
}

/// [`BidArgs`] without its bidder, `F`, and its collateral recipient, which the seed gives.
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
            seed: state.seed,
            deshielded: state.deshielded.clone(),
            opened: state.opened,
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
            collateral_to: wire
                .target
                .account()
                .blinded(&payout_alias(&wire.seed, wire.bid.collateral_def)),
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
            seed: wire.seed,
            deshielded: wire.deshielded,
            opened: wire.opened,
            in_flight: wire.in_flight,
            held: wire.held,
            round: wire.round,
            receipts: wire.receipts,
        }
    }
}
