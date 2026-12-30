# W07 · Update a running program

- **Branch:** `v0.1.0/work/W07-update-a-running-program`
- **Base commit:** `b079b456d9c5758b1bfdca0c3fbb8b2a65b42de2` (`origin/v0.1.0/integration`)
- **macOS ARM64 host (final Round 2 verified run, Slot #12):** `Darwin 27.3.0 arm64` (Apple M5 Max), `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`
- **Earlier Linux x86-64 pre-cleanup run (prior to sandbox deletion):** `Linux 7.0.0-44-generic x86_64`, `rustc 1.101.0 (4fe83d837 2026-12-22)` (initial debug draft caught one fail-closed truncation bug, fixed in `proof.rs`)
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
   - `src/version.rs`: `LiveProgram`, `VersionMeta`, `LiveRequest`, `LiveResponse`, `RequestOutcome` (`Ok`, `AppRejected`, `Trap`), `LiveState` (backed by W04's 2-level 4 KiB `CowPageHeap`, O(1) `Arc`-backed `StateValue` fields, and optional portable `SLMSNP01` VM snapshot), `MigrationFn`, `UpdatePlan`, `RecordedCase`, structural schema hashing/equality, strict `validate_state_against_schema`, and panic-containment helpers.
   - `src/proof.rs`:
     - Bounded FIFO `RecordingBuffer` measuring exact encoded `SLMRUN02` byte size (header + frames) strictly against `max_bytes`.
     - `record_live_exchange` built on `slime_replay::RequestRecorder` (`RecordMode::All`, `CaptureTier::Complete`, `capture_unrelated: true`, mandatory secret redaction).
     - Fail-closed `prove_candidate_against_recordings`: verifies in-memory `reconcile().complete` before `encode()`/`decode()`, re-verifies decoded `reconcile().complete`, rejects empty (`0`-request) archives (`E_INCONCLUSIVE_EMPTY_ARCHIVE`) and unreplied requests (`E_INCONCLUSIVE_MISSING_REPLY`), strips oracle events (`ResponseSent`, `TxCommitIntent`, `TxOutcome`) before invoking `candidate.prove_recording`, catches candidate panics, and passes the full archive to `slime_replay::judge_request_proof` (accepting ONLY `EXIT_PASS == 0`).
   - `src/vm_adapter.rs`:
     - `VmLiveProgram`, `VmHandleFn`, `VmProveFn`, `MirWorldConverter`, `find_mir_struct`, `snapshot_vm_for_update`, `roundtrip_slmsnp01`, `restore_vm_for_update`.
     - `VmLiveProgram::module_digest` hashes real MIR structure (structs, enums, globals, functions, locals, blocks, statements, terminators) and ignores the caller `_tag` label.
     - `migrate_mir_world` delegates additive/explicit-rename transitions to `slime_replay::schema` and validates custom `MirWorldConverter` outputs recursively against `new_def` (`StructId`, field count, and every field's `slime_mir::Type`).
   - `src/coordinator.rs`:
     - Strictly lock-ordered `LiveUpdater` (`swap_mu` -> one `VersionSlot::inner` at a time -> `active_view` -> leaf locks) with `high_water_gen: AtomicU64` (`high_water_generation()`) blocking generation reuse across rollbacks.
     - `LiveConfig::validate()` rejects `min_recordings_for_update == 0` (fail-closed replay gating).
     - `serve()` snapshots `cow_checkpoint()` unconditionally before every request so even a mutating read handler that traps or panics leaves zero partial state corruption.
     - Phase 1 (unlocked): digest, `expected_base_gen`, strict monotonic generation vs `active.max(high_water_gen)`, capability epoch, bounded FIFO `FaultedQuarantine`, mandatory explicit `MigrationFn` on schema changes, and zero-oracle-leak `SLMRUN02` replay proof (quarantining both `exit_code == 1` and `E_INCONCLUSIVE_UNSUPPORTED_EFFECT`).
     - Phase 2: O(dirty pages + chunks) `CowPageHeap::take_cow_checkpoint()` snapshot pause + delta tracking.
     - Phase 3 (unlocked): explicit migration inside `catch_unwind`, schema/epoch validation, `init_check`, `validate_invariant`, and bounded unlocked delta catch-up rounds (`AppRejected` on an already-committed delta request aborts with `DeltaTrap`).
     - Phase 4 (measured cutover pause): zero `Vec` allocations and zero journal/ring drops inside `old_g`, pause accounting on `delta_overflowed` retry too, atomic `active_view` pointer flip keeping `old_slot` warm and untouched as `WarmPrevious`, and grandparent eviction outside the lock.
     - Phase 5: `post_swap_probe` canary (write probes reuse `record_commit_in_slot` so `max_rollback_journal == 0` and full journals always set `rollback_journal_overflowed = true`); probation window catches live traps/panics/invariant breaches, replays committed requests onto warm `old_slot` via shared `replay_journal_onto_previous` (rejecting `AppRejected`, traps, panics, and `validate_invariant` breaches with `RollbackReplayFailed`), quarantines the faulted digest only AFTER rollback commits, clears `previous` to block double-rollback reuse, tracks rollback pause violations against `max_pause_budget_us`, and retries the trapping request on the restored version.
     - Bounded memory across unbounded updates: `retained_slot_count() <= 2`, bounded `RecordingBuffer`, bounded FIFO `FaultedQuarantine` (default `4,096`; once filled, oldest entry evicts so memory stays bounded), bounded audit log, and bounded latency sample rings.
   - `tests/w07_live_update.rs`: 10 end-to-end integration tests with genuine zero-oracle-leak `TxPrestate` + `RequestStart` + `StagedWrite` SQL replay across both `LedgerProgram` and `VmLiveProgram`.

## File SHA-256 Digests

```text
b8d768e76ff854b30872b2152081f3fb9839271cff9f375d8f4695adc2c71aee  Cargo.toml
4f845e44de8f259591f05ba925566910e03a95b435689c884e0704ea8b9850ec  Cargo.lock
f9848f3a093f05a13f548cff7f0963110f5367878143957dcfb2eba88963c725  crates/slime-live/Cargo.toml
7e8ecdfaead0094200dadd3b6736e1600b1b9b2cab70826f62274f627c846097  crates/slime-live/src/coordinator.rs
6356a264a7ea5923e2da26c357ef985a7a64e66858a2ac83e57fe4883383741f  crates/slime-live/src/error.rs
31428001eb59a90802adbe7289b3bb45404b51d33b24128dad6b0f1fbf7c9c62  crates/slime-live/src/hash.rs
8ace492e3f36191f64a8dbd7bebca45167a16fae1af814f1c7e0dcbd770f694b  crates/slime-live/src/lib.rs
9c19fac6dd4796bc9328492e34f6c06fb4560ee67073b0c1ec5a06a548461a76  crates/slime-live/src/proof.rs
397ece52a61d87824d8e10b1205248750441c25613da42c1c7b5a5a0bd22f570  crates/slime-live/src/version.rs
cd62f2bd0b62a4159b34e1644e1f47870927863fa09aba6ffd4819e144e2180a  crates/slime-live/src/vm_adapter.rs
1a03389182eaba67f34d222da1c0d4c5ca3556168e059d47e22224dc1b2b0660  crates/slime-live/tests/w07_live_update.rs
```

## Defects Caught & Fixed (Self-Audit + Round 1 Independent Review)

1. **In-memory `truncated_tail = true` cleared across `SLMRUN02` round-trip (`src/proof.rs`):** caught on Linux x86-64; fixed by checking `case.archive.reconcile()` prior to `encode()`/`decode()` and re-verifying after decode.
2. **All 12 Round 1 adversarial defects fixed (`#1441`):**
   - `run_post_swap_probe` write-journal overflow / `max_rollback_journal == 0` -> reuses `record_commit_in_slot`.
   - `AppRejected` on committed delta request -> aborts with `DeltaTrap`.
   - `AppRejected` on committed rollback request -> restores backup and returns `RollbackReplayFailed`.
   - Empty (`0`-request) & unreplied `SLMRUN02` archives + `min_recordings_for_update == 0` -> rejected fail-closed.
   - Oracle event leak (`ResponseSent`, `TxCommitIntent`, `TxOutcome`) -> stripped prior to `candidate.prove_recording`; tests now execute genuine `TxPrestate` + `RequestStart` + `StagedWrite` SQL replay.
   - Unchecked `validate_invariant` on rollback replay -> enforced in shared `replay_journal_onto_previous` and after `reverse_migration`.
   - Unvalidated `MirWorldConverter` output -> recursively validated against `new_def` types (`StructId`, length, field types).
   - Stale generation reuse after rollback -> blocked via monotonic `high_water_gen: AtomicU64`.
   - Quarantine poisoning on denied rollback -> deferred `quarantine_digest` until rollback commits.
   - `live_io_attempted` (`E_INCONCLUSIVE_UNSUPPORTED_EFFECT`) not quarantined -> now quarantined.
   - `VmLiveProgram::module_digest` ignored MIR body & hashed `tag` -> now hashes full MIR structure/constants and ignores `_tag`.
   - `RecordingBuffer::push` ignored header size -> now measures exact `archive.encode()?.len()`.
3. **Additional hardening from Round 1 observations:** unconditional per-request CoW backup in `serve()` (contains mutating read traps), `record_swap_pause` on `delta_overflowed` retry path, `record_rollback_pause` counting `swap_pause_violations`, and explicit doc comment on FIFO `FaultedQuarantine` eviction.

## Verification Results

Commands (macOS ARM64, Slot #12, `CARGO_BUILD_JOBS=2 nice -n 10`):

```sh
cargo clippy --locked --offline -p slime-live --no-deps --all-targets -- -D warnings
cargo test --locked --offline -p slime-live -- --nocapture
cargo test --locked --offline --release -p slime-live -- --nocapture
```

| Check | Mode | Observed Result |
| :--- | :--- | :--- |
| `cargo clippy --locked --offline -p slime-live --no-deps --all-targets -- -D warnings` | Dev (`0.44s`) | **0 warnings, 0 errors** |
| `cargo test --locked --offline -p slime-live` | Debug (`1.51s` build, `5.27s` run) | **1/1 unit + 10/10 integration + 0 doc-tests PASS** |
| `cargo test --locked --offline --release -p slime-live` | Release (`58.15s` build, `1.05s` run) | **1/1 unit + 10/10 integration + 0 doc-tests PASS** |
| `cargo clippy --locked --offline -p slime-live --all-targets -- -D warnings` (prior R1 run) | With workspace deps | Stopped in pre-existing untouched `slime-replay` (`privacy/crypto.rs:551`, `world/replicated_store.rs:2575`, `clippy::manual_is_multiple_of` under `rustc 1.100.1`) |

### 1,000 Concurrent Updates & 100 MiB CoW Heap Measurements (macOS ARM64, Round 2)

```text
# Debug (w07_live_update, 5.27s):
W07_100MIB_PAUSE snapshot_pause_us=48 cutover_pause_us=2
W07_LOAD_METRICS updates_total=1000 clean=400 faults_rolled_back=600 served=15661 failed=0 balance=7834/7834 swap_us(p50=1/p95=3/p99=5/max=17) snap_us(p50=1/p95=2/p99=6/max=26) rb_us(p50=3/p95=6/p99=8/max=8) serve_us(p50=3008/p95=3387/p99=3552/max=5252) violations=0 retained_slots=2 recordings=32 faulted_digests=500

# Release (w07_live_update, 1.05s):
W07_100MIB_PAUSE snapshot_pause_us=3 cutover_pause_us=0
W07_LOAD_METRICS updates_total=1000 clean=400 faults_rolled_back=600 served=25420 failed=0 balance=12712/12712 swap_us(p50=0/p95=0/p99=1/max=3) snap_us(p50=0/p95=2/p99=17/max=1021) rb_us(p50=1/p95=2/p99=12/max=12) serve_us(p50=323/p95=459/p99=537/max=4110) violations=0 retained_slots=2 recordings=32 faulted_digests=500
```

- **Target check (1,000 updates under 8-thread concurrent load, 400 clean + 600 planted faults, real zero-oracle SQL replay):**
  - Requests lost/failed: **`0`** (`25,420` release, `15,661` debug; exact ledger balance `12,712/12,712` and `7,834/7,834`).
  - Planted faults rolled back cleanly: **`600 / 600` (`100%`)**.
  - Cutover swap pause (`< 5,000 us`): **`violations = 0`**; release `p50=0 us / p95=0 us / p99=1 us / max=3 us` (**1,666x under 5 ms**); debug `max=17 us` (**294x under 5 ms**).
  - Rollback pause: release `p50=1 / p95=2 / p99=12 / max=12 us`; debug `max=8 us`.
  - End-to-end request latency: release `p50=323 / p95=459 / p99=537 / max=4,110 us` (`< 5 ms`!); debug `max=5,252 us`.
  - 100 MiB populated CoW heap (`25,600` distinct non-zero 4 KiB pages): release `snapshot_pause=3 us`, `cutover_pause=0 us`; debug `snapshot_pause=48 us`, `cutover_pause=2 us`; dirty and far untouched pages verified byte-exact.
  - Bounded retention after 1,000 updates: `retained_slots=2`, `recordings=32` (cap `32`), `faulted_digests=500` (cap `512`), `audit_log<=128`.

## Costs & Budget Impact

- **Runtime C TCB:** `0` lines changed (`runtime/` untouched; W04's `slime_checkpoint.c` unchanged).
- **External dependencies:** `0` new crates in `Cargo.lock` (local stanza only).
- **Existing compiler / CLI crates:** `0` lines changed (`crates/slime-cli/src/dev_host.rs` and `tools/ci_perf_baseline.json` untouched).

## Remaining Risks & Open Items

- **Pre-existing `slime-replay` clippy lints under `rustc 1.100.1`:** `cargo clippy -p slime-live --all-targets -- -D warnings` (without `--no-deps`) stopped on two untouched `slime-replay` sites (`privacy/crypto.rs:551`, `world/replicated_store.rs:2575`); `slime-live` itself passes `--no-deps --all-targets -- -D warnings` with `0` warnings.
- **Cross-platform final-tree reruns:** Round 2 tree verified on macOS ARM64 (`rustc 1.100.1`); Linux x86-64, Windows x86-64 MSVC, and Linux ARM64 verification remain for CI.
- **FIFO quarantine eviction:** `FaultedQuarantine` retains up to `max_faulted_digests` (`4,096` default) distinct faulted SHA-256 digests to bound memory; once more than `cap` distinct faulted builds arrive, the oldest digest is evicted.
- **Live C/native stack-frame swap & CLI wiring:** `slime-live` hosts Rust `LiveProgram` implementations and real `slime_mir::Module`/`slime_vm::Vm` programs (`SLMSNP01` + `SLMRUN02`). Lowering suspended native LLVM/Cranelift machine stacks and wiring `slime-live` into `slime-cli` (`dev_host.rs`) belong to downstream work orders (`Z05`/`Y12`).
- **A22 7,200 s durable soak & external disconnect/429/503 campaign:** full 2-hour `A22` soak with 20,000 receipts and RSS delta `< 10%` across equivalent windows is not claimed by this order's 1,000-update proof.
