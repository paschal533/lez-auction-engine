//! Step 10 of the `tier2` example (Plan 12, spec §3.8): a delayed loosening, live.
//!
//! 1. `SetEngineParams` with the current parameters and `loosen_delay_ms` 0 to [`DELAY_MS`]: a
//!    raised delay tightens, so it applies at once; the read-back shows it.
//! 2. `SetPauseLevel 1` (a raise: instant), then `SetPauseLevel 0` (a lowering: queued). The
//!    config's slot holds the lowering, due at its claim plus the config's slack plus the delay;
//!    both stored levels stay 1.
//! 3. `ApplyPending` before the eta is simulated and refused with 6080 (`ChangeNotDue`).
//! 4. Once the head clock reaches the eta, `ApplyPending` is sent: both the config and the
//!    collateral actor read level 0.
//!
//! Prints `delay ok: queued <eta_ms>, applied at <now_ms>`.

use engine_core::{
    pending::{ConfigChange, PendingConfigChange},
    state::ConfigState,
};
use risk_core::RiskError;
use sdk::{PendingTarget, SetEngineParamsArgs, session::Res};

use super::{Run, SALT, collateral, expect_refusal, set_level, wait_for_head};

/// The loosen delay the stage switches on, ms.
///
/// A queued change is due at its claim plus the config's slack plus this delay, and the engine
/// accepts the queueing transaction only in a block whose clock is at most one slack past the
/// claim. So the change is due no earlier than `DELAY_MS` after the block that queued it,
/// whatever the slack and however late the inclusion. The early apply below reads the head
/// right after that block is confirmed (a 1 s poll, 15 s blocks), so it has the whole 180 s of
/// margin, twelve blocks, before the change could already be due. The stage then waits for
/// the due time: up to slack plus delay after the claim (240 s at the default 60 s slack).
const DELAY_MS: u64 = 180_000;

/// The config's state.
async fn config(run: &Run) -> Res<ConfigState> {
    run.live
        .state(run.d.config, "config", ConfigState::decode)
        .await
}

/// The config's queued change, which must exist.
async fn queued(run: &Run) -> Res<PendingConfigChange> {
    config(run)
        .await?
        .ext
        .pending_change
        .ok_or_else(|| "nothing is queued at the config".into())
}

/// Both stored pause levels: the config's and the collateral actor's.
async fn levels(run: &Run) -> Res<(u8, u8)> {
    let system = config(run).await?.ext.system_level;
    let collateral = collateral(run).await?.ext.pause_level;
    Ok((system, collateral))
}

/// Step 1: the delay is switched on by the admin, instantly.
async fn switch_delay_on(run: &mut Run) -> Res<()> {
    let admin = run.live.signer("admin").account;
    let snapshot = run.live.snapshot(&[run.d.config.account_id]).await?;
    let current = config(run).await?;
    let ext = risk_core::EngineExtArgs {
        loosen_delay_ms: DELAY_MS,
        ..current.ext.engine
    };
    let (engine, ref_oracle) = (run.s.p.engine, current.protocol_token_oracle);
    let set_at = |now_ms| {
        let args = SetEngineParamsArgs {
            salt: SALT,
            params: auction_engine_params::args::EngineParamsArgs::defaults_for_tests(),
            ref_oracle,
            ext,
            now_ms,
        };
        sdk::plan_set_engine_params(&snapshot, engine, admin, args)
    };
    let label = "engine: SetEngineParams (loosen delay on)";
    run.live.run_timed(label, run.slack_ms, set_at).await?;
    let stored = config(run).await?;
    if stored.ext.engine.loosen_delay_ms != DELAY_MS || stored.ext.pending_change.is_some() {
        return Err(format!(
            "the delay {} ms was stored with {:?} queued, expected {DELAY_MS} ms and nothing queued",
            stored.ext.engine.loosen_delay_ms, stored.ext.pending_change
        )
        .into());
    }
    Ok(())
}

/// Step 2: the lowering queues. Returns its eta, ms.
async fn queue_lowering(run: &mut Run) -> Res<u64> {
    set_level(run, 1).await?;
    let (d, collateral_def) = (&run.d, run.s.collateral_def);
    let lower_at = |now_ms| sdk::plan_set_pause_level(d, collateral_def, 0, now_ms);
    // The claim of the send that applied: the eta is counted from it.
    let now = run
        .live
        .run_timed("engine: SetPauseLevel 0 (queued)", run.slack_ms, lower_at)
        .await?;
    let slot = queued(run).await?;
    let levels = levels(run).await?;
    println!("delay: queued {slot:?} at claim {now}, levels {levels:?}");
    if slot.change != (ConfigChange::PauseLevel { level: 0 }) {
        return Err(format!("the queued change is {:?}, not a lowering", slot.change).into());
    }
    if levels != (1, 1) {
        return Err(format!("the levels {levels:?} moved before the eta, expected (1, 1)").into());
    }
    // Due at the claim plus the slack in force plus the delay (saturating).
    let slack_ms = config(run).await?.slack_ms;
    let expected = now.saturating_add(slack_ms).saturating_add(DELAY_MS);
    if slot.eta_ms != expected {
        return Err(format!(
            "the eta {} is not claim {now} + slack {slack_ms} + delay {DELAY_MS} = {expected}",
            slot.eta_ms
        )
        .into());
    }
    Ok(slot.eta_ms)
}

/// Steps 3 and 4: refused before the eta, applied after it. Returns the apply's claim, ms.
async fn apply_when_due(run: &mut Run, eta_ms: u64) -> Res<u64> {
    let now = run.live.claim_ms().await?;
    if now >= eta_ms {
        return Err(
            format!("the head {now} is already at the eta {eta_ms}: no early apply").into(),
        );
    }
    let early = sdk::plan_apply_pending(&run.d, run.s.collateral_def, PendingTarget::Config, now)?;
    let label = "engine: ApplyPending (before the eta)";
    expect_refusal(run, label, &early, RiskError::ChangeNotDue).await?;

    let applied_at = wait_for_head(run, eta_ms, "the loosen delay").await?;
    let plan = sdk::plan_apply_pending(
        &run.d,
        run.s.collateral_def,
        PendingTarget::Config,
        applied_at,
    )?;
    run.live.run("engine: ApplyPending (due)", &plan).await?;
    Ok(applied_at)
}

/// The stage: switch the delay on, queue a lowering, see it refused early and applied when due.
pub async fn delayed_loosening(run: &mut Run) -> Res<()> {
    switch_delay_on(run).await?;
    let eta_ms = queue_lowering(run).await?;
    let applied_at = apply_when_due(run, eta_ms).await?;
    let levels = levels(run).await?;
    if levels != (0, 0) {
        return Err(format!("the levels {levels:?} after the apply, expected (0, 0)").into());
    }
    if config(run).await?.ext.pending_change.is_some() {
        return Err("the slot is not empty after the apply".into());
    }
    println!("delay ok: queued {eta_ms}, applied at {applied_at}");
    Ok(())
}
