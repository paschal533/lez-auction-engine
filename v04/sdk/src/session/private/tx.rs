//! A proven plan as a transaction: its public signers at their nonces, the zone-bound signed
//! message with its fee, the bytes settlement charges for it, and the native credits it carries
//! into the fee inbox.

use common::transaction::LeeTransaction;
use lee::{
    AccountId, Actor, BoundaryStep, FeeDeclaration, PrivacyPreservingTransaction, native_token,
    privacy_preserving_transaction::{Message, WitnessSet, circuit::Proof},
    signature::{PublicAccountSecret, Signer, public_account_id},
};
use lee_core::{PrivacyPreservingCircuitOutput, account::Nonce, signing_key::KeyType};
use sequencer_service_rpc::{RpcClient as _, SequencerClient};

use super::fee_inbox;
use crate::{SdkError, live::Wallet, private::PrivatePlan};

pub(super) async fn zone(wallet: &Wallet) -> Result<[u8; 32], SdkError> {
    wallet
        .zone()
        .await
        .map_err(|err| SdkError::Rpc(format!("zone: {err}")))
}

/// One public signer of a plan: its key, its nonce now and the type of its current key.
pub(super) struct Signing {
    account: AccountId,
    key: PublicAccountSecret,
    nonce: Nonce,
    current: KeyType,
}

/// The plan's signers at their current nonces and key types; `signer` must be the key of exactly
/// the plan's signers.
pub(super) async fn signing(
    client: &SequencerClient,
    wallet: &Wallet,
    plan: &PrivatePlan,
    signer: Option<&PublicAccountSecret>,
) -> Result<Vec<Signing>, SdkError> {
    let keys: Vec<&PublicAccountSecret> = signer.into_iter().collect();
    let accounts: Vec<AccountId> = keys.iter().map(|key| public_account_id(key)).collect();
    if accounts != plan.signers {
        return Err(SdkError::WouldRevert(
            "the key given is not the key of the plan's signers".to_owned(),
        ));
    }
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let nonces = client
        .get_accounts_nonces(accounts.clone())
        .await
        .map_err(|err| SdkError::Rpc(format!("getAccountsNonces: {err}")))?;
    if nonces.len() != accounts.len() {
        return Err(SdkError::Rpc(
            "getAccountsNonces returned a nonce per signer".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity(keys.len());
    for ((account, key), nonce) in accounts.into_iter().zip(keys).zip(nonces) {
        let current = wallet
            .current_key_type(account)
            .await
            .map_err(|err| SdkError::Rpc(format!("key type of {account}: {err}")))?;
        out.push(Signing {
            account,
            key: key.clone(),
            nonce,
            current,
        });
    }
    Ok(out)
}

/// The transaction of a proven `output`, with `declared` as its fee, signed for `zone` by every
/// one of `signing` at its nonce, each rotating to a Schnorr key as the SDK's public sends do.
pub(super) fn assemble(
    plan: &PrivatePlan,
    signing: &[Signing],
    output: PrivacyPreservingCircuitOutput,
    declared: Option<FeeDeclaration>,
    proof: Proof,
    zone: &[u8; 32],
) -> PrivacyPreservingTransaction {
    let nonces = signing.iter().map(|s| (s.account, s.nonce)).collect();
    let message = Message {
        admission_evidence: plan.evidence.clone(),
        fee: declared,
        ..Message::from_circuit_output(nonces, output)
    };
    let signers: Vec<Signer> = signing
        .iter()
        .map(|s| Signer::new(&s.key, s.nonce, s.current, KeyType::Schnorr))
        .collect();
    let witness = WitnessSet::sign(&message, proof, zone, &signers);
    PrivacyPreservingTransaction::new(message, witness)
}

/// The storage gas settlement charges `tx`: its size with the proof counted at the fixed size.
pub(super) fn charged_bytes(tx: PrivacyPreservingTransaction) -> Result<u64, SdkError> {
    LeeTransaction::PrivacyPreserving(tx)
        .charged_bytes()
        .map_err(|err| SdkError::Encode(err.to_string()))
}

/// The native credits `tx` carries across its boundary into the fee inbox.
pub(super) fn inbox_credits(tx: &PrivacyPreservingTransaction) -> Result<Vec<u128>, SdkError> {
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
            match borsh::from_slice::<native_token::Message>(&delivery.envelope.message) {
                Ok(native_token::Message::Credit(amount)) => Ok(amount),
                Ok(native_token::Message::Transfer { .. } | native_token::Message::ReadState)
                | Err(_) => Err(SdkError::WouldRevert(
                    "a crossing into the fee inbox that is not a native credit".to_owned(),
                )),
            }
        })
        .collect()
}
