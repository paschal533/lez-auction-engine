//! Proving and settling an SDK [`PrivatePlan`] on the harness chain, and the bidder's wallet: the
//! notes of every proof the bidder made that its key set decrypts, and the latest state of each
//! private account it proved for.
//!
//! The plan is taken as it is: its root, message, public actors and signer marks, its private
//! accounts (each turned into a witness of the bidder's key set, with the openings the plan
//! names), its sender presentations, its promotions and its fee. The prover adds only what a plan
//! leaves to it: for a declared fee, the gas limit [`DECLARED_GAS`] and a `max_fee` of the
//! reserve charged; for an in-proof fee, `refund_to: None` and a tip of 0; each witness's random
//! seed (the harness helpers' fixed one); and the signer's nonce.

use std::collections::BTreeMap;

use harness::{
    Chain, Key,
    private::{decrypt_all, pda_witness, proving_input, regular_witness},
};
use lee::{
    Account, AccountId, Actor, Authority, Balance, FeeDeclaration, MessageBody,
    PrivacyPreservingTransaction, ProvingInput, PublicExecutionContext, RootCall,
    SenderPresentation, Simulation, TransactionEntry,
    error::LeeError,
    execute_and_prove_with_stats,
    privacy_preserving_transaction::{Message, WitnessSet},
    signature::{INITIAL_KEY_TYPE, Signer},
    test_utils::{TestPrivateKeys, no_seal},
};
use lee_core::{
    Commitment, FeeTransfer, MembershipProof, PrivacyPreservingCircuitOutput, PrivateWitness,
};
use sdk::private::{PrivateAccount, PrivateFee, PrivatePlan};

/// The gas limit a transaction declaring its fee names: the sequencer's `PRIVATE_VERIFY_GAS`
/// (`lez/programs/fee/core/src/market.rs`, 409,764), which a private transaction's declared limit must
/// reach, plus a public budget of 10,000,000. The harness does not meter a privacy-preserving
/// transaction.
pub const DECLARED_GAS: u64 = 10_409_764;

/// The notes the bidder's proofs left, and the latest state of each private account.
#[derive(Default)]
pub struct Wallet {
    latest: BTreeMap<AccountId, Account>,
    notes: Vec<(Commitment, Account)>,
}

impl Wallet {
    /// The latest state of the private account at `address`, if the wallet has one.
    pub fn account(&self, address: AccountId) -> Option<&Account> {
        self.latest.get(&address)
    }

    /// The newest note the wallet holds for `address` whose commitment is in state: found from
    /// the address alone, as a receipt names it.
    pub fn note(&self, chain: &Chain, address: AccountId) -> Option<&Account> {
        self.notes
            .iter()
            .rev()
            .find(|(commitment, account)| {
                Commitment::new(&address, account) == *commitment
                    && chain.membership(address, account).is_some()
            })
            .map(|(_, account)| account)
    }

    fn pre(&self, chain: &Chain, address: AccountId) -> Option<(Account, MembershipProof)> {
        self.latest.get(&address).map(|account| {
            let proof = chain
                .membership(address, account)
                .expect("the wallet's latest note is in state");
            (account.clone(), proof)
        })
    }

    /// Takes in the notes of a settled `output`, and the new state of each of `addresses`.
    fn record(
        &mut self,
        output: &PrivacyPreservingCircuitOutput,
        keys: &TestPrivateKeys,
        addresses: &[AccountId],
    ) {
        let notes = decrypt_all(output, keys);
        for address in addresses {
            let (_, account, _) = notes
                .iter()
                .find(|(_, account, commitment)| Commitment::new(address, account) == *commitment)
                .unwrap_or_else(|| panic!("the proof carries no note of {address}"));
            self.latest.insert(*address, account.clone());
        }
        self.notes.extend(
            notes
                .into_iter()
                .map(|(_, account, commitment)| (commitment, account)),
        );
    }
}

/// How a declared fee is paid: charged with `reserve` from the payer, or not charged at all
/// (the fee-exempt setup transactions, as every harness `send` is).
#[derive(Clone, Copy)]
pub enum Charge {
    Reserve(Balance),
    Exempt,
}

/// The witness of one of the plan's private accounts, held by `keys`, and its address.
fn witness(
    chain: &Chain,
    wallet: &Wallet,
    keys: &TestPrivateKeys,
    account: &PrivateAccount,
) -> (AccountId, PrivateWitness) {
    match account {
        PrivateAccount::Regular {
            account,
            signer_programs,
            openings,
        } => {
            assert_eq!(*account, keys.account_id(), "the plan's regular account");
            let mut witness = regular_witness(
                keys,
                signer_programs.iter().copied(),
                wallet.pre(chain, *account),
            );
            witness.address_openings = openings.iter().copied().collect();
            (*account, witness)
        }
        PrivateAccount::Holding {
            address,
            holder,
            binding,
            openings,
        } => {
            assert_eq!(*holder, keys.account_id(), "the plan's holding's holder");
            let mut witness = pda_witness(keys, *binding, wallet.pre(chain, *address));
            witness.address_openings = openings.iter().copied().collect();
            (*address, witness)
        }
    }
}

/// Proves `plan` with the bidder's `keys` (dev mode), signs it with `signer` where the plan
/// names a public signer, and settles it in the next block; the wallet takes in its notes.
/// Returns the settled transaction.
///
/// # Errors
/// The refusal while proving or at settlement, or a signer the plan does not name.
pub fn settle(
    chain: &mut Chain,
    wallet: &mut Wallet,
    keys: &TestPrivateKeys,
    plan: &PrivatePlan,
    signer: Option<&Key>,
    charge: Charge,
) -> Result<PrivacyPreservingTransaction, LeeError> {
    let signers: Vec<&Key> = signer.into_iter().collect();
    let signing: Vec<AccountId> = signers.iter().map(|key| key.account()).collect();
    if signing != plan.signers {
        return Err(LeeError::InvalidInput(format!(
            "the plan's signers {:?} are not {signing:?}",
            plan.signers
        )));
    }
    let (addresses, witnesses): (Vec<AccountId>, Vec<PrivateWitness>) = plan
        .private
        .iter()
        .map(|account| witness(chain, wallet, keys, account))
        .unzip();
    let marks = plan.public.iter().map(|actor| {
        let authority = if plan.signer_marks.contains(actor) {
            Authority::Signer
        } else {
            Authority::None
        };
        (*actor, authority)
    });
    let (in_proof, declared) = match plan.fee {
        PrivateFee::InProof {
            payer,
            recipient,
            amount,
        } => {
            let transfer = FeeTransfer {
                payer,
                recipient,
                amount,
                refund_to: None,
                tip: 0,
            };
            (Some(transfer), None)
        }
        PrivateFee::Declared { payer } => match charge {
            Charge::Reserve(reserve) => (
                None,
                Some((
                    FeeDeclaration::new(payer, DECLARED_GAS, 0, reserve),
                    reserve,
                )),
            ),
            Charge::Exempt => (None, None),
        },
    };
    let root = TransactionEntry::Sync(RootCall {
        to: plan.root,
        message: plan.message.clone(),
    });
    let input = ProvingInput {
        public_context: PublicExecutionContext::new(marks, plan.signers.iter().copied()),
        private_witnesses: witnesses,
        fee: in_proof,
        ..proving_input(root)
    };
    let simulation = Simulation {
        public_actor_states: chain.actor_states(&plan.public),
        admitted_accounts: plan
            .admitted
            .as_ref()
            .map(|admitted| admitted.iter().copied().collect()),
    };
    let present = |actor: Actor| {
        plan.presented
            .iter()
            .find(|(presented, _)| *presented == actor)
            .map_or(SenderPresentation::Canonical, |(_, presentation)| {
                *presentation
            })
    };
    let promote = |_, body: &MessageBody| plan.promoted.contains(&body.to);
    harness::private::require_dev_mode();
    let (output, proof, _) = execute_and_prove_with_stats(
        input,
        &simulation,
        chain.catalog(),
        present,
        promote,
        no_seal,
    )?;

    let nonces = signers
        .iter()
        .map(|key| (key.account(), chain.nonce(key.account())))
        .collect();
    let message = Message {
        admission_evidence: plan.evidence.clone(),
        fee: declared.map(|(fee, _)| fee),
        ..Message::from_circuit_output(nonces, output.clone())
    };
    let signing: Vec<Signer> = signers
        .iter()
        .map(|key| {
            let nonce = chain.nonce(key.account());
            Signer::new(key.secret(), nonce, INITIAL_KEY_TYPE, INITIAL_KEY_TYPE)
        })
        .collect();
    let witness = WitnessSet::sign(&message, proof, &chain.zone(), &signing);
    let tx = PrivacyPreservingTransaction::new(message, witness);
    match declared {
        Some((_, reserve)) => chain.apply_private_charged(&tx, reserve)?,
        None => chain.apply_private(&tx)?,
    }
    wallet.record(&output, keys, &addresses);
    Ok(tx)
}
