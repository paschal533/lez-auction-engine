//! The private bid (`docs/specs/2026-12-07-private-bid-design.md`): a bidder who holds stablecoin
//! privately funds a one-time public account `F`, `F` places the ordinary public bid, and
//! everything `F` then holds goes back to private holdings of the bidder's key set.
//!
//! Private accounts on upstream's token (ADR-093): an account holds one definition, so the bidder
//! brings two key sets. `P` holds its native money and its stablecoin, `Q` the collateral it wins.
//! `F` is one public account.
//!
//! The steps, each one transaction:
//! 0. `Q` becomes a collateral holding, if it is not one yet. This shows the collateral's
//!    definition and an alias, so do it long before a bid. An account that holds another token is
//!    refused before anything moves: what the engine paid it could never be claimed.
//! 1. The native deshield: money for `F`'s own two transactions.
//! 2. `F` becomes a stablecoin holding: a public transaction, signed and paid by `F`.
//! 3. The stablecoin deshield, which also binds a fresh alias of `Q`, so that a public transaction
//!    can pay it.
//! 4. The public bid, signed and paid by `F`. The engine pays the collateral to `Q`'s alias: it
//!    never sits on a public account. The credit waits in the chain's publication log.
//! 5. The claim: `Q` receives that credit. It names neither the alias, nor `F`, nor the auction.
//! 6. The stablecoin the bid did not spend goes back to `P` under a fresh alias, then `F`'s native
//!    money under another.
//!
//! Every proof pays its fee inside itself, from `P`. Spending what came back needs the key sets
//! and nothing else; a [`Receipt`] is a record of it.
//!
//! [`plan`] builds the privacy-preserving transactions as [`PrivatePlan`]s: what a prover needs,
//! with no proof or note in them. A plan is a secret until its transaction has settled: it names
//! the bidder's private accounts next to `F` and carries the factors that unlink them, which the
//! settled transaction shows only blinded. [`flow`] is the resumable state machine that orders
//! them; it does no I/O. [`direct`] is the other way to bid: one transaction, with its proof made
//! ahead of time and no one-time account.
//!
//! No `Debug` output and no error text of this module prints a key, a seed, random bytes, an
//! alias's factor, an opening, a presentation or a private account.
//!
//! What this hides, and what it does not: an observer does not see which private owner funded
//! `F`, nor who holds the collateral afterwards. Every amount is public, and so is its timing: an
//! observer can match a deshield to a bid by amount and time. `F`'s bid, what it won, the alias it
//! was paid to and what `F` sent back are public too.

mod debug;
pub mod direct;
pub mod flow;
pub mod plan;

use std::fmt;

use borsh::{BorshDeserialize, BorshSerialize};
use lee::{
    AccountId, Actor, MessageBody, PublicAccountEvidence, SenderPresentation,
    signature::{PublicAccountSecret, initial_key, public_account_id},
};
use lee_core::{NullifierPublicKey, encryption::ViewingPublicKey};

use crate::BidArgs;

pub use direct::{DirectBid, DirectStart, MAX_CLAIMS, plan_direct_bid, plan_direct_claim};
pub use flow::{FlowState, advance};
pub use plan::{
    Deshields, Receipt, Reshield, draw_reshields, payout, plan_deshield, plan_open_holding,
    plan_open_private, plan_open_target, plan_private_bid, plan_reshield, receipt,
};

/// The public halves of a private key set: its nullifier and viewing public keys. They fix the
/// key set's private account; the secrets that spend it stay with the prover. `Debug` prints none
/// of it.
#[derive(Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct PrivateKeys {
    pub npk: NullifierPublicKey,
    pub vpk: ViewingPublicKey,
}

impl PrivateKeys {
    /// The key set's private account. On upstream's token it is itself the holding of the one
    /// definition it was initialised for.
    #[must_use]
    pub fn account(&self) -> AccountId {
        AccountId::for_regular_private_account(&self.npk, &self.vpk)
    }
}

/// Where the collateral goes. Only a private target is accepted (PRIV2): a key set of the
/// bidder's that holds the collateral's definition, or nothing yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Private(PrivateKeys),
    /// Refused with [`crate::SdkError::ReshieldTargetPublic`].
    Public(AccountId),
}

/// A one-time public account `F`: a fresh key, used for one bid and never again (PRIV3, PA3).
///
/// `Debug` never prints the key. The encoded [`FlowState`] necessarily contains it, since a
/// resumed flow signs with it: store a saved state as a secret.
#[derive(Clone, PartialEq, Eq)]
pub struct OneTime {
    pub account: AccountId,
    key: PublicAccountSecret,
}

impl OneTime {
    /// A new one-time account from the operating system's randomness.
    #[must_use]
    pub fn generate() -> Self {
        Self::from_secret(PublicAccountSecret::new_os_random())
    }

    /// The one-time account of `key`.
    #[must_use]
    pub fn from_secret(key: PublicAccountSecret) -> Self {
        Self {
            account: public_account_id(&key),
            key,
        }
    }

    /// The key `F` signs with.
    #[must_use]
    pub const fn key(&self) -> &PublicAccountSecret {
        &self.key
    }

    /// Proof that `F` is a public account, which admits it while it does not exist yet.
    #[must_use]
    pub fn evidence(&self) -> PublicAccountEvidence {
        PublicAccountEvidence::Key(initial_key(&self.key))
    }
}

impl fmt::Debug for OneTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OneTime")
            .field("account", &self.account)
            .finish_non_exhaustive()
    }
}

/// What is left to bring back: what `F` holds, and the collateral the engine paid to the target's
/// alias that is not claimed yet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, BorshSerialize, BorshDeserialize)]
pub struct Held {
    pub stable: u128,
    /// The bid's payout, published for the target's alias and not claimed, as far as the caller
    /// knows ([`payout`] tells it from any other message to the alias).
    pub collateral: u128,
    pub native: u128,
}

impl Held {
    /// Whether nothing is left.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.stable == 0 && self.collateral == 0 && self.native == 0
    }

    /// The amount of `asset`.
    #[must_use]
    pub const fn of(&self, asset: Asset) -> u128 {
        match asset {
            Asset::Stable => self.stable,
            Asset::Collateral => self.collateral,
            Asset::Native => self.native,
        }
    }

    /// This with `asset` set to `amount`.
    #[must_use]
    pub const fn with(self, asset: Asset, amount: u128) -> Self {
        match asset {
            Asset::Stable => Self {
                stable: amount,
                ..self
            },
            Asset::Collateral => Self {
                collateral: amount,
                ..self
            },
            Asset::Native => Self {
                native: amount,
                ..self
            },
        }
    }
}

/// An asset of the flow: the stablecoin, the auction's collateral, or the native token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, BorshSerialize, BorshDeserialize)]
pub enum Asset {
    Stable,
    Collateral,
    Native,
}

impl Asset {
    /// The order things come back in: the collateral, claimed at the target's alias, then what `F`
    /// holds.
    pub const RESHIELD_ORDER: [Self; 3] = [Self::Collateral, Self::Stable, Self::Native];
}

/// A fee paid into the fee inbox inside a proof, by a private account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InboxFee {
    /// The fee inbox's public account (the chain's `fee_inbox_account_id`).
    pub inbox: AccountId,
    pub amount: u128,
}

/// How a privacy-preserving transaction pays its fee. `Debug` does not print a private payer.
#[derive(Clone, Copy, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum PrivateFee {
    /// Inside the proof: the private `payer`'s native balance pays `amount` to `recipient`'s
    /// public native balance (the fee inbox) after the root call, with no refund address.
    InProof {
        payer: AccountId,
        recipient: AccountId,
        amount: u128,
    },
    /// Declared by the public signer `payer`, as a public transaction declares it.
    Declared { payer: AccountId },
}

/// What a private account does in a transaction, which is the key its witness must hold.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Role {
    /// Authorises its actors of these programs at the root: its authorization key.
    Spends(Vec<AccountId>),
    /// Pays the fee inside the proof, and may be paid: its authorization key, for the fee alone.
    PaysFee,
    /// Is only paid: its nullifier key.
    IsPaid,
}

/// A private account a proof witnesses. Its pre-state and membership proof are the prover's:
/// the plan does not know them. `Debug` prints only the role and how many openings.
#[derive(Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct PrivateAccount {
    pub account: AccountId,
    pub role: Role,
    /// The factors that open the aliases it is named by.
    pub openings: Vec<[u8; 32]>,
}

/// An alias a transaction binds to its account, so that a public transaction can pay it: the note
/// it publishes gives the alias back to the key set's viewing key and to nobody else. `Debug`
/// prints none of it.
#[derive(Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Binding {
    pub keys: PrivateKeys,
    pub opening: [u8; 32],
}

/// How a privacy-preserving transaction starts. `Debug` prints only which.
#[derive(Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Entry {
    /// `message` to `to`: a token `Message` at a token actor, a `native_token::Message` at a
    /// native balance.
    Call { to: Actor, message: Vec<u8> },
    /// Exactly this message, published in the clear and waiting for the private account it names.
    /// The prover finds its position in the publication log.
    Claim(MessageBody),
}

impl Entry {
    /// The actor the first message is delivered to.
    #[must_use]
    pub const fn destination(&self) -> Actor {
        match self {
            Self::Call { to, .. } => *to,
            Self::Claim(body) => body.to,
        }
    }
}

/// One privacy-preserving transaction before it is proved. `Debug` prints the asset, the public
/// signers and how many of each part it has.
#[derive(Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct PrivatePlan {
    /// What it moves.
    pub asset: Asset,
    pub entry: Entry,
    /// Every public actor the proof touches, the root first when it is public.
    pub public: Vec<Actor>,
    /// The public actors marked `Signer`, each at an account in [`PrivatePlan::signers`].
    pub signer_marks: Vec<Actor>,
    /// The public accounts that sign; empty for a transaction with no public signer.
    pub signers: Vec<AccountId>,
    /// Aliases of private accounts that authorise a public program, as a signer does: the proof
    /// answers for each. They are public.
    pub private_signers: Vec<Actor>,
    /// Admission evidence the transaction carries.
    pub evidence: Vec<PublicAccountEvidence>,
    /// The accounts the simulation admits besides seed-granted ones; `None`: any.
    pub admitted: Option<Vec<AccountId>>,
    /// The private accounts the proof witnesses.
    pub private: Vec<PrivateAccount>,
    /// Published messages its private accounts receive before it starts, besides
    /// [`Entry::Claim`]'s own.
    pub also_claimed: Vec<MessageBody>,
    /// How private senders present themselves; every actor not listed is canonical.
    pub presented: Vec<(Actor, SenderPresentation)>,
    /// Messages to these actors are promoted into the proof (a credit to a private account).
    pub promoted: Vec<Actor>,
    /// The aliases it binds.
    pub bound: Vec<Binding>,
    pub fee: PrivateFee,
}

/// Where a flow is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Step {
    /// Making sure the target can hold the collateral.
    Prepare,
    Deshield,
    Bid,
    Reshield,
    Done,
}

/// What the deshields move to `F`: the bid's stablecoin and the native money for `F`'s fees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Funding {
    pub stable: u128,
    pub native: u128,
}

/// A transaction of the flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, BorshSerialize, BorshDeserialize)]
pub enum Flight {
    /// The target becomes a collateral holding.
    OpenTarget,
    Deshield(Asset),
    /// `F` becomes a stablecoin holding.
    OpenHolding,
    Bid,
    /// The claim of the collateral, or a reshield of what `F` holds.
    Reshield(Asset),
}

/// What the bid did. Either way the reshield follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum BidOutcome {
    /// `F` paid `paid` stablecoin and the target's alias was paid `received` collateral.
    Filled { paid: u128, received: u128 },
    /// The bid was refused (the engine's error code, if known) or never landed; `F` keeps its
    /// stablecoin, which the reshield returns.
    Refused { code: Option<u32> },
    /// The flow was abandoned before the bid ([`Event::Abandon`]); what reached `F` is returned.
    NotMade,
}

/// A finished flow: what the bid did, and a receipt for every reshield that landed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completed {
    pub outcome: BidOutcome,
    /// What came back. Spending it needs the key sets only, but a receipt links them to `F`: keep
    /// it as a secret or drop it.
    pub receipts: Vec<Receipt>,
}

/// What a new flow needs ([`FlowState::start`]). `Debug` prints only `F` and the funding.
#[derive(Clone, PartialEq, Eq)]
pub struct Start {
    /// `P`: holds the stablecoin and the native money, and is paid back what is left.
    pub from: PrivateKeys,
    /// `Q`: is paid the collateral. A public target is refused, and so is `P`: one account holds
    /// one token.
    pub target: Target,
    pub one_time: OneTime,
    /// The bid; its `bidder` is replaced by `F` and its `collateral_to` by an alias of `Q`. The
    /// auction can be chosen later ([`FlowState::aim`]), its collateral cannot.
    pub bid: BidArgs,
    pub funding: Funding,
    /// 32 random bytes from the caller, from which the alias the collateral is paid to and the
    /// deshields' sender presentations are drawn. Fresh for every flow: never reuse them, here or
    /// in a read.
    pub entropy: [u8; 32],
}

impl fmt::Debug for Start {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Start")
            .field("one_time", &self.one_time)
            .field("funding", &self.funding)
            .finish_non_exhaustive()
    }
}

/// How a flow ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlowResult {
    /// Everything is back in private accounts; the bid did what the outcome says. "Complete" means the
    /// flow finished, not that the bid was filled:
    /// [`Completed::outcome`] says whether it was.
    Complete(Completed),
    /// A claim or a reshield did not land: the state names `F`, its key and what is left. Resume it.
    ReshieldPending(Box<FlowState>),
}

/// What happened since the last action. `Debug` does not print a read's random bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The process restarted from the saved state.
    Resume,
    /// The definition the target holds, as its owner reads its own notes; `None` if it holds no
    /// token yet.
    TargetHolds(Option<AccountId>),
    /// The transaction in flight settled.
    Landed(Flight),
    /// The transaction in flight was refused or dropped. For a reshield, if it lands despite the
    /// report, the next [`Event::Holdings`] records its receipt, provided nothing of that asset is
    /// left.
    NotLanded(Flight),
    /// The bid in flight settled, or was refused.
    BidSettled(BidOutcome),
    /// What is left now, read from the chain, and 32 random bytes from which this round's
    /// reshield aliases are drawn (and stored). Fresh for every read: never reuse them, here, in
    /// another flow or in a [`Start`].
    Holdings { held: Held, entropy: [u8; 32] },
    /// Give up a flow still deshielding: whatever reached `F` is reshielded and the outcome is
    /// [`BidOutcome::NotMade`]. Send it only knowing that the deshield in flight, if any, will
    /// not land (it was reported [`Event::NotLanded`] and its resend was not sent).
    Abandon,
}

impl Event {
    /// The event's name, without what it carries.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Resume => "Resume",
            Self::TargetHolds(_) => "TargetHolds",
            Self::Landed(_) => "Landed",
            Self::NotLanded(_) => "NotLanded",
            Self::BidSettled(_) => "BidSettled",
            Self::Holdings { .. } => "Holdings",
            Self::Abandon => "Abandon",
        }
    }
}

impl fmt::Debug for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Resume => f.write_str("Resume"),
            Self::TargetHolds(held) => f.debug_tuple("TargetHolds").field(held).finish(),
            Self::Landed(flight) => f.debug_tuple("Landed").field(flight).finish(),
            Self::NotLanded(flight) => f.debug_tuple("NotLanded").field(flight).finish(),
            Self::BidSettled(outcome) => f.debug_tuple("BidSettled").field(outcome).finish(),
            Self::Holdings { held, .. } => f
                .debug_struct("Holdings")
                .field("held", held)
                .finish_non_exhaustive(),
            Self::Abandon => f.write_str("Abandon"),
        }
    }
}

/// What the caller does next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Read which token the target holds, from its owner's notes, and report
    /// [`Event::TargetHolds`]. Notes that are behind the chain can cost the bid's collateral: the
    /// engine cannot see that a private account holds another token.
    ReadTarget,
    /// Prove and send [`plan_open_target`]; report it landed or not.
    OpenTarget,
    /// Send [`plan_open_holding`], signed and paid by `F`; report it landed or not.
    OpenHolding,
    /// Prove and send that deshield ([`plan_deshield`]); report it landed or not. A deshield
    /// reported not landed is asked for again, and each attempt that is included pays its
    /// in-proof fee: bounding the retries is the caller's job.
    Deshield(Asset),
    /// Send [`plan_private_bid`] with these arguments and a fresh time claim, signed and paid by `F`;
    /// report [`Event::BidSettled`]. It can wait: [`FlowState::aim`] changes the auction until it
    /// is sent.
    Bid(BidArgs),
    /// Find out whether the transaction in flight landed, and report it: [`Event::Landed`] or
    /// [`Event::NotLanded`], and for the bid [`Event::BidSettled`] or [`Event::NotLanded`]. Never
    /// send it again before knowing.
    Confirm(Flight),
    /// Read what is left and report [`Event::Holdings`]. Every read that finds anything starts
    /// another round, whoever sent it to `F`: bounding the rounds is the caller's job.
    ReadHoldings,
    /// Prove and send [`plan_reshield`] of that asset; report it landed or not. For the
    /// collateral this is the claim, which can wait: nothing on chain expires.
    Reshield(Asset),
    /// The flow stopped.
    Finish(FlowResult),
    /// The flow had already finished: nothing to send.
    AlreadyDone(Completed),
}
