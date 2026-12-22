//! Plans against a config whose host is upstream's stablecoin
//! ([`HostKind::UpstreamStablecoin`](crate::HostKind), ADR-092): the stablecoin's own addresses
//! and the actors its side of a liquidation touches.
//!
//! The SDK does not depend on upstream's crates (the patched stablecoin is not published), so
//! the four address derivations below repeat `stablecoin_core`'s. The three fixed seeds are
//! pinned here against the values upstream's own tests print; all four addresses are compared
//! with upstream's functions, and the plans sent to the real stablecoin, in
//! `v04/upstream_host_tests/tests/sdk_plans.rs`, a crate outside the workspace and outside CI.
//!
//! What differs from the mock kind:
//! - `Init`: [`InitArgs::host`](crate::InitArgs) is [`stablecoin_engine`], `stable_def` is
//!   [`stablecoin_definition`], `oracle` is the price actor the stablecoin itself names,
//!   `clock` is the chain's clock actor (any other is refused), and `host_kind` is
//!   `UpstreamStablecoin`. [`plan_init`](crate::plan_init) declares the same actors on both
//!   kinds. `Init` does not prove that the stablecoin has bound this config as its liquidation
//!   engine: until its admin does, every `Liquidate` fails. Check the binding before use.
//! - `Liquidate`: [`LiquidateArgs::position`](crate::LiquidateArgs) is the owner's account, and
//!   the host actors are [`upstream_host_actors`].
//! - `SetCollateral`, `ObserveFeed`, `Bid`, `ClaimLeftover`, `SettleEmpty` and `CheckSolvency`
//!   declare the same actors as on the mock kind, with [`Deployment::host`] the stablecoin's
//!   engine actor.
//! - A collateral type's pin bounds (`feed_min_raw`, `feed_max_raw`,
//!   [`OracleBounds`](crate::OracleBounds)) are compared with the price as the engine reads it
//!   on this kind: RAY, collateral per coin, after the pair's order is resolved. They are not
//!   the oracle's raw `Q64.64` number.

use lee::{AccountId, Actor};
use lee_core::program::PdaSeed;
use sha2::{Digest as _, Sha256};

use crate::Deployment;

/// The domain of the stablecoin's engine account (`stablecoin_core::compute_engine_pda_seed`).
const ENGINE_DOMAIN: &[u8] = b"STABLECOIN__PROTOCOL_PARAMS_____";
/// The domain of the stablecoin's token definition.
const DEFINITION_DOMAIN: &[u8] = b"STABLECOIN__DEFINITION__________";
/// The domain of the surplus holding accrued fees are minted to.
const SURPLUS_HOLDING_DOMAIN: &[u8] = b"STABLECOIN__MASTER_HOLDING______";
/// The domain of an owner's collateral vault, hashed after the owner's account.
const POSITION_VAULT_DOMAIN: &[u8] = b"POSITION_VAULT";

/// `sha256` of `parts` in order: upstream's `hash_seed`.
fn seed(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part);
    }
    hasher.finalize().into()
}

/// The account of the program `stablecoin` at the seed of `parts`.
fn pda(stablecoin: AccountId, parts: &[&[u8]]) -> AccountId {
    AccountId::for_public_pda(&stablecoin, &PdaSeed::new(seed(parts)))
}

/// The engine actor of the stablecoin program `stablecoin`: what `Init` names as the host, and
/// what the engine reads and sends its freeze to.
#[must_use]
pub fn stablecoin_engine(stablecoin: AccountId) -> Actor {
    Actor::new(pda(stablecoin, &[ENGINE_DOMAIN]), stablecoin)
}

/// The stablecoin's token definition: what `Init` names as `stable_def`.
#[must_use]
pub fn stablecoin_definition(stablecoin: AccountId) -> AccountId {
    pda(stablecoin, &[DEFINITION_DOMAIN])
}

/// The holding the stablecoin mints accrued stability fees to.
#[must_use]
pub fn surplus_holding(stablecoin: AccountId) -> AccountId {
    pda(stablecoin, &[SURPLUS_HOLDING_DOMAIN])
}

/// The collateral vault of `owner`'s position.
#[must_use]
pub fn position_vault(stablecoin: AccountId, owner: AccountId) -> AccountId {
    pda(
        stablecoin,
        &[owner.value().as_slice(), POSITION_VAULT_DOMAIN],
    )
}

/// The actors upstream's stablecoin touches when it seizes `owner`'s position for the
/// deployment `d`, for [`plan_liquidate`](crate::plan_liquidate)'s `host_actors`: the position
/// `(owner, S)`, its collateral vault, and what the stablecoin's fee accrual mints through,
/// its token definition and its surplus holding. The stablecoin accrues before it judges the
/// position, and the mint's credit is an asynchronous message: without the last two a
/// liquidation fails whenever fees have accrued since the last accrual.
///
/// `S` is the program of `d.host`. Only meaningful when `d.host_kind` is
/// `UpstreamStablecoin`; on a mock deployment the list names nothing the host touches and the
/// plan fails in simulation.
#[must_use]
pub fn upstream_host_actors(d: &Deployment, owner: AccountId) -> [Actor; 4] {
    let stablecoin = d.host.program_account_id;
    [
        Actor::new(owner, stablecoin),
        d.holding(position_vault(stablecoin, owner)),
        d.holding(d.stable_def),
        d.holding(surplus_holding(stablecoin)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8; 32]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The three fixed seeds, as upstream's own tests print them
    /// (`stablecoin/core/src/lib.rs`, `the_*_seed_is_unchanged_from_v0_2_5`, at the pin).
    #[test]
    fn the_fixed_seeds_are_upstream_s() {
        assert_eq!(
            hex(&seed(&[ENGINE_DOMAIN])),
            "998dcdf7cba5f45df1e2296055d5f1f26e69ad24fc4feedc1f1a034c1539e0fd"
        );
        assert_eq!(
            hex(&seed(&[DEFINITION_DOMAIN])),
            "8251e63f0096a09bcf24b5eed3be2b8e385350826d5ef5d6e6a01554ec9e4aa0"
        );
        assert_eq!(
            hex(&seed(&[SURPLUS_HOLDING_DOMAIN])),
            "432f53122869e896f19173a7709f366154aa4127efe54e2b57ece812891578f7"
        );
    }

    /// A vault's seed hashes the owner's 32 bytes and then the domain, so two owners have two
    /// vaults and no owner's vault is one of the fixed accounts.
    #[test]
    fn a_position_vault_is_its_owner_s() {
        let (a, b) = (AccountId::new([1; 32]), AccountId::new([2; 32]));
        let mut whole = [1_u8; 32].to_vec();
        whole.extend_from_slice(POSITION_VAULT_DOMAIN);
        assert_eq!(
            seed(&[a.value().as_slice(), POSITION_VAULT_DOMAIN]),
            seed(&[whole.as_slice()])
        );
        let program = AccountId::new([9; 32]);
        let fixed = [
            stablecoin_engine(program).account_id,
            stablecoin_definition(program),
            surplus_holding(program),
        ];
        let (vault_a, vault_b) = (position_vault(program, a), position_vault(program, b));
        assert_ne!(vault_a, vault_b);
        assert!(!fixed.contains(&vault_a) && !fixed.contains(&vault_b));
        assert_ne!(vault_a, position_vault(AccountId::new([8; 32]), a));
    }
}
