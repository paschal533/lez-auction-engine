//! Pure builders of the private bid's transactions on upstream's token (see [`super`]).
//!
//! Every proof pays its fee inside itself from the bidder's account `P`, presented blinded, so no
//! public account is seen paying for it. The deshields are rooted at `P` and signed by nobody; a
//! reshield is signed by `F` and its credit is promoted into the proof, one transaction each; the
//! claim starts from the engine's published payment and touches no public token actor.
//!
//! Every factor (aliases, sender presentations) is drawn from 32 random bytes the caller supplies,
//! by purpose and asset, and stored or drawn again from the stored seed: nothing here reads
//! randomness or derives a factor from `F`'s key, so the plans stay pure and a resend names the
//! same aliases. The factors are what unlink `F` from the bidder: whoever holds them (a saved flow
//! state, a receipt) can link the two.

use std::fmt;

use borsh::{BorshDeserialize, BorshSerialize};
use lee::{AccountId, Actor, MessageBody, SenderPresentation, native_token};
use lee_core::native_token::NATIVE_TOKEN_PROGRAM_ID;
use upstream_token_core::{Internal, Message};

use super::{
    Asset, Binding, Entry, FlowState, Held, InboxFee, PrivateAccount, PrivateFee, PrivateKeys,
    PrivatePlan, Role, Step,
};
use crate::{BidArgs, Deployment, Plan, SdkError, plan_bid};

/// Purposes of the factors drawn from the caller's random bytes.
const ALIAS: [u8; 32] = *b"private-bid/reshield/alias......";
const PAYOUT_ALIAS: [u8; 32] = *b"private-bid/payout/alias........";
const FEE_PAYER: [u8; 32] = *b"private-bid/fee-payer...........";
const SPENDER: [u8; 32] = *b"private-bid/deshield/spender....";
const OPENER: [u8; 32] = *b"private-bid/open-target/sender..";

/// The two deshields of one flow, native first: `F` needs the money to open its stablecoin
/// holding before the second can pay it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deshields {
    /// `P`'s native balance to `F`: the money for `F`'s own fees.
    pub native: PrivatePlan,
    /// `P`'s stablecoin to `F`: the bid's funds. Also binds the alias the collateral is paid to,
    /// so `F` has funds to bid with only if the collateral has somewhere to go.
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

/// The factor of the alias a flow drawn from `seed` has the collateral paid to.
pub(super) fn payout_alias(seed: &[u8; 32], collateral_def: AccountId) -> [u8; 32] {
    factor(seed, &PAYOUT_ALIAS, collateral_def)
}

fn encode(msg: &impl borsh::BorshSerialize) -> Result<Vec<u8>, SdkError> {
    borsh::to_vec(msg).map_err(|err| SdkError::Encode(err.to_string()))
}

fn call(to: Actor, msg: &impl borsh::BorshSerialize) -> Result<Entry, SdkError> {
    Ok(Entry::Call {
        to,
        message: encode(msg)?,
    })
}

/// A plan with no public signer that pays `fee` inside its proof from `payer`, presented by
/// `factor`.
fn unsigned(
    asset: Asset,
    entry: Entry,
    (payer, fee): (AccountId, InboxFee),
    factor: [u8; 32],
) -> PrivatePlan {
    PrivatePlan {
        asset,
        entry,
        public: vec![Actor::native_balance(fee.inbox)],
        signer_marks: Vec::new(),
        signers: Vec::new(),
        evidence: Vec::new(),
        admitted: None,
        private: Vec::new(),
        presented: vec![(
            Actor::native_balance(payer),
            SenderPresentation::Blinded(factor),
        )],
        promoted: Vec::new(),
        bound: Vec::new(),
        fee: PrivateFee::InProof {
            payer,
            recipient: fee.inbox,
            amount: fee.amount,
        },
    }
}

const fn part(account: AccountId, role: Role) -> PrivateAccount {
    PrivateAccount {
        account,
        role,
        openings: Vec::new(),
    }
}

fn same_deployment(d: &Deployment, state: &FlowState) -> Result<(), SdkError> {
    if d.token != state.token || d.stable_def != state.stable_def {
        return Err(SdkError::DeploymentMismatch);
    }
    Ok(())
}

/// `keys`' private account becomes an empty holding of `definition`, which upstream's token wants
/// before anyone can pay it. `payer` pays inside the proof (it may be the same account). The chain
/// sees the definition and an alias, not the account. `seed` is 32 fresh random bytes.
///
/// # Errors
/// [`SdkError::Encode`] if the message does not encode.
pub fn plan_open_private(
    d: &Deployment,
    (keys, definition): (&PrivateKeys, AccountId),
    payer: &PrivateKeys,
    seed: &[u8; 32],
    fee: InboxFee,
) -> Result<PrivatePlan, SdkError> {
    let (account, payer) = (keys.account(), payer.account());
    let at = d.holding(account);
    let entry = call(at, &Message::InitializeHolding { definition })?;
    let asset = if definition == d.stable_def {
        Asset::Stable
    } else {
        Asset::Collateral
    };
    let mut plan = unsigned(
        asset,
        entry,
        (payer, fee),
        factor(seed, &FEE_PAYER, definition),
    );
    plan.public.insert(0, d.holding(definition));
    plan.private = vec![part(account, Role::Spends(vec![d.token]))];
    if account != payer {
        plan.private.push(part(payer, Role::PaysFee));
    }
    plan.presented.push((
        at,
        SenderPresentation::Blinded(factor(seed, &OPENER, definition)),
    ));
    Ok(plan)
}

/// The target becomes a holding of the bid's collateral ([`plan_open_private`]).
///
/// # Errors
/// [`SdkError::DeploymentMismatch`] if `d` is not the deployment the flow started on;
/// [`SdkError::Encode`] if the message does not encode.
pub fn plan_open_target(
    d: &Deployment,
    state: &FlowState,
    fee: InboxFee,
) -> Result<PrivatePlan, SdkError> {
    same_deployment(d, state)?;
    let target = (&state.target, state.bid.collateral_def);
    plan_open_private(d, target, &state.from, &state.seed, fee)
}

/// The two deshields of the flow `state` from `P` to its one-time account, each moving what
/// [`FlowState::funding`] names.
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
    same_deployment(d, state)?;
    if state.step != Step::Deshield {
        return Err(SdkError::OneTimeReused(state.one_time.account));
    }
    if state.funding.native == 0 {
        return Err(SdkError::ZeroAmount("the native deshield"));
    }
    if state.funding.stable == 0 {
        return Err(SdkError::ZeroAmount("the stablecoin deshield"));
    }
    Ok(Deshields {
        native: deshield_native(state, native_fee)?,
        stable: deshield_stable(d, state, stable_fee)?,
    })
}

fn deshield_native(state: &FlowState, fee: InboxFee) -> Result<PrivatePlan, SdkError> {
    let (p, f) = (state.from.account(), state.one_time.account);
    let msg = native_token::Message::Transfer {
        to: f,
        amount: state.funding.native,
    };
    // The payment and the fee both leave `P`'s native balance, which has one presentation.
    let payer = factor(&state.seed, &FEE_PAYER, NATIVE_TOKEN_PROGRAM_ID);
    let entry = call(Actor::native_balance(p), &msg)?;
    let mut plan = unsigned(Asset::Native, entry, (p, fee), payer);
    plan.public.insert(0, Actor::native_balance(f));
    plan.evidence = vec![state.one_time.evidence()];
    plan.admitted = Some(vec![f, fee.inbox]);
    plan.private = vec![part(p, Role::Spends(vec![NATIVE_TOKEN_PROGRAM_ID]))];
    Ok(plan)
}

fn deshield_stable(
    d: &Deployment,
    state: &FlowState,
    fee: InboxFee,
) -> Result<PrivatePlan, SdkError> {
    let (p, f) = (state.from.account(), state.one_time.account);
    let msg = Message::Transfer {
        to: f,
        amount: state.funding.stable,
    };
    let at = d.holding(p);
    let payer = factor(&state.seed, &FEE_PAYER, d.stable_def);
    let entry = call(at, &msg)?;
    let mut plan = unsigned(Asset::Stable, entry, (p, fee), payer);
    plan.public.insert(0, d.holding(f));
    plan.admitted = Some(vec![f, fee.inbox]);
    plan.private = vec![part(p, Role::Spends(vec![d.token]))];
    plan.presented.push((
        at,
        SenderPresentation::Blinded(factor(&state.seed, &SPENDER, d.stable_def)),
    ));
    plan.bound = vec![Binding {
        keys: state.target.clone(),
        opening: state.payout_opening(),
    }];
    Ok(plan)
}

/// `F` becomes an empty stablecoin holding: a public transaction, signed and paid by `F`.
///
/// # Errors
/// [`SdkError::DeploymentMismatch`] if `d` is not the deployment the flow started on;
/// [`SdkError::Encode`] if the message does not encode.
pub fn plan_open_holding(d: &Deployment, state: &FlowState) -> Result<Plan, SdkError> {
    same_deployment(d, state)?;
    let f = state.one_time.account;
    let at = d.holding(f);
    let definition = d.stable_def;
    Ok(Plan {
        root: at,
        actors: vec![at, d.holding(definition)],
        signer_marks: vec![at],
        signers: vec![f],
        evidence: Vec::new(),
        message: encode(&Message::InitializeHolding { definition })?,
    })
}

/// [`plan_bid`] for a bid whose `collateral_to` is a bound private alias. The alias is not
/// declared: the engine's payment is then published for it instead of being delivered, and
/// settlement refuses the whole bid if the alias has no binding.
///
/// # Errors
/// As [`plan_bid`].
pub fn plan_private_bid(d: &Deployment, args: &BidArgs) -> Result<Plan, SdkError> {
    let mut plan = plan_bid(d, args)?;
    let alias = d.holding(args.collateral_to);
    plan.actors.retain(|actor| *actor != alias);
    Ok(plan)
}

/// How much `body` pays the flow's target if it is the bid's payout: the collateral, from the
/// auction's own vault, to the alias the flow bound. `None` for anything else, such as what a
/// stranger sends to that alias, which the flow leaves alone.
#[must_use]
pub fn payout(d: &Deployment, state: &FlowState, body: &MessageBody) -> Option<u128> {
    if body.from != d.vault(state.bid.position, state.bid.nonce)
        || body.to != d.holding(state.bid.collateral_to)
    {
        return None;
    }
    match borsh::from_slice(&body.message) {
        Ok(Internal::IncreaseBalance { definition, amount })
            if definition == state.bid.collateral_def =>
        {
            Some(amount)
        }
        Ok(_) | Err(_) => None,
    }
}

/// One thing to bring back, drawn and stored before it is planned: what it moves and the random
/// factors it uses. `Debug` prints only the asset and the amount.
#[derive(Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Reshield {
    pub asset: Asset,
    /// The token's definition; for the native balance, the native token program.
    pub definition: AccountId,
    pub amount: u128,
    /// The factor of the alias the account is paid at: fresh, or for the collateral the one the
    /// flow bound.
    pub alias: [u8; 32],
    /// How `P` presents itself as the fee payer.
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

/// What came back and where: `account` was paid `amount` under the alias `alias` opens. `Debug`
/// prints only the asset and the amount.
#[derive(Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Receipt {
    pub asset: Asset,
    pub definition: AccountId,
    pub amount: u128,
    pub account: AccountId,
    pub alias: [u8; 32],
}

impl fmt::Debug for Receipt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Receipt")
            .field("asset", &self.asset)
            .field("amount", &self.amount)
            .finish_non_exhaustive()
    }
}

/// What brings back `held`, in [`Asset::RESHIELD_ORDER`]: one per asset with a non-zero amount.
/// The collateral is claimed at the alias `payout_alias` opens; the others go to aliases drawn
/// from the 32 random bytes `entropy`. Never draw twice from the same.
#[must_use]
pub fn draw_reshields(
    held: &Held,
    stable_def: AccountId,
    (collateral_def, payout_alias): (AccountId, [u8; 32]),
    entropy: &[u8; 32],
) -> Vec<Reshield> {
    Asset::RESHIELD_ORDER
        .into_iter()
        .filter(|asset| held.of(*asset) > 0)
        .map(|asset| {
            let (definition, bound) = match asset {
                Asset::Stable => (stable_def, None),
                Asset::Collateral => (collateral_def, Some(payout_alias)),
                Asset::Native => (NATIVE_TOKEN_PROGRAM_ID, None),
            };
            Reshield {
                asset,
                definition,
                amount: held.of(asset),
                alias: bound.unwrap_or_else(|| factor(entropy, &ALIAS, definition)),
                sender: factor(entropy, &FEE_PAYER, definition),
            }
        })
        .collect()
}

/// The receipt of `reshield` in a flow from `from` to `target`.
#[must_use]
pub fn receipt(from: &PrivateKeys, target: &PrivateKeys, reshield: &Reshield) -> Receipt {
    let account = match reshield.asset {
        Asset::Collateral => target.account(),
        Asset::Stable | Asset::Native => from.account(),
    };
    Receipt {
        asset: reshield.asset,
        definition: reshield.definition,
        amount: reshield.amount,
        account,
        alias: reshield.alias,
    }
}

/// The plan that brings back `asset`, as this round stored it ([`FlowState::reshield`]): the claim
/// of the collateral, or what `F` holds to a fresh alias of `P`.
///
/// # Errors
/// [`SdkError::MissingState`] if the round holds no such reshield; [`SdkError::DeploymentMismatch`]
/// if `d` is not the deployment the flow started on; [`SdkError::ZeroAmount`] for a reshield of
/// nothing; [`SdkError::Encode`] if a message does not encode.
pub fn plan_reshield(
    d: &Deployment,
    state: &FlowState,
    asset: Asset,
    fee: InboxFee,
) -> Result<PrivatePlan, SdkError> {
    same_deployment(d, state)?;
    let reshield = state
        .reshield(asset)
        .ok_or_else(|| SdkError::MissingState(format!("this round reshields no {asset:?}")))?;
    if reshield.amount == 0 {
        return Err(SdkError::ZeroAmount("a reshield"));
    }
    match asset {
        Asset::Collateral => claim(d, state, reshield, fee),
        Asset::Stable => {
            let from = d.holding(state.one_time.account);
            let to = state.from.account().blinded(&reshield.alias);
            let msg = Message::Transfer {
                to,
                amount: reshield.amount,
            };
            back_to_purse(state, reshield, (from, d.holding(to)), &msg, fee)
        }
        Asset::Native => {
            let from = Actor::native_balance(state.one_time.account);
            let to = state.from.account().blinded(&reshield.alias);
            let msg = native_token::Message::Transfer {
                to,
                amount: reshield.amount,
            };
            back_to_purse(
                state,
                reshield,
                (from, Actor::native_balance(to)),
                &msg,
                fee,
            )
        }
    }
}

/// `msg` at `F`'s actor `from`, signed by `F`, whose credit reaches `P` at the aliased actor `to`
/// inside the proof.
fn back_to_purse(
    state: &FlowState,
    reshield: &Reshield,
    (from, to): (Actor, Actor),
    msg: &impl borsh::BorshSerialize,
    fee: InboxFee,
) -> Result<PrivatePlan, SdkError> {
    let p = state.from.account();
    let entry = call(from, msg)?;
    let mut plan = unsigned(reshield.asset, entry, (p, fee), reshield.sender);
    plan.public.insert(0, from);
    plan.signer_marks = vec![from];
    plan.signers = vec![state.one_time.account];
    plan.private = vec![PrivateAccount {
        account: p,
        role: Role::PaysFee,
        openings: vec![reshield.alias],
    }];
    plan.promoted = vec![to];
    Ok(plan)
}

fn claim(
    d: &Deployment,
    state: &FlowState,
    reshield: &Reshield,
    fee: InboxFee,
) -> Result<PrivatePlan, SdkError> {
    let body = MessageBody {
        from: d.vault(state.bid.position, state.bid.nonce),
        to: d.holding(state.bid.collateral_to),
        message: encode(&Internal::IncreaseBalance {
            definition: reshield.definition,
            amount: reshield.amount,
        })?,
    };
    let p = state.from.account();
    let entry = Entry::Claim(body);
    let mut plan = unsigned(Asset::Collateral, entry, (p, fee), reshield.sender);
    plan.private = vec![
        PrivateAccount {
            account: state.target.account(),
            role: Role::IsPaid,
            openings: vec![reshield.alias],
        },
        part(p, Role::PaysFee),
    ];
    Ok(plan)
}
