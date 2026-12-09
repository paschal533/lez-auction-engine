//! The driver: does what the SDK's state machine asks and reports what happened, nothing else.
//! A deshield or a reshield is planned by the SDK, priced (an in-proof fee is measured first and
//! the plan made again with its amount), proved and sent by the live prover; the bid is the
//! SDK's `plan_bid` from `F`, with a fresh time claim, signed and paid by `F`; a read of `F`'s
//! holdings is a read of the chain, with fresh random bytes. The encoded state is written to the
//! state file before every send.

use std::{fs, io::Write as _, path::PathBuf, slice};

use common::{HashType, transaction::LeeTransaction};
use lee::signature::PublicAccountSecret;
use sdk::{
    BidArgs, Deployment, SdkError, confirm, plan_bid,
    private::{
        Action, Asset, BidOutcome, Completed, Event, Flight, FlowResult, FlowState, Held, InboxFee,
        PrivatePlan, Target, advance, plan_deshield, plan_reshield,
    },
    send_signed,
    session::{
        Live, Res,
        private::{INCLUSION_TIMEOUT, POLL, PrivateSent, Prover, error_code, fee_inbox},
    },
};
use sequencer_service_rpc::RpcClient as _;

/// 32 bytes from the operating system's randomness.
pub fn fresh() -> [u8; 32] {
    *PublicAccountSecret::new_os_random().value()
}

/// The public bid as it settled: its hash and what `F` was charged for it.
pub struct BidSent {
    pub hash: [u8; 32],
    pub max_fee: u128,
    pub charged: u128,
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
            journal: Journal::default(),
        }
    }

    /// Runs the flow until it finishes; it must complete. Once the state has been saved, any
    /// failure names the state file (F may hold funds, and its key is in that file).
    pub async fn run(&mut self) -> Res<Completed> {
        match self.steps().await {
            Ok(completed) => Ok(completed),
            Err(err) if self.state_file.exists() => Err(format!(
                "{err} (F {} may still hold funds: the flow's state, F's key included, is in {})",
                self.state.one_time.account,
                self.state_file.display()
            )
            .into()),
            Err(err) => Err(err),
        }
    }

    async fn steps(&mut self) -> Res<Completed> {
        loop {
            let event = match self.next.clone() {
                Action::Deshield(asset) => {
                    self.save()?;
                    self.deshield(asset).await?
                }
                Action::Bid(args) => {
                    self.save()?;
                    self.bid(args).await?
                }
                Action::ReadHoldings => Event::Holdings {
                    held: self.held().await?,
                    entropy: fresh(),
                },
                Action::Reshield(asset) => {
                    self.save()?;
                    self.reshield(asset).await?
                }
                Action::Finish(FlowResult::Complete(completed))
                | Action::AlreadyDone(completed) => return Ok(completed),
                Action::Finish(FlowResult::ReshieldPending(_)) => {
                    return Err("a reshield did not land".into());
                }
                // Asked only on a resume, which this example does not do.
                Action::Confirm(flight) => {
                    return Err(format!("the flow asks to confirm {flight:?}").into());
                }
            };
            let (state, next) = advance(&self.state, event, &[])?;
            self.state = state;
            self.next = next;
        }
    }

    /// Writes the encoded state to the state file, readable and writable by this user only.
    fn save(&self) -> Res<()> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&self.state_file)?;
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
            stable: live.balance(d.holding_of(f, d.stable_def)).await?,
            collateral: live
                .balance(d.holding_of(f, self.state.bid.collateral_def))
                .await?,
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
        let landed = confirm(client, sent.hash, POLL, INCLUSION_TIMEOUT).await;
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
        // The fee payer the chain recorded is `F`.
        let included = client.get_transaction(HashType(sent.hash)).await?;
        let payer = match included {
            Some((LeeTransaction::Public(tx), _)) => tx.message().fee.map(|fee| fee.payer),
            Some((LeeTransaction::PrivacyPreserving(_), _)) | None => None,
        };
        if payer != Some(f) {
            return Err("the bid's fee payer is not F".into());
        }
        let after = self.held().await?;
        let charged = before
            .native
            .checked_sub(after.native)
            .filter(|charged| *charged > 0 && *charged <= sent.max_fee)
            .ok_or("F's native balance did not pay the bid's fee")?;
        println!(
            "{:<26} tx {} block {block:>4} cycles {:>9} gas_limit {:>9} max_fee {:>9} fee {charged:>9} paid by F",
            "Bid",
            HashType(sent.hash),
            sent.cycles,
            sent.gas_limit,
            sent.max_fee,
        );
        self.journal.bid = Some(BidSent {
            hash: sent.hash,
            max_fee: sent.max_fee,
            charged,
        });
        let paid = before
            .stable
            .checked_sub(after.stable)
            .ok_or("the bid raised F's stablecoin")?;
        let received = after
            .collateral
            .checked_sub(before.collateral)
            .ok_or("the bid lowered F's collateral")?;
        Ok(Event::BidSettled(BidOutcome::Filled { paid, received }))
    }
}
