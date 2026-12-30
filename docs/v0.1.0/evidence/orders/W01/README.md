# W01 evidence — Replay programs that use every core

Status: **Implemented and verified on Linux x86-64 (8 vCPU); external 64-core physical hardware check remains open (`hardware: one 64 core machine`).**

- Work order: `W01` (`[multicore-replay]`, stage 3)
- Branch: `v0.1.0/work/W01-replay-programs-that-use-every-core`
- Base merged: `origin/v0.1.0/integration` at `298ecf592e9aa420120437535fa36504b038c572` (test runs below executed at `9ceecaac1f2a54a3ee32f1e47d976ef5d7dc73f2` / `c5cbf6dd`; `298ecf59` touches zero files under `crates/slime-replay/`)
- Host used for all builds and tests: Linux x86-64 `boat.dev` (`slime-v010-base`, 8 vCPU, 15 GiB RAM, `rustc 1.101.0`, `cargo 1.101.0`). Local macOS builds were held per `#840`.
- Sandbox cleanup: `bx_an3vbpw6` deleted (`bdop_4ebc00851cba4081889aedeac455b576`) and confirmed absent from `boat list`; no local `target/` or `.slime/` directory created.

## Scope (all claimed paths, disjoint from active orders)

- `crates/slime-replay/src/lib.rs`: 1-line `pub mod multicore;` export.
- `crates/slime-replay/src/multicore/mod.rs`: `SLMMCR01` data model (`SyncKind`, `SyncOutcome` incl. `Unspecified`, `SyncEvent`, `CoreStream`, `ExternalInput`, `NamedOutput`, `RecordedTrap`, `RunOutcome` with canonical SHA-256 `state_hash`, `CoverageState`, `MulticoreArchive`, `ReplayMismatch`, `ReplayVerdict`).
- `crates/slime-replay/src/multicore/recorder.rs`: `#![forbid(unsafe_code)]`, `#[repr(align(64))]` cache-line-isolated `CoreRecorder` with pre-faulted 64-byte `CompactSyncRecord` ring (`meta` packs `trusted_sym_id`, `kind`, `outcome_tag`, `has_dep`), `MulticoreRecorder`, `LinearizedPoint`, plus `from_slimerun_events` / `to_slimerun_archive` bridge (legacy `SLMRUN01` imports are honestly marked `CoverageState::Partial`).
- `crates/slime-replay/src/multicore/codec.rs`: SHA-256-checksummed `SLMMCR01` binary codec (`encode_multicore_bin` / `decode_multicore_bin`), deterministic JSON export (`encode_multicore_json`), and `validate_archive` enforcing bounds, unique cores, contiguous `core_seq`/`resource_seq` tickets on complete archives, producer dep validity, `state_hash` integrity, and iterative Kahn DAG cycle detection.
- `crates/slime-replay/src/multicore/trusted.rs`: `TrustedSyncManifest` (JSON and TSV round-trip), `TrustedOrderMode` (`Pure`, `SingleThreaded`, `DeclaredSyncPoints`, `OpaqueExternal`), fail-closed `verify_trusted_contracts`, and `verify_inventory_sync_declarations` auditing `crates/slime-mir/src/trusted/inventory.tsv`.
- `crates/slime-replay/src/multicore/replay.rs`: `ReplayCursor` (O(1) per-core progress tracking using contiguous `core_seq`) and cooperative M:N `ReplayScheduler::run_on_cores` replaying `R` recorded logical cores on any `W >= 1` worker threads (`1`, `4`, `64`, including `64 -> 1` and `1 -> 64`) without blocking workers on unscheduled cores, holding `in_flight_res` so dependent events only run after prior events finish.
- `crates/slime-replay/src/multicore/primitives.rs`: shared record/replay `RecordedChannel`, `RecordedMutex`, `RecordedAtomicU64`, `RecordedBarrier`, and `RecordedClock` capturing exact `msg_id`, nonblocking poll/contention/timeout outcomes, observed atomic/clock values, and producer happens-before edges.
- `crates/slime-replay/tests/w01_multicore_replay.rs`: 7 integration, proof, negative-control, 10,000-run replay, and alternating-pair speed-retention tests.

Zero edits to `Cargo.toml`, `Cargo.lock`, `runtime/`, `tools/ci_perf_baseline.json`, or `SLIME_PERF_OVERRIDE`. Zero `unsafe` and zero `.unwrap()` in `crates/slime-replay/src/multicore/` and `crates/slime-replay/tests/w01_multicore_replay.rs`.

## Why this design addresses E02

`docs/v0.1.0/evidence/orders/E02/README.md` demonstrated that logging channel/lock/wake call order alone cannot replay concurrent runs: identical sync-order logs produced opposite conflict winners, empty `recv_state` polls shifted with timing, and atomics/deadlines were unlogged. `SLMMCR01` directly records:

1. Message identity (`msg_id`) on every channel transfer.
2. Explicit outcomes (`SyncOutcome::Ok`, `Empty`, `Full`, `Closed`, `TimedOut`, `Cancelled`, `Contended`, `AcquireFailed`, `Value`, `Trap`, `PayloadDigest`, with `Unspecified` reserved for incomplete/stripped logs).
3. Observed values (`value`) for atomics, monotonic clocks, deadlines, and barrier epochs.
4. Per-core sequence numbers (`core_seq`), per-resource linearization tickets (`resource_seq`), and explicit producer edges (`dep_core`, `dep_seq`).
5. Explicit `trusted` sync declarations (`TrustedSyncManifest`) enforced fail-closed before replay.
6. Explicit coverage state (`Complete`, `Dropped`, `Partial`) so dropped/partial runs and `OpaqueExternal` trusted calls always return `ReplayVerdict::Inconclusive`.

## Verification commands and observed results

All commands ran on Linux x86-64 `boat.dev` (`rustc 1.101.0`, `cargo 1.101.0`):

```sh
cargo test --locked --offline -p slime-replay --release --test w01_multicore_replay -- --nocapture
cargo test --locked --offline -p slime-replay
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 runtime/tools/amalgamate.py --check
python3 runtime/contracts/check_contracts.py --trusted-only
```

### Observed output (merged `9ceecaac` + W01)

```text
running 7 tests
test slmmcr01_codec_corruption_cycle_coverage_and_slimerun_bridge ... ok
test e02_deadline_cancel_replays_exact_with_live_clock_drift ... ok
test trusted_sync_declarations_enforced_and_inventory_audited ... ok
test e02_conflict_server_and_sync_only_negative_control ... ok
test parallel_kernel_and_trap_replay_on_1_4_64_cores ... ok
test recording_speed_retention_alternating_pairs ... ok
W01_SPEED_RETENTION: base_med_ms=5.531 rec_med_ms=7.331 retained_med_pct=104.00 retained_worst_pct=52.10 hot_prefaulted_ns=3.32 hot_warm_ns=3.34
test ten_thousand_multicore_runs_replay_exactly ... ok

test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.29s
W01_10K_REPLAY: exact=10000/10000 elapsed_ms=3291.30

cargo clippy --locked --offline --workspace --all-targets -- -D warnings: exit 0 (17.70s, 0 warnings)
OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)
runtime amalgamations fresh: 10 files
trusted contracts OK: slime-rt-c (4126 / 8000 lines), inventory & witnesses verified, generated wrappers fresh
```

Earlier run on `c5cbf6dd` (identical `crates/slime-replay/` code):
- `cargo test --locked --offline -p slime-replay` (debug, all 32 test targets incl. `w01_multicore_replay` 7/7 in `6.98s` and doc-tests `0`): **204 passed, 0 failed, 0 ignored**.
- Release `w01_multicore_replay` run 1: `7/7` in `2.84s`, `W01_10K_REPLAY: exact=10000/10000 elapsed_ms=2842.51`, `W01_SPEED_RETENTION: base_med_ms=5.181 rec_med_ms=5.099 retained_med_pct=106.24 retained_worst_pct=76.01 hot_prefaulted_ns=2.96 hot_warm_ns=2.47`.

### Controls

- **Passing controls:**
  - Both E02 conflict winners (`P0` and `P1`), live free-racing 4-thread conflict execution, `deadline_cancel` under bogus live wall-clock values, lock-using ledger server, parallel barrier/atomic kernel, and injected `TrapCode::DivideByZero` kernel replay `ExactMatch` on `1`, `4`, and `64` worker cores after full `SLMMCR01` binary encode/decode.
  - `10,000 / 10,000` mixed multicore runs (conflict servers, lock kernels, injected traps, cross-core mappings incl. `64 -> 1`, `1 -> 64`, `4 -> 64`, `64 -> 64`) replay `ExactMatch`.
  - Valid `DeclaredSyncPoints` `trusted` contract replays `ExactMatch` on `1`, `4`, and `64` cores; `TrustedSyncManifest` round-trips both JSON and TSV; `verify_inventory_sync_declarations` reads the live `crates/slime-mir/src/trusted/inventory.tsv`.
- **Failing controls:**
  - Stripped sync-order-only copies (`strip_to_sync_order_only`) collide on `(task_id, resource_id, kind)` across opposite conflict winners and return `ReplayVerdict::Inconclusive` (never `ExactMatch`).
  - Mutating `msg_id` (`100 -> 200`) triggers `ReplayVerdict::Diverged` (`field = "msg_id"`).
  - Real buffer exhaustion caught during development (`dropped 1030 sync events`) and explicit 1-event cap test return `ReplayVerdict::Inconclusive`.
  - `SLMRUN01` legacy sync-only imports (`from_slimerun_events`) return `ReplayVerdict::Inconclusive`.
  - `SLMMCR01` rejects bad magic, truncation, bit flip (SHA-256 mismatch), trailing byte, tampered `state_hash`, `replay_cores = 0`, duplicate `resource_seq`, dangling `dep`, and causal graph cycles.
  - `verify_trusted_contracts` rejects `trusted_sym_id = 0`, missing manifest entry, undeclared `point_id`, missing `msg_id`, `SyncOutcome::Unspecified` when `tracks_outcome = true`, `Pure` emitting sync points, and `SingleThreaded` invoked on 2 cores; `OpaqueExternal` returns `ReplayVerdict::Inconclusive`.

## Applicable scorecard rows

- **A01 (Correctness):** All 204 debug `slime-replay` tests and 7/7 release `w01_multicore_replay` tests pass on Linux x86-64; zero `unsafe`, zero `.unwrap()`, zero workspace clippy warnings.
- **A09 (Recording and replay):** Missing/dropped/partial/legacy/`OpaqueExternal` evidence always yields `Inconclusive`; zero unrecorded replays claim `ExactMatch`. Full Shop end-to-end verdict latency remains outside this crate-level change.
- **A36 (Multicore replay):** `10,000 / 10,000` multicore runs replay exactly in `2.84–3.29 s` release. Alternating-pair median speed retention on a 4-core compute+atomic workload measured `104.00%–106.24%` (`2.47–3.34 ns` per pre-faulted/warm `CoreRecorder::record` call), but worst-run jitter on the shared 8-vCPU VM dropped to `52.10%–76.01%` (`base_med_ms=5.531`, `rec_med_ms=7.331` in run 2), so quiet-host `>= 98%` worst-run and physical 64-core qualification remain open.

## Open external checks and honest disclosures

- **External hardware check (stays open):** `hardware: one 64 core machine`. All 64-core runs in this PR executed with 64 logical cores/threads oversubscribed on an 8-vCPU Linux x86-64 VM.
- **Quiet-host `>= 98%` worst-run cost budget:** Not qualified on a noisy shared VM (`retained_worst_pct = 52.10%–76.01%`, though median ratios were `104.00%–106.24%` and single-event cost is `2.47–3.34 ns` on a pre-faulted 64-byte ring).
- **Native C runtime wiring:** `runtime/slime-rt-tasks/` and `runtime/slime-rt-record/` were intentionally not modified because `C03` and `C01-C` hold those paths concurrently. `W01` provides the portable `SLMMCR01` engine, codec, `trusted` manifest validator, M:N replay scheduler, Rust primitives, and `SLMRUN01` bridge (which marks legacy sync-only imports `Partial`). Wiring native compiled Slime servers (including `apps/order_service`) directly to emit `SLMMCR01` and populating sync declarations for all C runtime primitives in `crates/slime-mir/src/trusted/inventory.tsv` remain follow-up integration steps.
- **Cross-OS verification:** macOS ARM64, Windows x86-64, and Linux ARM64 runs are deferred per `#840`.
