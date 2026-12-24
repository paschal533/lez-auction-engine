//! An SDK [`PrivatePlan`] as a harness [`Call`], taken as it is: its entry, public actors and
//! signer marks, private accounts with their roles, programs and openings, presentations,
//! promotions, bindings and fee. The wallet adds only what a plan leaves to a prover: the notes,
//! the random seeds, the position of a claimed message, the wallet's padding (as the SDK's live
//! prover does), and the signer's nonce.

use harness::{
    Key,
    private_wallet::{Call, Fee, Part, PrivateWallet, Proof, Role, Waiting},
};
use lee::{MessageBody, RootCall, TransactionEntry, error::LeeError};
use sdk::private::{self, Entry, PrivateFee, PrivatePlan};

use harness::Chain;

/// The published message `body` that one of `plan`'s private accounts is paid with.
fn waiting(
    chain: &Chain,
    wallet: &PrivateWallet,
    plan: &PrivatePlan,
    body: &MessageBody,
) -> Result<Waiting, LeeError> {
    plan.private
        .iter()
        .flat_map(|part| part.openings.iter().map(|opening| (part.account, opening)))
        .flat_map(|(account, opening)| wallet.unclaimed(chain, account, opening))
        .find(|waiting| waiting.body == *body)
        .ok_or_else(|| LeeError::InvalidInput("nothing to claim".to_owned()))
}

/// Proves `plan` on `chain` (dev mode) and settles nothing.
///
/// # Errors
/// The refusal while proving.
pub fn prove(
    chain: &Chain,
    wallet: &mut PrivateWallet,
    plan: &PrivatePlan,
) -> Result<Proof, LeeError> {
    let call = call(chain, wallet, plan)?;
    wallet.prove(chain, &call, &[])
}

fn call(chain: &Chain, wallet: &PrivateWallet, plan: &PrivatePlan) -> Result<Call, LeeError> {
    let mut call = match &plan.entry {
        Entry::Call { to, message } => Call::from_entry(TransactionEntry::Sync(RootCall {
            to: *to,
            message: message.clone(),
        })),
        Entry::Claim(body) => Call::claim(&waiting(chain, wallet, plan, body)?),
    };
    call.also_claimed = plan
        .also_claimed
        .iter()
        .map(|body| waiting(chain, wallet, plan, body))
        .collect::<Result<_, _>>()?;
    call.private_signers = plan.private_signers.clone();
    call.public = plan.public.clone();
    call.signer_marks = plan.signer_marks.clone();
    call.private = plan
        .private
        .iter()
        .map(|account| {
            let (role, programs) = match &account.role {
                private::Role::Spends(programs) => (Role::Spends, Some(programs.clone())),
                private::Role::PaysFee => (Role::PaysFee, None),
                private::Role::IsPaid => (Role::IsPaid, None),
            };
            Part {
                account: account.account,
                role,
                programs,
                openings: account.openings.clone(),
            }
        })
        .collect();
    call.presented = plan.presented.clone();
    call.promoted = plan.promoted.clone();
    call.bound = plan
        .bound
        .iter()
        .map(|binding| (binding.keys.account(), binding.opening))
        .collect();
    call.admitted = plan.admitted.clone();
    call.evidence = plan.evidence.clone();
    call.padded = true;
    call.fee = match plan.fee {
        PrivateFee::InProof {
            payer,
            recipient,
            amount,
        } => Fee::InProof {
            payer,
            inbox: recipient,
            amount,
        },
        // The flow declares none; the bench's own shields are exempt setup.
        PrivateFee::Declared { .. } => Fee::Exempt,
    };
    Ok(call)
}

/// Proves `plan` (dev mode), signs it with `signer` where it names a public signer, and settles
/// it in the next block.
///
/// # Errors
/// The refusal while proving or at settlement, or a signer the plan does not name.
pub fn settle(
    chain: &mut Chain,
    wallet: &mut PrivateWallet,
    plan: &PrivatePlan,
    signer: Option<&Key>,
) -> Result<Proof, LeeError> {
    let signers: Vec<&Key> = signer.into_iter().collect();
    let signing: Vec<_> = signers.iter().map(|key| key.account()).collect();
    if signing != plan.signers {
        return Err(LeeError::InvalidInput(format!(
            "the plan's signers {:?} are not {signing:?}",
            plan.signers
        )));
    }
    let call = call(chain, wallet, plan)?;
    wallet.send(chain, &call, &signers)
}
