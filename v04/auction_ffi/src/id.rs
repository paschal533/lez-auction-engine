//! An account id as the JSON carries it: 32 bytes, written in base58. In a request it may also be
//! the 64 hex characters `lez_core` uses.

use std::fmt;

use lee::AccountId;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The longest base58 text 32 bytes can have.
const MAX_BASE58_LEN: usize = 44;

/// `text`, base58 or 64 hex characters, as an account id. A text too long to be one is refused by its length alone, so the
/// decoder never sees it.
///
/// # Errors
/// What is wrong with it.
pub fn parse_id(text: &str) -> Result<AccountId, String> {
    let mut bytes = [0; 32];
    if hex::decode_to_slice(text, &mut bytes).is_ok() {
        return Ok(AccountId::new(bytes));
    }
    if text.len() > MAX_BASE58_LEN {
        return Err(format!(
            "{} characters is too long for an account id",
            text.len()
        ));
    }
    text.parse()
        .map_err(|_| format!("{text:?} is not a base58 account id"))
}

/// An [`AccountId`] in a request, a reply or a file.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Id(pub AccountId);

impl From<AccountId> for Id {
    fn from(id: AccountId) -> Self {
        Self(id)
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl fmt::Debug for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl Serialize for Id {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        parse_id(&String::deserialize(d)?)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_round_trips_and_anything_else_is_refused() {
        let id = Id(AccountId::new([7; 32]));
        let json = serde_json::to_string(&id).expect("json");
        assert_eq!(serde_json::from_str::<Id>(&json).expect("back"), id);
        assert_eq!(
            parse_id(&"07".repeat(32)),
            Ok(id.0),
            "as lez_core writes it"
        );
        for bad in ["", "0", "abc", &"1".repeat(45), &"z".repeat(4_000)] {
            assert!(parse_id(bad).is_err(), "{bad}");
        }
    }
}
