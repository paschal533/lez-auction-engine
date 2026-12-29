//! The request context: which deployment, where state lives, which accounts have names, and the
//! one place a [`LiveNode`] is made.

use std::{
    collections::BTreeMap,
    path::PathBuf,
    time::{Duration, Instant},
};

use lee::{AccountId, Actor};
use lee_core::program::{PROGRAM_LOADER_ACCOUNT_ID, ProgramHeader};
use program_loader_core::LoaderActorState as _;
use sdk::scan::ANCHOR_BLOCK;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    deployment::{Deployment, Program, image_id_hex},
    envelope::parse,
    error::{Error, Result},
    id::{Id, parse_id},
    node::{LiveNode, Node, Source},
};

/// Calls between Logos modules time out after 20 s. Each call here has a deadline, `CALL_BUDGET`
/// from its start unless `ctx.budget_ms` sets it, and no read starts or runs past it.
const CALL_BUDGET: Duration = Duration::from_secs(12);
/// Bounds of the optional `ctx.budget_ms`.
const MIN_BUDGET_MS: u64 = 1;
const MAX_BUDGET_MS: u64 = 15_000;
/// Blocks after which a transaction no block lists counts as dropped.
const DEFAULT_DROP_AFTER_BLOCKS: u64 = 5;
/// The network names that development operations may act on. A name on this list is never enough:
/// the chain must also be the one the deployment file recorded.
pub const DEV_NETWORKS: &[&str] = &["localnet"];

/// The `"ctx"` member of every request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CtxJson {
    pub deployment: PathBuf,
    pub state_dir: PathBuf,
    /// Overrides the deployment file's engine config.
    #[serde(default)]
    pub config: Option<Id>,
    /// The wallet's names for its accounts, which the module reads from `lez_core`. An account
    /// argument is one of these names or a base58 id.
    #[serde(default)]
    pub labels: BTreeMap<String, Id>,
    /// Who pays the fees of what is planned; else the account that acts.
    #[serde(default)]
    pub payer: Option<String>,
    #[serde(default)]
    pub drop_after_blocks: Option<u64>,
    /// Deadline of this call in milliseconds, clamped to 1..=15000.
    #[serde(default)]
    pub budget_ms: Option<u64>,
}

impl CtxJson {
    /// The `"ctx"` member of `req`.
    pub fn of(req: &Value) -> Result<Self> {
        parse(req.get("ctx").unwrap_or(&Value::Null))
    }

    fn deadline(&self) -> Instant {
        let budget = self.budget_ms.map_or(CALL_BUDGET, |ms| {
            Duration::from_millis(ms.clamp(MIN_BUDGET_MS, MAX_BUDGET_MS))
        });
        let now = Instant::now();
        now.checked_add(budget).unwrap_or(now)
    }

    fn drop_after(&self) -> Result<u64> {
        match self.drop_after_blocks {
            Some(0) => Err(Error::bad("ctx.drop_after_blocks must be at least 1")),
            Some(n) => Ok(n),
            None => Ok(DEFAULT_DROP_AFTER_BLOCKS),
        }
    }
}

pub struct Ctx {
    pub node: Box<dyn Node>,
    pub deployment: Deployment,
    pub state_dir: PathBuf,
    pub labels: BTreeMap<String, Id>,
    pub payer: Option<String>,
    pub drop_after_blocks: u64,
    config: Option<AccountId>,
}

impl Ctx {
    /// The request's context: loads its deployment file and points at that sequencer. Nothing is
    /// sent yet.
    pub fn open(req: &Value) -> Result<Self> {
        let json = CtxJson::of(req)?;
        let deployment = Deployment::load(&json.deployment)?;
        let node = LiveNode::connect(&deployment.sequencer_url, json.deadline())?;
        Self::over(Box::new(node), deployment, json)
    }

    /// The context over any node.
    pub fn over(node: Box<dyn Node>, deployment: Deployment, json: CtxJson) -> Result<Self> {
        let drop_after_blocks = json.drop_after()?;
        Ok(Self {
            node,
            config: json.config.or(deployment.config).map(|id| id.0),
            deployment,
            state_dir: json.state_dir,
            labels: json.labels,
            payer: json.payer,
            drop_after_blocks,
        })
    }

    #[must_use]
    pub const fn config_id(&self) -> Option<AccountId> {
        self.config
    }

    /// The account `arg` names: a wallet label, else a base58 id.
    pub fn account(&self, arg: &str) -> Result<AccountId> {
        if let Some(id) = self.labels.get(arg) {
            return Ok(id.0);
        }
        parse_id(arg).map_err(|_| {
            Error::bad(format!(
                "{arg:?} is neither a name in the wallet nor a base58 account id"
            ))
        })
    }

    /// The engine config, once it is what the deployment file says: the engine, host and token
    /// programs it names, its admin, and the code of every pinned program. Nothing is quoted or
    /// planned on a config this does not accept.
    pub fn config(&self) -> Result<sdk::Deployment> {
        let node = self.node.as_ref();
        let d = &self.deployment;
        let id = self.config.ok_or_else(|| Error::Deployment {
            path: String::new(),
            reason: "no engine config: set ctx.config or \"config\" in the file".into(),
        })?;
        let at = Actor::new(id, d.engine.account.0);
        if node.state(at)?.is_none() {
            return Err(Error::Mismatch {
                what: "engine config (another network, another engine or another config?)",
                expected: format!("a config of the engine {} at {id}", d.engine.account),
                found: "nothing".into(),
            });
        }
        let config = Source::plan(node, |source| {
            sdk::Deployment::load(source, d.engine.account.0, id)
        })?;
        same(
            "host program of the config",
            d.host.account.0,
            config.host.program_account_id,
        )?;
        same(
            "token program of the config",
            d.token.account.0,
            config.token,
        )?;
        if let Some(admin) = d.engine_admin {
            same("engine admin", admin.0, config.admin)?;
        }
        let pins = [
            ("image id of the engine", &d.engine),
            ("image id of the host", &d.host),
            ("image id of the token program", &d.token),
        ];
        for (what, program) in pins {
            check_image(node, what, program)?;
        }
        Ok(config)
    }

    /// Whether the node's chain is the one the deployment file recorded; `None` if it records none.
    pub fn on_recorded_chain(&self) -> Result<Option<bool>> {
        let Some(expected) = self.deployment.chain_anchor.as_deref() else {
            return Ok(None);
        };
        Ok(Some(self.anchor()?.as_deref() == Some(expected)))
    }

    /// Hash of the node's block 2, `None` on a chain shorter than that.
    pub fn anchor(&self) -> Result<Option<String>> {
        let blocks = self.node.blocks(ANCHOR_BLOCK, ANCHOR_BLOCK)?;
        Ok(blocks.first().map(|block| hex::encode(block.hash)))
    }

    /// Whether development operations may act here: a network named for it, and the very chain the
    /// file recorded.
    pub fn is_dev(&self) -> Result<bool> {
        Ok(DEV_NETWORKS.contains(&self.deployment.network.as_str())
            && self.on_recorded_chain()? == Some(true))
    }

    /// The guard of every operation that only makes sense with test tokens and test prices.
    pub fn require_dev(&self) -> Result<()> {
        if self.is_dev()? {
            return Ok(());
        }
        Err(Error::Refused(format!(
            "this operation is for a development network only ({}), on the chain its deployment \
             file recorded; this file names {:?}",
            DEV_NETWORKS.join(", "),
            self.deployment.network
        )))
    }
}

fn same(what: &'static str, expected: AccountId, found: AccountId) -> Result<()> {
    if expected == found {
        return Ok(());
    }
    Err(Error::Mismatch {
        what,
        expected: expected.to_string(),
        found: found.to_string(),
    })
}

/// The program's header must name the pinned image id. Without a pin nothing is read.
fn check_image(node: &dyn Node, what: &'static str, program: &Program) -> Result<()> {
    let Some(expected) = &program.image_id else {
        return Ok(());
    };
    let header = Actor::new(program.account.0, PROGRAM_LOADER_ACCOUNT_ID);
    let found = node
        .state(header)?
        .and_then(|state| ProgramHeader::from_loader_actor_state(&state))
        .map(|header| image_id_hex(&header.image_id));
    if found.as_ref() == Some(expected) {
        return Ok(());
    }
    Err(Error::Mismatch {
        what,
        expected: expected.clone(),
        found: found.unwrap_or_else(|| "no program".into()),
    })
}
