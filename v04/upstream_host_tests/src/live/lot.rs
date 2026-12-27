//! One liquidation and its auction on the live stablecoin.

use engine_core::state::AuctionState;
use lee::AccountId;
use sdk::{
    BidArgs, Deployment,
    session::{Live, Res},
};

use super::{Borrower, Logos, check};

/// One auction and the bidder on it.
#[derive(Clone, Copy)]
pub struct Lot<'a> {
    pub s: &'a Logos,
    pub d: &'a Deployment,
    /// The owner's account.
    pub position: AccountId,
    pub bidder: &'a Borrower,
    pub slack_ms: u64,
}

impl Lot<'_> {
    /// The auction's state.
    ///
    /// # Errors
    /// If the sequencer fails or there is no auction.
    pub async fn state(&self, live: &Live) -> Res<AuctionState> {
        let auction = self.d.auction(self.position, 0);
        live.state(auction, "auction", AuctionState::decode).await
    }

    /// What the auction's vault holds.
    ///
    /// # Errors
    /// If the sequencer fails.
    pub async fn vault(&self, live: &Live) -> Res<u128> {
        let vault = self.d.vault(self.position, 0);
        self.s.collateral(live, vault.account_id).await
    }

    /// The keeper liquidates the position as auction 0. Checks where the collateral went: the
    /// keeper holds its reward, the auction's vault the rest, and that is all that was seized.
    ///
    /// # Errors
    /// If a send or a check fails.
    pub async fn liquidate(&self, live: &mut Live, label: &str) -> Res<AuctionState> {
        let keeper = live.signer("keeper");
        self.s
            .ensure_holding(live, &keeper, self.s.collateral_def)
            .await?;
        let had = self.s.collateral(live, keeper.account).await?;
        let who = (keeper.account, self.position);
        let at = |now_ms| self.s.liquidate_plan(self.d, who, 0, now_ms);
        live.run_timed(label, self.slack_ms, at).await?;
        let opened = self.state(live).await?;
        let has = self.s.collateral(live, keeper.account).await?;
        check(
            has.checked_sub(had) == Some(opened.keeper_reward),
            "the keeper holds its reward",
        )?;
        let vault = self.vault(live).await?;
        check(
            vault == opened.collateral_left && vault > 0,
            "the auction's vault holds the lot",
        )?;
        check(
            vault.checked_add(opened.keeper_reward) == Some(opened.collateral_seized),
            "the lot and the reward are what was seized",
        )?;
        Ok(opened)
    }

    /// The bidder offers up to `max_debt_in`. Checks what the bid moved: the bidder paid what the
    /// auction raised, the debt part left the supply, and the collateral sold is the bidder's.
    ///
    /// # Errors
    /// If the send or a check fails.
    pub async fn bid(&self, live: &mut Live, label: &str, max_debt_in: u128) -> Res<AuctionState> {
        let (payer, payee) = (self.bidder.coins.account, self.bidder.collateral.account);
        let before = self.state(live).await?;
        let (coins, supply) = (self.s.coins(live, payer).await?, self.s.supply(live).await?);
        let had = self.s.collateral(live, payee).await?;
        let at = |now_ms| {
            let args = BidArgs {
                bidder: payer,
                collateral_to: payee,
                collateral_def: self.s.collateral_def,
                position: self.position,
                nonce: 0,
                max_debt_in,
                min_collateral_out: 1,
                now_ms,
            };
            sdk::plan_bid(self.d, &args)
        };
        live.run_timed(label, self.slack_ms, at).await?;
        let after = self.state(live).await?;
        let debt = after.debt_raised.checked_sub(before.debt_raised);
        let penalty = after.penalty_raised.checked_sub(before.penalty_raised);
        let sold = after.collateral_sold.checked_sub(before.collateral_sold);
        let raised = debt.zip(penalty).and_then(|(a, b)| a.checked_add(b));
        check(
            coins.checked_sub(self.s.coins(live, payer).await?) == raised,
            "the bidder paid what the auction raised",
        )?;
        check(
            supply.checked_sub(self.s.supply(live).await?) == debt,
            "the debt part was burnt and nothing else",
        )?;
        check(
            self.s.collateral(live, payee).await?.checked_sub(had) == sold,
            "the bidder holds the collateral sold",
        )?;
        println!("{label}: paid {raised:?} (debt {debt:?}, penalty {penalty:?}), got {sold:?}");
        Ok(after)
    }

    /// The owner claims the leftover of the settled auction. Checks that it holds it and that the
    /// vault is empty.
    ///
    /// # Errors
    /// If the send or a check fails.
    pub async fn claim(&self, live: &mut Live, owner: &Borrower) -> Res<()> {
        let to = owner.collateral.account;
        let due = self.state(live).await?.leftover_claimable;
        let had = self.s.collateral(live, to).await?;
        let claim = sdk::plan_claim_leftover(self.d, (self.position, to), self.position, 0)?;
        live.run("engine: ClaimLeftover", &claim).await?;
        check(
            self.s.collateral(live, to).await?.checked_sub(had) == Some(due),
            "the owner holds the leftover",
        )?;
        check(self.vault(live).await? == 0, "the auction's vault is empty")
    }
}
