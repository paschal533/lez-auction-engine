//! Token holdings on the [`World`], named by owner and definition, so that tests never build the
//! token program's messages or decode its states themselves (Plan 16, T5 step 3).
//!
//! The world's token is upstream's (ADR-089): one account holds one definition, a holding must
//! be initialised before it can be paid, and the account that holds signs for it. An identity
//! the world registers ([`World::home`]) is itself the holding of its *home* definition; its
//! holding of any other definition is an account derived from `(owner, definition)`, with a key
//! the world can always rebuild. A PDA, or an account the world did not register, is its own
//! holding whatever the definition.
//!
//! | Identity | Home | Derived when needed |
//! |---|---|---|
//! | whale, keeper, every position owner | collateral | stablecoin (an owner's minted debt) |
//! | a [`crate::bidding::Bidder`] | stablecoin | collateral (`collateral_to`) |
//! | [`crate::system::TAKER`] | protocol token | stablecoin (`coin_to`, the payer of `TakeDebt`) |

use lee::{AccountId, Actor, error::LeeError, signature::PublicAccountSecret};
use lee_core::program::TransactionEvent;
use sha2::{Digest as _, Sha256};
use upstream_token_core::{Message, TokenDefinition, TokenHolding, TokenState};

use crate::{Chain, Key, World};

impl Chain {
    /// The key [`Chain::key`] handed out for `account`, `None` if it handed out none (a PDA, or
    /// an account whose secret is kept elsewhere).
    pub fn key_of(&self, account: AccountId) -> Option<Key> {
        self.keys
            .values()
            .find(|key| key.account() == account)
            .cloned()
    }
}

/// The key of the account that holds `definition` for the identity `owner` away from its home.
fn derived_key(owner: AccountId, definition: AccountId) -> Key {
    let mut hasher = Sha256::new();
    hasher.update(b"holding/");
    hasher.update(owner.value());
    hasher.update(definition.value());
    Key::from_secret(PublicAccountSecret::new(hasher.finalize().into()))
}

impl World {
    /// Registers `owner` as an identity whose own account holds `definition`.
    pub(crate) fn set_home(&mut self, owner: AccountId, definition: AccountId) {
        self.homes.insert(owner, definition);
    }

    /// The definition `owner`'s own account holds, `None` if the world registered no identity
    /// `owner` (a PDA, or an account a test made itself).
    pub fn home(&self, owner: AccountId) -> Option<AccountId> {
        self.homes.get(&owner).copied()
    }

    /// The account that holds `owner`'s `definition`: `owner` itself if `definition` is its home
    /// or the world registered no identity `owner`, else the account derived from the pair. A
    /// derived account is no identity, so mapping twice changes nothing.
    pub fn holding_account(&self, owner: AccountId, definition: AccountId) -> AccountId {
        match self.home(owner) {
            Some(home) if home != definition => derived_key(owner, definition).account(),
            Some(_) | None => owner,
        }
    }

    /// The key that signs for `holding_account(owner, definition)`; `None` for a PDA.
    pub fn holding_key(&self, owner: AccountId, definition: AccountId) -> Option<Key> {
        match self.home(owner) {
            Some(home) if home != definition => Some(derived_key(owner, definition)),
            Some(_) | None => self.signer_for(owner),
        }
    }

    /// The key that signs for `account`: one the chain handed out, or that of a derived holding
    /// account [`World::ensure_holding`] made. `None` for a PDA.
    pub fn signer_for(&self, account: AccountId) -> Option<Key> {
        self.chain
            .key_of(account)
            .or_else(|| self.holding_keys.get(&account).cloned())
    }

    /// `account`'s token state as a holding, `None` if it has none.
    ///
    /// # Panics
    /// If the account is a token definition.
    pub fn token_holding(&self, account: AccountId) -> Option<TokenHolding> {
        let at = Actor::new(account, self.token);
        let bytes = self.chain.raw_state(at)?;
        match TokenState::decode(&bytes)? {
            TokenState::Holding(holding) => Some(holding),
            TokenState::Definition(_) => panic!("{at:?} is a definition, not a holding"),
        }
    }

    /// Makes sure `owner` can be paid `definition`: funds the holding account if it does not
    /// exist and sends `InitializeHolding`, unless it already holds `definition`. Nothing to do
    /// for an account nobody here can sign for (a PDA: its program initialises it).
    ///
    /// # Panics
    /// If the account holds another definition, or the initialisation fails.
    pub fn ensure_holding(&mut self, owner: AccountId, definition: AccountId) {
        let Some(key) = self.holding_key(owner, definition) else {
            return;
        };
        let account = key.account();
        self.holding_keys.insert(account, key.clone());
        if !self.chain.account_exists(account) {
            self.chain.fund(account, 1);
        }
        match self.token_holding(account) {
            Some(held) if held.definition_id == definition => return,
            Some(held) => panic!("{account:?} already holds {:?}", held.definition_id),
            None => {}
        }
        let at = Actor::new(account, self.token);
        let actors = [at, Actor::new(definition, self.token)];
        self.chain
            .send(
                at,
                &actors,
                &[&key],
                &Message::InitializeHolding { definition },
            )
            .expect("the holding is initialised");
    }

    /// `definition`'s total supply.
    ///
    /// # Panics
    /// If `definition` is not a token definition.
    pub fn supply(&self, definition: AccountId) -> u128 {
        self.try_supply(definition)
            .unwrap_or_else(|| panic!("no token definition at {definition:?}"))
    }

    /// `definition`'s total supply, `None` if the account holds no token state.
    ///
    /// # Panics
    /// If its token state is not a definition.
    pub fn try_supply(&self, definition: AccountId) -> Option<u128> {
        self.definition(definition).map(|state| state.total_supply)
    }

    /// The account allowed to mint `definition` (through its own token actor), `None` if nobody
    /// is (or there is no such definition).
    ///
    /// # Panics
    /// If the account's token state is not a definition.
    pub fn mint_authority(&self, definition: AccountId) -> Option<AccountId> {
        self.definition(definition)
            .and_then(|state| state.authority)
    }

    /// `from` pays `amount` of `definition` to `to`, signed by `holding_key(from, definition)`
    /// (by nobody, and so refused, when there is none). The recipient's holding must exist.
    pub fn transfer(
        &mut self,
        from: AccountId,
        definition: AccountId,
        to: AccountId,
        amount: u128,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let key = self.holding_key(from, definition);
        let signers: Vec<&Key> = key.iter().collect();
        let root = self.holding(from, definition);
        let recipient = self.holding(to, definition);
        let transfer = Message::Transfer {
            to: recipient.account_id,
            amount,
        };
        self.chain
            .send(root, &[root, recipient], &signers, &transfer)
    }

    fn definition(&self, definition: AccountId) -> Option<TokenDefinition> {
        let at = Actor::new(definition, self.token);
        let bytes = self.chain.raw_state(at)?;
        match TokenState::decode(&bytes)? {
            TokenState::Definition(state) => Some(state),
            TokenState::Holding(_) => panic!("state of {at:?} is not a token definition"),
        }
    }
}
