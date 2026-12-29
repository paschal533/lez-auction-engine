//! u128 as a decimal string (`#[serde(with = "crate::dec")]`): every boundary the app crosses (C
//! JSON, module, `.rep`, QML) loses precision above 2^53, so amounts never travel as JSON numbers.
//! `dec::opt` does the same for `Option<u128>` (`null` for `None`).

use serde::{Deserialize, Deserializer, Serializer};

pub fn serialize<S: Serializer>(v: &u128, s: S) -> Result<S::Ok, S::Error> {
    s.collect_str(v)
}

pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u128, D::Error> {
    String::deserialize(d)?
        .parse::<u128>()
        .map_err(serde::de::Error::custom)
}

pub mod opt {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &Option<u128>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(v) => s.collect_str(v),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u128>, D::Error> {
        Option::<String>::deserialize(d)?
            .map(|s| s.parse::<u128>().map_err(serde::de::Error::custom))
            .transpose()
    }
}
