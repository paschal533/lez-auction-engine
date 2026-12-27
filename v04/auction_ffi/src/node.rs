//! Where the reads come from. [`Node`] is the few things a view needs of a chain, so the same code
//! runs on a live sequencer ([`LiveNode`]) and on the in-process chain of the tests.
//!
//! One [`LiveNode`] serves one call: it keeps what it read, so a view that names an account twice
//! reads it once and sees one state of it, and it stops at the call's deadline.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

use common::HashType;
use lee::{Account, AccountId, Actor};
use sdk::{
    StateSource,
    scan::{BlockSource, BlockSummary},
};
use sequencer_service_rpc::{RpcClient as _, SequencerClient, SequencerClientBuilder};
use tokio::{runtime::Runtime, task::JoinSet, time::timeout_at};

use crate::error::{Error, Result};

/// How many accounts [`LiveNode::prefetch`] asks for at once.
const PARALLEL_READS: usize = 16;

/// A transaction a block lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Landed {
    pub block: u64,
    /// Included and charged, but its action did not apply.
    pub reverted: bool,
}

/// What the views, quotes and plans read.
pub trait Node {
    /// The state `actor` holds, `None` if it holds none (an empty state is none).
    fn state(&self, actor: Actor) -> Result<Option<Vec<u8>>>;
    fn exists(&self, account: AccountId) -> Result<bool>;
    /// The account's nonce; 0 for one that does not exist.
    fn nonce(&self, account: AccountId) -> Result<u128>;
    /// [`Node::nonce`] read from the chain again, whatever this call already knows.
    fn fresh_nonce(&self, account: AccountId) -> Result<u128> {
        self.nonce(account)
    }
    /// The id of the last block.
    fn head(&self) -> Result<u64>;
    /// The blocks `from..=to`, in order; one the node lacks is left out.
    fn blocks(&self, from: u64, to: u64) -> Result<Vec<BlockSummary>>;
    /// Where the transaction `hash` landed, `None` while no block lists it.
    fn landed(&self, hash: [u8; 32]) -> Result<Option<Landed>>;
    /// Reads `accounts` ahead of the calls that will ask for them. Only a speed-up.
    fn prefetch(&self, _accounts: &[AccountId]) -> Result<()> {
        Ok(())
    }
}

/// `node` as the SDK's planners read it. They take a source that cannot fail, so the first read
/// error is kept here and [`Source::check`] turns it into the call's error.
pub struct Source<'n> {
    node: &'n dyn Node,
    failed: RefCell<Option<Error>>,
}

impl<'n> Source<'n> {
    #[must_use]
    pub fn new(node: &'n dyn Node) -> Self {
        Self {
            node,
            failed: RefCell::new(None),
        }
    }

    /// Runs a planner over the node: a read that failed is the error, whatever the planner made of
    /// the missing state.
    pub fn plan<T>(
        node: &'n dyn Node,
        planner: impl FnOnce(&Self) -> std::result::Result<T, sdk::SdkError>,
    ) -> Result<T> {
        let source = Self::new(node);
        let planned = planner(&source);
        source.check()?;
        Ok(planned?)
    }

    pub fn check(self) -> Result<()> {
        self.failed.into_inner().map_or(Ok(()), Err)
    }

    fn keep<T>(&self, read: Result<T>, instead: T) -> T {
        read.unwrap_or_else(|err| {
            self.failed.borrow_mut().get_or_insert(err);
            instead
        })
    }
}

impl StateSource for Source<'_> {
    fn actor_state(&self, actor: Actor) -> Option<Vec<u8>> {
        self.keep(self.node.state(actor), None)
    }

    fn account_exists(&self, account: AccountId) -> bool {
        self.keep(self.node.exists(account), false)
    }
}

/// `node` as the SDK's scanner reads it.
pub struct Blocks<'n>(pub &'n dyn Node);

impl BlockSource for Blocks<'_> {
    async fn last_block_id(&self) -> std::result::Result<u64, sdk::SdkError> {
        self.0.head().map_err(|err| sdk::SdkError::Rpc(bare(&err)))
    }

    async fn blocks(
        &self,
        from: u64,
        to: u64,
    ) -> std::result::Result<Vec<BlockSummary>, sdk::SdkError> {
        self.0
            .blocks(from, to)
            .map_err(|err| sdk::SdkError::Rpc(bare(&err)))
    }
}

/// A read error's own text, so that going through the SDK does not name the chain twice.
fn bare(err: &Error) -> String {
    if let Error::Chain(message) = err {
        message.clone()
    } else {
        err.to_string()
    }
}

/// A sequencer, read for one call.
pub struct LiveNode {
    runtime: Runtime,
    client: SequencerClient,
    deadline: Instant,
    accounts: RefCell<BTreeMap<AccountId, Option<Account>>>,
}

impl LiveNode {
    /// Connects lazily: nothing is sent yet. No read runs past `deadline`.
    pub fn connect(url: &str, deadline: Instant) -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| Error::Chain(format!("no runtime: {err}")))?;
        let client = {
            let _context = runtime.enter();
            SequencerClientBuilder::default()
                .build(url)
                .map_err(|err| Error::Chain(format!("{url}: {err}")))?
        };
        Ok(Self {
            runtime,
            client,
            deadline,
            accounts: RefCell::new(BTreeMap::new()),
        })
    }

    /// `read` under the call's deadline.
    fn run<T, E: std::fmt::Display>(
        &self,
        what: &str,
        read: impl Future<Output = std::result::Result<T, E>>,
    ) -> Result<T> {
        if self.deadline.saturating_duration_since(Instant::now()) == Duration::ZERO {
            return Err(out_of_time());
        }
        self.runtime
            .block_on(async { timeout_at(self.deadline.into(), read).await })
            .map_err(|_elapsed| out_of_time())?
            .map_err(|err| Error::Chain(format!("{what}: {err}")))
    }

    fn with_account<T>(
        &self,
        account: AccountId,
        read: impl FnOnce(Option<&Account>) -> T,
    ) -> Result<T> {
        if let Some(known) = self.accounts.borrow().get(&account) {
            return Ok(read(known.as_ref()));
        }
        let fetched = self.run("getAccount", self.client.get_account(account))?;
        let out = read(fetched.as_ref());
        self.accounts.borrow_mut().insert(account, fetched);
        Ok(out)
    }
}

fn out_of_time() -> Error {
    Error::Chain("the call's time budget ran out before the node answered".into())
}

impl Node for LiveNode {
    fn state(&self, actor: Actor) -> Result<Option<Vec<u8>>> {
        self.with_account(actor.account_id, |account| {
            account?
                .data
                .actor_states
                .get(&actor.program_account_id)
                .map(|state| state.to_vec())
                .filter(|state| !state.is_empty())
        })
    }

    fn exists(&self, account: AccountId) -> Result<bool> {
        self.with_account(account, |a| a.is_some())
    }

    fn nonce(&self, account: AccountId) -> Result<u128> {
        self.with_account(account, |a| a.map_or(0, |a| a.nonce.0))
    }

    fn fresh_nonce(&self, account: AccountId) -> Result<u128> {
        self.accounts.borrow_mut().remove(&account);
        self.nonce(account)
    }

    fn head(&self) -> Result<u64> {
        self.run("getLastBlockId", self.client.get_last_block_id())
    }

    fn blocks(&self, from: u64, to: u64) -> Result<Vec<BlockSummary>> {
        self.run("getBlockRange", BlockSource::blocks(&self.client, from, to))
    }

    fn landed(&self, hash: [u8; 32]) -> Result<Option<Landed>> {
        let hash = HashType(hash);
        let Some((_, block)) = self.run("getTransaction", self.client.get_transaction(hash))?
        else {
            return Ok(None);
        };
        let receipt = self.run(
            "getTransactionReceipt",
            self.client.get_transaction_receipt(hash),
        )?;
        // A block that lists the transaction without a receipt is one being replaced: look again.
        Ok(receipt.map(|receipt| Landed {
            block,
            reverted: !receipt.success,
        }))
    }

    fn prefetch(&self, accounts: &[AccountId]) -> Result<()> {
        let missing: BTreeSet<AccountId> = {
            let known = self.accounts.borrow();
            let unread = accounts.iter().filter(|id| !known.contains_key(id));
            unread.copied().collect()
        };
        let missing: Vec<AccountId> = missing.into_iter().collect();
        for batch in missing.chunks(PARALLEL_READS) {
            let fetched = self.run("getAccount", async {
                let mut reads = JoinSet::new();
                for id in batch.iter().copied() {
                    let client = self.client.clone();
                    reads.spawn(async move { client.get_account(id).await.map(|a| (id, a)) });
                }
                let mut out = Vec::with_capacity(batch.len());
                while let Some(read) = reads.join_next().await {
                    let read = read.map_err(|err| err.to_string())?;
                    out.push(read.map_err(|err| err.to_string())?);
                }
                Ok::<_, String>(out)
            })?;
            self.accounts.borrow_mut().extend(fetched);
        }
        Ok(())
    }
}
