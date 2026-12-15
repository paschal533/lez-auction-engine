//! A read-only probe of a LEZ sequencer (spike S12). It builds no wallet, needs no `PAYER` and
//! calls only read RPC methods (`getLastBlockId`, `getBlockRange`, `getZoneId`, `getFeeState`,
//! `getAccount`): nothing is sent.
//!
//! Environment: `SEQUENCER_URL` (default `http://127.0.0.1:3040`); optional `PROGRAMS`, a
//! comma-separated list of program (loader header) account ids whose image ids to read back;
//! optional `PRINT_LOCAL_IMAGE_IDS=1`, which also prints the local guests' image ids (nothing is read
//! from the node for them).
//!
//! Output, one fact per line on stdout, in this order (a script parses these; the prefixes are a
//! contract). Every form a line can take:
//!
//! ```text
//! head <block>                                 (no unknown form: if the head is unreadable the probe exits non-zero)
//! zone <hex> | zone unknown
//! block1 <hash hex> | block1 unknown
//! gaps n=<n> min=<ms> p50=<ms> max=<ms> | gaps unknown
//!                                              (gaps between block timestamps over the last 40 blocks, from block 2;
//!                                              p50 is the upper median for an even count)
//! base_fee <n> | base_fee unknown              (the execution base fee per cycle)
//! clock <account id>                           (always printed: our clock account, whatever the node holds there)
//! program <id> image <hex>                     (one line per id in PROGRAMS, a loader header was read)
//! program <id> image missing                   (the id is a valid account but holds no program header)
//! program <raw> image unknown                  (the id did not parse, or the read failed)
//! local <name> image <hex>                     (only with PRINT_LOCAL_IMAGE_IDS=1, after the program lines: one
//!                                              line per guest a run deploys, token oracle mock_host relay engine,
//!                                              the image id the `methods` crate reports, hex of its eight
//!                                              words each little-endian, as the program lines print it)
//! ```
//!
//! A consumer must treat any `unknown` as "fact not established", not as a value. `PROGRAMS` ids
//! may carry a leading `Public/`, which is stripped (the line then shows the stripped form).
//! The reason for each `unknown` goes to stderr, which also carries side notes (the clock
//! account's state, the storage base fee, the node's program names). The exit code is non-zero
//! only if the node cannot be reached at all.

use std::{env, process::ExitCode, str::FromStr};

use borsh::BorshDeserialize;
use clock_core::ClockAccountData;
use lee::AccountId;
use lee_core::program::{PROGRAM_LOADER_ACCOUNT_ID, ProgramHeader};
use sdk::{
    scan::{BlockSource, BlockSummary},
    session::{Res, clock},
};
use sequencer_service_rpc::{RpcClient as _, SequencerClient, SequencerClientBuilder};

const DEFAULT_URL: &str = "http://127.0.0.1:3040";
/// How many of the newest blocks the gap statistics cover.
const GAP_WINDOW: u64 = 40;
/// The first block stamped with the wall clock (block 1 is genesis).
const FIRST_TIMED_BLOCK: u64 = 2;
/// The loader's tag byte for a header (`LoaderEntry::Header`); a segment is tag 1.
const LOADER_HEADER_TAG: u8 = 0;

/// The hex of an image id's eight words, each little-endian (what the loader header's id prints as).
fn image_id_hex(id: &[u32; 8]) -> String {
    let raw: Vec<u8> = id.iter().flat_map(|word| word.to_le_bytes()).collect();
    hex(&raw)
}

/// Lower-case hex of `bytes`.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The gaps between consecutive block timestamps, ms, sorted ascending.
fn sorted_gaps(blocks: &[BlockSummary]) -> Vec<u64> {
    let mut gaps: Vec<u64> = blocks
        .windows(2)
        .filter_map(|w| match w {
            [a, b] => Some(b.timestamp_ms.saturating_sub(a.timestamp_ms)),
            _ => None,
        })
        .collect();
    gaps.sort_unstable();
    gaps
}

/// `gaps n=.. min=.. p50=.. max=..`, or `None` for fewer than one gap. `gaps` is sorted.
fn gaps_line(gaps: &[u64]) -> Option<String> {
    let min = gaps.first()?;
    let max = gaps.last()?;
    // For an even count this is the upper of the two middle gaps.
    let p50 = gaps.get(gaps.len() / 2)?;
    Some(format!(
        "gaps n={} min={min} p50={p50} max={max}",
        gaps.len()
    ))
}

/// The image id of the program whose loader header is at `id`, hex of the eight words
/// little-endian, or `None` if the account holds no header.
async fn image_hex(client: &SequencerClient, id: AccountId) -> Res<Option<String>> {
    let Some(account) = client.get_account(id).await? else {
        return Ok(None);
    };
    let Some(state) = account.data.actor_states.get(&PROGRAM_LOADER_ACCOUNT_ID) else {
        return Ok(None);
    };
    let bytes = state.to_vec();
    let Some((&tag, body)) = bytes.split_first() else {
        return Ok(None);
    };
    if tag != LOADER_HEADER_TAG {
        return Ok(None);
    }
    let header = ProgramHeader::try_from_slice(body)?;
    Ok(Some(image_id_hex(&header.image_id)))
}

/// `head`, `zone`, `block1`, `gaps`, `base_fee`, `clock`. Fails only if the head is unreadable.
async fn probe_chain(client: &SequencerClient) -> Res<()> {
    let head = client.get_last_block_id().await?;
    println!("head {head}");
    match client.get_zone_id().await {
        Ok(zone) => println!("zone {}", hex(&zone.0)),
        Err(err) => {
            println!("zone unknown");
            eprintln!("getZoneId: {err}");
        }
    }
    match client.blocks(1, 1).await {
        Ok(blocks) => match blocks.first() {
            Some(block) => println!("block1 {}", hex(&block.hash)),
            None => {
                println!("block1 unknown");
                eprintln!("getBlockRange 1..=1: no block 1");
            }
        },
        Err(err) => {
            println!("block1 unknown");
            eprintln!("{err}");
        }
    }
    // Block 1 is genesis, whose timestamp is not a wall-clock time; gaps start at block 2.
    let first = head
        .saturating_sub(GAP_WINDOW.saturating_sub(1))
        .max(FIRST_TIMED_BLOCK);
    let line = match client.blocks(first, head).await {
        Ok(blocks) => gaps_line(&sorted_gaps(&blocks)),
        Err(err) => {
            eprintln!("{err}");
            None
        }
    };
    println!("{}", line.unwrap_or_else(|| "gaps unknown".to_owned()));
    match client.get_fee_state().await {
        Ok(fee) => {
            println!("base_fee {}", fee.base_fee_exec);
            eprintln!(
                "fee state at height {}: exec {} (next {}..={}), storage {} (next {}..={}), max gas exec {} storage {}",
                fee.height,
                fee.base_fee_exec,
                fee.next_base_fee_exec_floor,
                fee.next_base_fee_exec_ceiling,
                fee.base_fee_stor,
                fee.next_base_fee_stor_floor,
                fee.next_base_fee_stor_ceiling,
                fee.max_gas_exec,
                fee.max_gas_stor
            );
        }
        Err(err) => {
            println!("base_fee unknown");
            eprintln!("getFeeState: {err}");
        }
    }
    Ok(())
}

/// `clock <id>`: the account our `Init` is given, plus a stderr note on what the node holds there.
async fn probe_clock(client: &SequencerClient) {
    let actor = clock();
    println!("clock {}", actor.account_id);
    match client.get_account(actor.account_id).await {
        Ok(Some(account)) => match account.data.actor_states.get(&actor.program_account_id) {
            Some(state) => eprintln!(
                "clock account holds clock state, timestamp {} ms",
                ClockAccountData::from_bytes(state).timestamp
            ),
            None => eprintln!("clock account exists but holds no state of the clock program"),
        },
        Ok(None) => eprintln!("clock account is absent on the node"),
        Err(err) => eprintln!("getAccount (clock): {err}"),
    }
}

/// One `program <id> image ...` line per id in `PROGRAMS`.
async fn probe_programs(client: &SequencerClient, list: &str) {
    for raw in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let raw = raw.trim_start_matches("Public/");
        let Ok(id) = AccountId::from_str(raw) else {
            println!("program {raw} image unknown");
            eprintln!("PROGRAMS entry {raw} is not an account id");
            continue;
        };
        match image_hex(client, id).await {
            Ok(Some(image)) => println!("program {id} image {image}"),
            Ok(None) => println!("program {id} image missing"),
            Err(err) => {
                println!("program {id} image unknown");
                eprintln!("program {id}: {err}");
            }
        }
    }
}

/// One `local <name> image <hex>` line per guest a run deploys.
fn print_local_image_ids() {
    for (name, id) in harness::image_ids::deployed_guest_image_ids() {
        println!("local {name} image {}", image_id_hex(&id));
    }
}

async fn run() -> Res<()> {
    let url = env::var("SEQUENCER_URL").unwrap_or_else(|_| DEFAULT_URL.into());
    let client = SequencerClientBuilder::default().build(url.as_str())?;
    probe_chain(&client).await?;
    probe_clock(&client).await;
    match client.get_program_ids().await {
        Ok(ids) => eprintln!(
            "node program names: {}",
            ids.keys().cloned().collect::<Vec<_>>().join(", ")
        ),
        Err(err) => eprintln!("getProgramIds: {err}"),
    }
    if let Ok(list) = env::var("PROGRAMS") {
        probe_programs(&client, &list).await;
    }
    if env::var("PRINT_LOCAL_IMAGE_IDS").is_ok_and(|v| v == "1") {
        print_local_image_ids();
    }
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("the node cannot be reached: {err}");
            ExitCode::FAILURE
        }
    }
}
