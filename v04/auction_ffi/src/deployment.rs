//! The deployment file a client trusts: where the engine is, and what it must turn out to be.
//!
//! On LEZ 0.4 a program is an account, and its owner can replace its code unless the header is
//! immutable. An address alone therefore proves nothing, so the file can also pin the image id of
//! each program; [`crate::ctx::Ctx::config`] checks every pin before anything is planned.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{
    error::{Error, Result},
    id::Id,
};

/// One program: its account, and the image id its code must have (64 hex characters, the word
/// order of `spel program-id`) when the file pins one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    pub account: Id,
    #[serde(default)]
    pub image_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deployment {
    pub network: String,
    pub sequencer_url: String,
    pub engine: Program,
    pub host: Program,
    pub token: Program,
    /// The engine config that requests without one use.
    #[serde(default)]
    pub config: Option<Id>,
    /// The operator the config must name.
    #[serde(default)]
    pub engine_admin: Option<Id>,
    /// Hash of block 2, the first that differs on every chain (`sdk::scan::ANCHOR_BLOCK`). The
    /// development operations act only on the chain that has it.
    #[serde(default)]
    pub chain_anchor: Option<String>,
}

impl Deployment {
    pub fn from_json(text: &str, path: &str) -> Result<Self> {
        let bad = |reason: String| Error::Deployment {
            path: path.to_owned(),
            reason,
        };
        let d: Self = serde_json::from_str(text).map_err(|err| bad(err.to_string()))?;
        let hashes = [&d.engine.image_id, &d.host.image_id, &d.token.image_id];
        for hash in hashes.into_iter().chain([&d.chain_anchor]).flatten() {
            if !is_hash(hash) {
                return Err(bad(format!(
                    "{hash:?} is not 64 lowercase hex characters (an image id or a block hash)"
                )));
            }
        }
        Ok(d)
    }

    pub fn load(path: &Path) -> Result<Self> {
        let name = path.display().to_string();
        let text = std::fs::read_to_string(path).map_err(|err| Error::Deployment {
            path: name.clone(),
            reason: err.to_string(),
        })?;
        Self::from_json(&text, &name)
    }
}

fn is_hash(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// An image id as its eight words in little-endian bytes, hex.
#[must_use]
pub fn image_id_hex(id: &[u32; 8]) -> String {
    hex::encode(id.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>())
}

#[cfg(test)]
mod tests {
    use lee::AccountId;

    use super::*;

    fn file(extra: &str) -> String {
        let id = AccountId::new([7; 32]);
        format!(
            r#"{{"network":"localnet","sequencer_url":"http://127.0.0.1:3040",
              "engine":{{"account":"{id}"}},"host":{{"account":"{id}"}},
              "token":{{"account":"{id}"}}{extra}}}"#
        )
    }

    #[test]
    fn a_minimal_file_loads_and_pins_nothing() {
        let d = Deployment::from_json(&file(""), "d.json").expect("loads");
        assert_eq!(d.engine.account, Id(AccountId::new([7; 32])));
        assert_eq!(
            (d.engine.image_id, d.config, d.chain_anchor),
            (None, None, None)
        );
    }

    #[test]
    fn a_wrong_hash_or_an_unknown_field_is_refused_with_the_file_s_name() {
        for extra in [
            r#","chain_anchor":"abc""#,
            r#","chain_anchor":"ZZ""#,
            r#","engine_program_id":"x""#,
        ] {
            let err = Deployment::from_json(&file(extra), "d.json").expect_err("refused");
            assert_eq!(err.kind(), "deployment");
            assert!(err.to_string().contains("d.json"), "{err}");
        }
    }
}
