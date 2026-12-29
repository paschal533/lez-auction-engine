//! The command line. An account argument is a base58 id or a name from the wallet. The options keep
//! the names of the v0.2.4 tool.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "auction-cli",
    version,
    about = "Reads, quotes and sends to the 0.4 auction engine through the auction_engine core module"
)]
pub struct Cli {
    /// The `logosctl` program.
    #[arg(long, global = true, env = "LOGOSCTL", default_value = "logosctl")]
    pub logosctl: PathBuf,
    /// The session directory of the Logos daemon [default: logosctl's own, ~/.logosctl].
    #[arg(long, global = true, env = "LOGOSCTL_CONFIG_DIR")]
    pub session: Option<PathBuf>,
    /// Deployment file: where the engine is and which code it must run.
    #[arg(long, global = true, default_value = "deployment.json")]
    pub deployment: PathBuf,
    /// Engine config account, instead of the deployment file's.
    #[arg(long, global = true)]
    pub config: Option<String>,
    /// Wallet home [default: $LEE_WALLET_HOME_DIR, then ~/.lee/wallet, as the daemon sees them].
    /// A daemon opens one wallet and keeps it, so this counts only for its first command.
    #[arg(long, global = true, env = "LEE_WALLET_HOME_DIR")]
    pub wallet_home: Option<PathBuf>,
    /// Directory for the scan and the in-flight locks.
    #[arg(long, global = true, default_value = ".auction-cli")]
    pub state_dir: PathBuf,
    /// The account that pays the fees [default: the account that acts].
    #[arg(long, global = true)]
    pub payer: Option<String>,
    /// Blocks after which a transaction that no block lists counts as dropped.
    #[arg(long, global = true, default_value_t = 5, value_parser = clap::value_parser!(u32).range(1..))]
    pub drop_after_blocks: u32,
    /// Print the module's own replies, one JSON value a line.
    #[arg(long, global = true)]
    pub json: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    #[command(flatten)]
    Read(Read),
    #[command(flatten)]
    Send(Send),
}

/// Commands that sign nothing, except `watch --observe-with`.
#[derive(Debug, Subcommand)]
pub enum Read {
    /// The engine, its host and price, its books and the live system auctions.
    Config,
    /// The wallet's accounts and what they hold.
    Accounts,
    /// Live auctions, and settled ones with --all. Reads new blocks first.
    ListAuctions {
        #[arg(long)]
        all: bool,
    },
    /// Positions with debt, the least safe first. Reads new blocks first.
    ListAtRisk {
        /// Every position, not only the ones that can be liquidated.
        #[arg(long)]
        all: bool,
    },
    /// Read the blocks since the last time, without listing anything.
    Rescan,
    /// List the live auctions again and again.
    Watch {
        #[arg(long, default_value_t = 15_000)]
        interval_ms: u64,
        /// Rounds before it ends [default: until it is interrupted].
        #[arg(long)]
        iterations: Option<u32>,
        /// Send observe-feed from this account first in every round.
        #[arg(long)]
        observe_with: Option<String>,
    },
    /// What liquidating a position would do now.
    QuoteLiquidation {
        #[arg(long)]
        position: String,
    },
    /// What a bid would get now.
    QuoteBid {
        #[arg(long)]
        auction: String,
        #[arg(long)]
        coin_in_max: u128,
        #[command(flatten)]
        slippage: Slippage,
    },
    /// What buying from the surplus auction would cost now.
    QuoteTakeSurplus(QuoteTake),
    /// What paying into the debt auction would get now.
    QuoteTakeDebt(QuoteTake),
    /// Follow a transaction that an interrupted command had sent.
    Follow {
        /// The id the command printed, such as tx3.
        id: String,
    },
}

/// Commands that sign and send.
#[derive(Debug, Subcommand)]
pub enum Send {
    /// Liquidate a position. The keeper signs and is paid the reward.
    Liquidate {
        #[arg(long)]
        position: String,
        #[arg(long)]
        keeper: String,
    },
    /// Bid. The stablecoin account signs and pays; the collateral account is paid.
    Bid {
        #[arg(long)]
        auction: String,
        #[arg(long)]
        coin_in_max: u128,
        #[arg(long)]
        bidder_stable: String,
        #[arg(long)]
        bidder_collateral: String,
        #[command(flatten)]
        slippage: Slippage,
        /// The least collateral to accept, instead of the one --slippage-bps gives.
        #[arg(long)]
        min_out: Option<u128>,
    },
    /// Claim what an ended auction left over. The position's owner signs.
    ClaimLeftover {
        #[arg(long)]
        owner: String,
        /// The account to pay [default: the owner's own].
        #[arg(long)]
        owner_holding: Option<String>,
        #[arg(long)]
        auction: String,
    },
    /// End an auction that has nothing left to sell.
    SettleEmpty {
        #[arg(long)]
        auction: String,
        #[command(flatten)]
        caller: Caller,
    },
    /// Record the price for the engine's average and its pause clock.
    ObserveFeed(Caller),
    /// Pay debt without backing from the engine's buffer.
    SettleDebt {
        /// [default: as much as the buffer covers]
        #[arg(long)]
        amount: Option<u128>,
        #[command(flatten)]
        caller: Caller,
    },
    /// Have the engine judge its own debt. It can stop new debt at the stablecoin.
    CheckSolvency(Caller),
    /// Start a surplus auction.
    StartSurplus(Caller),
    /// Buy from the surplus auction: pay protocol tokens, get stablecoin.
    TakeSurplus(Take),
    /// Close the surplus auction once its time is up.
    CloseSurplus(Caller),
    /// Start a debt auction.
    StartDebt(Caller),
    /// Pay into the debt auction: pay stablecoin, get new protocol tokens.
    TakeDebt(Take),
    /// Close the debt auction once its time is up.
    CloseDebt(Caller),
    /// Local test networks only.
    #[command(subcommand)]
    Dev(Dev),
}

#[derive(Debug, Subcommand)]
pub enum Dev {
    /// Move test tokens.
    TokenTransfer {
        #[arg(long)]
        from: String,
        #[arg(long)]
        to: String,
        #[arg(long)]
        amount: u128,
    },
    /// Publish a price, in units of 1e27 collateral a coin.
    OraclePublish {
        #[arg(long)]
        price: u128,
        #[command(flatten)]
        caller: Caller,
    },
    /// Switch the protocol token off, so that a debt auction can't start.
    DisableProtocolToken {
        #[arg(long)]
        admin: String,
    },
}

#[derive(Debug, Args)]
pub struct Slippage {
    /// How much worse than the quote is still fine, in hundredths of a percent.
    #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(u32).range(0..10_000))]
    pub slippage_bps: u32,
}

#[derive(Debug, Args)]
pub struct QuoteTake {
    /// Stablecoin.
    #[arg(long)]
    pub amount: u128,
    #[command(flatten)]
    pub slippage: Slippage,
}

#[derive(Debug, Args)]
pub struct Take {
    /// Signs and pays.
    #[arg(long)]
    pub payer_account: String,
    /// Is paid.
    #[arg(long)]
    pub receiver: String,
    /// Stablecoin.
    #[arg(long)]
    pub amount: u128,
    #[command(flatten)]
    pub slippage: Slippage,
}

/// Anyone can send these; the account pays the fee unless --payer names another.
#[derive(Debug, Args)]
pub struct Caller {
    #[arg(long)]
    pub caller: String,
}
