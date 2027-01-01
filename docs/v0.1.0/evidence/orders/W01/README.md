# W01 evidence — Replay programs that use every core

Status: **Implemented and verified on Linux x86-64 (8 vCPU); external 64-core physical hardware check remains open (`hardware: one 64 core machine`).**

- Work order: `W01` (`[multicore-replay]`, stage 3)
- Branch: `v0.1.0/work/W01-replay-programs-that-use-every-core` (PR #153)
- Base merged: `origin/v0.1.0/integration` at `298ecf592e9aa420120437535fa36504b038c572`
- Host used for all builds and tests: Linux x86-64 `boat.dev` (`rustc 1.101.0`, `cargo 1.101.0`, 8 vCPU, 15 GiB RAM). Round 1 used `bx_an3vbpw6` (deleted `bdop_4ebc00851cba4081889aedeac455b576` prior to `#1146`). Round 2 ran in isolated `/tmp/w01r2` inside `HELD_FOR_REUSE:bx_euj9qbq6` (`CLEAN_TMP_W01R2`, leaving `/home/user/slime` untouched and sandbox alive per `#1146`). Local macOS builds were held per `#840`; no local `target/` or `.slime/` directory created.

## Scope (all claimed paths, disjoint from active orders)

- `crates/slime-replay/src/lib.rs`: 1-line `pub mod multicore;` export (crate-level `#![forbid(unsafe_code)]` lives at `crates/slime-replay/src/lib.rs:3`).
- `crates/slime-replay/src/multicore/mod.rs`: `SLMMCR01` data model (`SyncKind`, `SyncOutcome` incl. `Unspecified`, `SyncEvent`, `CoreStream`, `ExternalInput`, `NamedOutput`, `RecordedTrap`, `RunOutcome` with canonical SHA-256 `state_hash`, `CoverageState`, `MulticoreArchive`, `ReplayMismatch`, `ReplayVerdict`).
- `crates/slime-replay/src/multicore/recorder.rs`: `#[repr(align(64))]` cache-line-isolated `CoreRecorder` with pre-faulted 64-byte `CompactSyncRecord` ring (`meta` packs `trusted_sym_id`, `kind`, `outcome_tag`, `has_dep`), `MulticoreRecorder`, `LinearizedPoint`, plus `from_slimerun_events` / `to_slimerun_archive` bridge (legacy `SLMRUN01` imports are honestly marked `CoverageState::Partial`).
- `crates/slime-replay/src/multicore/codec.rs`: SHA-256-checksummed `SLMMCR01` binary codec (`encode_multicore_bin` / `decode_multicore_bin`) with `read_len_bounded` pre-allocation caps, deterministic JSON export (`encode_multicore_json`), and `validate_archive` enforcing bounds, unique cores, contiguous `core_seq`/`resource_seq` tickets keyed by `(trusted_sym_id, resource_id)`, non-`Unspecified` outcomes on complete archives, producer dep validity (allowing omitted producers on dropped/partial archives so they encode, decode, and report `Inconclusive`), `state_hash` integrity, and iterative Kahn DAG cycle detection. Includes unit test `decode_rejects_forged_valid_checksum_huge_event_count_before_prealloc`.
- `crates/slime-replay/src/multicore/trusted.rs`: `TrustedSyncManifest` (JSON and escaped TSV round-trip supporting `:`, `;`, `\t`, `\n`, `\r`, and `\`), `TrustedOrderMode` (`Pure`, `SingleThreaded`, `DeclaredSyncPoints`, `OpaqueExternal`), fail-closed `verify_trusted_contracts` (enforcing `SyncKind::TrustedSyncPoint` on `DeclaredSyncPoints`), and expanded `verify_inventory_sync_declarations` auditing `crates/slime-mir/src/trusted/inventory.tsv` (incl. SPSC rings, process-global counters/frame stack, trap handlers, and test fault hooks, ignoring `"zero process-global"`).
- `crates/slime-replay/src/multicore/replay.rs`: `ReplayCursor` keyed by `(trusted_sym_id, resource_id)` and cooperative M:N `ReplayScheduler::run_on_cores` replaying `R` recorded logical cores on any `W >= 1` worker threads (`1`, `4`, `64`, including `64 -> 1` and `1 -> 64`) holding `in_flight_res` until `on_event` finishes, with `InFlightGuard` unwind cleanup so panics wake sibling workers instead of deadlocking. Coverage is checked before full-graph validation so dropped/partial archives always report `ReplayVerdict::Inconclusive`.
- `crates/slime-replay/src/multicore/primitives.rs`: shared record/replay `RecordedChannel`, `RecordedMutex`, `RecordedAtomicU64`, `RecordedBarrier`, and `RecordedClock` rejecting `Unspecified`, mismatched `Value`/barrier epochs, non-zero `msg_id`/`value` on non-message/non-value ops, and extra events after core EOF (`TaskYield::Diverged(extra_event)` rather than `Wait`).
- `crates/slime-replay/tests/w01_multicore_replay.rs`: 8 integration, proof, negative-control, Round 2 regression, 10,000-run replay, and alternating-pair speed-retention tests.

Zero edits to `Cargo.toml`, `Cargo.lock`, `runtime/`, `tools/ci_perf_baseline.json`, or `SLIME_PERF_OVERRIDE`. Zero `unsafe` and zero `.unwrap()` in `crates/slime-replay/src/multicore/` and `crates/slime-replay/tests/w01_multicore_replay.rs`.

## Round 2 fixes for `#1159`

1. Dropped producer edge referenced by live consumer: `validate_archive` permits dangling deps only when `!complete`; `check_replay_preconditions` checks `coverage`/`is_complete()` before `validate_archive`, so dropped archives encode, decode, and yield `ReplayVerdict::Inconclusive`.
2. `Complete` archive with `SyncOutcome::Unspecified`: rejected by `validate_archive` (never `ExactMatch`).
3. Worker panic deadlock in `ReplayScheduler::run_multi_threaded`: `InFlightGuard` decrements `in_flight`, removes `res_key`, sets `abort`, and calls `cv.notify_all()` on unwind so sibling workers exit cleanly while `std::thread::scope` propagates the panic.
4. Strict cooperative primitive validation: `close`, `with_lock`, `load`, `store`, `fetch_add`, `wait`, `read_now`, `check_deadline`, `try_send`, and `try_recv` reject `Unspecified`, mismatched `Value`/`epoch`, and non-zero unused `msg_id`/`value`.
5. Core stream EOF in `primitives.rs`: `next_ready_or_eof` returns `TaskYield::Diverged(extra_event)` instead of looping on `TaskYield::Wait`.
6. Trusted `point_id` namespace isolation: resource tracking in `codec.rs` and `replay.rs` uses `(trusted_sym_id, resource_id)`.
7. Escaped TSV round-trip in `TrustedSyncManifest::to_tsv`/`parse_tsv` for `\`, `\t`, `\n`, `\r`, `:`, and `;`.
8. Expanded `verify_inventory_sync_declarations` matching SPSC, `process-global` (excluding `"zero process-global"`), `not synchronized`, `not thread-local`, `must serialize`, `concurrent`, and `mutates handle slot`.
9. Forged pre-allocation guard: `Cursor::read_len_bounded` caps every decoded `Vec::with_capacity` against `remaining / min_entry_bytes`.
10. Enforced `SyncKind::TrustedSyncPoint` on `DeclaredSyncPoints`, added cooperative `SyncRuntime::Replay` coverage for `RecordedChannel`/`Mutex`/`Barrier`/`Atomic`/`Clock`, checked `ev.outcome` in `replay_parallel_kernel`, reported `med_ratio_pct` alongside `paired_ratio_med_pct`/`paired_ratio_worst_pct`, and fixed `#![forbid(unsafe_code)]` attribution to `crates/slime-replay/src/lib.rs:3`.

## Verification commands and observed results

All commands ran on Linux x86-64 `boat.dev` (`rustc 1.101.0`, `cargo 1.101.0`):

```sh
cargo test --locked --offline -p slime-replay --release --test w01_multicore_replay -- --nocapture
cargo test --locked --offline -p slime-replay --lib
cargo test --locked --offline -p slime-replay --test w01_multicore_replay
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 runtime/tools/amalgamate.py --check
python3 runtime/contracts/check_contracts.py --trusted-only
```

### Observed output (Round 2 on `298ecf59` in `/tmp/w01r2`)

```text
running 8 tests (release)
test slmmcr01_codec_corruption_cycle_coverage_and_slimerun_bridge ... ok
test e02_deadline_cancel_replays_exact_with_live_clock_drift ... ok
test e02_conflict_server_and_sync_only_negative_control ... ok
test round2_regressions_all_ten_review_defects ... ok
test trusted_sync_declarations_enforced_and_inventory_audited ... ok
test parallel_kernel_and_trap_replay_on_1_4_64_cores ... ok
test recording_speed_retention_alternating_pairs ... ok
W01_SPEED_RETENTION: base_med_ms=1.474 rec_med_ms=1.994 med_ratio_pct=73.91 paired_ratio_med_pct=99.17 paired_ratio_worst_pct=64.36 hot_prefaulted_ns=2.39 hot_warm_ns=1.47
test ten_thousand_multicore_runs_replay_exactly ... ok
test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.02s
W01_10K_REPLAY: exact=10000/10000 elapsed_ms=1022.37

cargo test --locked --offline -p slime-replay --lib: 11 passed; 0 failed (incl. decode_rejects_forged_valid_checksum_huge_event_count_before_prealloc)
cargo test --locked --offline -p slime-replay --test w01_multicore_replay (debug): 8 passed; 0 failed (2.34s)
cargo clippy --locked --offline --workspace --all-targets -- -D warnings: exit 0 (21.13s, 0 warnings)
OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)
runtime amalgamations fresh: 10 files
trusted contracts OK: slime-rt-c (4151 / 8000 lines), inventory & witnesses verified, generated wrappers fresh
```

Earlier Round 1 baseline:
- Full debug `cargo test --locked --offline -p slime-replay` (`c5cbf6dd`, 32 targets): **204 passed, 0 failed, 0 ignored**.
- Release `w01_multicore_replay` (`9ceecaac`): `7/7` in `3.29s`, `W01_10K_REPLAY: exact=10000/10000 elapsed_ms=3291.30`, `base_med_ms=5.531 rec_med_ms=7.331` (`hot_prefaulted_ns=3.32 hot_warm_ns=3.34`); run 1 `base_med_ms=5.181 rec_med_ms=5.099` (`hot_prefaulted_ns=2.96 hot_warm_ns=2.47`).

## Applicable scorecard rows

- **A01 (Correctness):** All 10 `#1159` defects resolved with regressions; 11/11 lib unit tests, 8/8 debug and 8/8 release `w01_multicore_replay` tests, and 204/204 Round 1 debug `slime-replay` tests pass; zero workspace clippy warnings.
- **A09 (Recording and replay):** Missing/dropped/partial/legacy/`OpaqueExternal` evidence yields `Inconclusive`; `Complete` archives with `Unspecified` or tampered outcomes fail closed.
- **A36 (Multicore replay):** `10,000 / 10,000` multicore runs replay `ExactMatch` in `1.02 s` release (`2.84–3.29 s` in Round 1). Single-event cost is `1.47 ns` warm / `2.39 ns` pre-faulted (`CoreRecorder::record`). On the shared 8-vCPU VM, alternating-pair metrics varied (`med_ratio_pct=73.91`, `paired_ratio_med_pct=99.17`, `paired_ratio_worst_pct=64.36`), so quiet-host `>= 98%` worst-run and physical 64-core qualification remain open.

## Open external checks and honest disclosures

- **External hardware check (stays open):** `hardware: one 64 core machine`. All 64-core runs executed oversubscribed on an 8-vCPU Linux x86-64 VM.
- **Quiet-host `>= 98%` cost budget:** Not qualified on a noisy shared VM (`med_ratio_pct=73.91`, `paired_ratio_med_pct=99.17`, `paired_ratio_worst_pct=64.36` in Round 2; `hot_warm_ns=1.47`).
- **Native C runtime wiring:** `runtime/slime-rt-tasks/` and `runtime/slime-rt-record/` were intentionally not modified to stay disjoint from `C03`/`C01-C`. `W01` provides the portable `SLMMCR01` engine, codec, `trusted` manifest validator, M:N replay scheduler, Rust primitives, and `SLMRUN01` bridge (`CoverageState::Partial`).
- **Cross-OS verification:** macOS ARM64, Windows x86-64, and Linux ARM64 runs are deferred per `#840`.

## Wave 2A Reconciliation Addendum (`893c32c7` + `v0.1.0/feat/w2a-s04-s07-v03-w01`)

Updates the stale "Native C runtime wiring" note above against live `origin/v0.1.0/integration` (`893c32c7`):

- **Auto-attached native `SLMMCRR1` MCR wiring already landed:** `crates/slime-llvm/src/profile/mcr.rs` (515 lines) and `crates/slime-llvm/src/driver.rs:289-374,916-921,1094-1096,1175-1178,1293-1295` automatically rewrite default task-pool lifecycle calls to attach `slime_task_pool_set_mcr` and flush `SLMMCRR1` on normal exit and fatal trap exit (`__slime_mcr_flush_all`) when `record_enabled && uses_tasks` (zero `runtime/` edits needed in Wave 2A).
- **Verified (macOS `arm64`, `rustc 1.100.1`, LLVM `23.1.8`):**
  ```sh
  cargo test --locked --offline -p slime-cli --test w01_native_mcr_e2e
  ```
  - `slime_run_native_record_emits_slmmcrr1_and_rejects_pure`: **PASS**.
  - `slime_run_native_record_failed_flushes_on_trap_and_cleans_on_pass`: **PASS**.
  - `native_build_record_runtime_emits_and_replays_slmmcrr1`: **FAIL** (pre-existing on `893c32c7`, outside Wave 2A scope — `crates/slime-cli/` untouched): fails at `crates/slime-cli/tests/w01_native_mcr_e2e.rs:207` (`plain release binary leaked slime_record_`) because `crates/slime-cli/src/commands/build/mod.rs:1512` passes `req.record` (now default-on for effectful builds) and line 182 invokes `slime build ... --target native --release` without `--no-record`.
- **Still open:** physical 64-core machine, quiet-host `>= 98%` cost budget, and updating `w01_native_mcr_e2e.rs:182` (follow-up owning `crates/slime-cli/`).
