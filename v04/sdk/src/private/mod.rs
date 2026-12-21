//! The private bid (`docs/specs/2026-12-07-private-bid-design.md`): a bidder who holds stablecoin
//! privately funds a one-time public account `F`, `F` places the ordinary public bid, and
//! everything `F` then holds goes back to private holdings of the bidder's key set.
//!
//! Three steps and five to six transactions (ADR-087; `docs/spikes/S11.md`, rulings R14-1 to
//! R14-3): a native deshield (fee money for `F`) and a token deshield (the stablecoin), one after
//! the other since both spend the bidder's private account, each paying its fee into the fee inbox
//! inside its proof; the public bid, signed and paid by `F`; and one reshield per asset `F` holds
//! (two or three), each to a fresh owner alias and holding alias of the bidder's key set, drawn at
//! random and returned as a [`Receipt`] the caller must keep with the key set: without it the
//! reshielded holding cannot be spent.
//!
//! [`plan`] builds the privacy-preserving transactions as [`PrivatePlan`]s: what a prover needs,
//! with no proof or note in them. A plan is still a secret until its transaction has settled: it
//! names the bidder's private account next to `F` and carries the sender presentations, openings
//! and aliases that unlink the two, which the settled transaction shows only blinded. [`flow`] is
//! the resumable state machine that orders them; it does no I/O.
//!
//! These are our token's private holdings (ADR-062, ADR-087). They are not valid against the
//! engine on upstream's token until Plan 16 step 7: a one-time account here holds stablecoin and
//! collateral at once, which upstream's token cannot represent.
//!
//! No `Debug` output and no error text of this module prints a key, a seed, random bytes, an
//! alias, an opening, a presentation or the bidder's private account.
//!
//! What this hides, and what it does not: an observer does not see which private owner funded
//! `F`, nor who holds the collateral afterwards. Every amount is public (the deshields, the bid,
//! the reshields), and so is their timing: an observer can match a deshield to a bid by amount
//! and time. `F` bid, what it won, and that it reshielded, are public too.

mod debug;
pub mod flow;
pub mod plan;

use std::fmt;

use borsh::{BorshDeserialize, BorshSerialize};
use lee::{
    AccountId, Actor, PublicAccountEvidence, SenderPresentation,
    signature::{PublicAccountSecret, initial_key, public_account_id},
};
use lee_core::{NullifierPublicKey, encryption::ViewingPublicKey, program::PdaSeed};
use token_core::private_holding;

use crate::BidArgs;

pub use flow::{FlowState, advance};
pub use plan::{
    Deshields, Receipt, Reshield, draw_reshields, plan_deshield, plan_reshield, receipt,
};

/// The public halves of a private key set: its nullifier and viewing public keys. They fix the
/// key set's regular private account and every private holding it can hold; the secrets that
/// spend them stay with the prover. `Debug` prints none of it.
#[derive(Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct PrivateKeys {
    pub npk: NullifierPublicKey,
    pub vpk: ViewingPublicKey,
}

impl PrivateKeys {
    /// The key set's regular private account `P`.
    #[must_use]
    pub fn account(&self) -> AccountId {
        AccountId::for_regular_private_account(&self.npk, &self.vpk)
    }

    /// The private holding of `definition` recorded to `owner` under this key set.
    #[must_use]
    pub fn holding(&self, token: AccountId, owner: AccountId, definition: AccountId) -> AccountId {
        private_holding(token, owner, definition, &self.npk, &self.vpk)
    }
}

/// Where the bidder's private stablecoin sits: the holding of its key set recorded to its
/// regular account `P` (`owner_alias: None`) or to an alias `P.blinded(k)` (`Some(k)`, the shape a
/// reshield leaves). `Debug` does not print the alias.
#[derive(Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct PrivateHolder {
    pub keys: PrivateKeys,
    pub owner_alias: Option<[u8; 32]>,
}

impl PrivateHolder {
    /// The owner the holding records.
    #[must_use]
    pub fn owner(&self) -> AccountId {
        let account = self.keys.account();
        self.owner_alias
            .map_or(account, |alias| account.blinded(&alias))
    }

    /// How the owner's token actor presents itself to the holding: as the owner it records.
    #[must_use]
    pub const fn owner_presentation(&self) -> SenderPresentation {
        match self.owner_alias {
            None => SenderPresentation::Canonical,
            Some(alias) => SenderPresentation::Blinded(alias),
        }
    }
}

impl fmt::Debug for PrivateHolder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrivateHolder")
            .field("keys", &self.keys)
            .field("aliased", &self.owner_alias.is_some())
            .finish_non_exhaustive()
    }
}

/// Where a reshield sends what `F` holds. Only a private target is accepted (PRIV2): the bidder's
/// own key set, under fresh aliases each time (R14-1).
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

/// What `F` holds, or should hold.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, BorshSerialize, BorshDeserialize)]
pub struct Held {
    pub stable: u128,
    pub collateral: u128,
    pub native: u128,
}

impl Held {
    /// Whether `F` holds nothing.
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

/// An asset `F` holds: the stablecoin, the auction's collateral, or the native token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, BorshSerialize, BorshDeserialize)]
pub enum Asset {
    Stable,
    Collateral,
    Native,
}

impl Asset {
    /// The order reshields go in: the tokens first, whose fees `F` pays from its native
    /// balance, then the native balance, whose fee the target pays inside the proof.
    pub const RESHIELD_ORDER: [Self; 3] = [Self::Stable, Self::Collateral, Self::Native];
}

/// A fee paid into the fee inbox inside a proof, by a private account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InboxFee {
    /// The fee inbox's public account (the chain's `fee_inbox_account_id`).
    pub inbox: AccountId,
    pub amount: u128,
}

/// How a privacy-preserving transaction pays its fee. `Debug` does not print a private payer.
#[derive(Clone, Copy, PartialEq, Eq)]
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

/// A private account a proof witnesses. Its pre-state and membership proof are the prover's:
/// the plan does not know them. `Debug` prints only the kind and how many openings.
#[derive(Clone, PartialEq, Eq)]
pub enum PrivateAccount {
    /// The regular private account `account` of its key set. At the root, its actor of each of
    /// `signer_programs` holds a grant over itself. `openings` open the aliases it is named by.
    Regular {
        account: AccountId,
        signer_programs: Vec<AccountId>,
        openings: Vec<[u8; 32]>,
    },
    /// The private PDA at `address` bound to `binding` (program, seed), held by the key set whose
    /// regular account is `holder`. `openings` open the aliases it is named by.
    Holding {
        address: AccountId,
        holder: AccountId,
        binding: (AccountId, PdaSeed),
        openings: Vec<[u8; 32]>,
    },
}

/// One privacy-preserving transaction before it is proved. `Debug` prints the asset, the public
/// signers and how many of each part it has.
#[derive(Clone, PartialEq, Eq)]
pub struct PrivatePlan {
    /// What it moves.
    pub asset: Asset,
    /// The actor the root message is delivered to.
    pub root: Actor,
    /// The borsh encoding of the root message: a `TokenMsg` at a token actor, a
    /// `native_token::Message` at a native balance.
    pub message: Vec<u8>,
    /// Every public actor the proof touches, the root first when it is public.
    pub public: Vec<Actor>,
    /// The public actors marked `Signer`, each at an account in [`PrivatePlan::signers`].
    pub signer_marks: Vec<Actor>,
    /// The public accounts that sign; empty for a transaction with no public signer.
    pub signers: Vec<AccountId>,
    /// Admission evidence the transaction carries.
    pub evidence: Vec<PublicAccountEvidence>,
    /// The accounts the simulation admits besides seed-granted ones; `None`: any.
    pub admitted: Option<Vec<AccountId>>,
    /// The private accounts the proof witnesses.
    pub private: Vec<PrivateAccount>,
    /// How private senders present themselves; every actor not listed is canonical.
    pub presented: Vec<(Actor, SenderPresentation)>,
    /// Messages to these actors are promoted into the proof (a native credit to a private
    /// account).
    pub promoted: Vec<Actor>,
    pub fee: PrivateFee,
}

/// Where a flow is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Step {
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Flight {
    Deshield(Asset),
    Bid,
    Reshield(Asset),
}

/// What the bid did. Either way the reshield follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum BidOutcome {
    /// `F` paid `paid` stablecoin and received `received` collateral.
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
    /// Store these with the key set: they are what spending the reshielded holdings needs.
    pub receipts: Vec<Receipt>,
}

/// What a new flow needs ([`FlowState::start`]). `Debug` prints only `F` and the funding.
#[derive(Clone, PartialEq, Eq)]
pub struct Start {
    /// Where the stablecoin and the native money come from.
    pub from: PrivateHolder,
    /// Where the reshields go; a public target is refused.
    pub target: Target,
    pub one_time: OneTime,
    /// The bid; its `bidder` is replaced by `F`.
    pub bid: BidArgs,
    pub funding: Funding,
    /// 32 random bytes from the caller, from which the deshields' sender presentations are drawn
    /// and stored in the flow. Fresh for every flow: never reuse them, here or in a read.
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
    /// Everything `F` held is reshielded; the bid did what the outcome says. "Complete" means the
    /// flow finished and the funds are back in private holdings, not that the bid was filled:
    /// [`Completed::outcome`] says whether it was.
    Complete(Completed),
    /// A reshield did not land: the state names `F`, its key and what it holds. Resume it.
    ReshieldPending(Box<FlowState>),
}

/// What happened since the last action. `Debug` does not print a read's random bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The process restarted from the saved state.
    Resume,
    /// The transaction in flight settled.
    Landed(Flight),
    /// The transaction in flight was refused or dropped. For a reshield, if it lands despite the
    /// report, the next [`Event::Holdings`] records its receipt under the aliases it was sent
    /// with, provided `F`'s balance of that asset reads zero.
    NotLanded(Flight),
    /// The bid in flight settled, or was refused.
    BidSettled(BidOutcome),
    /// What `F` holds now, read from the chain, and 32 random bytes from which this round's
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
    /// Prove and send that deshield ([`plan_deshield`]); report it landed or not. A deshield
    /// reported not landed is asked for again, and each attempt that is included pays its
    /// in-proof fee: bounding the retries is the caller's job.
    Deshield(Asset),
    /// Send `plan_bid` with these arguments and a fresh time claim, signed and paid by `F`;
    /// report [`Event::BidSettled`].
    Bid(BidArgs),
    /// Find out whether the transaction in flight landed, and report it: [`Event::Landed`] or
    /// [`Event::NotLanded`], and for the bid [`Event::BidSettled`] or [`Event::NotLanded`]. Never
    /// send it again before knowing.
    Confirm(Flight),
    /// Read what `F` holds and report [`Event::Holdings`]. Every read that finds anything on `F`
    /// starts another round of reshields, whoever sent it there: bounding the rounds is the
    /// caller's job.
    ReadHoldings,
    /// Prove and send the reshield of that asset: [`plan_reshield`] of
    /// [`FlowState::reshield`]; report it landed or not.
    Reshield(Asset),
    /// The flow stopped.
    Finish(FlowResult),
    /// The flow had already finished: nothing to send.
    AlreadyDone(Completed),
}
