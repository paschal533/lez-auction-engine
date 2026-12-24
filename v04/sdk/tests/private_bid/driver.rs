//! The driver: runs one private bid on the bench by doing what the SDK's state machine asks and
//! reporting what happened, nothing else. Each [`Action`] becomes a proved, settled transaction
//! (from the SDK's plans), one of `F`'s two public transactions, or a read of the chain; the
//! matching [`Event`] goes back to [`advance`]. The encoded state is saved before every send, so a
//! stopped driver can be dropped and another built from the saved bytes.
//!
//! Every transaction the flow sends is journaled with its signers, its fee payer, its public bytes
//! and the native balances of `F` and of the fee inbox around it.

use borsh::BorshSerialize;
use harness::{Key, private::fee_inbox};
use lee::{
    AccountId, Actor, Authority, Balance, BoundaryStep, ExecutionCharge, FeeDeclaration,
    PrivacyPreservingTransaction, native_token, signature::PublicAccountSecret,
};
use sdk::{
    BidArgs, Plan,
    private::{
        Action, BidOutcome, Completed, Event, Flight, FlowResult, FlowState, Held, InboxFee,
        PrivatePlan, Start, advance, plan_deshield, plan_open_holding, plan_open_target,
        plan_private_bid, plan_reshield,
    },
};

use crate::{bench::Bench, prover::settle};

/// The fee every proof pays into the fee inbox inside itself.
pub const INBOX_FEE: u128 = 50;
/// The reserves `F` declares and is charged for its two public transactions.
pub const OPEN_RESERVE: Balance = 1_000;
pub const BID_RESERVE: Balance = 2_000;
/// The gas limit of `F`'s declared fees.
pub const GAS: u64 = 10_000_000;

/// 32 bytes from the operating system's randomness.
pub fn fresh() -> [u8; 32] {
    *PublicAccountSecret::new_os_random().value()
}

/// Who pays a transaction's fee.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Payer {
    /// A public account declares it and is charged.
    Declared(AccountId),
    /// A private account pays it inside the proof, presented blinded.
    InProof,
}

/// One transaction the flow sent and that settled.
pub struct Sent {
    pub flight: Flight,
    /// The public accounts that signed it.
    pub signers: Vec<AccountId>,
    pub payer: Payer,
    /// What the chain sees: the encoded transaction, or for a public transaction its declared
    /// actors and its message.
    pub public: Vec<u8>,
    /// `F`'s native balance and the fee inbox's, before and after.
    pub f_native: (Balance, Balance),
    pub inbox: (Balance, Balance),
    /// For a privacy-preserving transaction: whether it declares a fee, whether its proof pays
    /// one, and how many native credits cross into the fee inbox (with their amounts).
    pub fee_shape: Option<FeeShape>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeeShape {
    pub declared: bool,
    pub proven: bool,
    pub inbox_credits: Vec<Balance>,
}

pub struct Driver {
    pub state: FlowState,
    /// What the state machine asked for last.
    pub next: Action,
    /// The state as saved before the last send.
    pub saved: Vec<u8>,
    pub journal: Vec<Sent>,
}

/// What a step did.
pub enum Stepped {
    Continue,
    Finished(FlowResult),
}

fn inbox_fee() -> InboxFee {
    InboxFee {
        inbox: fee_inbox(),
        amount: INBOX_FEE,
    }
}

/// A message already encoded.
struct Raw<'m>(&'m [u8]);

impl BorshSerialize for Raw<'_> {
    fn serialize<W: borsh::io::Write>(&self, writer: &mut W) -> borsh::io::Result<()> {
        writer.write_all(self.0)
    }
}

impl Driver {
    /// A new flow on the bench.
    ///
    /// # Panics
    /// If the SDK refuses to start it.
    pub fn start(b: &Bench, start: &Start) -> Self {
        let (state, next) = FlowState::start(&b.d, start, &[]).expect("the flow starts");
        Self::with(state, next)
    }

    /// A driver rebuilt from a saved state, told the process restarted.
    ///
    /// # Panics
    /// If the bytes are not a saved flow or the flow refuses the resume.
    pub fn resume(saved: &[u8]) -> Self {
        let state = FlowState::decode(saved).expect("a saved flow decodes");
        assert_eq!(state.encode(), saved, "the saved flow round-trips");
        let (state, next) = advance(&state, Event::Resume, &[]).expect("the flow resumes");
        Self {
            saved: saved.to_vec(),
            ..Self::with(state, next)
        }
    }

    const fn with(state: FlowState, next: Action) -> Self {
        Self {
            state,
            next,
            saved: Vec::new(),
            journal: Vec::new(),
        }
    }

    /// `F`'s key, from the flow's state.
    pub fn f_key(&self) -> Key {
        Key::from_secret(self.state.one_time.key().clone())
    }

    /// The transaction the next action sends, if it sends one.
    pub const fn sends(&self) -> Option<Flight> {
        match &self.next {
            Action::OpenTarget => Some(Flight::OpenTarget),
            Action::OpenHolding => Some(Flight::OpenHolding),
            Action::Deshield(asset) => Some(Flight::Deshield(*asset)),
            Action::Bid(_) => Some(Flight::Bid),
            Action::Reshield(asset) => Some(Flight::Reshield(*asset)),
            Action::ReadTarget
            | Action::Confirm(_)
            | Action::ReadHoldings
            | Action::Finish(_)
            | Action::AlreadyDone(_) => None,
        }
    }

    /// Does what the state machine asked and returns what happened, without telling it: the half
    /// of a step a process can stop after. Saves the state first if it sends.
    ///
    /// # Panics
    /// If a transaction does not prove or settle, or the flow has finished.
    pub fn execute(&mut self, b: &mut Bench) -> Event {
        if self.sends().is_some() {
            self.saved = self.state.encode();
        }
        let d = b.d.clone();
        match self.next.clone() {
            Action::ReadTarget => {
                Event::TargetHolds(b.wallet.holding(b.q(), d.token).map(|h| h.definition_id))
            }
            Action::OpenTarget => {
                let plan = plan_open_target(&d, &self.state, inbox_fee()).expect("plans");
                self.send_private(b, Flight::OpenTarget, &plan, None)
            }
            Action::OpenHolding => {
                let plan = plan_open_holding(&d, &self.state).expect("plans");
                let charge = self.send_public(b, Flight::OpenHolding, &plan, OPEN_RESERVE);
                assert_eq!(charge.revert, None, "F opens its holding");
                Event::Landed(Flight::OpenHolding)
            }
            Action::Deshield(asset) => {
                let plans =
                    plan_deshield(&d, &self.state, inbox_fee(), inbox_fee()).expect("plans");
                let plan = plans.of(asset).expect("a deshield of that asset").clone();
                self.send_private(b, Flight::Deshield(asset), &plan, None)
            }
            Action::Bid(args) => self.bid(b, args),
            Action::Confirm(flight) => self.confirm(b, flight),
            Action::ReadHoldings => Event::Holdings {
                held: b.held(&self.state),
                entropy: fresh(),
            },
            Action::Reshield(asset) => {
                let plan = plan_reshield(&d, &self.state, asset, inbox_fee()).expect("plans");
                let key = self.f_key();
                let signer = (!plan.signers.is_empty()).then_some(&key);
                self.send_private(b, Flight::Reshield(asset), &plan, signer)
            }
            Action::Finish(_) | Action::AlreadyDone(_) => panic!("the flow has finished"),
        }
    }

    /// Tells the state machine `event` and takes its next action.
    ///
    /// # Panics
    /// If the state machine refuses the event.
    pub fn report(&mut self, event: Event) -> Stepped {
        let (state, next) = advance(&self.state, event, &[])
            .unwrap_or_else(|err| panic!("the flow refuses {event:?}: {err}"));
        self.state = state;
        self.next = next;
        self.finished().map_or(Stepped::Continue, Stepped::Finished)
    }

    /// One whole step.
    pub fn step(&mut self, b: &mut Bench) -> Stepped {
        let event = self.execute(b);
        self.report(event)
    }

    /// Steps until the next action sends `flight` (not executed).
    ///
    /// # Panics
    /// If the flow finishes first.
    pub fn run_until(&mut self, b: &mut Bench, flight: Flight) {
        while self.sends() != Some(flight) {
            if let Stepped::Finished(result) = self.step(b) {
                panic!("the flow finished before {flight:?}: {result:?}");
            }
        }
    }

    /// Steps until the flow finishes; it must complete.
    ///
    /// # Panics
    /// If the flow stops with a reshield pending.
    pub fn finish(&mut self, b: &mut Bench) -> Completed {
        loop {
            match self.finished() {
                Some(FlowResult::Complete(completed)) => return completed,
                Some(FlowResult::ReshieldPending(state)) => {
                    panic!("a reshield is pending: {state:?}")
                }
                None => {
                    self.step(b);
                }
            }
        }
    }

    fn finished(&self) -> Option<FlowResult> {
        match &self.next {
            Action::Finish(result) => Some(result.clone()),
            Action::AlreadyDone(completed) => Some(FlowResult::Complete(completed.clone())),
            Action::ReadTarget
            | Action::OpenTarget
            | Action::OpenHolding
            | Action::Deshield(_)
            | Action::Bid(_)
            | Action::Confirm(_)
            | Action::ReadHoldings
            | Action::Reshield(_) => None,
        }
    }

    /// Proves and settles `plan`, journals it, and reports it landed.
    fn send_private(
        &mut self,
        b: &mut Bench,
        flight: Flight,
        plan: &PrivatePlan,
        signer: Option<&Key>,
    ) -> Event {
        let f = self.state.one_time.account;
        let before = (b.w.chain.native_balance(f), inbox(b));
        let proof = settle(&mut b.w.chain, &mut b.wallet, plan, signer).unwrap_or_else(|err| {
            panic!("the {flight:?} does not prove or settle: {err} | {err:?}")
        });
        let message = proof.tx.message();
        self.journal.push(Sent {
            flight,
            signers: message.nonces.keys().copied().collect(),
            payer: message
                .fee
                .map_or(Payer::InProof, |fee| Payer::Declared(fee.payer)),
            public: proof.public_bytes(),
            f_native: (before.0, b.w.chain.native_balance(f)),
            inbox: (before.1, inbox(b)),
            fee_shape: Some(FeeShape {
                declared: message.fee.is_some(),
                proven: message.execution.proven_fee.is_some(),
                inbox_credits: inbox_credits(&proof.tx),
            }),
        });
        Event::Landed(flight)
    }

    /// Signs `plan` with `F`'s key, charges `F` `reserve` for it, and journals it.
    fn send_public(
        &mut self,
        b: &mut Bench,
        flight: Flight,
        plan: &Plan,
        reserve: Balance,
    ) -> ExecutionCharge {
        let f = self.state.one_time.account;
        let key = self.f_key();
        assert!(plan.evidence.is_empty(), "F exists: no evidence");
        assert_eq!(plan.signers, vec![f], "only F signs");
        let marked: Vec<Actor> = harness::signer_marks(&plan.actors, &[&key])
            .into_iter()
            .filter(|(_, authority)| *authority == Authority::Signer)
            .map(|(actor, _)| actor)
            .collect();
        assert_eq!(marked, plan.signer_marks, "the signer marks");
        let before = (b.w.chain.native_balance(f), inbox(b));
        let fee = FeeDeclaration::new(f, GAS, 0, reserve);
        let raw = Raw(&plan.message);
        let charge =
            b.w.chain
                .send_charged(plan.root, &plan.actors, &[&key], fee, reserve, &raw)
                .unwrap_or_else(|err| panic!("the {flight:?} is not included: {err} | {err:?}"));
        let mut public = borsh::to_vec(&plan.actors).expect("the actors encode");
        public.extend_from_slice(&plan.message);
        self.journal.push(Sent {
            flight,
            signers: vec![f],
            payer: Payer::Declared(f),
            public,
            f_native: (before.0, b.w.chain.native_balance(f)),
            inbox: (before.1, inbox(b)),
            fee_shape: None,
        });
        charge
    }

    /// The public bid from `F`, with a fresh time claim, charged to `F`.
    fn bid(&mut self, b: &mut Bench, args: BidArgs) -> Event {
        let args = BidArgs {
            now_ms: b.w.now_ms,
            ..args
        };
        assert_eq!(args.bidder, self.state.one_time.account, "F bids");
        let plan = plan_private_bid(&b.d, &args).expect("the bid plans");
        let before = b.held(&self.state);
        let charge = self.send_public(b, Flight::Bid, &plan, BID_RESERVE);
        let outcome = match charge.revert {
            None => filled(before, b.held(&self.state)),
            Some(reason) => BidOutcome::Refused {
                code: error_code(&reason),
            },
        };
        Event::BidSettled(outcome)
    }

    /// Whether the transaction in flight landed, from the chain and the bidder's notes.
    fn confirm(&self, b: &Bench, flight: Flight) -> Event {
        let f = self.state.one_time.account;
        let now = b.held(&self.state);
        let landed = match flight {
            Flight::OpenTarget => b.wallet.holding(b.q(), b.d.token).is_some(),
            Flight::OpenHolding => b.w.token_holding(f).is_some(),
            Flight::Deshield(asset) => now.of(asset) > 0,
            Flight::Reshield(asset) => now.of(asset) == 0,
            Flight::Bid => {
                if now.stable < self.state.held.stable {
                    return Event::BidSettled(filled(self.state.held, now));
                }
                false
            }
        };
        if landed {
            Event::Landed(flight)
        } else {
            Event::NotLanded(flight)
        }
    }
}

/// What a bid that landed did, from what is held before and after.
fn filled(before: Held, after: Held) -> BidOutcome {
    BidOutcome::Filled {
        paid: before
            .stable
            .checked_sub(after.stable)
            .expect("a bid only spends stablecoin"),
        received: after
            .collateral
            .checked_sub(before.collateral)
            .expect("a bid only receives collateral"),
    }
}

/// The engine's error number in a revert, `Program error [6xxx]`.
pub fn error_code(reason: &str) -> Option<u32> {
    let (_, rest) = reason.split_once("Program error [")?;
    let (digits, _) = rest.split_once(']')?;
    digits.parse().ok()
}

fn inbox(b: &Bench) -> Balance {
    b.w.chain.native_balance(fee_inbox())
}

/// The native credits that cross into the fee inbox in `tx`'s public boundary.
fn inbox_credits(tx: &PrivacyPreservingTransaction) -> Vec<Balance> {
    let inbox = Actor::native_balance(fee_inbox());
    tx.message()
        .execution
        .boundary
        .iter()
        .filter_map(|step| match step {
            BoundaryStep::PrivateToPublic(delivery) if delivery.envelope.to == inbox => {
                Some(delivery)
            }
            BoundaryStep::PrivateToPublic(_)
            | BoundaryStep::PublicToPrivate(_)
            | BoundaryStep::EndPrivateSubtree
            | BoundaryStep::EndPublicSubtree => None,
        })
        .map(|delivery| {
            let credit: native_token::Message =
                borsh::from_slice(&delivery.envelope.message).expect("a native message");
            match credit {
                native_token::Message::Credit(amount) => amount,
                native_token::Message::Transfer { .. } | native_token::Message::ReadState => {
                    panic!("a crossing into the fee inbox that is not a credit")
                }
            }
        })
        .collect()
}
