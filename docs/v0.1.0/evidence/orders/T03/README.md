# T03 Evidence · Replay the failing decision offline

## Revision and environment

- Work order: `T03` (`v0.1.0/work/T03-replay-the-failing-decision-offline`)
- Starting base: `42ea7c816a132f4e5f26f41801304dbeea1eb5c6` (`origin/v0.1.0/integration`, post-`S07`)
- Implementation and tests commit: `764247d851e2f656c290a3a63d278b353f9ffbc7`
- Merged latest integration: `7fab8ce6` (`origin/v0.1.0/integration`, zero file overlap) at `05ba1b2d90f9750f6217748ce8f8a8b8b21cd9bf`
- Test host (`boat.dev` remote Linux x86-64 sandbox, deleted after verification):
  - OS/kernel: `Linux 7.0.0-44-generic #44~24.04.1-Ubuntu SMP PREEMPT_DYNAMIC x86_64`
  - Toolchain: `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`, `Python 3.12.3`
- Note: Local macOS builds were skipped in accordance with the swarm memory throttle (`#840`).

## Changes delivered

All writes stay strictly disjoint from active claims (`T02`, `C03`, `T07`, `C05`, `D09`); `crates/slime-replay/src/lib.rs`, `crates/slime-vm/`, `runtime/`, `Cargo.toml`, `Cargo.lock`, `tools/ci_perf_baseline.json`, and `crates/slime-cli/tests/golden/` were not modified.

1. **`crates/slime-replay/src/task_orders/offline.rs`** (declared from `crates/slime-replay/src/task_orders.rs`):
   - Versioned, host-independent binary format `SLMOFF01` (`OfflineDecisionBundle`, `OFFLINE_BUNDLE_VERSION = 1`) with FIPS 180-4 SHA-256 trailer checksum (reusing `crate::identity::sha256`), strict bounds (`MAX_OFFLINE_BUNDLE_BYTES`, `MAX_OFFLINE_EFFECTS`, `MAX_OFFLINE_CHECKPOINTS`, `MAX_OFFLINE_VALUE_DEPTH`, `MAX_OFFLINE_SEQ_ITEMS`), and bit-exact IEEE 754 `ReplayValue` encoding (`F32`/`F64` bits, vectors, structs, enums, logical handles; refuses raw refs, closures, slices, and opaque collections).
   - Captures all four external boundary classes via `RecordingHost<'a, P: CapabilityProvider>`: `EffectClass::{ProviderResult, Time, Random, ExternalReceipt}`, preserving arguments, return/trap outcomes (`TrapCode::from_u32`), receipt IDs, logical resource keys, read/write flags, causal dependencies (program order + explicit cross-task edges), checkpoints, and scheduling choices.
   - Enforces anti-injection at capture, validation, decode, and replay: `is_forbidden_internal_cap` rejects internal/pure namespaces (`Internal`, `Pure`, `Compute`, `Eval`, `Vm`, `Local`, `MockInternal`, `Replay`, `internal_*`, `internal.*`).
   - `DenyByDefaultReplayHost<'a>` holds zero live OS/FS/Net/DB/Clock/Random handles (`live_writes == 0`, `live_reads == 0`), supports `ReplayMatchMode::{StrictOrder, PerTaskCausal}`, resumes from downward-closed checkpoints (`from_checkpoint`), and fails closed on `ChangedRequest` (with `expected_args_sha256` / `got_args_sha256` / `changed_arg_index`), `UnrecordedEffect`, `SkippedEffect`, `CausalOrderViolation`, and `ForbiddenInternalInjection`.
   - Hard honesty invariant on `ScheduleRecord::validate()` and `decode_bundle_bin()`: rejects `ScheduleModel::NativeInterleaving { exhaustive: true, .. }` and rejects `exhaustive == true` whenever `native_interleavings_missing`, `bound.hit_bound`, or `bound.unfair_skipped > 0`.

2. **`crates/slime-replay/src/task_orders/por.rs`** (declared from `crates/slime-replay/src/task_orders.rs`):
   - `reconstruct_causal_order`: validates monotonic positive `seq` and acyclic/in-range `causal_deps`, reconstructs `ProgramOrder` / `Explicit` / `ResourceConflict` edges, computes vector clocks and concurrent pairs, and verifies downward-closed `CheckpointCut`s.
   - `explore_por`: bounded Flanagan-Godefroid Dynamic Partial-Order Reduction (DPOR) with sleep-set propagation and conflict-triggered eviction, configurable `FairnessPolicy` (`RoundRobin`, `WeaklyFair`, `Unbounded`), visible `SearchBound` (`max_executions`, `max_depth`, `max_steps_per_exec`, `explored`, `pruned_independent`, `unfair_skipped`, `hit_bound`, `bound_reason`), and `PorReport::description()` that never labels bounded or native-incomplete runs exhaustive.
   - `replay_bundle_on_vm`: validates causal order and checkpoint downward-closure, restores `TaskSchedule` cursor, executes against `DenyByDefaultReplayHost`, checks `failing_seq` reproduction strictly post-execution (never injecting recorded failure), and preserves non-exhaustive flags.
   - `explore_offline_vm_orders`: explores bounded alternative `slime-vm` `TaskSchedule` orders offline under `DenyByDefaultReplayHost` (`PerTaskCausal`) with visible step and execution bounds (`VmOrderExploreResult`).

3. **`crates/slime-replay/src/sim.rs`**:
   - Bounds-checks `decode_sim_schedule_from_slimerun` (`count <= remaining / 2`, `node < 3`, `key < 4`) so tampered cross-host `SIMSCH01` payloads return `ReplayError::InvalidTape` instead of panicking on array indices.

4. **`crates/slime-cli/src/replay.rs`**:
   - Detects `SLMOFF01` magic on `slime replay <file> --tape <bundle.slmoff> [--tick <cp_id>] [--json]` (zero edits to `golden/help.txt` or existing `SLMTAPE1` JSON golden output) and runs `cmd_replay_offline_bundle` under `DenyByDefaultReplayHost` with exit codes matching `request_proof.rs` (`0` ok, `1` reproduced/unexpected failure, `2` changed request / divergence, `4` inconclusive/truncated/redacted).
   - Surfaces `decode_tape_json` errors directly when JSON contains `"header"` and `"inputs"`, and propagates `CheckpointStore::insert` errors instead of discarding them.

5. **New tests**:
   - `crates/slime-replay/tests/t03_offline_replay.rs` (5 tests)
   - `crates/slime-cli/tests/t03_offline_replay_cli.rs` (1 end-to-end disconnected-host subprocess test)

## Controls (failing vs passing)

- **Order commit (`t03_offline_replay::order_commit_replays_offline_reproduces_failure_and_flags_changed_requests`)**:
  - Failing control: unguarded `order_commit(8)` against `stock = 5` records `Db.query_stock`, `Clock.now_ns`, `Random.next_u64`, `Db.commit` receipt (`rcpt:Db.commit:4`), traps `AssertFailed` at `seq = 4`, round-trips `SLMOFF01` bytes to disconnected Host B, and reproduces `reproduced_failing_seq == true` with `live_writes == 0`, `live_reads == 0`, `receipts_replayed == 1`, `exhaustive == false`.
  - Changed-request control: mutating `Db.commit` qty (`+1`) is flagged as `ChangedRequest` (`changed_arg_index: Some(0)`, distinct SHA-256 arg digests) without serving the recorded receipt. Guarded logic that skips `Db.commit` flags `SkippedEffect { seq: 4 }`.
  - Passing control: pure-logic fix issuing the identical external inputs completes cleanly (`Value::I64(7)`) with zero divergences and `live_writes == 0`.
- **Interrupted upload (`t03_offline_replay::interrupted_upload_replays_full_and_from_checkpoint_with_denied_live_net`)**:
  - Full replay and checkpoint-resume replay from checkpoint `1` both reproduce `TrapCode::Panic` on chunk 1 (`live_writes == 0`, `receipts_replayed == 3` full / `effects_replayed == 3` resumed). An added unrecorded `Net.send` is denied (`denied_calls >= 1`, `ChangedRequest`).
- **Missed wake (`t03_offline_replay::missed_wake_missed_by_serial_found_by_bounded_dpor_and_prunes_independent_tasks` and `real_vm_offline_explorer_finds_seeded_ordering_defect_missed_by_default_order`)**:
  - Serial/default control passes (`serial_passed == true` in DPOR; `Value::U64(3)` in VM).
  - Bounded DPOR (`FairnessPolicy::RoundRobin { max_consecutive: 4 }`) catches `no_missed_wake` with `missed_by_serial == true`, `exhaustive == false`, `native_interleavings_missing == true`; on two independent 2-step tasks (6 total permutations), sleep-set DPOR explores exactly `1` execution. Hitting `SearchBound::new(1, 1, 1)` sets `hit_bound == true` and `exhaustive == false`.
  - Real `slime-vm` explorer (`explore_offline_vm_orders`) explores 2 orders and flags `OrderError::StillBroken("task order 2 returned U64(2), expected U64(3)")`.
- **CLI disconnected host (`t03_offline_replay_cli::cli_disconnected_replay_covers_commit_upload_wake_changed_request_and_inconclusive`)**:
  - Runs `slime replay` in an empty temporary working directory with `env_clear()`, asserting empty cwd after every run: order commit reproduced (exit `1`), pure fix clean (exit `0`), interrupted upload reproduced (exit `1`), swapped call order (exit `2`), changed `sleep_until_ns` arg (exit `2`, `changed_arg_index: 0`), missed wake reproduced (exit `1`, `exhaustive: false`), truncated bundle inconclusive (exit `4`).

## Commands and observed results

Executed on the remote Linux x86-64 sandbox (`764247d8` source tree; `CARGO_TARGET_DIR` shared warm cache, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_INCREMENTAL=0`):

```sh
cargo test --locked -p slime-replay
cargo test --locked -p slime-lower --test task_orders -- --nocapture
cargo test --locked -p slime-cli --test t03_offline_replay_cli -- --nocapture
cargo test --locked -p slime-cli --test cli_registry_contract -- --nocapture
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
```

Results:
- `slime-replay` (all 25 test targets + 0 doc-tests, prior to 1-line `clippy::needless_bool_assign` cleanup in `t03_offline_replay.rs`): **158 passed, 0 failed** (includes `t03_offline_replay` 5/5 in 0.00s, `t14_t17_phase_a` 4/4 with 10,000 sim runs in 0.310s and 20/20 bugs caught, `fuzzer` 3/3 in 14.18s, `replay_tests` 6/6, `v007_request_replay` 6/6, `v008_contract` 11/11, `v008_table_history` 8/8, `d10_lockfree_suite` 4/4, `d10_review_weakmem_adversarial` 5/5, `w04_snapshot_suite` 8/8, `w04_review_adversarial` 13/13, `t01_execution_identities` 10/10, `t08_generators` 9/9).
- `t03_offline_replay` (re-run after `clippy::needless_bool_assign` cleanup): **5 passed, 0 failed** (0.00s).
- `slime-lower --test task_orders`: **3 passed, 0 failed** (0.01s).
- `slime-cli --test t03_offline_replay_cli`: **1 passed, 0 failed** (0.14s).
- `slime-cli --test cli_registry_contract`: **3 passed, 0 failed** (0.35s).
- `slime replay` golden output verified directly against `crates/slime-cli/tests/golden/commands/replay/json.txt`: byte-exact match on state/ticks/checkpoints (`{"total_ticks":40,"tick":12,"checkpoints":5,"state":{"height":114,"speed":16}}`).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **PASS** (0 errors, 0 warnings, 0.35s incremental).
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)**.

Pre-existing unrelated failures observed in `slime-cli --test cli_command_goldens`:
- `global_help_and_version_match_goldens`: pre-existing drift in `golden/help.txt` for `expand` and `bind --umbrella` (`replay` help line unchanged).
- `every_command_has_golden_help_and_output`: fails on `upgrade --advisories` (exit 2 vs 0, unrelated to `T03`).

Local verification before submitting (zero Rust compilation):
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`
- `git diff --check`

## Applicable scorecard rows

| Row | Status for T03 | Notes |
| --- | --- | --- |
| A01 | Partial (T03 scope green) | Offline replay reproduces order commit, interrupted upload, and missed wake with zero live writes and rejects tampered bundles and internal-answer injection; full corpus belongs to downstream gates. |
| A09 | Partial (replay & verdict green) | Deny-by-default host guarantees zero duplicate live writes, flags changed requests, and returns inconclusive on truncated/redacted bundles; sustained recording throughput belongs to `T02`/A30. |
| A36 | Partial (bounded VM/DPOR model green) | `t14_t17_phase_a` repeats 10,000 16-thread runs bit-identically and DPOR catches seeded missed wakes; full native interleaving campaigns remain outside `T03`'s VM/model scope. |
| A03, A04, A07, A17, A18, A20, A22, A23, A26 | Downstream | Owned and measured by their respective qualification/campaign orders (`T08`, `L09`, `S05`, `R18`, `A20`, `S06`, `Y01`, `Q01`). |

## Costs and remaining risks

- Compiled Slime user binary size impact: **0 B** (native, web, and Wasm apps do not link `slime-replay`).
- Unrecorded runtime hot-path overhead: **0%** (zero changes to `slime-vm`, `slime-cranelift`, `slime-llvm`, or `runtime/`).
- Native OS thread interleaving exploration is **not** performed here; `ScheduleRecord`, `PorReport`, and CLI JSON output explicitly report `native_interleavings_missing: true` and `exhaustive: false` so missing native interleavings are never represented as exhaustively checked.
- `crates/slime-cli/tests/t03_offline_replay_cli.rs` exercises built-in `Clock.{now_ns,unix_ms,sleep_until_ns}` through `slime replay` because `Random` has no built-in ops in `slime-check` (and `Db`/`Upload` live provider capture/replay are exercised directly in `crates/slime-replay/tests/t03_offline_replay.rs`).
- `slime replay` reuses `--tape <bundle.slmoff>` (and `--tick <cp_id>` for checkpoint resume) to avoid modifying `crates/slime-cli/tests/golden/help.txt` while `T07` holds it; dedicated CLI flags/help docs can follow once `T07` merges.
- Re-verification on macOS ARM64, Windows x86-64, and Linux ARM64 remains for CI / reviewer verification (macOS deferred per `#840`).
- `SLMOFF01` does not yet integrate live `slime run --save-run` capture emission directly (owned by `T02`'s recorder pipeline).
