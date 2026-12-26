//! The debt and surplus auctions against the patched Logos 0.4 stablecoin, on a live LEZ v0.4.1
//! sequencer. Nothing is donated: the losses and the income both come from liquidations.
//!
//! 1. The engine has a protocol token, all of it with a taker. The market falls to 1.1 collateral
//!    per coin, a position opened at a ratio of 1.1 is liquidated, and its lot raises less than its
//!    debt. The rest is booked as a shortfall.
//! 2. `CheckSolvency` does not freeze the stablecoin, because a debt auction can still cover the
//!    shortfall. The debt auction mints protocol tokens for one lot of coin, which is burnt.
//! 3. The market is back at the redemption price. A larger position is liquidated and its auction
//!    pays a penalty into the engine's buffer. `SettleDebt` burns what is left of the shortfall from
//!    it.
//! 4. The surplus auction sells one lot of the buffer for protocol tokens, which are burnt.
//! 5. `CheckSolvency` again. No debt is left without backing, both auctions are over, the stablecoin
//!    is not frozen, and the protocol supply is what was minted less what was burnt.
//!
//! Each step is checked against the chain when it lands: the coin it burnt left the coin's supply,
//! and nothing else did.
//!
//! Environment: as `examples/logos.rs`.

use auction_engine_params::args::{CollateralArgs, EngineParamsArgs};
use engine_core::{
    msg::ProtocolGenesis,
    state::{AccountingState, AuctionPhase},
    system_state::{DebtAuctionState, SurplusAuctionState, SystemPhase},
};
use sdk::{
    Deployment, Snapshot, TakeArgs,
    session::{Live, Res, Signer, clock_granularity_ms_from_env, print_summary, slack_ms_from_env},
};
use upstream_host_tests::{
    RAY, Setup,
    live::{Borrower, Logos, Lot, Programs, check},
};
use upstream_token_core::TokenState;

/// About 100 % a year, the top of upstream's band.
const FEE_PER_MS: u128 = RAY + 21_965_000_000_000_000;
const THIN_COLLATERAL: u128 = 1_101_000;
const THIN_DEBT: u128 = 1_000_000;
const COLLATERAL: u128 = 9_000_000;
const DEBT: u128 = 3_000_000;
const BIDDER_COLLATERAL: u128 = 60_000_000;
const BIDDER_DEBT: u128 = 6_000_000;
/// The protocol token's first supply, all of it the taker's.
const GENESIS: u128 = 10_000;

/// The engine, its stablecoin and who takes its system auctions.
struct System<'a> {
    s: &'a Logos,
    d: &'a Deployment,
    /// Pays and is paid protocol tokens, on its own account.
    protocol: &'a Signer,
    /// Pays and is paid coin.
    coins: &'a Signer,
    slack_ms: u64,
}

impl System<'_> {
    /// What the system plans read.
    async fn source(&self, live: &Live) -> Res<Snapshot> {
        live.snapshot(&[
            self.d.config.account_id,
            self.d.accounting.account_id,
            self.d.buffer().account_id,
        ])
        .await
    }

    async fn accounting(&self, live: &Live) -> Res<AccountingState> {
        live.state(self.d.accounting, "accounting", AccountingState::decode)
            .await
    }

    async fn buffer(&self, live: &Live) -> Res<u128> {
        self.s.coins(live, self.d.buffer().account_id).await
    }

    async fn protocol_held(&self, live: &Live) -> Res<u128> {
        let holding = self.d.holding(self.protocol.account);
        live.balance(holding, self.d.protocol_def).await
    }

    async fn protocol_supply(&self, live: &Live) -> Res<u128> {
        let definition = self.d.holding(self.d.protocol_def);
        match live
            .state(definition, "protocol definition", TokenState::decode)
            .await?
        {
            TokenState::Definition(definition) => Ok(definition.total_supply),
            TokenState::Holding(_) => Err("the protocol definition is a holding".into()),
        }
    }

    /// `CheckSolvency`, after which the stablecoin must not be frozen.
    async fn check_solvency(&self, live: &mut Live, label: &str) -> Res<()> {
        let source = self.source(live).await?;
        let at = |now_ms| sdk::plan_check_solvency(&source, self.d, now_ms);
        live.run_timed(label, self.slack_ms, at).await?;
        check(
            !self.s.engine_state(live).await?.parameters.is_frozen,
            "the stablecoin is not frozen",
        )
    }

    /// The debt auction: the taker pays one lot of coin and is minted protocol tokens.
    async fn debt_auction(&self, live: &mut Live) -> Res<()> {
        let before = self.accounting(live).await?.unbacked_debt;
        let (supply, held) = (self.s.supply(live).await?, self.protocol_held(live).await?);
        let source = self.source(live).await?;
        let at = |now_ms| sdk::plan_start_debt(&source, self.d, 0, now_ms);
        live.run_timed("engine: StartDebt", self.slack_ms, at)
            .await?;
        let auction = live
            .state(self.d.debt(0), "debt auction", DebtAuctionState::decode)
            .await?;
        let lot = auction.lot_left;
        let at = |now_ms| {
            let take = TakeArgs {
                taker: self.coins.account,
                pay_to: self.protocol.account,
                nonce: 0,
                amount_coin: lot,
                limit: auction.start_amount,
                now_ms,
            };
            sdk::plan_take_debt(self.d, take)
        };
        live.run_timed("engine: TakeDebt (whole)", self.slack_ms, at)
            .await?;
        let after = self.accounting(live).await?;
        let minted = self.protocol_held(live).await?.checked_sub(held);
        check(
            supply.checked_sub(self.s.supply(live).await?) == Some(lot),
            "the lot's coin was burnt",
        )?;
        check(
            before.checked_sub(after.unbacked_debt) == Some(lot),
            "the shortfall fell by the lot",
        )?;
        check(
            minted == Some(after.total_protocol_minted) && minted > Some(0),
            "the taker was minted protocol tokens",
        )?;
        println!("debt auction ok: {lot} coin paid and burnt for {minted:?} protocol tokens");
        Ok(())
    }

    /// The surplus auction: the taker pays protocol tokens for one lot of the buffer.
    async fn surplus_auction(&self, live: &mut Live) -> Res<()> {
        let (buffer, held) = (self.buffer(live).await?, self.protocol_held(live).await?);
        let coins = self.s.coins(live, self.coins.account).await?;
        let source = self.source(live).await?;
        let at = |now_ms| sdk::plan_start_surplus(&source, self.d, 0, now_ms);
        live.run_timed("engine: StartSurplus", self.slack_ms, at)
            .await?;
        let auction = live
            .state(
                self.d.surplus(0),
                "surplus auction",
                SurplusAuctionState::decode,
            )
            .await?;
        let lot = auction.lot_left;
        check(
            buffer.checked_sub(self.buffer(live).await?) == Some(lot),
            "the lot came out of the buffer",
        )?;
        let at = |now_ms| {
            let take = TakeArgs {
                taker: self.protocol.account,
                pay_to: self.coins.account,
                nonce: 0,
                amount_coin: lot,
                limit: held,
                now_ms,
            };
            sdk::plan_take_surplus(self.d, take)
        };
        live.run_timed("engine: TakeSurplus (whole)", self.slack_ms, at)
            .await?;
        let burnt = held.checked_sub(self.protocol_held(live).await?);
        check(
            burnt == Some(self.accounting(live).await?.total_protocol_burned) && burnt > Some(0),
            "the taker's protocol tokens were burnt",
        )?;
        let got = self.s.coins(live, self.coins.account).await?;
        check(
            got.checked_sub(coins) == Some(lot),
            "the taker holds the lot",
        )?;
        println!("surplus auction ok: {lot} coin sold for {burnt:?} protocol tokens, burnt");
        Ok(())
    }
}

/// The scenario, after the fixtures.
async fn scenario(live: &mut Live, sys: &System<'_>, bidder: &Borrower) -> Res<()> {
    let s = sys.s;
    let thin = s
        .open_position(live, "thin", THIN_COLLATERAL, THIN_DEBT)
        .await?;
    let owner = s.open_position(live, "owner", COLLATERAL, DEBT).await?;
    s.set_ratio(live, RAY.saturating_mul(4)).await?;

    s.publish(live, "price: 1.1 per coin", RAY.saturating_mul(11) / 10)
        .await?;
    let lot = Lot {
        s,
        d: sys.d,
        position: thin.key.account,
        bidder,
        slack_ms: sys.slack_ms,
    };
    let opened = lot.liquidate(live, "engine: Liquidate (thin)").await?;
    let sold = lot
        .bid(live, "engine: Bid (thin lot)", opened.amount_to_raise)
        .await?;
    let shortfall = sys.accounting(live).await?.unbacked_debt;
    check(
        sold.phase == AuctionPhase::Settled
            && sold.debt_principal.checked_sub(sold.debt_raised) == Some(shortfall)
            && shortfall > EngineParamsArgs::defaults_for_tests().bad_debt_freeze_threshold,
        "a shortfall above the freeze threshold is booked",
    )?;
    println!("shortfall booked: {shortfall}");
    sys.check_solvency(live, "engine: CheckSolvency (shortfall)")
        .await?;
    sys.debt_auction(live).await?;

    s.publish(live, "price: at redemption", RAY).await?;
    let lot = Lot {
        position: owner.key.account,
        ..lot
    };
    let opened = lot.liquidate(live, "engine: Liquidate").await?;
    let settled = lot
        .bid(live, "engine: Bid (final)", opened.amount_to_raise)
        .await?;
    check(
        sys.buffer(live).await? == settled.penalty_raised,
        "the penalty is in the buffer",
    )?;
    let owed = sys.accounting(live).await?.unbacked_debt;
    let supply = s.supply(live).await?;
    let settle = sdk::plan_settle_debt(&sys.source(live).await?, sys.d, u128::MAX)?;
    live.run("engine: SettleDebt (max)", &settle).await?;
    check(
        sys.accounting(live).await?.unbacked_debt == 0
            && supply.checked_sub(s.supply(live).await?) == Some(owed)
            && settled.penalty_raised.checked_sub(owed) == Some(sys.buffer(live).await?),
        "the buffer paid and burnt the rest of the shortfall",
    )?;
    println!(
        "settled: {owed} of the {} penalty covered the rest of the shortfall",
        settled.penalty_raised
    );
    sys.surplus_auction(live).await?;
    sys.check_solvency(live, "engine: CheckSolvency").await?;
    end_state(live, sys).await
}

async fn end_state(live: &Live, sys: &System<'_>) -> Res<()> {
    let accounting = sys.accounting(live).await?;
    let debt = live
        .state(sys.d.debt(0), "debt auction", DebtAuctionState::decode)
        .await?;
    let surplus = live
        .state(
            sys.d.surplus(0),
            "surplus auction",
            SurplusAuctionState::decode,
        )
        .await?;
    let supply = sys.protocol_supply(live).await?;
    let expected = GENESIS
        .checked_add(accounting.total_protocol_minted)
        .and_then(|sum| sum.checked_sub(accounting.total_protocol_burned));
    check(
        accounting.unbacked_debt == 0
            && !accounting.host_frozen_by_engine
            && debt.phase == SystemPhase::Ended
            && surplus.phase == SystemPhase::Ended,
        "both system auctions ended and nothing is unbacked",
    )?;
    check(
        Some(supply) == expected && sys.protocol_held(live).await? == supply,
        "the protocol supply is what was minted less what was burnt",
    )?;
    println!(
        "system ok: protocol supply {supply} = {GENESIS} + {} - {}, buffer {}",
        accounting.total_protocol_minted,
        accounting.total_protocol_burned,
        sys.buffer(live).await?
    );
    Ok(())
}

async fn run(live: &mut Live, slack_ms: u64) -> Res<()> {
    let setup = Setup {
        fee_per_ms: FEE_PER_MS,
        min_ratio_ray: RAY.saturating_mul(11) / 10,
        ..Setup::default()
    };
    let s = Logos::deploy(live, Programs::from_env()?, setup).await?;
    let protocol = live.signer("taker");
    let params = EngineParamsArgs {
        protocol_token_enabled: true,
        ..EngineParamsArgs::defaults_for_tests()
    };
    let genesis = ProtocolGenesis {
        to: protocol.account,
        supply: GENESIS,
    };
    let args = (params, CollateralArgs::defaults_for_tests());
    let d = s.engine_up(live, 1, args, Some(genesis), slack_ms).await?;
    let bidder = s
        .open_position(live, "bidder", BIDDER_COLLATERAL, BIDDER_DEBT)
        .await?;
    let sys = System {
        s: &s,
        d: &d,
        protocol: &protocol,
        coins: &bidder.coins,
        slack_ms,
    };
    scenario(live, &sys, &bidder).await
}

#[tokio::main]
async fn main() -> Res<()> {
    let slack_ms = slack_ms_from_env()?;
    let tag = std::env::var("RUN_TAG").unwrap_or_else(|_| "e2e".into());
    let granularity_ms = clock_granularity_ms_from_env()?;
    let mut live = Live::connect(format!("{tag}/logos-system"), granularity_ms)?;
    let outcome = run(&mut live, slack_ms).await;
    print_summary(&live.rows);
    outcome?;
    println!("logos_system complete");
    Ok(())
}
