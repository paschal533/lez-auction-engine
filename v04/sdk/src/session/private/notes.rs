//! The bidder's notes and witnesses: the latest state of each private account of its key sets that
//! a proof of this session wrote (read back from that proof's own encrypted notes once its
//! transaction is in a block), and the witness each of a plan's private accounts needs.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use lee::{Account, AccountId, signature::PublicAccountSecret};
use lee_core::{
    Commitment, CommitmentSetDigest, EncryptionScheme, FeeFallback, MembershipProof,
    NullifierWitness, PrivateAction, PrivateWitness, ProvenExecution, RegularKey, WitnessKind,
};
use upstream_token_core::{TokenHolding, TokenState};

use super::PrivateSecrets;
use crate::{
    SdkError,
    private::{PrivateAccount, Role},
};

/// The latest known state of each private account of the key sets. `Debug` prints only how many.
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
    ) -> Result<Option<TokenHolding>, SdkError> {
        let Some(state) = self
            .latest
            .get(&address)
            .and_then(|account| account.data.actor_states.get(&token))
        else {
            return Ok(None);
        };
        match TokenState::decode(state.as_ref()) {
            Some(TokenState::Holding(holding)) => Ok(Some(holding)),
            Some(TokenState::Definition(_)) | None => {
                Err(SdkError::MissingState("a private holding".to_owned()))
            }
        }
    }

    /// Takes `account` as the latest state of the private account at `address`.
    pub(super) fn take(&mut self, address: AccountId, account: Account) {
        self.latest.insert(address, account);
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

    /// Takes in the notes `execution` carries for `accounts`, each opened with its key set: called
    /// once the transaction is in a block.
    ///
    /// # Errors
    /// [`SdkError::MissingState`] if it carries no note of one of `accounts` that its key
    /// set opens; nothing is recorded then.
    pub(super) fn record(
        &mut self,
        execution: &ProvenExecution,
        accounts: &[(AccountId, &PrivateSecrets)],
    ) -> Result<(), SdkError> {
        let commitments = execution.commitments();
        let mut latest = self.latest.clone();
        for (address, secrets) in accounts {
            let account = execution
                .private_actions
                .iter()
                .find_map(|action| {
                    let note = &action.encrypted_post_state;
                    let secret = secrets.decapsulate(&note.epk)?;
                    commitments.iter().find_map(|commitment| {
                        EncryptionScheme::decrypt(&note.ciphertext, &secret, commitment)
                            .map(|(_, account)| account)
                            .filter(|account| Commitment::new(address, account) == *commitment)
                    })
                })
                .ok_or_else(|| {
                    SdkError::MissingState("a proof carries no note the key set opens".to_owned())
                })?;
            latest.insert(*address, account);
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
    /// one of `accounts` that its key set opens; nothing is recorded then.
    pub(super) fn record_fallback(
        &mut self,
        actions: &[PrivateAction],
        fallback: &FeeFallback,
        accounts: &[(AccountId, &PrivateSecrets)],
    ) -> Result<(), SdkError> {
        let (address, account) = fallback_note(actions, fallback, accounts)?;
        let mut latest = self.latest.clone();
        latest.insert(address, account);
        self.latest = latest;
        Ok(())
    }
}

/// The address and state of a fee fallback's note, opened with the key set of one of `accounts`.
fn fallback_note(
    actions: &[PrivateAction],
    fallback: &FeeFallback,
    accounts: &[(AccountId, &PrivateSecrets)],
) -> Result<(AccountId, Account), SdkError> {
    let action = fallback.action(actions).ok_or_else(|| {
        SdkError::MissingState("the fee fallback spends no action of the proof".to_owned())
    })?;
    let note = &action.encrypted_post_state;
    accounts
        .iter()
        .find_map(|(address, secrets)| {
            let secret = secrets.decapsulate(&note.epk)?;
            let (_, account) = EncryptionScheme::decrypt_fee_fallback(
                &note.ciphertext,
                &secret,
                &fallback.commitment,
            )?;
            (Commitment::new(address, &account) == fallback.commitment)
                .then_some((*address, account))
        })
        .ok_or_else(|| {
            SdkError::MissingState("no key set opens the fee fallback's note".to_owned())
        })
}

/// The witness of the plan's private `account`, held by `secrets`: spending its latest note with
/// that note's membership proof (from `proofs`), or creating it under the commitment `root`. It
/// holds the least key its role needs. Every witness draws a fresh random seed (a repeated seed
/// would give two spends of one note the same ephemeral key).
///
/// # Errors
/// [`SdkError::MissingState`] if a note has no membership proof yet.
pub(super) fn witness(
    account: &PrivateAccount,
    secrets: &PrivateSecrets,
    notes: &Notes,
    proofs: &[(Commitment, MembershipProof)],
    root: CommitmentSetDigest,
) -> Result<PrivateWitness, SdkError> {
    let (key, signer_programs) = match &account.role {
        Role::Spends(programs) => (
            RegularKey::Authorized(secrets.ask()),
            programs.iter().copied().collect(),
        ),
        Role::PaysFee => (RegularKey::FeeOnly(secrets.ask()), BTreeSet::new()),
        Role::IsPaid => (RegularKey::Nullifying(secrets.nsk()), BTreeSet::new()),
    };
    let nullifier = match notes.account(account.account) {
        None => NullifierWitness::Init {
            commitment_root: root,
        },
        Some(pre) => {
            let commitment = Commitment::new(&account.account, pre);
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
        vpk: secrets.keys().vpk,
        random_seed: *PublicAccountSecret::new_os_random().value(),
        kind: WitnessKind::Regular(key),
        nullifier,
        address_openings: account.openings.iter().copied().collect(),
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
            .record_fallback(&f.actions, &f.fallback, &[(p, &f.secrets)])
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
                .record_fallback(&f.actions, &f.fallback, &[(p, &f.secrets)])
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
                .record_fallback(&f.actions, &stray, &[(p, &f.secrets)])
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
                .record_fallback(&f.actions, &f.fallback, &[(other, &f.secrets)])
                .is_err()
        );
    }
}
