//! The driver: runs one private bid on the bench by doing what the SDK's state machine asks and
//! reporting what happened, nothing else. Each [`Action`] becomes a proved, settled transaction
//! (the deshields and reshields, from the SDK's plans), the public bid from `F` (the SDK's
//! `plan_bid`, charged to `F`), or a read of the chain; the matching [`Event`] goes back to
//! [`advance`]. The encoded state is saved before every send, so a stopped driver can be dropped
//! and another built from the saved bytes.
//!
//! Every transaction the flow sends is journaled with its signers, its fee payer, its public bytes
//! and the native balances of `F` and of the fee inbox around it.

use std::slice;

use harness::{Key, private::fee_inbox};
use lee::{
    AccountId, Actor, Authority, Balance, BoundaryStep, FeeDeclaration,
    PrivacyPreservingTransaction, native_token, signature::PublicAccountSecret,
};
use sdk::{
    BidArgs, plan_bid,
    private::{
        Action, Asset, BidOutcome, Completed, Event, Flight, FlowResult, FlowState, Held, InboxFee,
        PrivateFee, PrivatePlan, Start, Target, advance, plan_deshield, plan_reshield,
    },
};

use crate::{
    bench::Bench,
    prover::{Charge, settle},
};

/// The fee every proof without a public signer pays into the fee inbox inside the proof.
pub const INBOX_FEE: u128 = 50;
/// The reserve `F` declares and is charged for its bid, and for each token reshield.
pub const BID_RESERVE: Balance = 2_000;
pub const RESHIELD_RESERVE: Balance = 1_000;
/// The gas limit of the bid's declared fee.
pub const BID_GAS: u64 = 10_000_000;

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
    /// What the chain sees: the encoded transaction, or for the public bid its declared actors and
    /// its message.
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

    fn with(state: FlowState, next: Action) -> Self {
        Self {
            state,
            next,
            saved: Vec::new(),
            journal: Vec::new(),
        }
    }

    /// `F`'s key, from the flow's state.
    fn f_key(&self) -> Key {
        Key::from_secret(self.state.one_time.key().clone())
    }

    /// Whether the next action is a send.
    const fn sends(&self) -> bool {
        matches!(
            self.next,
            Action::Deshield(_) | Action::Bid(_) | Action::Reshield(_)
        )
    }

    /// Does what the state machine asked and returns what happened, without telling it: the half
    /// of a step a process can stop after. Saves the state first if it sends.
    ///
    /// # Panics
    /// If a transaction does not prove or settle, or the flow has finished.
    pub fn execute(&mut self, b: &mut Bench) -> Event {
        if self.sends() {
            self.saved = self.state.encode();
        }
        match self.next.clone() {
            Action::Deshield(asset) => self.deshield(b, asset),
            Action::Bid(args) => self.bid(b, args),
            Action::Confirm(flight) => self.confirm(b, flight),
            Action::ReadHoldings => Event::Holdings {
                held: b.held(self.state.one_time.account),
                entropy: fresh(),
            },
            Action::Reshield(asset) => self.reshield(b, asset),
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
        match &self.next {
            Action::Finish(result) => Stepped::Finished(result.clone()),
            Action::AlreadyDone(completed) => {
                Stepped::Finished(FlowResult::Complete(completed.clone()))
            }
            Action::Deshield(_)
            | Action::Bid(_)
            | Action::Confirm(_)
            | Action::ReadHoldings
            | Action::Reshield(_) => Stepped::Continue,
        }
    }

    /// One whole step.
    pub fn step(&mut self, b: &mut Bench) -> Stepped {
        let event = self.execute(b);
        self.report(event)
    }

    /// Steps until the next action is one `stop` picks (not executed).
    ///
    /// # Panics
    /// If the flow finishes first.
    pub fn run_until(&mut self, b: &mut Bench, stop: impl Fn(&Action) -> bool) {
        while !stop(&self.next) {
            if let Stepped::Finished(result) = self.step(b) {
                panic!("the flow finished before the awaited action: {result:?}");
            }
        }
    }

    /// Steps until the flow finishes; it must complete.
    ///
    /// # Panics
    /// If the flow stops with a reshield pending.
    pub fn finish(&mut self, b: &mut Bench) -> Completed {
        if let Some(result) = self.finished() {
            return complete(result);
        }
        loop {
            if let Stepped::Finished(result) = self.step(b) {
                return complete(result);
            }
        }
    }

    fn finished(&self) -> Option<FlowResult> {
        match &self.next {
            Action::Finish(result) => Some(result.clone()),
            Action::AlreadyDone(completed) => Some(FlowResult::Complete(completed.clone())),
            Action::Deshield(_)
            | Action::Bid(_)
            | Action::Confirm(_)
            | Action::ReadHoldings
            | Action::Reshield(_) => None,
        }
    }

    fn deshield(&mut self, b: &mut Bench, asset: Asset) -> Event {
        let plans =
            plan_deshield(&b.d, &self.state, inbox_fee(), inbox_fee()).expect("the deshields plan");
        let plan = plans.of(asset).expect("a deshield of that asset").clone();
        self.send_private(b, Flight::Deshield(asset), &plan, None)
    }

    fn reshield(&mut self, b: &mut Bench, asset: Asset) -> Event {
        let reshield = self
            .state
            .reshield(asset)
            .expect("the round stores that reshield")
            .clone();
        let target = Target::Private(self.state.target.clone());
        let plans = plan_reshield(
            &b.d,
            &self.state.one_time,
            &target,
            slice::from_ref(&reshield),
            inbox_fee(),
        )
        .expect("the reshield plans");
        let [plan] = plans.as_slice() else {
            panic!("{} reshield plans for one reshield", plans.len());
        };
        let key = self.f_key();
        self.send_private(b, Flight::Reshield(asset), plan, Some(&key))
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
        let charge = match plan.fee {
            PrivateFee::Declared { .. } => Charge::Reserve(RESHIELD_RESERVE),
            PrivateFee::InProof { .. } => Charge::Exempt,
        };
        let tx = settle(&mut b.w.chain, &mut b.wallet, &b.keys, plan, signer, charge)
            .unwrap_or_else(|err| {
                panic!("the {flight:?} does not prove or settle: {err} | {err:?}")
            });
        let message = tx.message();
        let fee_shape = FeeShape {
            declared: message.fee.is_some(),
            proven: message.execution.proven_fee.is_some(),
            inbox_credits: inbox_credits(&tx),
        };
        self.journal.push(Sent {
            flight,
            signers: message.nonces.keys().copied().collect(),
            payer: message
                .fee
                .map_or(Payer::InProof, |fee| Payer::Declared(fee.payer)),
            public: borsh::to_vec(&tx).expect("the transaction encodes"),
            f_native: (before.0, b.w.chain.native_balance(f)),
            inbox: (before.1, inbox(b)),
            fee_shape: Some(fee_shape),
        });
        Event::Landed(flight)
    }

    /// The public bid from `F`, with a fresh time claim, charged to `F`.
    fn bid(&mut self, b: &mut Bench, args: BidArgs) -> Event {
        let f = self.state.one_time.account;
        let args = BidArgs {
            now_ms: b.w.now_ms,
            ..args
        };
        assert_eq!(args.bidder, f, "the flow bids from F");
        let plan = plan_bid(&b.d, &args).expect("the bid plans");
        assert!(plan.evidence.is_empty(), "the bid needs no evidence");
        assert_eq!(plan.signers, vec![f], "only F signs the bid");
        let key = self.f_key();
        let marked: Vec<Actor> = harness::signer_marks(&plan.actors, &[&key])
            .into_iter()
            .filter(|(_, authority)| *authority == Authority::Signer)
            .map(|(actor, _)| actor)
            .collect();
        assert_eq!(marked, plan.signer_marks, "the bid's signer marks");
        let msg: engine_core::msg::EngineMsg =
            borsh::from_slice(&plan.message).expect("an engine message");
        let before_held = b.held(f);
        let before = (before_held.native, inbox(b));
        let fee = FeeDeclaration::new(f, BID_GAS, 0, BID_RESERVE);
        let charged =
            b.w.chain
                .send_charged(plan.root, &plan.actors, &[&key], fee, BID_RESERVE, &msg)
                .unwrap_or_else(|err| panic!("the bid is not included: {err} | {err:?}"));
        let mut public = borsh::to_vec(&plan.actors).expect("the actors encode");
        public.extend_from_slice(&plan.message);
        self.journal.push(Sent {
            flight: Flight::Bid,
            signers: vec![f],
            payer: Payer::Declared(f),
            public,
            f_native: (before.0, b.w.chain.native_balance(f)),
            inbox: (before.1, inbox(b)),
            fee_shape: None,
        });
        let outcome = match charged.revert {
            None => filled(before_held, b.held(f)),
            Some(reason) => BidOutcome::Refused {
                code: error_code(&reason),
            },
        };
        Event::BidSettled(outcome)
    }

    /// Whether the transaction in flight landed, from the chain. Only the bid is ever asked about
    /// here: the driver is dropped only with the bid in flight.
    fn confirm(&self, b: &Bench, flight: Flight) -> Event {
        assert_eq!(flight, Flight::Bid, "only the bid is confirmed here");
        let now = b.held(self.state.one_time.account);
        if now.stable < self.state.held.stable {
            Event::BidSettled(filled(self.state.held, now))
        } else {
            Event::NotLanded(Flight::Bid)
        }
    }
}

fn complete(result: FlowResult) -> Completed {
    match result {
        FlowResult::Complete(completed) => completed,
        FlowResult::ReshieldPending(state) => {
            panic!("a reshield is pending: {state:?}")
        }
    }
}

/// What a bid that landed did, from `F`'s balances before and after.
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
