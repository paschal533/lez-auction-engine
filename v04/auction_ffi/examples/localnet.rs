//! Sets up a local network the clients can be used on, and leaves it running: the engine with its
//! protocol token, a price, three positions and accounts with money in them. Run by the `clients`
//! stage of `v04/scripts/e2e.sh`, with the environment of the SDK's `slice` example, on a chain at
//! least two blocks long.
//!
//! Writes three files into the directory `CLIENTS_DIR` names:
//! - `deployment.json`, the file the clients read;
//! - `positions.json`, the three positions by their owner's name;
//! - `accounts.tsv`, a name and a secret on each line, for the wallet to import. The secrets derive
//!   from `RUN_TAG`, so anyone can work them out: they are for a local network and nothing else.
//!
//! At the first price only `carol`, whose collateral is nearly gone, can be liquidated. `alice` can
//! once the price is [`UNSAFE_PRICE_RAY`]; `bob` cannot.

use std::{
    collections::BTreeMap,
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use auction_engine_params::args::{CollateralArgs, EngineParamsArgs};
use auction_ffi::{
    deployment::{Deployment as DeploymentFile, Program, image_id_hex},
    id::Id,
};
use engine_core::msg::ProtocolGenesis;
use lee::AccountId;
use sdk::{
    Deployment, InitArgs,
    scan::{ANCHOR_BLOCK, BlockSource as _},
    session::{Live, Programs, RAY, REDEMPTION_PRICE_RAY, Res, Setup, clock, print_summary},
};

const SALT: u64 = 1;
/// Collateral per coin. Inside the price band around [`REDEMPTION_PRICE_RAY`], as the next one is.
const FIRST_PRICE_RAY: u128 = RAY * 45 / 100;
const UNSAFE_PRICE_RAY: u128 = REDEMPTION_PRICE_RAY;
/// Name, collateral and debt. The host asks for 200 %.
const POSITIONS: [(&str, u128, u128); 3] = [
    ("alice-coll", 500_000, 520_000),
    ("bob-coll", 1_000_000, 400_000),
    ("carol-coll", 3, 10_000),
];
/// Accounts that hold stablecoin, and how much.
const STABLE: [(&str, u128); 2] = [("bidder-stable", 1_000_000), ("taker-stable", 20_000)];
/// The protocol token's first supply, all of it `taker-protocol`'s.
const PROTOCOL_SUPPLY: u128 = 10_000;
/// Every account the wallet gets. The end of a name says which token the account holds, as the
/// clients' account list reads it (`auction_ffi::accounts`). `bidder-coll` is left unopened on
/// purpose: a client's first bid has to open it.
const ACCOUNTS: [&str; 9] = [
    "admin",
    "alice-coll",
    "bob-coll",
    "carol-coll",
    "keeper-coll",
    "bidder-stable",
    "bidder-coll",
    "taker-protocol",
    "taker-stable",
];

async fn engine_up(live: &mut Live, s: &Setup, slack_ms: u64) -> Res<Deployment> {
    let admin = live.signer("admin");
    let taker = live.signer("taker-protocol");
    let args = InitArgs {
        salt: SALT,
        params: EngineParamsArgs {
            protocol_token_enabled: true,
            ..EngineParamsArgs::defaults_for_tests()
        },
        host: s.params,
        token: s.p.token,
        stable_def: s.stable_def,
        oracle: s.oracle,
        clock: clock(),
        slack_ms,
        ref_oracle: None,
        protocol_genesis: Some(ProtocolGenesis {
            to: taker.account,
            supply: PROTOCOL_SUPPLY,
        }),
        ext: risk_core::EngineExtArgs::legacy(),
        clock_granularity_ms: live.clock_granularity_ms,
        host_kind: sdk::HostKind::Mock,
    };
    let init = sdk::plan_init(s.p.engine, admin.account, args)?;
    live.run("engine: Init", &init).await?;
    let config = engine_core::actors::config_actor(s.p.engine, admin.account, SALT);
    let snapshot = live.snapshot(&[config.account_id]).await?;
    let d = Deployment::load(&snapshot, s.p.engine, config.account_id)?;
    let set_at = |now_ms| {
        let collateral = CollateralArgs::defaults_for_tests();
        sdk::plan_set_collateral(&d, s.collateral_def, collateral, now_ms)
    };
    live.run_timed("engine: SetCollateral", slack_ms, set_at)
        .await?;
    s.bind(live, d.config).await?;
    Ok(d)
}

async fn positions(live: &mut Live, s: &Setup) -> Res<BTreeMap<String, String>> {
    let mut opened = BTreeMap::new();
    for (name, collateral, debt) in POSITIONS {
        let owner = live.signer(name);
        let position = s.open_position(live, &owner, collateral, debt).await?;
        println!("{name}: position {position}, collateral {collateral}, debt {debt}");
        opened.insert(name.to_owned(), position.to_string());
    }
    for (name, amount) in STABLE {
        let holder = live.signer(name);
        s.ensure_holding(live, &holder, s.stable_def).await?;
        let minter = live.signer(&format!("{name}/position"));
        // Three units of collateral a coin, so that these never show up as positions at risk.
        s.open_position_paying(
            live,
            &minter,
            amount.saturating_mul(3),
            amount,
            holder.account,
        )
        .await?;
    }
    let keeper = live.signer("keeper-coll");
    s.ensure_holding(live, &keeper, s.collateral_def).await?;
    Ok(opened)
}

fn program(name: &str, account: AccountId) -> Res<Program> {
    let id = harness::image_ids::deployed_guest_image_ids()
        .into_iter()
        .find_map(|(deployed, id)| (deployed == name).then_some(id))
        .ok_or_else(|| format!("no image id of {name}"))?;
    Ok(Program {
        account: Id(account),
        image_id: Some(image_id_hex(&id)),
    })
}

async fn deployment_file(live: &Live, s: &Setup, d: &Deployment) -> Res<DeploymentFile> {
    let anchor = loop {
        let blocks = live.client.blocks(ANCHOR_BLOCK, ANCHOR_BLOCK).await?;
        if let Some(block) = blocks.first() {
            break hex::encode(block.hash);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    let admin = d.admin;
    Ok(DeploymentFile {
        network: "localnet".into(),
        sequencer_url: env::var("SEQUENCER_URL").unwrap_or_else(|_| "http://127.0.0.1:3040".into()),
        engine: program("engine", s.p.engine)?,
        host: program("mock_host", s.p.host)?,
        token: program("token", s.p.token)?,
        config: Some(Id(d.config.account_id)),
        engine_admin: Some(Id(admin)),
        chain_anchor: Some(anchor),
    })
}

async fn set_up(live: &mut Live, slack_ms: u64, out: &Path) -> Res<()> {
    let first = ("oracle: first price", FIRST_PRICE_RAY);
    let setup = Setup::deploy(live, Programs::from_env()?, first).await?;
    let d = engine_up(live, &setup, slack_ms).await?;
    let positions = positions(live, &setup).await?;
    let file = deployment_file(live, &setup, &d).await?;
    let mut accounts = String::new();
    for name in ACCOUNTS {
        let secret = hex::encode(live.signer(name).key.value());
        writeln!(accounts, "{name}\t{secret}")?;
    }
    fs::create_dir_all(out)?;
    fs::write(out.join("accounts.tsv"), accounts)?;
    let json = serde_json::to_string_pretty(&positions)?;
    fs::write(out.join("positions.json"), json + "\n")?;
    let json = serde_json::to_string_pretty(&file)?;
    fs::write(out.join("deployment.json"), json + "\n")?;
    println!("alice can be liquidated at the price {UNSAFE_PRICE_RAY}");
    Ok(())
}

#[tokio::main]
async fn main() -> Res<()> {
    let out = PathBuf::from(env::var_os("CLIENTS_DIR").ok_or("CLIENTS_DIR is not set")?);
    let slack_ms = sdk::session::slack_ms_from_env()?;
    let tag = env::var("RUN_TAG").unwrap_or_else(|_| "e2e".into());
    let granularity_ms = sdk::session::clock_granularity_ms_from_env()?;
    let mut live = Live::connect(format!("{tag}/clients"), granularity_ms)?;
    let outcome = set_up(&mut live, slack_ms, &out).await;
    print_summary(&live.rows);
    outcome?;
    println!("localnet complete");
    Ok(())
}
