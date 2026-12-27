//! Account ids that come from outside: typed arguments, wallet and deployment files, a scanner cursor, a
//! host application's requests. Read them with [`parse_account_id`] (or [`deserialize`] in a serde struct),
//! never with `str::parse` or `AccountId`'s own `Deserialize`.
//!
//! The decoder behind both is `base58` 0.2.0, which panics on a text of more than 132 characters that
//! begins with enough `1`s (its buffer is 132 bytes; found by the `cursor_json` fuzz target on
//! 2026-12-27). No id is that long, so a text longer than any id is refused before it reaches the decoder.

use lee_core::account::{AccountId, AccountIdError};
use serde::{Deserialize, Deserializer};

/// The longest base58 text of 32 bytes: 58^43 < 2^256 < 58^44.
pub const MAX_ACCOUNT_ID_CHARS: usize = 44;

/// Why a text is not an account id.
#[derive(Debug, thiserror::Error)]
pub enum ParseAccountIdError {
    #[error("an account id has at most {MAX_ACCOUNT_ID_CHARS} characters, this has {0}")]
    TooLong(usize),
    #[error(transparent)]
    Invalid(#[from] AccountIdError),
}

/// The account id that `text` spells in base58. Refuses any other text and never panics.
pub fn parse_account_id(text: &str) -> Result<AccountId, ParseAccountIdError> {
    // Bytes, not characters: the count that bounds the decoder's work. They are equal for base58.
    if text.len() > MAX_ACCOUNT_ID_CHARS {
        return Err(ParseAccountIdError::TooLong(text.chars().count()));
    }
    Ok(text.parse()?)
}

/// For `#[serde(deserialize_with = "...")]` on an `AccountId` field: `AccountId`'s own `Deserialize`
/// goes straight to the decoder.
pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<AccountId, D::Error> {
    parse_account_id(&String::deserialize(d)?).map_err(serde::de::Error::custom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::OVERLONG_ID;

    #[test]
    fn every_account_id_is_read_back() {
        // Leading zero bytes become leading `1`s, one each, so they give the shortest and the longest texts.
        let mut longest = 0;
        for zeros in 0..=32 {
            for fill in [0x01, 0x7F, 0xFF] {
                let mut bytes = [fill; 32];
                bytes[..zeros].fill(0);
                let id = AccountId::new(bytes);
                let text = id.to_string();
                assert_eq!(parse_account_id(&text).expect("an id"), id, "{text}");
                longest = longest.max(text.len());
            }
        }
        assert_eq!(longest, MAX_ACCOUNT_ID_CHARS);
    }

    #[test]
    fn a_text_that_is_no_account_id_is_refused_and_never_panics() {
        assert!(matches!(
            parse_account_id(OVERLONG_ID),
            Err(ParseAccountIdError::TooLong(n)) if n == OVERLONG_ID.len()
        ));
        // Every length around the decoder's 132-byte buffer, with every kind of tail.
        for ones in 0..=300 {
            for tail in [
                "",
                "3",
                "z",
                "0",
                "\u{e9}",
                "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            ] {
                let text = "1".repeat(ones) + tail;
                if let Ok(id) = parse_account_id(&text) {
                    assert_eq!(id.to_string(), text);
                }
            }
        }
        for text in [
            "",
            "not base58!",
            "0OIl",
            " 11111111111111111111111111111111",
        ] {
            assert!(
                matches!(parse_account_id(text), Err(ParseAccountIdError::Invalid(_))),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_text_that_is_too_long_says_so() {
        let e = parse_account_id(&"\u{e9}".repeat(45)).expect_err("too long");
        assert_eq!(
            e.to_string(),
            "an account id has at most 44 characters, this has 45"
        );
    }
}
