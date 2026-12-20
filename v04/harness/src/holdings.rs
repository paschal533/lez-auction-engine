//! Token holdings on the [`World`], named by owner and definition, so that tests never build the
//! token program's messages or decode its states themselves (Plan 16, T5 step 3).
//!
//! On our token (`token_core`) every holding is a token PDA of `(owner, definition)` (ADR-062):
//! the account that holds is the owner itself whatever the definition, the owner's own key signs
//! for it, and a holding is created by its first credit. So [`World::holding_account`] returns
//! the owner and [`World::ensure_holding`] does nothing; an identity's home definition
//! ([`World::home`]) is recorded and not yet used.

use lee::{AccountId, Actor, error::LeeError};
use lee_core::program::TransactionEvent;
use token_core::{Definition, TokenMsg};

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

    /// The account that holds `owner`'s `definition`: `owner` itself.
    pub fn holding_account(&self, owner: AccountId, _definition: AccountId) -> AccountId {
        owner
    }

    /// The key that signs for `holding_account(owner, definition)`; `None` for a PDA.
    pub fn holding_key(&self, owner: AccountId, definition: AccountId) -> Option<Key> {
        self.chain.key_of(self.holding_account(owner, definition))
    }

    /// Makes sure `owner` can be paid `definition`. Nothing to do: a first credit creates the
    /// holding.
    pub fn ensure_holding(&mut self, _owner: AccountId, _definition: AccountId) {}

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
        self.definition(definition).map(|state| state.supply)
    }

    /// The account allowed to mint `definition`, `None` if nobody is (or there is no such
    /// definition).
    ///
    /// # Panics
    /// If the account's token state is not a definition.
    pub fn mint_authority(&self, definition: AccountId) -> Option<AccountId> {
        self.definition(definition)
            .and_then(|state| state.minter)
            .map(|minter| minter.account_id)
    }

    /// `from` pays `amount` of `definition` to `to`, signed by `holding_key(from, definition)`
    /// (by nobody, and so refused, when there is none).
    pub fn transfer(
        &mut self,
        from: AccountId,
        definition: AccountId,
        to: AccountId,
        amount: u128,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let key = self.holding_key(from, definition);
        let signers: Vec<&Key> = key.iter().collect();
        let root = Actor::new(self.holding_account(from, definition), self.token);
        let actors = [
            root,
            self.holding(from, definition),
            self.holding(to, definition),
        ];
        let transfer = TokenMsg::Transfer {
            definition,
            to,
            amount,
        };
        self.chain.send(root, &actors, &signers, &transfer)
    }

    fn definition(&self, definition: AccountId) -> Option<Definition> {
        let at = Actor::new(definition, self.token);
        self.chain.raw_state(at).map(|bytes| {
            Definition::decode(&bytes)
                .unwrap_or_else(|| panic!("state of {at:?} is not a token definition"))
        })
    }
}
