//! The bidder's notes and witnesses: the latest state of each private account of the key set that
//! a proof of this session wrote (read back from that proof's own encrypted notes once its
//! transaction is in a block), and the witness each of a plan's private accounts needs.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use lee::{Account, AccountId, signature::PublicAccountSecret};
use lee_core::{
    Commitment, CommitmentSetDigest, EncryptionScheme, FeeFallback, MembershipProof,
    NullifierWitness, PrivacyPreservingCircuitOutput, PrivateAction, PrivateWitness, RegularKey,
    WitnessKind,
};
use token_core::Holding;

use super::PrivateSecrets;
use crate::{SdkError, private::PrivateAccount};

/// The latest known state of each private account of one key set. `Debug` prints only how many.
#[derive(Default, Clone)]
pub struct Notes {
    latest: BTreeMap<AccountId, Account>,
}

impl fmt::Debug for Notes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Notes")
            .field("accounts", &self.latest.len())
            .finish()
    }
}

impl Notes {
    /// The latest state of the private account at `address`, if a proof of this session wrote it.
    #[must_use]
    pub fn account(&self, address: AccountId) -> Option<&Account> {
        self.latest.get(&address)
    }

    /// The native balance of the private account at `address`; zero if no note names it.
    ///
    /// # Errors
    /// [`SdkError::MissingState`] if its native state is not a balance.
    pub fn native(&self, address: AccountId) -> Result<u128, SdkError> {
        self.latest.get(&address).map_or(Ok(0), |account| {
            account
                .data
                .native_balance()
                .map_err(|_| SdkError::MissingState("a private native balance".to_owned()))
        })
    }

    /// The token holding at `address` under the token program `token`, if a note names it.
    ///
    /// # Errors
    /// [`SdkError::MissingState`] if the account holds a token state that is not a holding.
    pub fn holding(
        &self,
        address: AccountId,
        token: AccountId,
    ) -> Result<Option<Holding>, SdkError> {
        let Some(state) = self
            .latest
            .get(&address)
            .and_then(|account| account.data.actor_states.get(&token))
        else {
            return Ok(None);
        };
        Holding::decode(state.as_ref())
            .map(Some)
            .ok_or_else(|| SdkError::MissingState("a private holding".to_owned()))
    }

    /// The commitments of the accounts among `addresses` that have a note: the pre-states a proof
    /// spends, whose membership proofs it needs.
    pub(super) fn commitments(&self, addresses: &[AccountId]) -> Vec<Commitment> {
        addresses
            .iter()
            .filter_map(|address| {
                self.latest
                    .get(address)
                    .map(|account| Commitment::new(address, account))
            })
            .collect()
    }

    /// Takes in the notes `output` carries for `addresses`, decrypted with `secrets`: called once
    /// the transaction is in a block.
    ///
    /// # Errors
    /// [`SdkError::MissingState`] if the output carries no note of one of `addresses` that the key
    /// set opens; nothing is recorded then.
    pub(super) fn record(
        &mut self,
        output: &PrivacyPreservingCircuitOutput,
        secrets: &PrivateSecrets,
        addresses: &[AccountId],
    ) -> Result<(), SdkError> {
        let commitments = output.execution.commitments();
        let opened: Vec<(Commitment, Account)> = output
            .execution
            .private_actions
            .iter()
            .filter_map(|action| {
                let note = &action.encrypted_post_state;
                let secret = secrets.decapsulate(&note.epk)?;
                commitments.iter().find_map(|commitment| {
                    EncryptionScheme::decrypt(&note.ciphertext, &secret, commitment)
                        .map(|(_, account)| (*commitment, account))
                })
            })
            .collect();
        let mut latest = self.latest.clone();
        for address in addresses {
            let (_, account) = opened
                .iter()
                .find(|(commitment, account)| Commitment::new(address, account) == *commitment)
                .ok_or_else(|| {
                    SdkError::MissingState("a proof carries no note the key set opens".to_owned())
                })?;
            latest.insert(*address, account.clone());
        }
        self.latest = latest;
        Ok(())
    }

    /// Takes in the note of `fallback`, the fee fallback a reverted transaction settled to: the
    /// in-proof payer's nullifier is spent and its state less the fee is written (LEZ v0.4.1
    /// `settle_private_transaction`), so the payer's next witness must spend this note. `actions`
    /// are the proof's private actions (the fallback's note is under the ephemeral key of the one
    /// that spends the same nullifier).
    ///
    /// # Errors
    /// [`SdkError::MissingState`] if the fallback spends no action of the proof, or its note is not
    /// one of `addresses` that the key set opens; nothing is recorded then.
    pub(super) fn record_fallback(
        &mut self,
        actions: &[PrivateAction],
        fallback: &FeeFallback,
        secrets: &PrivateSecrets,
        addresses: &[AccountId],
    ) -> Result<(), SdkError> {
        let (address, account) = fallback_note(actions, fallback, secrets, addresses)?;
        let mut latest = self.latest.clone();
        latest.insert(address, account);
        self.latest = latest;
        Ok(())
    }
}

/// The address and state of a fee fallback's note, opened with `secrets`.
fn fallback_note(
    actions: &[PrivateAction],
    fallback: &FeeFallback,
    secrets: &PrivateSecrets,
    addresses: &[AccountId],
) -> Result<(AccountId, Account), SdkError> {
    let action = fallback.action(actions).ok_or_else(|| {
        SdkError::MissingState("the fee fallback spends no action of the proof".to_owned())
    })?;
    let note = &action.encrypted_post_state;
    let (_, account) = secrets
        .decapsulate(&note.epk)
        .and_then(|secret| {
            EncryptionScheme::decrypt_fee_fallback(&note.ciphertext, &secret, &fallback.commitment)
        })
        .ok_or_else(|| {
            SdkError::MissingState("the key set does not open the fee fallback's note".to_owned())
        })?;
    let address = addresses
        .iter()
        .copied()
        .find(|address| Commitment::new(address, &account) == fallback.commitment)
        .ok_or_else(|| {
            SdkError::MissingState("the fee fallback's note is not the plan's".to_owned())
        })?;
    Ok((address, account))
}

/// The address of a plan's private account.
pub(super) const fn address(account: &PrivateAccount) -> AccountId {
    match account {
        PrivateAccount::Regular { account, .. } => *account,
        PrivateAccount::Holding { address, .. } => *address,
    }
}

/// The witness of the plan's private `account`, held by `secrets`: spending its latest note with
/// that note's membership proof (from `proofs`), or creating it under the commitment `root`.
/// Every witness draws a fresh random seed (a repeated seed would give two spends of one note
/// the same ephemeral key).
///
/// # Errors
/// [`SdkError::MissingState`] if the key set does not hold the account, or a note has no
/// membership proof yet.
pub(super) fn witness(
    account: &PrivateAccount,
    secrets: &PrivateSecrets,
    notes: &Notes,
    proofs: &[(Commitment, MembershipProof)],
    root: CommitmentSetDigest,
) -> Result<PrivateWitness, SdkError> {
    let keys = secrets.keys();
    let p = keys.account();
    let (kind, openings, signer_programs): (WitnessKind, &Vec<[u8; 32]>, BTreeSet<AccountId>) =
        match account {
            PrivateAccount::Regular {
                account,
                signer_programs,
                openings,
            } => {
                if *account != p {
                    return Err(SdkError::MissingState(
                        "a regular private account the key set does not hold".to_owned(),
                    ));
                }
                let kind = WitnessKind::Regular(RegularKey::Authorized(secrets.ask()));
                (kind, openings, signer_programs.iter().copied().collect())
            }
            PrivateAccount::Holding {
                holder,
                binding,
                openings,
                ..
            } => {
                if *holder != p {
                    return Err(SdkError::MissingState(
                        "a private holding the key set does not hold".to_owned(),
                    ));
                }
                let kind = WitnessKind::Pda {
                    nsk: secrets.nsk(),
                    binding: *binding,
                };
                (kind, openings, BTreeSet::new())
            }
        };
    let at = address(account);
    let nullifier = match notes.account(at) {
        None => NullifierWitness::Init {
            commitment_root: root,
        },
        Some(pre) => {
            let commitment = Commitment::new(&at, pre);
            let membership_proof = proofs
                .iter()
                .find(|(known, _)| *known == commitment)
                .map(|(_, proof)| proof.clone())
                .ok_or_else(|| {
                    SdkError::MissingState("a private note is not in state yet".to_owned())
                })?;
            NullifierWitness::Update {
                account: pre.clone(),
                membership_proof,
            }
        }
    };
    Ok(PrivateWitness {
        vpk: keys.vpk,
        random_seed: *PublicAccountSecret::new_os_random().value(),
        kind,
        nullifier,
        address_openings: openings.iter().copied().collect(),
        signer_programs,
    })
}

#[cfg(test)]
mod tests {
    use lee::Account;
    use lee_core::{
        AuthorizationSecretKey, Commitment, EncryptedNote, EncryptionScheme, FeeFallback,
        Nullifier, PrivateAccountKind, PrivateAction, SharedSecretKey,
    };

    use super::{Notes, PrivateSecrets};

    /// What the payer's private action and its fee fallback carry, for a key set whose regular
    /// account held 1,000 and paid a fee of 100: the main note (the proven post-state, 400) and the
    /// fallback's note (900), both under the action's ephemeral key.
    struct Fixture {
        secrets: PrivateSecrets,
        actions: Vec<PrivateAction>,
        fallback: FeeFallback,
    }

    fn fixture(fallback_under_main_key: bool) -> Fixture {
        let secrets = PrivateSecrets::new(AuthorizationSecretKey([7; 32]), [1; 32], [2; 32]);
        let p = secrets.keys().account();
        let (shared, epk) = SharedSecretKey::encapsulate(&secrets.keys().vpk);
        let (main, after_fee) = (Account::funded(400), Account::funded(900));
        let (main_commitment, commitment) =
            (Commitment::new(&p, &main), Commitment::new(&p, &after_fee));
        let kind = PrivateAccountKind::Regular;
        let encrypt = if fallback_under_main_key {
            EncryptionScheme::encrypt
        } else {
            EncryptionScheme::encrypt_fee_fallback
        };
        let nullifier = Nullifier::for_dummy(&[3; 32]);
        let action = PrivateAction {
            nullifier,
            root: [0; 32],
            commitment: main_commitment,
            encrypted_post_state: EncryptedNote {
                ciphertext: EncryptionScheme::encrypt(
                    &main,
                    &kind,
                    &shared,
                    &main_commitment,
                    None,
                ),
                epk,
            },
        };
        let fallback = FeeFallback {
            nullifier,
            commitment,
            ciphertext: encrypt(&after_fee, &kind, &shared, &commitment, None),
            ..FeeFallback::default()
        };
        Fixture {
            secrets,
            actions: vec![action],
            fallback,
        }
    }

    #[test]
    fn a_reverted_transaction_leaves_the_fee_fallbacks_note() {
        let f = fixture(false);
        let p = f.secrets.keys().account();
        let mut notes = Notes::default();
        notes
            .record_fallback(&f.actions, &f.fallback, &f.secrets, &[p])
            .expect("the fallback's note opens");
        assert_eq!(notes.native(p).expect("a native balance"), 900);
    }

    #[test]
    fn a_note_under_the_main_key_is_not_the_fallbacks() {
        let f = fixture(true);
        let p = f.secrets.keys().account();
        let mut notes = Notes::default();
        assert!(
            notes
                .record_fallback(&f.actions, &f.fallback, &f.secrets, &[p])
                .is_err()
        );
        assert!(notes.account(p).is_none(), "nothing is recorded");
    }

    #[test]
    fn a_fallback_that_spends_no_action_of_the_proof_is_refused() {
        let f = fixture(false);
        let p = f.secrets.keys().account();
        let mut notes = Notes::default();
        let stray = FeeFallback {
            nullifier: Nullifier::for_dummy(&[4; 32]),
            ..f.fallback.clone()
        };
        assert!(
            notes
                .record_fallback(&f.actions, &stray, &f.secrets, &[p])
                .is_err()
        );
        assert!(notes.account(p).is_none(), "nothing is recorded");
    }

    #[test]
    fn a_fallback_note_of_another_address_is_refused() {
        let f = fixture(false);
        let other = lee::AccountId::new([9; 32]);
        let mut notes = Notes::default();
        assert!(
            notes
                .record_fallback(&f.actions, &f.fallback, &f.secrets, &[other])
                .is_err()
        );
    }
}
