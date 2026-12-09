//! Pure builders of the private bid's privacy-preserving transactions (`docs/spikes/S11.md`).
//!
//! Deshield (R14-2, R14-3): rooted at the bidder's private account `P`, no public signer, the fee
//! paid into the fee inbox inside the proof. The native deshield moves `P`'s native balance to
//! `F` (admitted by `F`'s key evidence); the token deshield debits the private holding through
//! `P`'s token actor and credits `F`'s public holding (granted by its seed). Both witness `P`, so
//! they settle one after the other.
//!
//! Reshield (R14-1): signed by `F`. Each token goes to a new private holding of the target key
//! set recorded to a fresh owner alias `P.blinded(k)` and named by a fresh holding alias
//! `H.blinded(g)`, so the transaction names neither `P` nor any holding of `P`; its fee is
//! declared by `F`. The native balance goes to `P.blinded(k)`, with its fee paid by `P` inside the
//! proof, so `F` can move all of it. Nothing moves for an asset `F` does not hold. A [`Receipt`]
//! names `k`, the holding and the amount: spending the holding later needs it.
//!
//! Every factor (aliases, sender presentations) is drawn from 32 random bytes the caller supplies
//! ([`draw_reshields`]; the deshield's from the flow's stored seed), by purpose and asset, and
//! stored: nothing here reads randomness or derives a factor from `F`'s key, so the plans stay
//! pure and a resend names the same aliases. The aliases and factors are what unlink `F` from the
//! bidder: whoever holds them (a saved flow state, a receipt) can link the two.

use std::fmt;

use borsh::{BorshDeserialize, BorshSerialize};
use lee::{AccountId, Actor, SenderPresentation, native_token};
use lee_core::native_token::NATIVE_TOKEN_PROGRAM_ID;
use token_core::{TokenMsg, holding_seed};

use super::{
    Asset, FlowState, Held, InboxFee, OneTime, PrivateAccount, PrivateFee, PrivateHolder,
    PrivateKeys, PrivatePlan, Step, Target,
};
use crate::{Deployment, SdkError};

/// Purposes of the factors drawn from the caller's random bytes.
const OWNER_ALIAS: [u8; 32] = *b"private-bid/reshield/owner-alias";
const HOLDING_ALIAS: [u8; 32] = *b"private-bid/reshield/hold-alias/";
const DESHIELD_PAYER: [u8; 32] = *b"private-bid/deshield/native-pay/";
const DESHIELD_HOLDING: [u8; 32] = *b"private-bid/deshield/spent-hold/";
const RESHIELD_PAYER: [u8; 32] = *b"private-bid/reshield/native-pay/";

/// The two deshields of one flow. They spend the same private account, so they are proved and
/// settled one after the other, in either order; the flow sends the native one first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deshields {
    /// The bidder's native balance to `F`: the money for `F`'s own fees.
    pub native: PrivatePlan,
    /// The bidder's private stablecoin to `F`'s public holding: the bid's funds.
    pub stable: PrivatePlan,
}

impl Deshields {
    /// The deshield of `asset`; `None` for the collateral, which is never deshielded.
    #[must_use]
    pub const fn of(&self, asset: Asset) -> Option<&PrivatePlan> {
        match asset {
            Asset::Native => Some(&self.native),
            Asset::Stable => Some(&self.stable),
            Asset::Collateral => None,
        }
    }
}

/// A 32-byte factor for `purpose` and `asset`, keyed by the random `seed`.
fn factor(seed: &[u8; 32], purpose: &[u8; 32], asset: AccountId) -> [u8; 32] {
    *AccountId::new(*seed)
        .blinded(purpose)
        .blinded(asset.value())
        .value()
}

fn encode(msg: &impl borsh::BorshSerialize) -> Result<Vec<u8>, SdkError> {
    borsh::to_vec(msg).map_err(|err| SdkError::Encode(err.to_string()))
}

/// The two deshields of the flow `state` from its private holder to its one-time account, each
/// moving what [`FlowState::funding`] names and paying its fee into the inbox inside its proof.
///
/// # Errors
/// [`SdkError::OneTimeReused`] once the flow is past its deshield step (`F` is funded, or done
/// with); [`SdkError::DeploymentMismatch`] if `d` is not the deployment the flow started on;
/// [`SdkError::ZeroAmount`] for a zero funding amount; [`SdkError::Encode`] if a
/// message does not encode.
pub fn plan_deshield(
    d: &Deployment,
    state: &FlowState,
    native_fee: InboxFee,
    stable_fee: InboxFee,
) -> Result<Deshields, SdkError> {
    let f = &state.one_time;
    if d.token != state.token || d.stable_def != state.stable_def {
        return Err(SdkError::DeploymentMismatch);
    }
    if state.step != Step::Deshield {
        return Err(SdkError::OneTimeReused(f.account));
    }
    if state.funding.native == 0 {
        return Err(SdkError::ZeroAmount("the native deshield"));
    }
    if state.funding.stable == 0 {
        return Err(SdkError::ZeroAmount("the stablecoin deshield"));
    }
    let seed = &state.deshield_seed;
    Ok(Deshields {
        native: deshield_native(f, seed, &state.from, state.funding.native, native_fee)?,
        stable: deshield_stable(d, f, seed, &state.from, state.funding.stable, stable_fee)?,
    })
}

fn in_proof(payer: AccountId, fee: InboxFee) -> PrivateFee {
    PrivateFee::InProof {
        payer,
        recipient: fee.inbox,
        amount: fee.amount,
    }
}

fn deshield_native(
    f: &OneTime,
    seed: &[u8; 32],
    from: &PrivateHolder,
    amount: u128,
    fee: InboxFee,
) -> Result<PrivatePlan, SdkError> {
    let p = from.keys.account();
    let p_native = Actor::native_balance(p);
    let msg = native_token::Message::Transfer {
        to: f.account,
        amount,
    };
    let factor = factor(seed, &DESHIELD_PAYER, NATIVE_TOKEN_PROGRAM_ID);
    Ok(PrivatePlan {
        asset: Asset::Native,
        root: p_native,
        message: encode(&msg)?,
        public: vec![
            Actor::native_balance(f.account),
            Actor::native_balance(fee.inbox),
        ],
        signer_marks: Vec::new(),
        signers: Vec::new(),
        evidence: vec![f.evidence()],
        admitted: Some(vec![f.account, fee.inbox]),
        private: vec![PrivateAccount::Regular {
            account: p,
            signer_programs: vec![NATIVE_TOKEN_PROGRAM_ID],
            openings: Vec::new(),
        }],
        presented: vec![(p_native, SenderPresentation::Blinded(factor))],
        promoted: Vec::new(),
        fee: in_proof(p, fee),
    })
}

fn deshield_stable(
    d: &Deployment,
    f: &OneTime,
    seed: &[u8; 32],
    from: &PrivateHolder,
    amount: u128,
    fee: InboxFee,
) -> Result<PrivatePlan, SdkError> {
    let p = from.keys.account();
    let owner = from.owner();
    let h = from.keys.holding(d.token, owner, d.stable_def);
    let f_holding = d.holding_of(f.account, d.stable_def);
    let msg = TokenMsg::TransferHeld {
        definition: d.stable_def,
        from_holding: h,
        to: f.account,
        to_holding: f_holding.account_id,
        amount,
    };
    let payer = factor(seed, &DESHIELD_PAYER, d.stable_def);
    let spent = factor(seed, &DESHIELD_HOLDING, d.stable_def);
    Ok(PrivatePlan {
        asset: Asset::Stable,
        root: d.holding(p),
        message: encode(&msg)?,
        public: vec![f_holding, Actor::native_balance(fee.inbox)],
        signer_marks: Vec::new(),
        signers: Vec::new(),
        evidence: Vec::new(),
        admitted: Some(vec![fee.inbox]),
        private: vec![
            PrivateAccount::Regular {
                account: p,
                signer_programs: vec![d.token],
                openings: Vec::new(),
            },
            PrivateAccount::Holding {
                address: h,
                holder: p,
                binding: (d.token, holding_seed(owner, d.stable_def)),
                openings: Vec::new(),
            },
        ],
        presented: vec![
            (d.holding(p), from.owner_presentation()),
            (Actor::native_balance(p), SenderPresentation::Blinded(payer)),
            (Actor::new(h, d.token), SenderPresentation::Blinded(spent)),
        ],
        promoted: Vec::new(),
        fee: in_proof(p, fee),
    })
}

/// One reshield, drawn and stored before it is planned: what it moves and the random aliases it
/// names. `Debug` prints only the asset and the amount.
#[derive(Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Reshield {
    pub asset: Asset,
    /// The token's definition; for the native balance, the native token program.
    pub definition: AccountId,
    pub amount: u128,
    /// `k`: the new owner is `P.blinded(k)`.
    pub owner_alias: [u8; 32],
    /// `g`: the transaction names the new holding `H.blinded(g)` (tokens only).
    pub holding_alias: [u8; 32],
    /// How the target's account presents itself as the in-proof fee payer (native only).
    pub sender: [u8; 32],
}

impl fmt::Debug for Reshield {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reshield")
            .field("asset", &self.asset)
            .field("amount", &self.amount)
            .finish_non_exhaustive()
    }
}

/// What a landed reshield left, and what spending it needs: the holding records `owner`
/// (`P.blinded(owner_alias)`) and sits at `holding`; for the native balance, `holding` is `P`
/// itself. Keep it with the key set. `Debug` prints only the asset and the amount.
#[derive(Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Receipt {
    pub asset: Asset,
    pub definition: AccountId,
    pub amount: u128,
    pub owner: AccountId,
    pub owner_alias: [u8; 32],
    pub holding: AccountId,
    pub holding_alias: [u8; 32],
}

impl fmt::Debug for Receipt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Receipt")
            .field("asset", &self.asset)
            .field("amount", &self.amount)
            .finish_non_exhaustive()
    }
}

/// The reshields of what `F` holds (`held`), in [`Asset::RESHIELD_ORDER`]: one per asset with a
/// non-zero amount, none for an asset `F` does not hold, each with aliases drawn from the 32
/// random bytes `entropy`. Fresh `entropy` gives fresh aliases; never draw twice from the same.
#[must_use]
pub fn draw_reshields(
    held: &Held,
    stable_def: AccountId,
    collateral_def: AccountId,
    entropy: &[u8; 32],
) -> Vec<Reshield> {
    Asset::RESHIELD_ORDER
        .into_iter()
        .filter(|asset| held.of(*asset) > 0)
        .map(|asset| {
            let definition = match asset {
                Asset::Stable => stable_def,
                Asset::Collateral => collateral_def,
                Asset::Native => NATIVE_TOKEN_PROGRAM_ID,
            };
            Reshield {
                asset,
                definition,
                amount: held.of(asset),
                owner_alias: factor(entropy, &OWNER_ALIAS, definition),
                holding_alias: factor(entropy, &HOLDING_ALIAS, definition),
                sender: factor(entropy, &RESHIELD_PAYER, definition),
            }
        })
        .collect()
}

/// The receipt of `reshield` to the key set `keys`, on the token program `token`.
#[must_use]
pub fn receipt(token: AccountId, keys: &PrivateKeys, reshield: &Reshield) -> Receipt {
    let account = keys.account();
    let owner = account.blinded(&reshield.owner_alias);
    let holding = match reshield.asset {
        Asset::Native => account,
        Asset::Stable | Asset::Collateral => keys.holding(token, owner, reshield.definition),
    };
    Receipt {
        asset: reshield.asset,
        definition: reshield.definition,
        amount: reshield.amount,
        owner,
        owner_alias: reshield.owner_alias,
        holding,
        holding_alias: reshield.holding_alias,
    }
}

/// The plans of `reshields` from `F` to the private `target`, one each, in order.
///
/// # Errors
/// [`SdkError::ReshieldTargetPublic`] for [`Target::Public`] (PRIV2); [`SdkError::ZeroAmount`]
/// for a reshield of nothing; [`SdkError::Encode`] if a message does not encode.
pub fn plan_reshield(
    d: &Deployment,
    one_time: &OneTime,
    target: &Target,
    reshields: &[Reshield],
    native_fee: InboxFee,
) -> Result<Vec<PrivatePlan>, SdkError> {
    let keys = match target {
        Target::Private(keys) => keys,
        Target::Public(_) => return Err(SdkError::ReshieldTargetPublic),
    };
    reshields
        .iter()
        .map(|reshield| {
            if reshield.amount == 0 {
                return Err(SdkError::ZeroAmount("a reshield"));
            }
            match reshield.asset {
                Asset::Stable | Asset::Collateral => reshield_token(d, one_time, keys, reshield),
                Asset::Native => reshield_native(one_time, keys, reshield, native_fee),
            }
        })
        .collect()
}

fn reshield_token(
    d: &Deployment,
    f: &OneTime,
    keys: &PrivateKeys,
    reshield: &Reshield,
) -> Result<PrivatePlan, SdkError> {
    let p = keys.account();
    let definition = reshield.definition;
    let landed = receipt(d.token, keys, reshield);
    let f_proxy = d.holding(f.account);
    let f_holding = d.holding_of(f.account, definition);
    let msg = TokenMsg::TransferHeld {
        definition,
        from_holding: f_holding.account_id,
        to: landed.owner,
        to_holding: landed.holding.blinded(&reshield.holding_alias),
        amount: reshield.amount,
    };
    Ok(PrivatePlan {
        asset: reshield.asset,
        root: f_proxy,
        message: encode(&msg)?,
        public: vec![f_proxy, f_holding],
        signer_marks: vec![f_proxy],
        signers: vec![f.account],
        evidence: Vec::new(),
        admitted: None,
        private: vec![PrivateAccount::Holding {
            address: landed.holding,
            holder: p,
            binding: (d.token, holding_seed(landed.owner, definition)),
            openings: vec![reshield.holding_alias],
        }],
        presented: Vec::new(),
        promoted: Vec::new(),
        fee: PrivateFee::Declared { payer: f.account },
    })
}

fn reshield_native(
    f: &OneTime,
    keys: &PrivateKeys,
    reshield: &Reshield,
    fee: InboxFee,
) -> Result<PrivatePlan, SdkError> {
    let p = keys.account();
    let alias = p.blinded(&reshield.owner_alias);
    let f_native = Actor::native_balance(f.account);
    let msg = native_token::Message::Transfer {
        to: alias,
        amount: reshield.amount,
    };
    Ok(PrivatePlan {
        asset: Asset::Native,
        root: f_native,
        message: encode(&msg)?,
        public: vec![f_native, Actor::native_balance(fee.inbox)],
        signer_marks: vec![f_native],
        signers: vec![f.account],
        evidence: Vec::new(),
        admitted: None,
        private: vec![PrivateAccount::Regular {
            account: p,
            signer_programs: Vec::new(),
            openings: vec![reshield.owner_alias],
        }],
        presented: vec![(
            Actor::native_balance(p),
            SenderPresentation::Blinded(reshield.sender),
        )],
        promoted: vec![Actor::native_balance(alias)],
        fee: in_proof(p, fee),
    })
}
