//! Token actor types (design note §6, ADR-062): the message set, the two actor states the token
//! program keeps and where a holding lives. The handler lives in the guest
//! (`programs/methods/guest/src/bin/token.rs`).
//!
//! A holding is one actor per (owner, definition): the token actor at
//! `pda(T, ["HOLDING", owner, definition])` ([`holding_actor`]), state `{ owner, definition,
//! balance }`. Junk credited to an account lands in other actors, so it never changes what a debit
//! of the real token costs. The owner's own token actor `(owner, T)` is a stateless proxy: it
//! authorises `Transfer`/`Sweep`/`Burn` and forwards a [`TokenMsg::Debit`] to the holding. A
//! definition is the actor state on the definition account, `{ supply, minter }`; nothing but
//! `NewDefinition` writes `(X, T)`. Each state starts with an 8-byte tag, so its encoding is never
//! empty (empty state deletes an actor state) and a holding can never be mistaken for a definition.
//!
//! A holding may also be private: the token program's private PDA bound to the same seed
//! ([`private_holding`]), with the same state. Its address takes the holder's keys, so
//! [`TokenMsg::TransferHeld`] names both holdings instead of deriving them
//! (`docs/spikes/S11.md`).

use auction_engine_params::seeds::{combine_seeds, seed_from_str};
use borsh::{BorshDeserialize, BorshSerialize};
use lee_core::{
    NullifierPublicKey,
    account::{AccountId, Actor},
    encryption::ViewingPublicKey,
    program::PdaSeed,
};

/// Tag of an encoded [`Definition`].
pub const TAG_DEFINITION: [u8; 8] = *b"TOKDEF01";
/// Tag of an encoded [`Holding`].
pub const TAG_HOLDING: [u8; 8] = *b"TOKHLD02";
/// Seed literal of a holding PDA, `pda(T, ["HOLDING", owner, definition])`.
pub const HOLDING_SEED: &str = "HOLDING";

/// What the token actor accepts. Variant order is part of the wire format.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum TokenMsg {
    /// At the definition account (empty state); authorised. Mints `initial_supply` to
    /// `initial_to`'s holding.
    NewDefinition {
        minter: Option<Actor>,
        initial_to: Option<AccountId>,
        initial_supply: u128,
    },
    /// At the owner's token actor `(owner, T)`; authorised. Debits the owner's holding of
    /// `definition`, which credits `to`'s holding synchronously.
    Transfer {
        definition: AccountId,
        to: AccountId,
        amount: u128,
    },
    /// At the owner's token actor; authorised. Moves the holding's whole balance, which must be at
    /// least `at_least`.
    Sweep {
        definition: AccountId,
        to: AccountId,
        at_least: u128,
    },
    /// At the owner's token actor; authorised. Debits the holding and lowers that definition's
    /// supply.
    Burn { definition: AccountId, amount: u128 },
    /// At the definition; only from its minter actor. Raises supply and credits `to`'s holding.
    MintTo { to: AccountId, amount: u128 },
    /// At `holding_actor(T, owner, definition)`, or at a private holding of `(owner, definition)`
    /// the seed authorises; only from an actor of the token program, with the token program's
    /// `HOLDING` seed (a leaf). Adds `amount`.
    Credit {
        owner: AccountId,
        definition: AccountId,
        amount: u128,
    },
    /// At the definition; only from an actor of the token program. Lowers supply.
    SupplyDown { amount: u128 },
    /// At any token actor; replies `StateReply` to `from`.
    ReadState,
    /// At `holding_actor(T, o, definition)`, or at a holding whose recorded owner is `o`; only
    /// from the owner's token actor `(o, T)`, unseeded.
    Debit {
        definition: AccountId,
        action: DebitAction,
    },
    /// At the owner's token actor `(owner, T)`; authorised; `amount` not zero.
    /// [`TokenMsg::Transfer`] with both holdings named by address, so either may be a private
    /// holding ([`private_holding`]), which the program cannot derive. Debits the holding at
    /// `from_holding`, which must be `owner`'s public holding or record `owner` as its owner, and
    /// credits `to`'s holding at `to_holding`, which must be `to`'s public holding or a private
    /// account the `HOLDING` seed of `(to, definition)` authorises.
    TransferHeld {
        definition: AccountId,
        from_holding: AccountId,
        to: AccountId,
        to_holding: AccountId,
        amount: u128,
    },
}

/// What a holding does with a [`TokenMsg::Debit`].
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum DebitAction {
    /// Debits `amount` and credits `to`'s holding.
    Transfer { to: AccountId, amount: u128 },
    /// Debits the whole balance, at least `at_least`, and credits `to`'s holding.
    Sweep { to: AccountId, at_least: u128 },
    /// Debits `amount` and lowers the definition's supply.
    Burn { amount: u128 },
    /// Debits `amount` and credits `to`'s holding at the address `holding`.
    TransferTo {
        to: AccountId,
        holding: AccountId,
        amount: u128,
    },
}

/// A token definition.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Definition {
    pub tag: [u8; 8],
    pub supply: u128,
    pub minter: Option<Actor>,
}

/// `owner`'s balance of `definition`. A holding debited to zero keeps its state.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Holding {
    pub tag: [u8; 8],
    pub owner: AccountId,
    pub definition: AccountId,
    pub balance: u128,
}

impl Definition {
    pub fn new(supply: u128, minter: Option<Actor>) -> Self {
        Self {
            tag: TAG_DEFINITION,
            supply,
            minter,
        }
    }

    /// Decodes a definition, `None` if the bytes are not exactly an encoded definition.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        borsh::from_slice::<Self>(bytes)
            .ok()
            .filter(|state| state.tag == TAG_DEFINITION)
    }
}

impl Holding {
    /// An empty holding of `owner` for `definition`.
    pub fn new(owner: AccountId, definition: AccountId) -> Self {
        Self {
            tag: TAG_HOLDING,
            owner,
            definition,
            balance: 0,
        }
    }

    /// Decodes a holding, `None` if the bytes are not exactly an encoded holding.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        borsh::from_slice::<Self>(bytes)
            .ok()
            .filter(|state| state.tag == TAG_HOLDING)
    }
}

/// `["HOLDING", owner, definition]`: the seed the token program grants on a `Credit`.
#[must_use]
pub fn holding_seed(owner: AccountId, definition: AccountId) -> PdaSeed {
    PdaSeed::new(combine_seeds(&[
        &seed_from_str(HOLDING_SEED),
        owner.value(),
        definition.value(),
    ]))
}

/// `owner`'s holding of `definition`: `(pda(T, holding_seed(owner, definition)), T)`.
#[must_use]
pub fn holding_actor(token: AccountId, owner: AccountId, definition: AccountId) -> Actor {
    Actor::new(
        AccountId::for_public_pda(&token, &holding_seed(owner, definition)),
        token,
    )
}

/// `owner`'s private holding of `definition` under the key set `(npk, vpk)`: the token program's
/// private PDA bound to [`holding_seed`], `AccountId::for_private_pda(T, holding_seed(owner,
/// definition), npk, vpk)`. The program cannot derive it (it never sees the keys), so messages
/// name it ([`TokenMsg::TransferHeld`]). `owner` is whatever the holding records: the holder's
/// regular private account or an alias of it.
#[must_use]
pub fn private_holding(
    token: AccountId,
    owner: AccountId,
    definition: AccountId,
    npk: &NullifierPublicKey,
    vpk: &ViewingPublicKey,
) -> AccountId {
    AccountId::for_private_pda(&token, &holding_seed(owner, definition), npk, vpk)
}

/// Whether a `Debit` of `definition` from `from` may debit `receiver`: only the owner's own token
/// actor `(o, T)` debits, and `receiver` must be `o`'s holding of `definition` (whole-actor `from`
/// check plus re-derivation, ADR-057).
#[must_use]
pub fn is_holding_owner(receiver: Actor, from: Option<Actor>, definition: AccountId) -> bool {
    let token = receiver.program_account_id;
    from.is_some_and(|from| {
        from.program_account_id == token
            && receiver == holding_actor(token, from.account_id, definition)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn account(byte: u8) -> AccountId {
        AccountId::new([byte; 32])
    }

    /// Literal: UTF-8, zero-padded to 32 bytes.
    fn lit(s: &str) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (slot, byte) in out.iter_mut().zip(s.bytes()) {
            *slot = byte;
        }
        out
    }

    #[test]
    fn holding_seed_matches_its_literal() {
        let (owner, definition) = (account(1), account(2));
        let mut hasher = Sha256::new();
        hasher.update(lit("HOLDING"));
        hasher.update(owner.value());
        hasher.update(definition.value());
        let expected: [u8; 32] = hasher.finalize().into();
        assert_eq!(holding_seed(owner, definition).as_bytes(), &expected);
        assert_ne!(
            holding_seed(definition, owner),
            holding_seed(owner, definition)
        );
    }

    #[test]
    fn holding_actor_is_the_token_pda() {
        let (token, owner, definition) = (account(9), account(1), account(2));
        let actor = holding_actor(token, owner, definition);
        assert_eq!(actor.program_account_id, token);
        assert_eq!(
            actor.account_id,
            AccountId::for_public_pda(&token, &holding_seed(owner, definition))
        );
    }

    #[test]
    fn only_the_owner_actor_may_debit() {
        let (token, other, owner, c, definition) =
            (account(9), account(8), account(1), account(3), account(2));
        let holding = holding_actor(token, owner, definition);
        assert!(is_holding_owner(
            holding,
            Some(Actor::new(owner, token)),
            definition
        ));
        for from in [
            None,
            Some(Actor::new(c, token)),
            Some(Actor::new(owner, other)),
            Some(holding),
        ] {
            assert!(!is_holding_owner(holding, from, definition), "{from:?}");
        }
        // The right owner, but another definition's holding.
        assert!(!is_holding_owner(
            holding,
            Some(Actor::new(owner, token)),
            account(4)
        ));
    }

    #[test]
    fn states_round_trip_and_are_never_empty() {
        let holding = Holding::new(account(1), account(2));
        assert_eq!(holding.balance, 0);
        let encoded = borsh::to_vec(&holding).expect("encodes");
        assert!(!encoded.is_empty());
        assert_eq!(Holding::decode(&encoded), Some(holding));

        let definition = Definition::new(0, None);
        let encoded = borsh::to_vec(&definition).expect("encodes");
        assert_eq!(Definition::decode(&encoded), Some(definition));
    }

    #[test]
    fn a_holding_does_not_decode_as_a_definition_or_back() {
        let holding = borsh::to_vec(&Holding::new(account(1), account(2))).expect("encodes");
        let definition = borsh::to_vec(&Definition::new(5, None)).expect("encodes");
        assert_eq!(Definition::decode(&holding), None);
        assert_eq!(Holding::decode(&definition), None);
        assert_eq!(Holding::decode(&[]), None);
    }

    #[test]
    fn token_msg_variant_indices_are_fixed() {
        let index = |msg: &TokenMsg| borsh::to_vec(msg).expect("encodes").first().copied();
        let credit = TokenMsg::Credit {
            owner: account(1),
            definition: account(2),
            amount: 3,
        };
        let debit = TokenMsg::Debit {
            definition: account(1),
            action: DebitAction::Burn { amount: 1 },
        };
        assert_eq!(index(&credit), Some(5));
        assert_eq!(index(&TokenMsg::ReadState), Some(7));
        assert_eq!(index(&debit), Some(8));
    }

    /// An amount whose 16 bytes all differ, so a reordered or truncated field shows.
    const AMOUNT: u128 = 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10;
    /// `AMOUNT`, little-endian, as borsh writes it.
    const AMOUNT_HEX: &str = "100f0e0d0c0b0a090807060504030201";
    const ACCOUNT_1: &str = "0101010101010101010101010101010101010101010101010101010101010101";
    const ACCOUNT_2: &str = "0202020202020202020202020202020202020202020202020202020202020202";
    const ACCOUNT_3: &str = "0303030303030303030303030303030303030303030303030303030303030303";

    fn hex(msg: &TokenMsg) -> String {
        borsh::to_vec(msg)
            .expect("encodes")
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn debit(action: DebitAction) -> TokenMsg {
        TokenMsg::Debit {
            definition: account(2),
            action,
        }
    }

    /// The bytes of the messages that existed before private holdings, as that encoding wrote
    /// them: appending variants must not move any of them.
    #[test]
    fn existing_messages_keep_their_bytes() {
        let cases = [
            (
                TokenMsg::Transfer {
                    definition: account(2),
                    to: account(3),
                    amount: AMOUNT,
                },
                ["01", ACCOUNT_2, ACCOUNT_3, AMOUNT_HEX].concat(),
            ),
            (
                debit(DebitAction::Transfer {
                    to: account(3),
                    amount: AMOUNT,
                }),
                ["08", ACCOUNT_2, "00", ACCOUNT_3, AMOUNT_HEX].concat(),
            ),
            (
                debit(DebitAction::Sweep {
                    to: account(3),
                    at_least: AMOUNT,
                }),
                ["08", ACCOUNT_2, "01", ACCOUNT_3, AMOUNT_HEX].concat(),
            ),
            (
                debit(DebitAction::Burn { amount: AMOUNT }),
                ["08", ACCOUNT_2, "02", AMOUNT_HEX].concat(),
            ),
            (
                TokenMsg::Credit {
                    owner: account(1),
                    definition: account(2),
                    amount: AMOUNT,
                },
                ["05", ACCOUNT_1, ACCOUNT_2, AMOUNT_HEX].concat(),
            ),
        ];
        for (msg, expected) in cases {
            assert_eq!(hex(&msg), expected, "{msg:?}");
        }
    }

    #[test]
    fn transfer_held_is_variant_nine() {
        let msg = TokenMsg::TransferHeld {
            definition: account(2),
            from_holding: account(4),
            to: account(3),
            to_holding: account(5),
            amount: AMOUNT,
        };
        let expected = [
            "09",
            ACCOUNT_2,
            &"04".repeat(32),
            ACCOUNT_3,
            &"05".repeat(32),
            AMOUNT_HEX,
        ]
        .concat();
        assert_eq!(hex(&msg), expected);
    }

    #[test]
    fn transfer_to_is_action_three() {
        let msg = debit(DebitAction::TransferTo {
            to: account(3),
            holding: account(5),
            amount: AMOUNT,
        });
        let expected = [
            "08",
            ACCOUNT_2,
            "03",
            ACCOUNT_3,
            &"05".repeat(32),
            AMOUNT_HEX,
        ]
        .concat();
        assert_eq!(hex(&msg), expected);
    }
}
