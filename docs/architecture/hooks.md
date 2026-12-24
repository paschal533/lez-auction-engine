# Stablecoin hooks (lez-auction-engine patch series)

Three instructions are appended to the vendored stablecoin (lez-programs `64c01210`), at the end of both `stablecoin_core::Instruction` (indices 19–21) and the guest function list (IDL indices 19–21), so spel-cli's IDL-position encoding and the guest's enum decoding agree (`stablecoin_core` test `hook_instructions_share_enum_and_idl_index`).

| # | Instruction | Who | Effect |
|---|---|---|---|
| 19 | `set_liquidation_engine(engine_program_id, engine_authority_id)` | host admin, top-level only | creates or rotates `LiquidationEngineState` |
| 20 | `liquidate_position(collateral_to_seize, normalized_debt_to_cover)` | bound engine (Variant C) | seizes collateral from an unsafe position into the engine's custody holding |
| 21 | `engine_freeze_new_debt()` | bound engine (Variant C) | sets the existing `ProtocolParameters.is_frozen` |

## Binding and authentication

`LiquidationEngineState { engine_program_id, engine_authority_id }` lives at `SHA-256("STABLECOIN__LIQUIDATION_ENGINE__")` under the stablecoin program id. The engine's authority is the engine PDA `["ENGINE_AUTH", engine_config]`, so a host instance is bound to exactly one engine configuration (ADR-027).

Engine-only hooks require both the immediate `caller_program_id == engine_program_id` and an authorised `engine_authority` (Variant C, ADR-019). The admin hook requires a top-level call (`caller_program_id == 0`): the existing admin and freeze checks (`checks.rs:109`, `freeze.rs:58`) are plain `is_authorized` assertions, which a PDA admin could have laundered through another program; the new admin entry point closes that for itself, and the upstream PR states that admin and freeze authorities must stay user keys for the existing instructions (ADR-026). Consequence: a host whose admin is a PDA or a multisig program cannot call `set_liquidation_engine` (upstream-fit note for the PR).

**Bind-time verification (ADR-027).** Before `set_liquidation_engine`, the host admin reads the engine config it is about to bind (`["CONFIG", admin, salt]` under the engine ImageID) and checks: `admin` is the expected operator; `host_program_id` / `host_protocol_parameters_id` are this host; `token_program_id` is the expected token ImageID; the parameters and the `CollateralConfig` are the agreed ones. Binding hands that config the power to seize unsafe positions and freeze new debt.

## Freeze semantics

`engine_freeze_new_debt` only sets `is_frozen`. Only the freeze authority's existing `unfreeze` clears it. The host freeze also blocks `open_position` and `withdraw_collateral` (`freeze.rs`), which is broader than F4's "pause new debt generation"; the upstream PR asks whether a narrower flag is preferred.

## IDL path in the upstream PR

`hook_instructions_share_enum_and_idl_index` looks for the IDL at `idl/stablecoin-idl.json` (this repo), then `artifacts/stablecoin-idl.json` (upstream). The upstream PR must regenerate `artifacts/stablecoin-idl.json` with the three hook instructions. `assert_engine_call` also rejects a stored zero engine program id defensively (the setter already refuses to store one).

## `liquidate_position`

Checks, in order: Variant C guard; `ProtocolParameters`, accumulator and redemption-price state at their PDAs; clock is `CLOCK_01`; the host oracle is the configured one, not future-dated, and no older than `maximum_oracle_price_age_milliseconds`; the position is initialised, owned by this program and at `compute_position_pda(owner, nonce)` from its own stored fields; debt > 0; `0 < cover <= normalized_debt`, `0 < seize <= collateral`; the proportionality bound `seize <= min(C, floor(C·cover/N·1.25))` in U512 (`MAX_PENALTY_BPS = 2500`; rounds down, see below); the vault is the position's PDA vault, holds the collateral definition and at least `collateral_amount`; the custody holding is initialised, owned by the vault's token program and of the collateral definition; the redemption price projects to non-zero; and the position is **not** collateralised at `minimum_collateralization_ratio` (the same exact U512 comparison as `withdraw_collateral`, via `checks::is_position_collateralized`).

Effects: full seizure zeroes the position and moves the whole vault balance (donations included) to custody; partial seizure (milestone M1) subtracts both amounts and moves exactly `collateral_to_seize`, leaving donations for the owner's next `deposit_collateral`. The position account is never released (LEZ cannot release accounts); its owner may `close_position` it once the vault is empty. Allowed while frozen.

**Rounding of the bound.** The bound rounds down (ADR-026 amendment): the seized collateral is paid out of the owner's funds, and a ceiling would let every call take at least one unit however small `normalized_debt_to_cover` is, so repeated tiny partial liquidations could drain a position while clearing almost no debt. Full seizure is unaffected: `floor(1.25·C) >= C`, capped at `C`, so `seize = C` is accepted whenever `cover >= 0.8·N`.

**Dust.** A full-collateral, partial-debt seizure (`seize = C`, `cover >= 0.8·N`) is a partial seizure: it can leave debt on a position with zero collateral, and the vault's donations stay put. Dust handling is the engine's concern.

## Host interface v3 and the price convention (0.4 engine; the mock host implements it)

This page describes the v0.2.4 stablecoin hooks. The 0.4 engine talks to its host through `LiquidatePosition` (ADR-060); Plan 11 changes it in two ways the upstream host's port has to match (ADR-078). The mock host in `v04/programs/mock_host_core` implements both; the Logos 0.4 stablecoin implements the arguments through our patches (`patches/stablecoin-v04`, ADR-092), and the v0.2.4 hook above is unchanged.

- **Arguments.** `LiquidatePosition { position, custody, reply_to, max_debt, min_remainder }`, the last two appended. With both limits in the unit of `normalized_debt` (see below), the host seizes the whole position when `normalized_debt <= max_debt` or `normalized_debt - max_debt < min_remainder`. Otherwise it seizes `max_debt` of the debt and `floor(collateral * max_debt / normalized_debt)` of the collateral (rounding stays with the owner), leaves the rest in the position, and reports the seized parts in `Seized`. A partial seizure whose collateral part floors to 0 seizes the whole position instead. `max_debt = 0` is refused (`host: BadMaxDebt`); `max_debt = u128::MAX` reproduces v2 (full seizure). The engine sends `min_remainder = debt_floor`. `max_debt` and `min_remainder` are debt with the fees included, because the engine sizes them from the nominal room under the debt caps. A host with a stability fee converts them itself, after it has accrued: the most rounded down, the least rounded up. The Logos stablecoin does this in our patches (ADR-092, decision D3). The mock host has no fee, so its normalized and nominal debt are the same number (ADR-078, Trade-offs). This is the host-side counterpart of the v0.2.4 hook's partial seizure (milestone M1, "`liquidate_position`" above).
- **Price convention.** The oracle price is collateral per coin, the engine's convention and the v0.2.4 host's. The host judges a position unsafe iff `collateral * RAY^2 < normalized_debt * min_cr_ray * price_ray` (accumulator one), compared exactly as 384-bit products. The 0.4 mock host used to read the price as coin per collateral; a host that implements this interface must read it as above, because the engine's health cap (ADR-077) measures health the same way.
- **Host dependency row.** Host CDP, 0.4: the mock host implements v3 and the corrected convention; upstream's stablecoin moved to 0.4 on 2026-12-04, and our four patches (`patches/stablecoin-v04`, ADR-092) add the liquidation messages to it. If it is late, `max_liquidation_debt = 0` and `health_slope_bps = 0` keep the engine on whole-position seizure and the uncapped schedule.
