# Wave 2B Slice 5 Evidence (`crates/slime-{cli,cluster,replay}/`)

- **Branch:** `v0.1.0/fix/helium2-wave2b-cli-cluster`
- **Base SHA:** `0b3658dde9ca910b6639f68851161229f3941d93`
- **Commit:** commit carrying this file (reported with full 40-char SHA on review handoff)
- **Scope:** strictly `crates/slime-cli/`, `crates/slime-cluster/`, `crates/slime-replay/`, and this evidence file; zero `Cargo.lock` or external dependency changes.
- **Machine / tools:**
  - `Darwin 27.3.0 arm64` (macOS `27.3.1`, 18 cores)
  - `rustc 1.100.1 (20ddd0171 2026-11-25)`
  - `cargo 1.100.1 (3acc79c0c 2026-11-05)`
  - `Homebrew clang version 23.1.8`
  - `Python 3.15.3`
  - `git version 2.56.1`

## Summary of the 6 Deliverables

1. **P1 · T05 (`slime run/dev --record-gpu`)**
   - Replaced the compile-time `[1, 1, 1]` stub in `crates/slime-cli/src/commands/shared.rs` (`write_gpu_replay_envelope`) with real execution through `slime_vm::gpu_oracle::{run_compute, run_vertex, run_fragment}`, typed binding initialization (`populate_oracle_value`, `encode_oracle_value_le`, `lane_elem_kind_for`), real `workgroup_size`/`logical_dims` (including pointwise odd-tile tail `width + 1` across 2 workgroups), inline buffer hashes (`RecordedInput::inline`), real `DiagnosticCheckpoint::completed_with_bytes` readbacks, honest `GpuBackendKind::CpuOracle` (`gpu_ns: None`), and `CaptureOverhead` (`capture_enabled: sync_barriers > 0`). Fails closed on oracle errors without writing an envelope.
   - Added package-directory support to `slime run --record-gpu` (`crates/slime-cli/src/commands/run/mod.rs`) and `slime dev --once --record-gpu` (`crates/slime-cli/src/commands/dev/mod.rs`), reusing `pkg.gpu`.
   - Documented `--record-gpu` and `<file|pkg>` in `slime dev --help` and updated golden help files.

2. **P1 · T09 (`slime repair --recording PATH`)**
   - Replaced ad-hoc header inspection in `crates/slime-cli/src/commands/repair/mod.rs` with strict validation and trace decoding (`inspect_recording`) across `SLMDEVR1`, `SLMRUN01` (via `crate::v05_cli::decode_session`), `SLMRUN02` (`RequestArchive::decode` + `reconcile`), `SLMRNG01` (`recover_ring`, rejecting `!complete || corrupt_tail_bytes > 0`, reconciling via `to_request_archive()`), `SLMTAPE1` (`decode_tape_bin`), `SLMMCR01` (`decode_multicore_bin`), and `SLMMCRR1` (`decode_native_mcr_from_paths`). Unknown formats keep the `"unrecognized recording format"` error text.
   - Fed decoded failure/trap findings into `plan_fixes` (even when `initial_errors == 0`, without mutating clean files or failing clean `SLMDEVR1` runs) and surfaced the finding `hint` in `next_step`.
   - Replaced nested `FixArgs::run()` stdout emission with direct `crate::fix::fix_path_checked(...)` calls so `--json` emits **one** valid JSON document containing optional `recording_findings` and `fix_plan`.

3. **P1 · T02 (default-on `main()` `RecordMode::Failed`)**
   - Enabled `vm_trace_enabled = legacy_trace_enabled || default_vm_record` in `crates/slime-cli/src/commands/run/mod.rs` (keeping pure runs untraced) and preserved `captured_vm` (VM) and `captured_caps` (VM/JIT/Tiered) so both traps (`observed.trap(...)`) and nonzero `i32` exits record real `vm_scalar` execution and `cap_trace` into `.slimerun`.
   - Documented `--record=on|off|auto|flight` and `--no-record` in `slime build --help` and updated help/completions goldens.

4. **P1 · M04 (`slime-cluster` CSPRNG + multi-GPU/node sharding + real ML worker)**
   - Replaced `RandomState`/`SystemTime`/PID challenge generation in `crates/slime-cluster/src/auth.rs` with `os_random_bytes<const N: usize>()` (Unix `/dev/urandom`, zero `unsafe`, zero `Cargo.lock` changes, matching `crates/slime-replay/src/privacy/crypto.rs:108-125`), plus `generate_session_key()` and `try_fresh_session_challenge(rank, extra_salt)`. Updated `text_model.rs`, `worker.rs`, and `commands/cluster/mod.rs` (`cmd_verify`) to use it.
   - Upgraded `ClusterGraph::place_stages` (`crates/slime-cluster/src/graph.rs`) to cost-aware multi-GPU / multi-node placement spreading independent roots and parallel fanout siblings across distinct `(node, gpu)` slots while keeping sole sequential consumers colocated and `EffectCommit`/`Checkpoint` on CPU.
   - Replaced `first_gpu` placement in `crates/slime-cluster/src/mir_bridge.rs` with round-robin selection across cluster GPU slots and added `shard_mir_compute_graph(graph, cluster)` splitting pure `Map`/`Zip` stages across all GPUs (or CPUs if CPU-only) into shard nodes plus a `GradAllReduce` gather stage with exact per-link byte accounting.
   - Added `FrameType::AssignMlBatch = 6` and `FrameType::MlBatchResult = 7` (`wire.rs`, `auth.rs` `DIR_W2C`), worker RPC helpers (`worker.rs`), `--ml-source`/`--gpu-oracle` on `slime cluster worker`, and `slime cluster run-ml` / `slime cluster verify-ml` (`crates/slime-cli/src/commands/cluster/mod.rs`) executing real compiled `packages/ml/src/gpu_infer.slime::ml_silu_scale` on both VM and `--gpu-oracle` across spawned OS worker processes with a `Drop` cleanup guard preventing leaked worker processes on early errors.

5. **P1 · W01 (native `SLMMCRR1` replay completeness)**
   - No `crates/slime-replay/src/mcr.rs` exists; implemented in `crates/slime-replay/src/multicore/native.rs` and re-exported from `crates/slime-replay/src/multicore/mod.rs`.
   - Added `NativeMcrMetadata`, `parse_trusted_symbols_sidecar` (`<path>.syms`, plain UTF-8 newline-delimited 1-based symbols, max 65,535, rejecting empty/duplicate/CR/NUL entries), `encode_native_mcr_external_inputs_json` / `decode_native_mcr_external_inputs_json` (`<path>.ext.json`), `external_input_digest64`, `decode_native_mcr_raw_with_metadata` (raw `SLMMCRR1` still strictly rejects trailing bytes), and `decode_native_mcr_from_paths` (loads optional `.syms`, `.manifest.tsv`, and `.ext.json`).
   - Added `NativeSyncState` and `verify_native_mcr_replay` verifying lock exclusivity, channel close / duplicate `msg_id` / send-before-recv monotonic sequence (`recv.value >= send.value`, matching C11 `chan_mcr_locked`), atomic load/store/rmw values, barrier epoch monotonicity, monotonic `ClockRead`, `ExternalEvent` payload digest against `external_inputs`, and `TrustedSyncPoint` symbol-table + manifest lookup.
   - Updated `crates/slime-cli/tests/w01_native_mcr_e2e.rs` to replace no-op replay callbacks with real `slime_vm::Vm` re-execution of `CONCURRENT_SRC` (with monotonic `ReplayClockCaps`) and verify stdout divergence detection.

6. **P2 · L12 (`slime fix --edition 0.5`)**
   - At base `0b3658dd`, `DoubleBraceMode::RawOrDouble` (`crates/slime-cli/src/fix.rs:665-746`) and `tests/` directory walking in `collect_slime_dir` (`fix.rs:1220-1237`) were already implemented (prior commits `6b5eba69`, `c324ba8d`, `828e1ade`), and existing tests `l12_edition_migration.rs:721,1025` require single-file `RawOrRefuse` refusal when `slime.toml` is not bumped.
   - Fixed `crates/slime-cli/src/fix.rs:1046` so errors from `plan_v04_double_brace_edits` are surfaced as `E0201` diagnostics instead of silently swallowed.
   - Added `l12_fix_edition_05_migrates_escaped_double_braces_and_tests_dir_cleanly` verifying `\\{{a}}\n`, `\u{7b}{{b}}\x7d`, and `tests/*.slime` inside a `0.4` package with VM stdout parity.

## Commands Run and Results

All builds used `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2` and a dedicated worktree target directory.

```sh
cargo clippy --locked --offline -p slime-cli -p slime-cluster -p slime-replay --all-targets -- -D warnings
python3 tools/spec_facts.py --check
cargo test --locked --offline -p slime-replay --test helium2_wave2b_replay --test w01_native_mcr --test w01_multicore_replay --test w01_review_adversarial
cargo test --locked --offline -p slime-cluster
cargo test --locked --offline -p slime-cli --no-fail-fast --test helium2_wave2b_cli --test w01_native_mcr_e2e --test w01_review_birch_adversarial --test w1b_cli_wiring --test w1b_review_spruce_adversarial --test t02_default_record_main --test t02_recording_e2e --test t02_review_helium_default_record --test t02_review_aspen_default_record_adversarial --test t05_device_case --test w4d_cluster_e2e --test w4d_review_maple_adversarial --test l12_edition_migration --test l12_review_aspen_adversarial --test cli_command_goldens --test cli_registry_contract
cargo test --locked --offline -p slime-cli --bin slime -- fix::tests
cargo test --locked --offline -p slime-cli --bin slime -- commands::run::tests
```

### Observed Outcomes

- **Clippy (`-D warnings`, `--all-targets`):**
  - `slime-cli`, `slime-cluster`, `slime-replay`: PASS (0 warnings, 0 errors; re-verified after every subsequent edit to `auth.rs`, `native.rs`, `helium2_wave2b_replay.rs`, and `w01_native_mcr_e2e.rs`).
- **`python3 tools/spec_facts.py --check`:**
  - Initial run caught `E_CSPRNG_UNAVAILABLE` in `auth.rs` as missing from `ERROR_CATALOG`; replaced with descriptive non-code text matching `slime-replay/src/privacy/crypto.rs`. Re-run: `OK: spec facts verified (compiler=0.0.10, keywords=36, stdlib=58, packages=300, cli=52, mcp=16, targets=29, diagnostics=275)`.
- **`slime-replay` (29 passed, 0 failed):**
  - `helium2_wave2b_replay`: 2 passed (including channel `msg_id` duplicate & sequence regression checks added after real C11 `SLMMCRR1` diagnosis)
  - `w01_multicore_replay`: 8 passed
  - `w01_native_mcr`: 1 passed
  - `w01_review_adversarial`: 18 passed
- **`slime-cluster` (22 passed, 0 failed):**
  - `helium2_wave2b_cluster`: 3 passed
  - `m04_cluster`: 6 passed
  - `m04_review_birch_adversarial`: 4 passed
  - `m04_review_cedar_auth_adversarial`: 3 passed
  - `w3e_mir_compute_graph`: 2 passed
  - `w3e_review_cedar_mir_bridge_adversarial`: 4 passed
- **`slime-cli` integration & unit tests (59 passed, 0 failed):**
  - `cli_command_goldens`: 2 passed (after updating `crates/slime-cli/tests/golden/commands/completions/output.txt` for `build --no-record` and `cluster --ml-source --gpu-oracle --fn --uniforms --inputs`)
  - `cli_registry_contract`: 3 passed
  - `helium2_wave2b_cli`: 5 passed
  - `l12_edition_migration`: 15 passed
  - `l12_review_aspen_adversarial`: 3 passed
  - `t02_default_record_main`: 1 passed
  - `t02_recording_e2e`: 4 passed
  - `t02_review_aspen_default_record_adversarial`: 1 passed
  - `t02_review_helium_default_record`: 2 passed
  - `t05_device_case`: 1 passed
  - `w01_native_mcr_e2e`: 3 passed (after supplying monotonic `ReplayClockCaps`, matching C11 `chan_mcr_locked` monotonic `chan->seq` semantics in `native.rs`, and appending the native harness's `main() -> i32` return line to VM stdout)
  - `w01_review_birch_adversarial`: 3 passed
  - `w1b_cli_wiring`: 3 passed
  - `w1b_review_spruce_adversarial`: 3 passed
  - `w4d_cluster_e2e`: 4 passed
  - `w4d_review_maple_adversarial`: 2 passed
  - `fix::tests` (`--bin slime`): 2 passed
  - `commands::run::tests` (`--bin slime`): 2 passed

## Issues Caught and Fixed During Verification

- `native.rs`: `verify_native_mcr_replay` initially required `ChanRecv.value == ChanSend.value`, which failed live on `w01_native_mcr_e2e` (`expected: "1", actual: "5"`). Inspecting `runtime/slime-rt-tasks/parts/slime_tasks/05a_channels_queue_wait.inc:788-792` showed native C11 `chan_mcr_locked` writes monotonic `chan->seq` into `value` (not payload bytes), so paired `recv` has `value >= send.value` (equal only on zero-capacity rendezvous handoff). Updated `NativeSyncState` to reject duplicate send `msg_id` and regressed `recv.value < send.value`, and added matching test cases to `helium2_wave2b_replay.rs`.
- `w01_native_mcr_e2e.rs`: Added `ReplayClockCaps` implementing `CapabilityProvider` for `Clock.now_ns` so `CONCURRENT_SRC` executes end-to-end on `slime_vm::Vm`, and appended `main()`'s `i32` exit line to match the native harness stdout format (`"ok=408\n0\n"`).
- `shared.rs`: Replaced private `slime_vm::gpu` imports with public `slime_vm::gpu_oracle`, handled `GpuType::{Vector, Matrix}` and `GpuScalar::F16`, dropped unused parameters, and initialized `seed = 0` for clean deterministic input lanes (`1.0, 1.25, ...`).
- `cluster/mod.rs`: Added `WorkerGuard` `Drop` cleanup in `cmd_verify_ml` so spawned worker processes are always reaped on early failure.
- `repair/mod.rs`: Aligned `RequestHeader::handler_fn`, `RecoveredRing::to_request_archive()`, and `Tape::inputs` field names.

## Open Items / Limitations

- **Non-Unix CSPRNG (`slime-cluster/src/auth.rs`):** Unix reads `/dev/urandom` with zero `unsafe` and zero `Cargo.lock` edits (matching `slime-replay/src/privacy/crypto.rs`); non-Unix platforms fail closed with an error because no platform CSPRNG binding is added without modifying `Cargo.lock`.
- **Native channel payload equality (`runtime/slime-rt-tasks/`):** Outside owned paths, C11 `chan_mcr_locked` logs `chan->seq` rather than payload bytes/hashes in `SyncEvent::value`. `NativeSyncState` validates `msg_id` uniqueness/pairing and monotonic `recv.value >= send.value`, not channel payload bytes.
- **LLVM `.syms` emission (`crates/slime-llvm/src/profile/mcr.rs`):** Outside owned paths; end-to-end compiler-emitted `.syms` pairing depends on the companion `@wave2b-llvm` branch landing. Sidecar decoding and contract enforcement are verified directly in `helium2_wave2b_replay.rs`.
- **Release binary size/speed comparison vs `cdc18ee3`:** Not separately benchmarked in this slice; all changes sit in CLI commands, `slime-cluster`, and `slime-replay`, with no changes to compiler codegen, runtime C libraries, or guarded hot paths.
- **Windows / Linux / real GPU hardware:** Only macOS `arm64` (`CpuOracle` for T05/M04 GPU-oracle tests) was exercised locally.

## Round 2 Review Fixes (post `89540e8c`)

Fast-forward merged verbatim blind adversarial tests from `origin/v0.1.0/review/helium2-wave2b-cli-cluster` (`89540e8cd795215a6d24191561ad7dfef2b2ab8d`; all 3 `test_rev_delta_blind_*.rs` files untouched) and fixed the blocker plus both non-blocking notes:

- `crates/slime-replay/src/multicore/native.rs`:
  - Removed the `ev.dep_core.is_some()` guard on `ChanRecv`/`ChanTryRecv` so any `outcome == Ok && msg_id != 0` receive without a paired `ChanSend` reports `ReplayVerdict::Diverged` (`field: "msg_id"`).
  - Removed the `if !self.ext_by_res_seq.is_empty()` guard on `ExternalEvent` so absent `.ext.json` / `external_inputs` entries fail closed with `Diverged` (`field: "external_input"`).
- `crates/slime-cluster/src/mir_bridge.rs`:
  - Selected the largest-`mem_bytes` node slot (tie-breaking on earliest index) for `shard_mir_compute_graph`'s `gather` stage instead of unconditionally pinning `slots[0]`.

Round 2 verification:
- `cargo clippy --locked --offline -p slime-replay -p slime-cluster -p slime-cli --all-targets -- -D warnings`: PASS (0 warnings, 0 errors).
- `test_rev_delta_blind_replay` **3/3**, `test_rev_delta_blind_cluster` **4/4**, `test_rev_delta_blind_cli` **5/5** (**12/12 blind PASS**).
- `helium2_wave2b_replay` 2/2, `w01_multicore_replay` 8/8, `w01_native_mcr` 1/1, `w01_review_adversarial` 18/18, `helium2_wave2b_cluster` 3/3, `w3e_mir_compute_graph` 2/2, `w01_native_mcr_e2e` 3/3.
