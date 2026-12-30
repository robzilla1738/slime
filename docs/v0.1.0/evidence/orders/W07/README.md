# W07 · Update a running program

- **Branch:** `v0.1.0/work/W07-update-a-running-program`
- **Base commit:** `b079b456d9c5758b1bfdca0c3fbb8b2a65b42de2` (`origin/v0.1.0/integration`)
- **macOS ARM64 host (final verified run, Slot #6):** `Darwin 27.3.0 arm64` (Apple M5 Max), `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`
- **Earlier Linux x86-64 pre-cleanup run (prior to sandbox deletion):** `Linux 7.0.0-44-generic x86_64`, `rustc 1.101.0 (4fe83d837 2026-12-22)` (initial debug draft caught one fail-closed truncation bug, fixed in `proof.rs` before the final macOS ARM64 debug + release + clippy runs)
- **Applicable scorecard rows:** `A01`, `A22` (`tools/ci_perf_baseline.json` and `runtime/contracts/check_contracts.py` untouched; zero `SLIME_PERF_OVERRIDE`)

## Summary of Changes

1. **Workspace registration (`Cargo.toml` `+1` line, `Cargo.lock` `+10` lines)**
   - Added `"crates/slime-live"` to `[workspace.members]` in `Cargo.toml`.
   - Added the single local `[[package]]` stanza for `slime-live` in `Cargo.lock` (local path dependencies only: `slime-app`, `slime-mir`, `slime-replay`, `slime-vm`; zero new external crates, zero version/checksum changes).

2. **`crates/slime-live/` (pure safe Rust, `#![forbid(unsafe_code)]`, zero `.unwrap()` in `src/`)**
   - `Cargo.toml`: workspace-linted crate manifest with only `slime-app`, `slime-mir`, `slime-replay`, and `slime-vm`.
   - `src/lib.rs`: public API exports and crate-level `#![forbid(unsafe_code)]`.
   - `src/error.rs`: typed `LiveError` enum covering schema changes lacking explicit converters, replay-proof failures, missing recordings, migration errors/panics, init/invariant failures, snapshot failures, stale base generations, non-monotonic generations, epoch mismatches, quarantined faulted digests, rollback denials/replay failures, delta catch-up exhaustion, delta traps, request failures, and config/lock errors.
   - `src/hash.rs`: pure safe Rust FIPS 180-4 SHA-256 (verified against NIST vectors `""` and `"abc"`), FNV-1a 64-bit, and lowercase hex encoding.
   - `src/version.rs`: `LiveProgram`, `VersionMeta`, `LiveRequest`, `LiveResponse`, `RequestOutcome` (`Ok`, `AppRejected`, `Trap`), `LiveState` (backed by W04's 2-level 4 KiB `CowPageHeap`, O(1) `Arc`-backed `StateValue` fields, and optional portable `SLMSNP01` VM snapshot), `MigrationFn`, `UpdatePlan`, `RecordedCase`, structural schema hashing/equality (`schema_structural_hash`, `schema_structural_sha256`, `schema_structurally_equal`), strict `validate_state_against_schema`, and panic-containment helpers.
   - `src/proof.rs`: bounded FIFO `RecordingBuffer` (capped by archive count and byte size), `record_live_exchange` (built on `slime_replay::RequestRecorder` with `RecordMode::All`, `CaptureTier::Complete`, `capture_unrelated: true`, and mandatory secret redaction), and fail-closed `prove_candidate_against_recordings` (checks in-memory `reconcile().complete` BEFORE `SLMRUN02` `encode`/`decode` round-trip, re-checks decoded `reconcile().complete`, catches candidate panics, and calls `slime_replay::judge_request_proof`, accepting ONLY `EXIT_PASS == 0`).
   - `src/vm_adapter.rs`: `VmLiveProgram`, `VmHandleFn`, `VmProveFn`, `MirWorldConverter`, `find_mir_struct`, `snapshot_vm_for_update`, `roundtrip_slmsnp01`, `restore_vm_for_update`, and `migrate_mir_world` (delegating additive/explicit-rename transitions to `slime_replay::schema::{validate_schema_transition, apply_schema_plan}` and requiring `MirWorldConverter` inside `catch_unwind` for type changes).
   - `src/coordinator.rs`: strictly lock-ordered `LiveUpdater` (`swap_mu` -> one `VersionSlot::inner` at a time -> `active_view` -> leaf locks), `LiveConfig`, `LiveMetrics`, `LatencySummary`, `UpdateOutcome`, `RollbackOutcome`, `SlotStatus` (`Active`, `Probation`, `WarmPrevious`, `RolledBack`, `Retired`), and `UpdateAuditEntry`.
     - Phase 1 (unlocked): non-zero digest check, `expected_base_gen`, strict monotonic generation, capability epoch, faulted-digest quarantine, mandatory explicit `MigrationFn` on any structural/type schema change, and offline `SLMRUN02` replay proof.
     - Phase 2: O(dirty pages + chunks) `CowPageHeap::take_cow_checkpoint()` snapshot pause + delta tracking.
     - Phase 3 (unlocked): explicit migration inside `catch_unwind`, schema validation, `init_check`, `validate_invariant`, and bounded unlocked delta catch-up rounds.
     - Phase 4 (measured cutover pause): zero `Vec` allocations and zero journal/ring `free()` calls while `old_g` is held; inline replay of remaining tail deltas (`<= max_inline_delta`), atomic `active_view` pointer flip keeping `old_slot` warm and untouched as `WarmPrevious`, and grandparent eviction outside the lock.
     - Phase 5: optional `post_swap_probe` canary (read probes run on a `cow_checkpoint()` clone); probation window catches live traps/panics/invariant breaches, restores pre-request `cow_checkpoint()`, atomically rolls back to warm `old_slot`, replays committed probation requests in order, quarantines the faulted digest, clears `previous` to block double-rollback reuse, and retries the trapping request on the restored version.
     - Explicit `rollback()` replays the bounded post-swap journal or runs `reverse_migration` (with schema and capability-epoch checks), refusing silent data loss on overflow without a converter (`RollbackDenied`); `rollback_to_pre_swap_snapshot()` reports exact `dropped_requests`.
     - Bounded memory across unbounded updates: `retained_slot_count() <= 2`, bounded `RecordingBuffer`, bounded `FaultedQuarantine`, bounded audit log, and bounded latency sample rings.
   - `tests/w07_live_update.rs`: 8 end-to-end integration tests covering all W07 deliverables and adversarial controls.

## File SHA-256 Digests

```text
b8d768e76ff854b30872b2152081f3fb9839271cff9f375d8f4695adc2c71aee  Cargo.toml
4f845e44de8f259591f05ba925566910e03a95b435689c884e0704ea8b9850ec  Cargo.lock
f9848f3a093f05a13f548cff7f0963110f5367878143957dcfb2eba88963c725  crates/slime-live/Cargo.toml
8ccaa58611d921415790b3cb8fd1434948805c2b5f5fe647db0acd66ee4f6f8d  crates/slime-live/src/coordinator.rs
6356a264a7ea5923e2da26c357ef985a7a64e66858a2ac83e57fe4883383741f  crates/slime-live/src/error.rs
31428001eb59a90802adbe7289b3bb45404b51d33b24128dad6b0f1fbf7c9c62  crates/slime-live/src/hash.rs
8ace492e3f36191f64a8dbd7bebca45167a16fae1af814f1c7e0dcbd770f694b  crates/slime-live/src/lib.rs
58aa1a2291c055b7f4979596623d2748d9f62b315a84e8fef44d8e4b135a5353  crates/slime-live/src/proof.rs
397ece52a61d87824d8e10b1205248750441c25613da42c1c7b5a5a0bd22f570  crates/slime-live/src/version.rs
a2da6257ff11ddfc5c13173d47e79c3413e07ab159e87ef18bdb623a3c738be  crates/slime-live/src/vm_adapter.rs
76a4be50eea2e1bcd218a603239457ac9d468f23fdaf520de600e749f76e4217  crates/slime-live/tests/w07_live_update.rs
```

## Proof-First Defect Caught & Fixed

- **In-memory `truncated_tail = true` cleared across `SLMRUN02` round-trip (`src/proof.rs`):** Initial Linux x86-64 debug run failed `w07_recording_proof_fail_closed_controls` because `RequestArchive::encode()` writes only complete frames and drops an in-memory `truncated_tail = true` flag upon `RequestArchive::decode()`. Fixed by running `case.archive.reconcile()` prior to `encode()`/`decode()` and re-verifying after decode; tested against both an in-memory `truncated_tail = true` archive and real byte-truncated `SLMRUN02` bytes (`&enc[..enc.len() - 5]`).
- **Cutover pause cleanup (`src/coordinator.rs`):** Removed the duplicated Phase 3b delta loop, stopped allocating `tail: Vec` inside `old_g`, and moved `stale_delta` and `stale_journal` drops strictly outside `drop(old_g)`.
- **Clippy cleanup (`src/vm_adapter.rs`, `src/lib.rs`, `tests/w07_live_update.rs`):** Added `VmHandleFn` / `VmProveFn` type aliases (`type_complexity`) and switched `ProofContract` construction to struct-update syntax (`field_reassign_with_default`).

## Failing Controls & Passing Controls

Every negative control fails closed and leaves the active generation and state untouched:

- **Recording-proof controls (`w07_recording_proof_fail_closed_controls`):**
  - Empty recording buffer -> `Err(LiveError::MissingRecordings { required_min: 1, found: 0 })`
  - Status drift (`EXIT_DIFF_FOR_REVIEW = 2`) -> `Err(LiveError::ReplayProofFailed { exit_code: 2, .. })`
  - Live I/O attempt (`EXIT_INCONCLUSIVE = 4`) -> `Err(LiveError::ReplayProofFailed { exit_code: 4, .. })`
  - Candidate panic during replay -> `Err(LiveError::ReplayProofFailed { exit_code: 1, .. })`
  - In-memory `truncated_tail = true` and real byte-truncated `SLMRUN02` -> `Err(LiveError::ReplayProofFailed { exit_code: 4, .. })`
  - Contract `schema_version = 99` mismatch -> `Err(LiveError::ReplayProofFailed { exit_code: 4, .. })`
  - SQL `TxCommitIntent` durable write mismatch (`bal = 999` vs `110`) -> `Err(LiveError::ReplayProofFailed { exit_code: 1, .. })`
- **Generation, epoch, and quarantine controls (`w07_stale_generation_epoch_and_non_quarantined_plan_errors`):**
  - Zero `content_sha256`, stale `expected_base_gen`, non-monotonic generation, and epoch mismatch all fail cleanly without quarantining a healthy binary digest.
- **Migration, delta, probation, and rollback controls:**
  - `w07_delta_catchup_trap_aborts_before_swap_without_losing_requests`: concurrent `/delta_poison` commits on `v1` while migration pauses; `v2` traps on delta replay (`Err(LiveError::DeltaTrap)`), `v1` stays active with balance `3`.
  - `w07_probation_live_trap_preserves_acknowledged_writes_and_retries_fault`: `p-1` (`+10`) and `p-2` (`+20`) commit on `v2`; `p-3` corrupts balance to `-9999` and traps -> transparently rolls back to warm `v1`, replays `p-1` and `p-2`, retries `p-3` (`+7`) -> returns `42`, clears `previous` (`rollback()` -> `NoRollbackTarget`), and quarantines `v2`'s digest (`FaultedVersionRejected`).
  - `w07_explicit_rollback_double_rollback_and_reverse_migration`: journal-backed rollback preserves post-swap writes; double rollback returns `NoRollbackTarget`; journal overflow without `reverse_migration` returns `RollbackDenied`; `rollback_to_pre_swap_snapshot()` reports `dropped_requests = 3`; overflow WITH `reverse_migration` preserves all writes losslessly (`balance = 27`).
  - `w07_real_mir_vm_live_update_slmsnp01_and_schema_migration`: real verified `slime_mir::Module` (`BinOp::CheckedMul`/`CheckedAdd`) executes in `slime_vm::Vm`, round-trips `SLMSNP01` snapshots, rejects unmigrated MIR `i64 -> f64` field change, contains `MirWorldConverter` panic (`MigrationPanicked`), swaps `v1 (mult=1) -> v2 (mult=2)`, and rolls back `v2 -> v1` replaying `m-2` (`+5`) to `10` so `m-3` (`+5`) yields `15`.

## Verification Results

Commands (macOS ARM64, Slot #6, `CARGO_BUILD_JOBS=2 nice -n 10`):

```sh
cargo test --locked --offline -p slime-live -- --nocapture
cargo test --locked --offline --release -p slime-live -- --nocapture
cargo clippy --locked --offline -p slime-live --no-deps --all-targets -- -D warnings
```

| Check | Mode | Observed Result |
| :--- | :--- | :--- |
| `cargo test --locked --offline -p slime-live` | Debug (`26.13s` build, `2.97s` run) | **1/1 unit + 8/8 integration + 0 doc-tests PASS** |
| `cargo test --locked --offline --release -p slime-live` (final post-cleanup tree) | Release (`24.19s` incremental, `0.67s` run) | **1/1 unit + 8/8 integration + 0 doc-tests PASS** |
| `cargo clippy --locked --offline -p slime-live --no-deps --all-targets -- -D warnings` | Dev (`0.20s`) | **0 warnings, 0 errors** |
| `cargo clippy --locked --offline -p slime-live --all-targets -- -D warnings` | With workspace deps | Stopped in pre-existing untouched `slime-replay` (`privacy/crypto.rs:551`, `world/replicated_store.rs:2575`, `clippy::manual_is_multiple_of` under `rustc 1.100.1`) |

### 1,000 Concurrent Updates & 100 MiB CoW Heap Measurements (macOS ARM64)

```text
# Debug (w07_live_update, 2.97s):
W07_100MIB_PAUSE snapshot_pause_us=30 cutover_pause_us=1
W07_LOAD_METRICS updates_total=1000 clean=400 faults_rolled_back=600 served=76149 failed=0 balance=38076/38076 swap_us(p50=0/p95=2/p99=13/max=280) snap_us(p50=1/p95=9/p99=38/max=191) rb_us(p50=2/p95=8/p99=15/max=15) serve_us(p50=289/p95=413/p99=507/max=3131) violations=0 retained_slots=2 recordings=32 faulted_digests=500

# Release (final post-cleanup tree, 0.67s):
W07_100MIB_PAUSE snapshot_pause_us=5 cutover_pause_us=0
W07_LOAD_METRICS updates_total=1000 clean=400 faults_rolled_back=600 served=48825 failed=0 balance=24415/24415 swap_us(p50=0/p95=1/p99=4/max=62) snap_us(p50=0/p95=11/p99=30/max=67) rb_us(p50=1/p95=2/p99=55/max=55) serve_us(p50=65/p95=301/p99=457/max=10238) violations=0 retained_slots=2 recordings=32 faulted_digests=500
```

- **Target check (1,000 updates under 8-thread concurrent load, 400 clean + 600 planted faults):**
  - Requests lost/failed: **`0`** (`76,149` debug, `48,825` release; exact ledger balance `38,076/38,076` and `24,415/24,415`).
  - Planted faults rolled back cleanly: **`600 / 600` (`100%`)** covering failed recording replay, missing converter on type change, migration error, migration panic, init panic, and post-swap canary trap (plus dedicated tests for delta trap, live probation trap, `EXIT_DIFF_FOR_REVIEW`, `EXIT_INCONCLUSIVE`, truncation, SQL write mismatch, and quarantined digest reuse).
  - Cutover swap pause (`< 5,000 us`): **`violations = 0`**; release `p50=0 us / p95=1 us / p99=4 us / max=62 us` (**80.6x under 5 ms**); debug `max=280 us` (**17.8x under 5 ms**).
  - 100 MiB populated CoW heap (`25,600` distinct non-zero 4 KiB pages): release `snapshot_pause=5 us`, `cutover_pause=0 us`; debug `snapshot_pause=30 us`, `cutover_pause=1 us`; dirty and far untouched pages verified byte-exact.
  - Note: in the final release run, one concurrent request observed an end-to-end `serve_us` max of `10,238 us` (while `p50=65 / p95=301 / p99=457 us`, prior release run `max=1,032 us`, and cutover swap pause `max=62 us`), attributable to OS thread scheduling under 8 contending workers on 1 slot mutex rather than cutover lock hold time.
  - Bounded retention after 1,000 updates: `retained_slots=2`, `recordings=32` (cap `32`), `faulted_digests=500` (cap `512`), `audit_log<=128`.
  - Earlier pre-cleanup Linux x86-64 debug run (`rustc 1.101.0`, before the `proof.rs` and `coordinator.rs` cleanups): `100 MiB` `snapshot_pause=199 us / cutover_pause=7 us`; `1,000` updates `served=52,728 / failed=0 / balance=26,367/26,367 / swap_us(p50=29/p95=89/p99=1962/max=4428) / violations=0`. Final post-cleanup tree has NOT yet been rerun on Linux x86-64, Windows, or Wasm32 (deferred to GitHub Actions CI after Boat sandboxes were stopped).

## Costs & Budget Impact

- **Runtime C TCB:** `0` lines changed (`runtime/` untouched; W04's `slime_checkpoint.c` unchanged).
- **External dependencies:** `0` new crates in `Cargo.lock` (local stanza only).
- **Existing compiler / CLI crates:** `0` lines changed (`crates/slime-cli/src/dev_host.rs` and `tools/ci_perf_baseline.json` untouched).

## Remaining Risks & Open Items

- **Pre-existing `slime-replay` clippy lints under `rustc 1.100.1`:** `cargo clippy -p slime-live --all-targets -- -D warnings` (without `--no-deps`) stopped on two untouched `slime-replay` sites (`privacy/crypto.rs:551`, `world/replicated_store.rs:2575`); `slime-live` itself passes `--no-deps --all-targets -- -D warnings` with `0` warnings.
- **Cross-platform final-tree reruns:** final post-cleanup tree verified on macOS ARM64 (`rustc 1.100.1`); Linux x86-64, Windows x86-64 MSVC, and Linux ARM64 verification remain for CI.
- **Live C/native stack-frame swap & CLI wiring:** `slime-live` hosts Rust `LiveProgram` implementations and real `slime_mir::Module`/`slime_vm::Vm` programs (`SLMSNP01` + `SLMRUN02`). Lowering suspended native LLVM/Cranelift machine stacks and wiring `slime-live` into `slime-cli` (`dev_host.rs`) belong to downstream work orders (`Z05`/`Y12`).
- **Single-mutex serving serialization:** `VersionSlot::inner` serializes mutating requests per version slot; under heavy OS preemption an individual end-to-end request latency spike (`serve_us max=10,238 us` once in the final release run) can exceed `5 ms` even while every cutover swap pause remains `<= 62 us`.
- **A22 7,200 s durable soak & external disconnect/429/503 campaign:** full 2-hour `A22` soak with 20,000 receipts and RSS delta `< 10%` across equivalent windows is not claimed by this order's 1,000-update proof.
