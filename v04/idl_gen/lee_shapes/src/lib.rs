//! LEZ types the engine's messages carry that SPEL v0.8.1's IDL generator does not know by name.
//!
//! The generator reads sources, and only of the crate itself and of its `path` dependencies, so it
//! cannot see into LEZ's `lee_core`. It has a built-in name for `AccountId`, but none for `Actor`.
//! `engine_core` names this crate as an optional dependency behind its feature `idl`, which no
//! build turns on: the generator finds it in the manifest, and no program links it. The test
//! below pins that the copy encodes as the original. Delete this crate once SPEL knows `Actor`.
#![forbid(unsafe_code)]

use lee_core::account::AccountId;

/// `lee_core::account::Actor`: one program's state at one account.
pub struct Actor {
    /// The account.
    pub account_id: AccountId,
    /// The program, by the address it is deployed at.
    pub program_account_id: AccountId,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_copy_encodes_as_lee_core_s_actor() {
        let (account, program) = (AccountId::new([1; 32]), AccountId::new([2; 32]));
        let Actor {
            account_id,
            program_account_id,
        } = Actor {
            account_id: account,
            program_account_id: program,
        };
        assert_eq!(
            borsh::to_vec(&(account_id, program_account_id)).expect("encodes"),
            borsh::to_vec(&lee_core::account::Actor::new(account, program)).expect("encodes"),
        );
    }
}
