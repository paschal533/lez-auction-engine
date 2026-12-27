//! The session's holdings on upstream's token (ADR-089): an account is itself the holding of
//! one definition, a holding is initialised before it can be paid, and the account that holds
//! signs for it. So every identity of the examples keeps one account per definition it holds.

use lee::{AccountId, Actor};
use upstream_token_core::{Message as UpstreamTokenMsg, TokenState};

use super::{Live, Res, Setup, Signer, plan};
use crate::Plan;

/// A bidder's two accounts: one account holds one definition, so the stablecoin holding that pays
/// (and signs) is never the collateral holding that is paid.
pub struct Bidder {
    /// The stablecoin holding: `BidArgs::bidder`.
    pub payer: Signer,
    /// The collateral holding: `BidArgs::collateral_to`.
    pub collateral_to: AccountId,
}

/// `NewDefinition` at the definition's own actor of the token program `token`: `total_supply` of
/// the token `name` goes to `holding`. Both accounts sign and both token actors are marked:
/// upstream's token writes a definition, and its first holding, only where the account
/// authorises it.
///
/// # Errors
/// If the message does not encode.
pub fn definition_plan(
    token: AccountId,
    definition: AccountId,
    (name, total_supply): (&str, u128),
    mint_authority: Option<AccountId>,
    holding: AccountId,
) -> Res<Plan> {
    let (root, first) = (Actor::new(definition, token), Actor::new(holding, token));
    let new = UpstreamTokenMsg::NewDefinition {
        name: name.to_owned(),
        total_supply,
        mint_authority,
        holding,
    };
    plan(root, vec![root, first], vec![root, first], vec![], &new)
}

/// `InitializeHolding` at `holder`'s own actor of the token program `token`, which becomes an
/// empty holding of `definition` (the definition is asked, so it is declared); signed by
/// `holder`, marking that actor.
///
/// # Errors
/// If the message does not encode.
pub fn holding_plan(token: AccountId, holder: AccountId, definition: AccountId) -> Res<Plan> {
    let at = Actor::new(holder, token);
    let init = UpstreamTokenMsg::InitializeHolding { definition };
    let actors = vec![at, Actor::new(definition, token)];
    plan(at, actors, vec![at], vec![], &init)
}

/// Makes sure `holder`'s own account is a holding of `definition` on the token program `token`,
/// so that it can be paid: sends [`holding_plan`] unless it already is one.
///
/// # Errors
/// If the sequencer or the send fails, or the account holds another token state.
pub async fn ensure_holding(
    live: &mut Live,
    token: AccountId,
    holder: &Signer,
    definition: AccountId,
) -> Res<()> {
    let at = Actor::new(holder.account, token);
    let state = live.raw_state(at).await?.filter(|bytes| !bytes.is_empty());
    if let Some(bytes) = state {
        return match borsh::from_slice::<TokenState>(&bytes) {
            Ok(TokenState::Holding(held)) if held.definition_id == definition => Ok(()),
            _ => Err(format!("{} already holds another token state", holder.account).into()),
        };
    }
    let pl = holding_plan(token, holder.account, definition)?;
    live.run("token: init holding", &pl).await
}

impl Setup {
    /// [`definition_plan`] on the session's token.
    ///
    /// # Errors
    /// As [`definition_plan`].
    pub fn definition_plan(
        &self,
        definition: AccountId,
        named: (&str, u128),
        mint_authority: Option<AccountId>,
        holding: AccountId,
    ) -> Res<Plan> {
        definition_plan(self.p.token, definition, named, mint_authority, holding)
    }

    /// [`holding_plan`] on the session's token.
    ///
    /// # Errors
    /// As [`holding_plan`].
    pub fn holding_plan(&self, holder: AccountId, definition: AccountId) -> Res<Plan> {
        holding_plan(self.p.token, holder, definition)
    }

    /// [`ensure_holding`] on the session's token.
    ///
    /// # Errors
    /// As [`ensure_holding`].
    pub async fn ensure_holding(
        &self,
        live: &mut Live,
        holder: &Signer,
        definition: AccountId,
    ) -> Res<()> {
        ensure_holding(live, self.p.token, holder, definition).await
    }

    /// The signer of `owner`'s stablecoin holding: an account of its own, since `owner`'s
    /// account holds another definition. Its key derives from the session and `owner`.
    pub fn stable_holding_of(live: &mut Live, owner: AccountId) -> Signer {
        live.signer(&format!("{owner}/stable"))
    }

    /// The bidder `label`'s accounts, with nothing sent: the signer `label` is the stablecoin
    /// holding that pays, `{label}/collateral` the collateral holding that is paid.
    pub fn bidder(live: &mut Live, label: &str) -> Bidder {
        let payer = live.signer(label);
        let collateral_to = live.signer(&format!("{label}/collateral")).account;
        Bidder {
            payer,
            collateral_to,
        }
    }

    /// The bidder `label` ([`Setup::bidder`]) with `stable` of stablecoin
    /// ([`Setup::fund_stable`], against a position of the signer `{label}/position`) and an
    /// initialised, empty collateral holding to receive what it buys.
    ///
    /// # Errors
    /// If a send fails.
    pub async fn fund_bidder(&self, live: &mut Live, label: &str, stable: u128) -> Res<Bidder> {
        let bidder = Self::bidder(live, label);
        let minter = format!("{label}/position");
        self.fund_stable(live, &bidder.payer, &minter, stable)
            .await?;
        let collateral = live.signer(&format!("{label}/collateral"));
        self.ensure_holding(live, &collateral, self.collateral_def)
            .await?;
        Ok(bidder)
    }

    /// `holder`'s own account becomes a stablecoin holding (if it is not one yet) and is minted
    /// `stable`: the debt of a position the signer `minter` opens with as much collateral.
    ///
    /// # Errors
    /// If a send fails.
    pub async fn fund_stable(
        &self,
        live: &mut Live,
        holder: &Signer,
        minter: &str,
        stable: u128,
    ) -> Res<()> {
        self.ensure_holding(live, holder, self.stable_def).await?;
        let minter = live.signer(minter);
        self.open_position_paying(live, &minter, stable, stable, holder.account)
            .await?;
        Ok(())
    }
}
