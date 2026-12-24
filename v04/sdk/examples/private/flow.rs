//! The driver: does what the SDK's state machine asks and reports what happened, nothing else.
//! Every privacy-preserving transaction is planned by the SDK, priced (measured first, and planned
//! again with the amount its in-proof fee needs), proved and sent by the live prover. `F`'s two
//! public transactions, opening its stablecoin holding and the bid (`plan_private_bid`, with a
//! fresh time claim), are signed and paid by `F`. A read of what is left reads `F`'s balances and
//! the payout waiting for the target, with fresh random bytes. The encoded state is written to
//! the state file before every send, and again when the flow stops on an error.
//!
//! The state machine asks again for a transaction before the bid that did not land and starts a
//! new round at every read that finds anything left; bounding both is the caller's job. This
//! driver stops after [`ATTEMPTS`] sends of one transaction and after [`RESHIELD_ROUNDS`] rounds.
//!
//! It does not resume: the prover's notes live in this process only, and a resumed flow asks to
//! confirm the transaction in flight ([`Action::Confirm`]), which this driver refuses. The state
//! file is a backup of `F`'s key and the receipts, not a way to continue.

use std::{collections::HashMap, error::Error, fs, io::Write as _, path::PathBuf};

use common::{HashType, transaction::LeeTransaction};
use lee::signature::PublicAccountSecret;
use sdk::{
    BidArgs, Deployment, Plan, SdkError, Sent, confirm,
    private::{
        Action, BidOutcome, Completed, Event, Flight, FlowResult, FlowState, Held, InboxFee,
        PrivatePlan, advance, payout, plan_deshield, plan_open_holding, plan_open_target,
        plan_private_bid, plan_reshield,
    },
    send_signed,
    session::{
        Live, Res, confirm_depth, inclusion_timeout,
        private::{POLL, PrivateSent, Prover, error_code, fee_inbox},
    },
};
use sequencer_service_rpc::RpcClient as _;

/// How many times the driver sends one of the flow's transactions before it stops. One that is
/// included and reverts is reported not landed and asked for again, and each attempt pays its fee.
pub const ATTEMPTS: u32 = 3;
/// How many reshield rounds the driver runs before it stops. Every read that finds anything left
/// starts one, whoever sent it there; a normal flow needs one.
pub const RESHIELD_ROUNDS: u32 = 4;

type Failure = Box<dyn Error + Send + Sync>;

/// 32 bytes from the operating system's randomness.
pub fn fresh() -> [u8; 32] {
    *PublicAccountSecret::new_os_random().value()
}

/// The driver's bound on the retries the state machine leaves to its caller.
#[derive(Debug, Default)]
pub struct Limits {
    sends: HashMap<Flight, u32>,
    rounds: u32,
}

impl Limits {
    /// Counts one more send of `flight`.
    ///
    /// # Errors
    /// If it was already sent [`ATTEMPTS`] times.
    pub fn send(&mut self, flight: Flight) -> Res<()> {
        let sent = self.sends.get(&flight).copied().unwrap_or(0);
        if sent >= ATTEMPTS {
            return Err(format!(
                "the {flight:?} did not land in {ATTEMPTS} attempts, each paying its fee; stopping"
            )
            .into());
        }
        self.sends.insert(flight, sent.saturating_add(1));
        Ok(())
    }

    /// Counts a read that found `held`: one that finds anything starts a reshield round.
    ///
    /// # Errors
    /// If it would start a round after [`RESHIELD_ROUNDS`].
    pub fn read(&mut self, held: &Held) -> Res<()> {
        if held.is_empty() {
            return Ok(());
        }
        if self.rounds >= RESHIELD_ROUNDS {
            return Err(format!(
                "{held:?} is still left after {RESHIELD_ROUNDS} reshield rounds; stopping"
            )
            .into());
        }
        self.rounds = self.rounds.saturating_add(1);
        Ok(())
    }
}

/// The public bid as it landed: its hash, its `max_fee`, and what was left just before it was
/// sent and just after it landed. [`check_bid`] checks it once the flow has finished.
pub struct BidSent {
    pub hash: [u8; 32],
    pub max_fee: u128,
    pub before: Held,
    pub after: Held,
}

/// The bid's checks, run after the flow so that a failure cannot stop it with the bid's funds on
/// `F`: the fee payer the chain recorded is `F`, `F`'s native balance paid a fee within the bid's
/// `max_fee`, the bid did not raise `F`'s stablecoin, and a payout waits for the target. Returns the fee.
///
/// # Errors
/// If a check fails, or the sequencer does.
pub async fn check_bid(live: &Live, bid: &BidSent, f: lee::AccountId) -> Res<u128> {
    let included = live.client.get_transaction(HashType(bid.hash)).await?;
    let payer = match included {
        Some((LeeTransaction::Public(tx), _)) => tx.message().fee.map(|fee| fee.payer),
        Some((LeeTransaction::PrivacyPreserving(_), _)) | None => None,
    };
    if payer != Some(f) {
        return Err("the bid's fee payer is not F".into());
    }
    if bid.after.stable > bid.before.stable {
        return Err("the bid raised F's stablecoin".into());
    }
    if bid.before.collateral != 0 || bid.after.collateral == 0 {
        return Err("the bid left no payout for the target".into());
    }
    bid.before
        .native
        .checked_sub(bid.after.native)
        .filter(|charged| *charged > 0 && *charged <= bid.max_fee)
        .ok_or_else(|| "F's native balance did not pay the bid's fee".into())
}

/// Every transaction the flow sent, in order.
#[derive(Default)]
pub struct Journal {
    pub proofs: Vec<(Flight, PrivateSent)>,
    /// `F` opening its stablecoin holding.
    pub opened: Option<Sent>,
    pub bid: Option<BidSent>,
}

pub struct Driver<'a> {
    pub d: &'a Deployment,
    pub prover: &'a mut Prover,
    pub state: FlowState,
    next: Action,
    state_file: PathBuf,
    /// Whether the state file has been created.
    saved: bool,
    limits: Limits,
    pub journal: Journal,
}

/// An in-proof fee of `amount` into the fee inbox.
fn inbox(amount: u128) -> InboxFee {
    InboxFee {
        inbox: fee_inbox(),
        amount,
    }
}

/// What became of a public transaction of `F`.
enum Public {
    /// In this block.
    Landed(Sent, u64),
    /// Refused in simulation, for this reason.
    NotSent(String),
    /// Included and reverted, for this reason.
    Reverted(String),
}

fn print_public(label: &str, sent: &Sent, block: u64) {
    println!(
        "{label:<26} tx {} block {block:>4} cycles {:>9} gas_limit {:>9} max_fee {:>9}",
        HashType(sent.hash),
        sent.cycles,
        sent.gas_limit,
        sent.max_fee,
    );
}

impl<'a> Driver<'a> {
    pub fn new(
        d: &'a Deployment,
        prover: &'a mut Prover,
        (state, next): (FlowState, Action),
        state_file: PathBuf,
    ) -> Self {
        Self {
            d,
            prover,
            state,
            next,
            state_file,
            saved: false,
            limits: Limits::default(),
            journal: Journal::default(),
        }
    }

    /// Runs the flow until it finishes; it must complete. Any failure goes through
    /// [`Driver::stopped`].
    pub async fn run(&mut self, live: &Live) -> Res<Completed> {
        match self.steps(live).await {
            Ok(completed) => Ok(completed),
            Err(err) => Err(self.stopped(err)),
        }
    }

    /// Runs the flow up to the bid, which waits for [`Driver::aim`] and [`Driver::run`]. Any failure
    /// goes through [`Driver::stopped`].
    pub async fn fund(&mut self, live: &Live) -> Res<()> {
        while !matches!(self.next, Action::Bid(_)) {
            if let Err(err) = self.step(live).await {
                return Err(self.stopped(err));
            }
            if matches!(self.next, Action::Finish(_) | Action::AlreadyDone(_)) {
                return Err(self.stopped("the flow finished before its bid".into()));
            }
        }
        Ok(())
    }

    /// Chooses the auction the funded flow bids on. A failure goes through [`Driver::stopped`].
    pub fn aim(&mut self, bid: BidArgs) -> Res<()> {
        self.state = match self.state.aim(bid) {
            Ok(state) => state,
            Err(err) => return Err(self.stopped(err.into())),
        };
        if matches!(self.next, Action::Bid(_)) {
            self.next = Action::Bid(self.state.bid);
        }
        Ok(())
    }

    /// `err`, naming the state file once one has been written: the latest state is saved first,
    /// so the file holds `F`'s key and the receipts so far. Before the first save nothing has
    /// moved, and `err` is returned as it is.
    pub fn stopped(&mut self, err: Failure) -> Failure {
        if !self.saved {
            return err;
        }
        let latest = match self.save() {
            Ok(()) => String::new(),
            Err(save) => format!(
                "; saving the latest state failed ({save}), so the file holds the state saved before the last send"
            ),
        };
        format!(
            "{err} (F {} may still hold funds: the flow's state, with F's key and the receipts so far, is in {}{latest})",
            self.state.one_time.account,
            self.state_file.display()
        )
        .into()
    }

    async fn steps(&mut self, live: &Live) -> Res<Completed> {
        loop {
            match self.next.clone() {
                Action::Finish(FlowResult::Complete(completed))
                | Action::AlreadyDone(completed) => return Ok(completed),
                Action::Finish(FlowResult::ReshieldPending(_)) => {
                    return Err("a reshield did not land".into());
                }
                Action::ReadTarget
                | Action::OpenTarget
                | Action::OpenHolding
                | Action::Deshield(_)
                | Action::Bid(_)
                | Action::Confirm(_)
                | Action::ReadHoldings
                | Action::Reshield(_) => self.step(live).await?,
            }
        }
    }

    /// Does the next action and tells the flow what happened.
    async fn step(&mut self, live: &Live) -> Res<()> {
        let event = match self.next.clone() {
            Action::ReadTarget => {
                let target = self.state.target.account();
                let held = self.prover.notes().holding(target, self.d.token)?;
                Event::TargetHolds(held.map(|held| held.definition_id))
            }
            Action::OpenTarget => self.send_private(live, Flight::OpenTarget).await?,
            Action::Deshield(asset) => self.send_private(live, Flight::Deshield(asset)).await?,
            Action::Reshield(asset) => self.send_private(live, Flight::Reshield(asset)).await?,
            Action::OpenHolding => self.open_holding(live).await?,
            Action::Bid(args) => self.bid(live, args).await?,
            Action::ReadHoldings => {
                let held = self.held(live).await?;
                self.limits.read(&held)?;
                Event::Holdings {
                    held,
                    entropy: fresh(),
                }
            }
            // Asked only on a resume, which this driver cannot do (see the module doc).
            Action::Confirm(flight) => {
                return Err(format!("the flow asks to confirm {flight:?}").into());
            }
            Action::Finish(_) | Action::AlreadyDone(_) => {
                return Err("the flow has finished".into());
            }
        };
        let (state, next) = advance(&self.state, event, &[])?;
        self.state = state;
        self.next = next;
        Ok(())
    }

    /// Writes the encoded state to the state file. The first save creates the file and refuses
    /// one that already exists (`create_new`, so nothing planted at that path is followed or
    /// written through); on Unix it is created with mode 0600, readable and writable by this
    /// user only. Elsewhere it takes the permissions its directory gives new files. Later saves
    /// overwrite that file and never create one.
    fn save(&mut self) -> Res<()> {
        let mut options = fs::OpenOptions::new();
        if self.saved {
            options.write(true).truncate(true);
        } else {
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        }
        let mut file = options.open(&self.state_file)?;
        self.saved = true;
        file.write_all(&self.state.encode())?;
        file.sync_all()?;
        Ok(())
    }

    /// Removes the state file once `F` is released.
    pub fn forget(&self) -> Res<()> {
        match fs::remove_file(&self.state_file) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    /// What is left now, read from the chain: `F`'s stablecoin and native balance, and the payout
    /// that waits for the target.
    pub async fn held(&self, live: &Live) -> Res<Held> {
        let f = self.state.one_time.account;
        let d = self.d;
        let waiting = self
            .prover
            .unclaimed(&live.client, self.state.bid.collateral_to)
            .await?;
        Ok(Held {
            stable: live.balance(d.holding(f), d.stable_def).await?,
            collateral: waiting
                .iter()
                .filter_map(|waiting| payout(d, &self.state, &waiting.body))
                .fold(0, u128::saturating_add),
            native: live.client.get_account_balance(f).await?,
        })
    }

    /// The SDK's plan of `flight`, paying `fee` inside its proof.
    fn plan(&self, flight: Flight, fee: u128) -> Res<PrivatePlan> {
        let (d, state) = (self.d, &self.state);
        Ok(match flight {
            Flight::OpenTarget => plan_open_target(d, state, inbox(fee))?,
            Flight::Deshield(asset) => plan_deshield(d, state, inbox(fee), inbox(fee))?
                .of(asset)
                .ok_or("no deshield of that asset")?
                .clone(),
            Flight::Reshield(asset) => plan_reshield(d, state, asset, inbox(fee))?,
            Flight::OpenHolding | Flight::Bid => {
                return Err(format!("the {flight:?} is a public transaction").into());
            }
        })
    }

    /// Prices, proves and sends `flight`; reports whether it landed.
    async fn send_private(&mut self, live: &Live, flight: Flight) -> Res<Event> {
        self.limits.send(flight)?;
        self.save()?;
        let unpriced = self.plan(flight, 0)?;
        let key = self.state.one_time.key().clone();
        let signer = (!unpriced.signers.is_empty()).then_some(&key);
        let (client, wallet) = (&live.client, live.wallet());
        let amount = self
            .prover
            .price_in_proof(client, wallet, &unpriced, signer)
            .await?;
        let plan = self.plan(flight, amount)?;
        match self.prover.send(client, wallet, &plan, signer).await {
            Ok(sent) => {
                crate::print_private(&format!("{flight:?}"), &sent);
                self.journal.proofs.push((flight, sent));
                Ok(Event::Landed(flight))
            }
            Err(SdkError::Reverted(reason)) => {
                println!("{flight:?} reverted: {reason}");
                Ok(Event::NotLanded(flight))
            }
            Err(err) => Err(format!("{flight:?}: {err}").into()),
        }
    }

    /// Simulates, sends and confirms a public transaction of `F`, signed and paid by `F`.
    async fn send_public(&self, live: &Live, plan: &Plan) -> Res<Public> {
        let f = self.state.one_time.account;
        if plan.signers != [f] {
            return Err("a public transaction signed by another account than F".into());
        }
        let (timeout, depth) = (inclusion_timeout()?, confirm_depth()?);
        let key = self.state.one_time.key();
        let (client, wallet) = (&live.client, live.wallet());
        let sent = match send_signed(client, wallet, plan, f, &[key]).await {
            Ok(sent) => sent,
            Err(SdkError::WouldRevert(reason)) => return Ok(Public::NotSent(reason)),
            Err(err) => return Err(err.into()),
        };
        match confirm(client, sent.hash, POLL, timeout, depth).await {
            Ok(block) => Ok(Public::Landed(sent, block)),
            Err(SdkError::Reverted(reason)) => Ok(Public::Reverted(reason)),
            Err(err) => Err(err.into()),
        }
    }

    async fn open_holding(&mut self, live: &Live) -> Res<Event> {
        let flight = Flight::OpenHolding;
        self.limits.send(flight)?;
        self.save()?;
        let plan = plan_open_holding(self.d, &self.state)?;
        Ok(match self.send_public(live, &plan).await? {
            Public::Landed(sent, block) => {
                print_public("OpenHolding", &sent, block);
                self.journal.opened = Some(sent);
                Event::Landed(flight)
            }
            Public::NotSent(reason) | Public::Reverted(reason) => {
                println!("F's stablecoin holding is not opened: {reason}");
                Event::NotLanded(flight)
            }
        })
    }

    /// The public bid from `F`, with a fresh time claim, signed and paid by `F`. Its outcome is
    /// what the chain did: filled (from `F`'s balances before and after), reverted, or refused in
    /// simulation and not sent.
    async fn bid(&mut self, live: &Live, args: BidArgs) -> Res<Event> {
        self.save()?;
        let args = BidArgs {
            now_ms: live.claim_ms().await?,
            ..args
        };
        if args.bidder != self.state.one_time.account {
            return Err("the flow bids from another account than F".into());
        }
        let plan = plan_private_bid(self.d, &args)?;
        let before = self.held(live).await?;
        let (sent, block) = match self.send_public(live, &plan).await? {
            Public::Landed(sent, block) => (sent, block),
            Public::NotSent(reason) => {
                println!("bid refused in simulation, not sent: {reason}");
                return Ok(Event::NotLanded(Flight::Bid));
            }
            Public::Reverted(reason) => {
                println!("bid reverted: {reason}");
                return Ok(Event::BidSettled(BidOutcome::Refused {
                    code: error_code(&reason),
                }));
            }
        };
        // The bid landed: its outcome is reported now, and its checks (`check_bid`) run after
        // the flow, so that none of them can stop the flow with the funds on `F`.
        let after = self.held(live).await?;
        print_public("Bid", &sent, block);
        self.journal.bid = Some(BidSent {
            hash: sent.hash,
            max_fee: sent.max_fee,
            before,
            after,
        });
        let paid = before.stable.saturating_sub(after.stable);
        let received = after.collateral.saturating_sub(before.collateral);
        Ok(Event::BidSettled(BidOutcome::Filled { paid, received }))
    }
}

#[cfg(test)]
mod tests {
    use sdk::private::{Asset, Flight, Held};

    use super::{ATTEMPTS, Limits, RESHIELD_ROUNDS};

    const SOMETHING: Held = Held {
        stable: 1,
        collateral: 0,
        native: 0,
    };

    #[test]
    fn a_transaction_is_sent_at_most_the_capped_number_of_times() {
        let mut limits = Limits::default();
        for _ in 0..ATTEMPTS {
            limits
                .send(Flight::Deshield(Asset::Native))
                .expect("within the cap");
        }
        assert!(limits.send(Flight::Deshield(Asset::Native)).is_err());
    }

    #[test]
    fn each_transaction_has_its_own_cap() {
        let mut limits = Limits::default();
        for _ in 0..ATTEMPTS {
            limits
                .send(Flight::Deshield(Asset::Native))
                .expect("within the cap");
        }
        limits
            .send(Flight::Deshield(Asset::Stable))
            .expect("the other transaction is not capped yet");
    }

    #[test]
    fn reads_that_find_something_are_capped_as_rounds() {
        let mut limits = Limits::default();
        for _ in 0..RESHIELD_ROUNDS {
            limits.read(&SOMETHING).expect("within the cap");
        }
        assert!(limits.read(&SOMETHING).is_err());
    }

    #[test]
    fn a_read_that_finds_f_empty_starts_no_round() {
        let mut limits = Limits::default();
        for _ in 0..RESHIELD_ROUNDS {
            limits.read(&SOMETHING).expect("within the cap");
        }
        limits
            .read(&Held::default())
            .expect("an empty read finishes the flow");
    }
}
