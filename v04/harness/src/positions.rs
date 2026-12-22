//! Host positions on the [`World`]: a fresh owner is funded by the whale, opens a position
//! through the host's proxy and generates debt, which the host's mint authority mints.

use lee::{AccountId, Actor};
use mock_host_core::{HostMsg, is_unsafe, mint_authority_id, position_id, vault_id};

use crate::{
    Key, World,
    world::{MIN_CR_RAY, Owner, RAY, SCENARIO_PRICE_FACTOR_RAY},
};

impl World {
    /// A fresh owner gets `collateral` from the whale, opens a position with it through the
    /// host's proxy and generates `debt`; then the oracle publishes a price at which the position
    /// is unsafe at [`MIN_CR_RAY`]: `debt * SCENARIO_PRICE_FACTOR_RAY / collateral`, or, if that
    /// leaves the position safe, a price 25 % past the threshold. Returns the position account.
    pub fn open_unsafe_position(&mut self, collateral: u128, debt: u128) -> AccountId {
        let label = format!("owner-{}", self.owners.len());
        let (key, owner, position) = self.open_position(&label, collateral, debt);
        let price = unsafe_price(collateral, debt);
        assert!(
            is_unsafe(collateral, debt, price, MIN_CR_RAY),
            "the position must be unsafe at the published price"
        );
        self.set_price(price);
        self.owners.push(Owner {
            key,
            account: owner,
            position,
        });
        position
    }

    /// A fresh signer `label` gets `collateral` from the whale, opens a host position with it
    /// and generates `debt`, which the host mints to the owner's stablecoin holding (a derived
    /// account: the owner's own account holds collateral). Returns its key, account and position.
    pub fn open_position(
        &mut self,
        label: &str,
        collateral: u128,
        debt: u128,
    ) -> (Key, AccountId, AccountId) {
        let (_, owner) = self.chain.key(label);
        self.open_position_paying(label, collateral, debt, owner)
    }

    /// [`World::open_position`] with the debt minted to `debt_to`'s stablecoin holding
    /// (`debt_to` is an owner, mapped by [`World::holding_account`]).
    pub fn open_position_paying(
        &mut self,
        label: &str,
        collateral: u128,
        debt: u128,
        debt_to: AccountId,
    ) -> (Key, AccountId, AccountId) {
        let (key, owner) = self.chain.key(label);
        self.chain.fund(owner, 1);
        let (token, host, cdef, sdef) = (
            self.token,
            self.host_prog,
            self.collateral_def,
            self.stable_def,
        );
        self.set_home(owner, cdef);
        self.ensure_holding(owner, cdef);
        self.ensure_holding(debt_to, sdef);
        let (owner_actor, proxy) = (Actor::new(owner, token), Actor::new(owner, host));
        let position = Actor::new(position_id(host, owner), host);

        self.transfer(self.whale, cdef, owner, collateral)
            .expect("the whale funds the owner");

        let open = self.host_proxied(HostMsg::OpenPosition { owner, collateral });
        let actors = [
            proxy,
            self.params,
            position,
            owner_actor,
            Actor::new(vault_id(host, owner), token),
            Actor::new(cdef, token),
        ];
        self.chain
            .send(proxy, &actors, &[&key], &open)
            .expect("the position opens");

        let to = self.holding(debt_to, sdef);
        let generate = self.host_proxied(HostMsg::GenerateDebt {
            normalized_debt: debt,
            to: to.account_id,
        });
        let actors = [
            proxy,
            self.params,
            position,
            self.mint_authority_actor(),
            Actor::new(sdef, token),
            to,
        ];
        self.chain
            .send(proxy, &actors, &[&key], &generate)
            .expect("debt is generated");
        (key, owner, position.account_id)
    }

    /// The token actor of the host's mint authority, `(mint_authority_id(H, params), T)`: the actor the
    /// host sends the stablecoin's `Mint` to. It keeps no state.
    pub fn mint_authority_actor(&self) -> Actor {
        Actor::new(
            mint_authority_id(self.host_prog, self.params.account_id),
            self.token,
        )
    }

    /// The owner whose position is `position`.
    ///
    /// # Panics
    /// If the world did not open `position`.
    pub fn owner_of(&self, position: AccountId) -> &Owner {
        self.owners
            .iter()
            .find(|owner| owner.position == position)
            .unwrap_or_else(|| panic!("the world opened no position {position:?}"))
    }

    fn host_proxied(&self, message: HostMsg) -> HostMsg {
        HostMsg::Proxy {
            params: self.params.account_id,
            message: Box::new(message),
        }
    }
}

/// The price `open_unsafe_position` publishes for `(collateral, debt)`.
fn unsafe_price(collateral: u128, debt: u128) -> u128 {
    let scenario = debt
        .checked_mul(SCENARIO_PRICE_FACTOR_RAY)
        .and_then(|scaled| scaled.checked_div(collateral))
        .expect("collateral is non-zero and the debt small enough")
        .max(1);
    if is_unsafe(collateral, debt, scenario, MIN_CR_RAY) {
        return scenario;
    }
    // Past the threshold `collateral * RAY / (debt * MIN_CR_RAY / RAY)`, by a quarter.
    let required = debt
        .checked_mul(MIN_CR_RAY)
        .and_then(|needed| needed.checked_div(RAY))
        .filter(|required| *required > 0)
        .expect("the debt is non-zero and small enough");
    collateral
        .checked_mul(RAY)
        .map(|scaled| scaled.div_ceil(required))
        .and_then(|threshold| threshold.checked_mul(5))
        .and_then(|raised| raised.checked_div(4))
        .and_then(|raised| raised.checked_add(1))
        .expect("the collateral is small enough")
}
