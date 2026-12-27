//! Everything a command needs: the chain, the trusted deployment, the config, the wallet, the state
//! directory (scan cursor, in-flight locks) and the confirmation settings.

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use auction_sdk::{
    chain::{clock_ms, Chain},
    confirm::{submit, ConfirmSettings, Outcome},
    deployment::Deployment,
    error::SdkResult,
    keystore::Keystore,
    ops::{Accounts, Prepared},
    parse_account_id,
    plan::Plan,
    verify::{verify_config, VerifiedConfig},
};
use lee_core::account::AccountId;

use crate::{error::CliError, output::kv, tx_report::print_applied};

pub struct Env<C: Chain> {
    pub chain: C,
    pub deployment: Deployment,
    /// `--config`; falls back to the deployment file's `config`.
    pub config: Option<AccountId>,
    pub wallet_home: Option<PathBuf>,
    pub state_dir: PathBuf,
    /// `--at-ms`: evaluate quotes at this clock instead of `CLOCK_01`.
    pub at_ms: Option<u64>,
    pub confirm: ConfirmSettings,
    pub sleep: fn(Duration),
}

impl<C: Chain> Env<C> {
    pub fn config_id(&self) -> Result<AccountId, CliError> {
        self.config.or(self.deployment.config).ok_or_else(|| {
            CliError::Usage(
                "no engine config: pass --config or set \"config\" in the deployment file".into(),
            )
        })
    }

    /// I4 / ADR-027: every command that uses a config verifies it first.
    pub fn verified(&self) -> Result<VerifiedConfig, CliError> {
        Ok(verify_config(
            &self.chain,
            &self.deployment,
            &self.config_id()?,
        )?)
    }

    pub fn now(&self) -> Result<u64, CliError> {
        match self.at_ms {
            Some(t) => Ok(t),
            None => Ok(clock_ms(&self.chain)?),
        }
    }

    /// The chain's `CLOCK_01`, never `--at-ms`: transactions execute under the chain clock, so their
    /// slippage bounds and pre-checks must be quoted against it.
    pub fn chain_now(&self) -> Result<u64, CliError> {
        Ok(clock_ms(&self.chain)?)
    }

    pub fn keystore(&self) -> Result<Keystore, CliError> {
        let path = Keystore::default_path(self.wallet_home.as_deref())?;
        Ok(Keystore::open(&path)?)
    }

    /// A base58 account id, or a wallet label (which needs the keystore).
    pub fn account(&self, arg: &str) -> Result<AccountId, CliError> {
        Ok(self.resolve(arg)?)
    }

    /// `account` as the SDK's resolver (`ops::Accounts`).
    pub fn resolve(&self, arg: &str) -> SdkResult<AccountId> {
        if let Ok(id) = parse_account_id(arg) {
            return Ok(id);
        }
        let path = Keystore::default_path(self.wallet_home.as_deref())?;
        Ok(Keystore::open(&path)?.resolve(arg)?)
    }

    /// Runs `f` with this environment's account resolver.
    pub fn with_accounts<R>(&self, f: impl FnOnce(&Accounts<'_>) -> R) -> R {
        let resolve = |arg: &str| self.resolve(arg);
        f(&Accounts { resolve: &resolve })
    }

    #[must_use]
    pub fn cursor_path(&self, config: &AccountId) -> PathBuf {
        self.state_dir.join(format!("{config}.cursor.json"))
    }

    #[must_use]
    pub fn lock_dir(&self) -> PathBuf {
        self.state_dir.join("locks")
    }

    /// Prints the config's admin as read from the chain, and where the trust in it comes from.
    /// When the deployment file names no operator (`engine_admin: null`) the admin is whatever the
    /// config on the node says, so the user must see it before signing anything: every command that
    /// signs against a verified config calls this first (Tasks 14 and 15).
    pub fn announce_admin(&self, v: &VerifiedConfig, out: &mut dyn Write) -> Result<(), CliError> {
        kv(out, "admin", &v.state.admin.to_string())?;
        let source = if self.deployment.engine_admin.is_some() {
            "deployment file (checked)"
        } else {
            "chain only (the deployment file names no operator; make sure it is yours)"
        };
        kv(out, "admin source", source)
    }

    /// Transactions execute under the chain clock, so `--at-ms` is for read commands only.
    pub fn refuse_at_ms(&self) -> Result<(), CliError> {
        if self.at_ms.is_some() {
            return Err(CliError::Usage(
                "--at-ms is for read commands; transactions quote at the chain clock".into(),
            ));
        }
        Ok(())
    }

    /// Prints the facts, then for each step: lock, sign with the wallet, send, confirm (spec §6.5).
    /// Dropped is an error (exit 3); an unknown outcome (send uncertain, no verdict) keeps the lock,
    /// says how to check, and is never resent. The caller prints whatever it re-reads afterwards.
    pub fn send_steps(&self, p: &Prepared, out: &mut dyn Write) -> Result<(), CliError> {
        for f in &p.facts {
            kv(out, f.key, &f.value)?;
        }
        for s in &p.steps {
            self.send_plain(&s.plan, s.what, s.check, out)?;
        }
        Ok(())
    }

    /// `send_steps`, then the touched accounts as re-read from the chain.
    pub fn send_prepared(
        &self,
        v: &VerifiedConfig,
        p: &Prepared,
        out: &mut dyn Write,
    ) -> Result<(), CliError> {
        self.send_steps(p, out)?;
        print_applied(self, v, &p.touched, out)
    }

    /// One plan, for commands that build their own (config creation, host and dev setup).
    pub fn send_plain(
        &self,
        plan: &Plan,
        what: &'static str,
        check: &'static str,
        out: &mut dyn Write,
    ) -> Result<(), CliError> {
        let keystore = self.keystore()?;
        kv(
            out,
            "plan",
            &format!(
                "{} ({} accounts, {} signer(s))",
                what,
                plan.account_ids.len(),
                plan.signing_requirements.len()
            ),
        )?;
        let s = submit(
            &self.chain,
            &keystore,
            plan,
            &self.lock_dir(),
            &self.confirm,
            &self.sleep,
        )
        .map_err(|e| self.with_check_hint(CliError::from(e), check))?;
        kv(out, "submitted", &hex::encode(s.hash))?;
        match s.outcome {
            Outcome::Included { nonce_after } => {
                kv(out, "included", &format!("signer nonce {nonce_after}"))
            }
            Outcome::Dropped { height } => Err(CliError::Dropped { height }),
        }
    }

    fn with_check_hint(&self, e: CliError, check: &str) -> CliError {
        match e {
            CliError::Unknown(m) => CliError::Unknown(format!(
                "outcome unknown, lock kept ({m}). Do not resend: check the signer's nonce before acting, with `auction-cli {}`, or wait {} blocks and check again; the lock in {} clears itself once the window has passed",
                check,
                self.confirm.drop_after_blocks,
                self.lock_dir().display()
            )),
            other => other,
        }
    }
}
