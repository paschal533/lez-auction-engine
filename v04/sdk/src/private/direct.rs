//! The private bid in one transaction (ADR-094): the root is the engine's public `Bid`, and the
//! proof covers only the payment out of `P`'s private holding. There is no one-time account.
//!
//! The bid names an alias of `P` as the bidder and an alias of `Q` as the payee; the same
//! transaction binds the second, so the engine can pay it. Nothing in the proof reads the clock,
//! so it can be made for a moment that has not come: [`BidArgs::now_ms`] is that moment, and the
//! transaction is good from the first block that reads the clock at or after it until the slack
//! runs out. However slow the prover, the bid itself is one transaction in one block.
//!
//! The proof fixes what the bid pays. If the engine would charge less when the bid lands (a rival
//! left less debt, or the price fell so far that the whole lot is worth less than the bid), the
//! bid reverts and only its fee is paid. The live prover looks for that just before it sends.
//!
//! The payout waits at `Q`'s alias. It is claimed by a proof of its own ([`plan_direct_claim`]), or
//! by the next bid's ([`plan_direct_bid`] takes earlier bids to claim): one proof a bid.
//!
//! What is public: the auction, what the bid pays and receives, its time, and two aliases that are
//! new with every bid. What is not: `P`, `Q`, and that two bids are the same bidder's. A saved
//! [`DirectBid`] links all of it.

use std::fmt;

use borsh::{BorshDeserialize, BorshSerialize};
use lee::{AccountId, MessageBody, SenderPresentation};
use upstream_token_core::Internal;

use super::{
    Asset, Binding, Entry, InboxFee, PrivateAccount, PrivateKeys, PrivatePlan, Role, Target,
    plan::{FEE_PAYER, SPENDER, encode, factor, part, payout_alias, unsigned},
};
use crate::{BidArgs, Deployment, SdkError, plan_bid};

/// Leads every encoded [`DirectBid`]; a change of the layout changes it.
const DIRECT_TAG: [u8; 8] = *b"PRVDIR01";
/// The purpose of the factor of the alias the bid names as its bidder.
const BIDDER: [u8; 32] = *b"private-bid/direct/bidder.......";
/// How many earlier payouts one transaction can claim: with `P` and `Q` that fills the seven
/// private actions every transaction of the wallet has, so more would stand out by its size.
pub const MAX_CLAIMS: usize = 5;

/// What a new direct bid needs. `Debug` prints only the bid's limits.
#[derive(Clone, PartialEq, Eq)]
pub struct DirectStart {
    /// `P`: holds the stablecoin and the native money for the fee.
    pub from: PrivateKeys,
    /// `Q`: is paid the collateral. A public target is refused, and so is `P`.
    pub target: Target,
    /// The definition `Q` holds, as its owner reads its own notes. Notes that are behind the
    /// chain can cost the payout: the engine cannot see what a private account holds.
    pub target_holds: Option<AccountId>,
    /// The bid. Its `bidder` and `collateral_to` are replaced; its `now_ms` is the moment it is
    /// for, a multiple of the engine's clock granularity.
    pub bid: BidArgs,
    /// 32 random bytes from the caller. Fresh for every bid, also for one made again.
    pub entropy: [u8; 32],
}

impl fmt::Debug for DirectStart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectStart")
            .field("max_debt_in", &self.bid.max_debt_in)
            .field("min_collateral_out", &self.bid.min_collateral_out)
            .field("now_ms", &self.bid.now_ms)
            .finish_non_exhaustive()
    }
}

/// One direct bid: what it was made of, and what finds its payout. Store it as a secret until the
/// payout is claimed: its seed links the bid to the bidder. It holds no key. `Debug` prints only
/// the bid's limits.
#[derive(Clone, PartialEq, Eq)]
pub struct DirectBid {
    /// `P`.
    pub from: PrivateKeys,
    /// `Q`.
    pub target: PrivateKeys,
    /// The bid, with `bidder` an alias of `P` and `collateral_to` an alias of `Q`.
    pub bid: BidArgs,
    /// The token program and the stablecoin of the deployment.
    pub token: AccountId,
    pub stable_def: AccountId,
    /// The random seed the aliases and the sender presentations are drawn from.
    pub seed: [u8; 32],
}

impl fmt::Debug for DirectBid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectBid")
            .field("max_debt_in", &self.bid.max_debt_in)
            .field("min_collateral_out", &self.bid.min_collateral_out)
            .field("now_ms", &self.bid.now_ms)
            .finish_non_exhaustive()
    }
}

impl DirectBid {
    /// A new direct bid on deployment `d`. `others` are the caller's other saved bids.
    ///
    /// # Errors
    /// Before anything moves: [`SdkError::ReshieldTargetPublic`] for a public target;
    /// [`SdkError::TargetIsSource`] for a target that is the source;
    /// [`SdkError::TargetHoldsAnotherToken`] unless the target holds the auction's collateral
    /// ([`super::plan_open_private`] opens it); [`SdkError::ZeroAmount`] for a bid of nothing;
    /// [`SdkError::EntropyReused`] if one of `others` has the same random bytes.
    pub fn new(d: &Deployment, start: &DirectStart, others: &[Self]) -> Result<Self, SdkError> {
        let target = match &start.target {
            Target::Private(keys) => keys.clone(),
            Target::Public(_) => return Err(SdkError::ReshieldTargetPublic),
        };
        if target.account() == start.from.account() {
            return Err(SdkError::TargetIsSource);
        }
        if start.target_holds != Some(start.bid.collateral_def) {
            return Err(SdkError::TargetHoldsAnotherToken);
        }
        if start.bid.max_debt_in == 0 {
            return Err(SdkError::ZeroAmount("the bid"));
        }
        if others.iter().any(|other| other.seed == start.entropy) {
            return Err(SdkError::EntropyReused("a new direct bid"));
        }
        let bidder = factor(&start.entropy, &BIDDER, d.stable_def);
        let payee = payout_alias(&start.entropy, start.bid.collateral_def);
        Ok(Self {
            bid: BidArgs {
                bidder: start.from.account().blinded(&bidder),
                collateral_to: target.account().blinded(&payee),
                ..start.bid
            },
            from: start.from.clone(),
            target,
            token: d.token,
            stable_def: d.stable_def,
            seed: start.entropy,
        })
    }

    /// The factor of the target's alias the collateral is paid to.
    #[must_use]
    pub fn payout_opening(&self) -> [u8; 32] {
        payout_alias(&self.seed, self.bid.collateral_def)
    }

    /// How much `body` pays the target if it is this bid's payout: the collateral, from the
    /// auction's own vault, to the alias the bid bound. `None` for anything else.
    #[must_use]
    pub fn payout(&self, d: &Deployment, body: &MessageBody) -> Option<u128> {
        payout_of(d, &self.bid, body)
    }

    /// The payout of `amount` as the engine publishes it.
    fn payout_body(&self, d: &Deployment, amount: u128) -> Result<MessageBody, SdkError> {
        payout_body(d, &self.bid, amount)
    }

    fn same_deployment(&self, d: &Deployment) -> Result<(), SdkError> {
        if d.token != self.token || d.stable_def != self.stable_def {
            return Err(SdkError::DeploymentMismatch);
        }
        Ok(())
    }

    /// The saved form of this bid. It links the bid to the bidder; it holds no key.
    ///
    /// # Panics
    /// Never: encoding into memory does not fail.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let b = &self.bid;
        borsh::to_vec(&Wire {
            tag: DIRECT_TAG,
            from: self.from.clone(),
            target: self.target.clone(),
            accounts: [b.bidder, b.collateral_to, b.collateral_def, b.position],
            nonce: b.nonce,
            max_debt_in: b.max_debt_in,
            min_collateral_out: b.min_collateral_out,
            now_ms: b.now_ms,
            token: self.token,
            stable_def: self.stable_def,
            seed: self.seed,
        })
        .expect("a direct bid encodes into memory")
    }

    /// A bid saved by [`DirectBid::encode`].
    ///
    /// # Errors
    /// [`SdkError::Encode`] if `bytes` are not a saved direct bid.
    pub fn decode(bytes: &[u8]) -> Result<Self, SdkError> {
        let wire: Wire = borsh::from_slice(bytes)
            .ok()
            .filter(|wire: &Wire| wire.tag == DIRECT_TAG)
            .ok_or_else(|| SdkError::Encode("not a saved direct bid".to_owned()))?;
        let [bidder, collateral_to, collateral_def, position] = wire.accounts;
        Ok(Self {
            from: wire.from,
            target: wire.target,
            bid: BidArgs {
                bidder,
                collateral_to,
                collateral_def,
                position,
                nonce: wire.nonce,
                max_debt_in: wire.max_debt_in,
                min_collateral_out: wire.min_collateral_out,
                now_ms: wire.now_ms,
            },
            token: wire.token,
            stable_def: wire.stable_def,
            seed: wire.seed,
        })
    }
}

#[derive(BorshSerialize, BorshDeserialize)]
struct Wire {
    tag: [u8; 8],
    from: PrivateKeys,
    target: PrivateKeys,
    accounts: [AccountId; 4],
    nonce: u64,
    max_debt_in: u128,
    min_collateral_out: u128,
    now_ms: u64,
    token: AccountId,
    stable_def: AccountId,
    seed: [u8; 32],
}

/// How much `body` pays if it is the payout of `bid`: the collateral, from the auction's own
/// vault, to the bid's payee.
pub(super) fn payout_of(d: &Deployment, bid: &BidArgs, body: &MessageBody) -> Option<u128> {
    if body.from != d.vault(bid.position, bid.nonce) || body.to != d.holding(bid.collateral_to) {
        return None;
    }
    match borsh::from_slice(&body.message) {
        Ok(Internal::IncreaseBalance { definition, amount })
            if definition == bid.collateral_def =>
        {
            Some(amount)
        }
        Ok(_) | Err(_) => None,
    }
}

/// The payout of `amount` to the payee of `bid`, as the engine publishes it.
pub(super) fn payout_body(
    d: &Deployment,
    bid: &BidArgs,
    amount: u128,
) -> Result<MessageBody, SdkError> {
    Ok(MessageBody {
        from: d.vault(bid.position, bid.nonce),
        to: d.holding(bid.collateral_to),
        message: encode(&Internal::IncreaseBalance {
            definition: bid.collateral_def,
            amount,
        })?,
    })
}

/// The private accounts that receive the payouts of `won`, each once with every alias it is paid
/// at, and those payouts.
fn received(
    d: &Deployment,
    won: &[(&DirectBid, u128)],
) -> Result<(Vec<PrivateAccount>, Vec<MessageBody>), SdkError> {
    if won.len() > MAX_CLAIMS {
        return Err(SdkError::TooManyClaims {
            asked: won.len(),
            most: MAX_CLAIMS,
        });
    }
    let mut payees: Vec<PrivateAccount> = Vec::new();
    let mut bodies = Vec::with_capacity(won.len());
    for (bid, amount) in won {
        bid.same_deployment(d)?;
        if *amount == 0 {
            return Err(SdkError::ZeroAmount("a claim"));
        }
        bodies.push(bid.payout_body(d, *amount)?);
        let (account, opening) = (bid.target.account(), bid.payout_opening());
        match payees.iter_mut().find(|payee| payee.account == account) {
            Some(payee) => payee.openings.push(opening),
            None => payees.push(PrivateAccount {
                openings: vec![opening],
                ..part(account, Role::IsPaid)
            }),
        }
    }
    Ok((payees, bodies))
}

/// The one transaction of `bid`, also claiming what the earlier bids `won` were paid (each with
/// the amount its payout carries).
///
/// # Errors
/// [`SdkError::DeploymentMismatch`] if `d` is not the deployment a bid was made on;
/// [`SdkError::TooManyClaims`] for more than [`MAX_CLAIMS`]; [`SdkError::ZeroAmount`] for a claim
/// of nothing; [`SdkError::Encode`] if a message does not encode.
pub fn plan_direct_bid(
    d: &Deployment,
    bid: &DirectBid,
    won: &[(&DirectBid, u128)],
    fee: InboxFee,
) -> Result<PrivatePlan, SdkError> {
    bid.same_deployment(d)?;
    let public = plan_bid(d, &bid.bid)?;
    let p = bid.from.account();
    let (bidder, payee) = (d.holding(bid.bid.bidder), d.holding(bid.bid.collateral_to));
    let entry = Entry::Call {
        to: public.root,
        message: public.message,
    };
    let payer = factor(&bid.seed, &FEE_PAYER, d.stable_def);
    let mut plan = unsigned(Asset::Stable, entry, (p, fee), payer);
    // The bidder and the payee are private accounts, so neither is a public actor of the bid: the
    // proof answers for the first, and the payment to the second is published.
    let engine = public
        .actors
        .into_iter()
        .filter(|actor| *actor != bidder && *actor != payee);
    plan.public.splice(0..0, engine);
    plan.private_signers = vec![bidder];
    plan.presented.push((
        d.holding(p),
        SenderPresentation::Blinded(factor(&bid.seed, &SPENDER, d.stable_def)),
    ));
    plan.bound = vec![Binding {
        keys: bid.target.clone(),
        opening: bid.payout_opening(),
    }];
    let (payees, bodies) = received(d, won)?;
    plan.private = vec![PrivateAccount {
        openings: vec![factor(&bid.seed, &BIDDER, d.stable_def)],
        ..part(p, Role::Spends(vec![d.token]))
    }];
    plan.private.extend(payees);
    plan.also_claimed = bodies;
    Ok(plan)
}

/// The claim of `bid`'s payout of `received` collateral by its target, paid for by `P`. It names
/// neither the alias nor the auction. `entropy` is 32 fresh random bytes.
///
/// # Errors
/// [`SdkError::DeploymentMismatch`] if `d` is not the deployment the bid was made on;
/// [`SdkError::ZeroAmount`] for a claim of nothing; [`SdkError::Encode`] if a message does not
/// encode.
pub fn plan_direct_claim(
    d: &Deployment,
    bid: &DirectBid,
    amount: u128,
    entropy: &[u8; 32],
    fee: InboxFee,
) -> Result<PrivatePlan, SdkError> {
    let (payees, bodies) = received(d, &[(bid, amount)])?;
    let body = bodies
        .into_iter()
        .next()
        .ok_or(SdkError::ZeroAmount("a claim"))?;
    let p = bid.from.account();
    let payer = factor(entropy, &FEE_PAYER, bid.bid.collateral_def);
    let mut plan = unsigned(Asset::Collateral, Entry::Claim(body), (p, fee), payer);
    plan.private = payees;
    plan.private.push(part(p, Role::PaysFee));
    Ok(plan)
}
