//! The driver: does what the SDK's state machine asks and reports what happened, nothing else.
//! A deshield or a reshield is planned by the SDK, priced (an in-proof fee is measured first and
//! the plan made again with its amount), proved and sent by the live prover; the bid is the
//! SDK's `plan_bid` from `F`, with a fresh time claim, signed and paid by `F`; a read of `F`'s
//! holdings is a read of the chain, with fresh random bytes. The encoded state is written to the
//! state file before every send, and again when the flow stops on an error.
//!
//! The state machine asks again for a deshield that did not land and starts a new reshield round
//! at every read that finds anything on `F`; bounding both is the caller's job. This driver stops
//! after [`DESHIELD_ATTEMPTS`] sends of one deshield and after [`RESHIELD_ROUNDS`] rounds.
//!
//! It does not resume: the prover's notes live in this process only, and a resumed flow asks to
//! confirm the transaction in flight ([`Action::Confirm`]), which this driver refuses. The state
//! file is a backup of `F`'s key and the receipts, not a way to continue.

use std::{collections::HashMap, error::Error, fs, io::Write as _, path::PathBuf, slice};

use common::{HashType, transaction::LeeTransaction};
use lee::{Actor, signature::PublicAccountSecret};
use sdk::{
    BidArgs, Deployment, SdkError, confirm, plan_bid,
    private::{
        Action, Asset, BidOutcome, Completed, Event, Flight, FlowResult, FlowState, Held, InboxFee,
        PrivatePlan, Target, advance, plan_deshield, plan_reshield,
    },
    send_signed,
    session::{
        Live, Res, confirm_depth, inclusion_timeout,
        private::{POLL, PrivateSent, Prover, error_code, fee_inbox},
    },
};
use sequencer_service_rpc::RpcClient as _;

/// How many times the driver sends one deshield before it stops. A deshield that is included and
/// reverts is reported not landed and asked for again, and each attempt pays its in-proof fee.
pub const DESHIELD_ATTEMPTS: u32 = 3;
/// How many reshield rounds the driver runs before it stops. Every read that finds anything on
/// `F` starts one, whoever sent it there; a normal flow needs two (the tokens, then the native
/// balance).
pub const RESHIELD_ROUNDS: u32 = 4;

type Failure = Box<dyn Error + Send + Sync>;

/// The balance of `holding`, a per-definition holding of our own token, which the private path
/// still speaks (Plan 16 step 7; `Live::balance` reads upstream's token): zero while it has no
/// state.
async fn our_balance(live: &Live, holding: Actor) -> Res<u128> {
    Ok(match live.raw_state(holding).await? {
        None => 0,
        Some(bytes) => {
            token_core::Holding::decode(&bytes)
                .ok_or("not a token holding")?
                .balance
        }
    })
}

/// 32 bytes from the operating system's randomness.
pub fn fresh() -> [u8; 32] {
    *PublicAccountSecret::new_os_random().value()
}

/// The driver's bound on the retries the state machine leaves to its caller.
#[derive(Debug, Default)]
pub struct Limits {
    deshields: HashMap<Asset, u32>,
    rounds: u32,
}

impl Limits {
    /// Counts one more send of the deshield of `asset`.
    ///
    /// # Errors
    /// If it was already sent [`DESHIELD_ATTEMPTS`] times.
    pub fn deshield(&mut self, asset: Asset) -> Res<()> {
        let sent = self.deshields.get(&asset).copied().unwrap_or(0);
        if sent >= DESHIELD_ATTEMPTS {
            return Err(format!(
                "the {asset:?} deshield did not land in {DESHIELD_ATTEMPTS} attempts, each paying its fee; stopping"
            )
            .into());
        }
        self.deshields.insert(asset, sent.saturating_add(1));
        Ok(())
    }

    /// Counts a read of `F` that found `held`: one that finds anything starts a reshield round.
    ///
    /// # Errors
    /// If it would start a round after [`RESHIELD_ROUNDS`].
    pub fn read(&mut self, held: &Held) -> Res<()> {
        if held.is_empty() {
            return Ok(());
        }
        if self.rounds >= RESHIELD_ROUNDS {
            return Err(format!(
                "F still holds {held:?} after {RESHIELD_ROUNDS} reshield rounds; stopping"
            )
            .into());
        }
        self.rounds = self.rounds.saturating_add(1);
        Ok(())
    }
}

/// The public bid as it landed: its hash, its `max_fee`, and what `F` held just before it was
/// sent and just after it landed. [`check_bid`] checks it once the flow has finished.
pub struct BidSent {
    pub hash: [u8; 32],
    pub max_fee: u128,
    pub before: Held,
    pub after: Held,
}

/// The bid's checks, run after the flow so that a failure cannot stop it with the bid's funds on
/// `F`: the fee payer the chain recorded is `F`, `F`'s native balance paid a fee within the bid's
/// `max_fee`, the bid did not raise `F`'s stablecoin nor lower its collateral. Returns the fee.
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
    if bid.after.collateral < bid.before.collateral {
        return Err("the bid lowered F's collateral".into());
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
    pub deshields: Vec<(Asset, PrivateSent)>,
    pub bid: Option<BidSent>,
    pub reshields: Vec<(Asset, PrivateSent)>,
}

pub struct Driver<'a> {
    pub live: &'a Live,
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

impl<'a> Driver<'a> {
    pub fn new(
        live: &'a Live,
        d: &'a Deployment,
        prover: &'a mut Prover,
        (state, next): (FlowState, Action),
        state_file: PathBuf,
    ) -> Self {
        Self {
            live,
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
    pub async fn run(&mut self) -> Res<Completed> {
        match self.steps().await {
            Ok(completed) => Ok(completed),
            Err(err) => Err(self.stopped(err)),
        }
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

    async fn steps(&mut self) -> Res<Completed> {
        loop {
            let event = match self.next.clone() {
                Action::Deshield(asset) => {
                    self.limits.deshield(asset)?;
                    self.save()?;
                    self.deshield(asset).await?
                }
                Action::Bid(args) => {
                    self.save()?;
                    self.bid(args).await?
                }
                Action::ReadHoldings => {
                    let held = self.held().await?;
                    self.limits.read(&held)?;
                    Event::Holdings {
                        held,
                        entropy: fresh(),
                    }
                }
                Action::Reshield(asset) => {
                    self.save()?;
                    self.reshield(asset).await?
                }
                Action::Finish(FlowResult::Complete(completed))
                | Action::AlreadyDone(completed) => return Ok(completed),
                Action::Finish(FlowResult::ReshieldPending(_)) => {
                    return Err("a reshield did not land".into());
                }
                // Asked only on a resume, which this driver cannot do (see the module doc).
                Action::Confirm(flight) => {
                    return Err(format!("the flow asks to confirm {flight:?}").into());
                }
            };
            let (state, next) = advance(&self.state, event, &[])?;
            self.state = state;
            self.next = next;
        }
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

    /// What `F` holds now, read from the chain.
    pub async fn held(&self) -> Res<Held> {
        let f = self.state.one_time.account;
        let (d, live) = (self.d, self.live);
        Ok(Held {
            stable: our_balance(live, d.holding_of(f, d.stable_def)).await?,
            collateral: our_balance(live, d.holding_of(f, self.state.bid.collateral_def)).await?,
            native: live.client.get_account_balance(f).await?,
        })
    }

    async fn deshield(&mut self, asset: Asset) -> Res<Event> {
        let measured = plan_deshield(self.d, &self.state, inbox(0), inbox(0))?;
        let unpriced = measured.of(asset).ok_or("no deshield of that asset")?;
        let (client, wallet) = (&self.live.client, self.live.wallet());
        let amount = self
            .prover
            .price_in_proof(client, wallet, unpriced, None)
            .await?;
        let plans = plan_deshield(self.d, &self.state, inbox(amount), inbox(amount))?;
        let plan = plans.of(asset).ok_or("no deshield of that asset")?.clone();
        let flight = Flight::Deshield(asset);
        let sent = self.send_private(flight, &plan, None).await?;
        Ok(sent.map_or(Event::NotLanded(flight), |sent| {
            self.journal.deshields.push((asset, sent));
            Event::Landed(flight)
        }))
    }

    async fn reshield(&mut self, asset: Asset) -> Res<Event> {
        let order = self
            .state
            .reshield(asset)
            .ok_or("the round stores no reshield of that asset")?
            .clone();
        let target = Target::Private(self.state.target.clone());
        let one_time = self.state.one_time.clone();
        let key = one_time.key().clone();
        let amount = match asset {
            Asset::Native => {
                let measured = plan_reshield(
                    self.d,
                    &one_time,
                    &target,
                    slice::from_ref(&order),
                    inbox(0),
                )?;
                let [unpriced] = measured.as_slice() else {
                    return Err("one reshield plan per reshield".into());
                };
                let (client, wallet) = (&self.live.client, self.live.wallet());
                self.prover
                    .price_in_proof(client, wallet, unpriced, Some(&key))
                    .await?
            }
            // A token reshield's fee is declared by `F`, outside the proof.
            Asset::Stable | Asset::Collateral => 0,
        };
        let plans = plan_reshield(
            self.d,
            &one_time,
            &target,
            slice::from_ref(&order),
            inbox(amount),
        )?;
        let [plan] = plans.as_slice() else {
            return Err("one reshield plan per reshield".into());
        };
        let flight = Flight::Reshield(asset);
        let sent = self.send_private(flight, plan, Some(&key)).await?;
        Ok(sent.map_or(Event::NotLanded(flight), |sent| {
            self.journal.reshields.push((asset, sent));
            Event::Landed(flight)
        }))
    }

    /// Proves and sends `plan`; `None` if it was included and reverted.
    async fn send_private(
        &mut self,
        flight: Flight,
        plan: &PrivatePlan,
        signer: Option<&PublicAccountSecret>,
    ) -> Res<Option<PrivateSent>> {
        let (client, wallet) = (&self.live.client, self.live.wallet());
        match self.prover.send(client, wallet, plan, signer).await {
            Ok(sent) => {
                crate::print_private(&format!("{flight:?}"), &sent);
                Ok(Some(sent))
            }
            Err(SdkError::Reverted(reason)) => {
                println!("{flight:?} reverted: {reason}");
                Ok(None)
            }
            Err(err) => Err(format!("{flight:?}: {err}").into()),
        }
    }

    /// The public bid from `F`, with a fresh time claim, signed and paid by `F`. Its outcome is
    /// what the chain did: filled (from `F`'s balances before and after), reverted, or refused in
    /// simulation and not sent.
    async fn bid(&mut self, args: BidArgs) -> Res<Event> {
        let f = self.state.one_time.account;
        let args = BidArgs {
            now_ms: self.live.claim_ms().await?,
            ..args
        };
        if args.bidder != f {
            return Err("the flow bids from another account than F".into());
        }
        let plan = plan_bid(self.d, &args)?;
        if plan.signers != [f] {
            return Err("the bid is signed by another account than F".into());
        }
        let timeout = inclusion_timeout()?;
        let depth = confirm_depth()?;
        let key = self.state.one_time.key().clone();
        let before = self.held().await?;
        let (client, wallet) = (&self.live.client, self.live.wallet());
        let sent = match send_signed(client, wallet, &plan, f, &[&key]).await {
            Ok(sent) => sent,
            Err(SdkError::WouldRevert(reason)) => {
                println!("bid refused in simulation, not sent: {reason}");
                return Ok(Event::NotLanded(Flight::Bid));
            }
            Err(err) => return Err(format!("the bid: {err}").into()),
        };
        let landed = confirm(client, sent.hash, POLL, timeout, depth).await;
        let block = match landed {
            Ok(block) => block,
            Err(SdkError::Reverted(reason)) => {
                println!("bid reverted: {reason}");
                return Ok(Event::BidSettled(BidOutcome::Refused {
                    code: error_code(&reason),
                }));
            }
            Err(err) => return Err(format!("the bid: {err}").into()),
        };
        // The bid landed: its outcome is reported now, and its checks (`check_bid`) run after
        // the flow, so that none of them can stop the flow with the funds on `F`.
        let after = self.held().await?;
        println!(
            "{:<26} tx {} block {block:>4} cycles {:>9} gas_limit {:>9} max_fee {:>9}",
            "Bid",
            HashType(sent.hash),
            sent.cycles,
            sent.gas_limit,
            sent.max_fee,
        );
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
    use sdk::private::{Asset, Held};

    use super::{DESHIELD_ATTEMPTS, Limits, RESHIELD_ROUNDS};

    const SOMETHING: Held = Held {
        stable: 1,
        collateral: 0,
        native: 0,
    };

    #[test]
    fn a_deshield_is_sent_at_most_the_capped_number_of_times() {
        let mut limits = Limits::default();
        for _ in 0..DESHIELD_ATTEMPTS {
            limits.deshield(Asset::Native).expect("within the cap");
        }
        assert!(limits.deshield(Asset::Native).is_err());
    }

    #[test]
    fn each_deshield_has_its_own_cap() {
        let mut limits = Limits::default();
        for _ in 0..DESHIELD_ATTEMPTS {
            limits.deshield(Asset::Native).expect("within the cap");
        }
        limits
            .deshield(Asset::Stable)
            .expect("the other asset is not capped yet");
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
