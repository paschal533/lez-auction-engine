//! What the private bid's two live examples share: the wallet's private key sets, a new secret
//! file in the wallet's home, printing a proof's fee, and the checks of the private accounts
//! against the chain.

use std::env;

use common::HashType;
use lee::{AccountId, signature::PublicAccountSecret};
use lee_core::Commitment;
use sdk::{
    Deployment,
    live::Wallet,
    session::{
        Live, Res,
        private::{PrivateSecrets, PrivateSent, Prover},
    },
};
use sequencer_service_rpc::RpcClient as _;
use upstream_token_core::TokenState;

/// 32 bytes from the operating system's randomness.
pub fn fresh() -> [u8; 32] {
    *PublicAccountSecret::new_os_random().value()
}

/// Prints one privacy-preserving transaction: hash, block, cycles, how its fee was paid and the
/// receipt's fee figures.
pub fn print_private(label: &str, sent: &PrivateSent) {
    let fee = sent.declared.map_or_else(
        || format!("in-proof fee {:?}", sent.inbox_credits),
        |fee| format!("gas_limit {} max_fee {}", fee.gas_limit, fee.max_fee),
    );
    let charged = sent.charged.map_or_else(
        || "no receipt".to_owned(),
        |c| {
            format!(
                "gas_exec {} gas_stor {} fee_base {} tip {} refund {}",
                c.gas_exec, c.gas_stor, c.fee_base, c.tip, c.refund
            )
        },
    );
    println!(
        "{label:<26} tx {} block {:>4} cycles {:>9} {fee} | {charged}",
        HashType(sent.hash),
        sent.block,
        sent.cycles
    );
}

/// Where a bid's secret state is saved: a new file in the wallet's home directory, under a name drawn
/// at random, so that no other run or user can predict it.
pub fn state_file() -> Res<std::path::PathBuf> {
    let home = env::var_os("LEE_WALLET_HOME_DIR").ok_or("LEE_WALLET_HOME_DIR is not set")?;
    let name: String = fresh()
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(std::path::Path::new(&home).join(format!("private-bid-{name}.state")))
}

/// Whether proofs are real, for the log.
pub fn proving_mode() -> &'static str {
    match env::var("RISC0_DEV_MODE") {
        Ok(value) if !value.is_empty() && value != "0" && value != "false" => {
            "dev mode (RISC0_DEV_MODE): the circuit and guests execute, no real proof is made"
        }
        Ok(_) | Err(_) => "real proofs",
    }
}

/// The next private key set of the wallet's key tree (deterministic from the stored seed; the new
/// account is not written back to the wallet's storage).
fn key_set(keyring: &mut Wallet) -> Res<PrivateSecrets> {
    let (p, index) = keyring.create_new_account_private(None);
    let chain = keyring
        .storage()
        .key_chain()
        .private_account_key_chain_by_index(&index)
        .ok_or("the wallet holds no key set at the index it created")?;
    let holder = &chain.private_key_holder;
    let secrets = PrivateSecrets::new(
        holder.authorization_secret_key,
        holder.viewing_secret_key.d,
        holder.viewing_secret_key.z,
    );
    if secrets.keys().account() != p {
        return Err("the wallet's key set derives another private account".into());
    }
    Ok(secrets)
}

/// Two private key sets of the wallet's key tree, `P` and `Q`, after the first `used`. The
/// derivation is deterministic, so every example that runs on one wallet names its own.
pub fn key_sets(keyring: &mut Wallet, used: usize) -> Res<[PrivateSecrets; 2]> {
    for _ in 0..used {
        let _skipped = key_set(keyring)?;
    }
    Ok([key_set(keyring)?, key_set(keyring)?])
}

/// The latest notes of `accounts`, as the prover holds them, are in state: each commitment has a
/// membership proof on chain.
pub async fn notes_in_state(live: &Live, prover: &Prover, accounts: &[AccountId]) -> Res<()> {
    let commitments = accounts
        .iter()
        .map(|account| {
            prover
                .notes()
                .account(*account)
                .map(|state| Commitment::new(account, state))
                .ok_or("no note of a private account")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let (paths, _, _) = live
        .client
        .get_proofs_and_root(commitments, Vec::new())
        .await?;
    if paths.len() != accounts.len() || paths.iter().any(Option::is_none) {
        return Err("a private note's commitment is not in state".into());
    }
    Ok(())
}

/// A rescan of the wallet's key chain from genesis to the head, as the wallet syncs: both private
/// accounts are found, with the native balance and the holding the prover has.
pub async fn wallet_sync(
    live: &Live,
    keyring: &Wallet,
    prover: &Prover,
    d: &Deployment,
    accounts: &[AccountId],
) -> Res<()> {
    let tip = live.client.get_last_block_id().await?;
    let poller = keyring.poller();
    let rescanned = keyring
        .storage()
        .key_chain()
        .clone()
        .rescan(tip, poller.poll_block_range(1..=tip))
        .await
        .map_err(|err| format!("the wallet's rescan: {err:#}"))?;
    for account in accounts {
        let found = rescanned
            .private_account(*account)
            .ok_or("the wallet's rescan does not find a private account")?
            .account;
        let holding = found
            .data
            .actor_states
            .get(&d.token)
            .and_then(|state| TokenState::decode(state.as_ref()))
            .and_then(|state| match state {
                TokenState::Holding(holding) => Some(holding),
                TokenState::Definition(_) => None,
            });
        let notes = prover.notes();
        if found.data.native_balance().ok() != Some(notes.native(*account)?)
            || holding != notes.holding(*account, d.token)?
        {
            return Err("the wallet's rescan reads another state for a private account".into());
        }
    }
    Ok(())
}
