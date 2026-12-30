# T04 Evidence · Make a bug a portable test

## Revision and environment

- Work order: `T04` (`v0.1.0/work/T04-make-a-bug-a-portable-test`)
- Starting base: `c5cbf6ddd20245e410ce5a139c78e4ed94ba42fb` (`origin/v0.1.0/integration`, post-`T02`)
- Remote Linux x86-64 test sandbox (`boat.dev`, created from `slime-v010-base`, deleted after verification):
  - Sandbox ID: `bx_fntrmd9s` (deleted via `boat delete`, operation `bdop_20ddaa36bd8d435f915598eb851e1926: completed`, absent from `boat list`)
  - OS / arch: Linux x86-64, 8 vCPU, 16 GiB RAM
  - Toolchain: `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`
  - Note: Local macOS builds were skipped in accordance with the swarm memory throttle (`#840`).

## Changes delivered

All writes stay strictly inside `T04`'s claimed disjoint set (`crates/slime-cli/**` and `docs/v0.1.0/evidence/orders/T04/README.md`). Zero edits to `Cargo.toml`, `Cargo.lock`, `runtime/`, `crates/slime-replay/`, `crates/slime-vm/`, `crates/slime-cli/src/v05_cli.rs`, `tools/ci_perf_baseline.json`, or `apps/dispatch/replay/`.

1. **`crates/slime-cli/src/portable_case/bundle.rs`** (new `SLMCASE2` self-contained portable case bundles):
   - Binary format: `SLMCASE2` + `u32_le(manifest_len)` + 32-byte BLAKE3 integrity tag over `(manifest_len || manifest_json || contract_len || contract_toml || raw_slimerun02)`.
   - Manifest packages: `versions` (`compiler_version`, `abi_version`, `schema_id`, `schema_version`, `provider_id`, `package_sha256`, `source_sha256`), `build_policy` (`target`, `profile`, `edition`, `record_runtime`, `offline: true`, `allow_network: false`, `exact_mode`), embedded `sources` (relative normalized paths + SHA-256 + bytes), embedded `fixtures` (relative normalized paths + SHA-256 + bytes), `typed_inputs` (extracted from `RequestStart` events with field types), `assertions` (contract TOML + `max_opens` + request heap/copy budgets), and `reduction` stats (`requests_before`, `requests_after`, `bytes_before`, `bytes_after`, `attempts`, `search_complete`, `strategy`).
   - Strict rejection of external `readonly_digests`, `..` path traversal, host path prefixes, duplicate paths, integrity flips, SHA-256 mismatches, non-offline policies, version/schema disagreements, and incomplete recordings (`truncated_tail`, `!complete`, `dropped_events != 0`, `dropped_bytes != 0`, `excluded_requests != 0`).
   - Two-stage reduction under the original failure predicate (`--reduce-with BAD`): contract causal closure (`preserve_contract_causal_requests`) followed by bounded delta-debugging (`minimize_request_archive`) preserving the exact failure signature (`code`, `error_code`, `request_id`, `expected`, `actual`, `first_wrong_effect`, `candidate_sha256`, `over_budget`).

2. **`crates/slime-cli/src/portable_case.rs` and `crates/slime-cli/src/portable_case/source.rs`**:
   - Keeps `SLMCASE1` (`apps/dispatch/replay/incident.slimecase` and `incident.slime`) 100% byte-compatible while decoding, inspecting, testing, and exporting both `SLMCASE1` and `SLMCASE2`.
   - Fixed `source.rs` four-outcome conflation bug: previously `diff_for_review` (exit `2`) fell through to `inconclusive` (exit `4`). Extracted `classify_outcome` so `pass` (`0`), `fail` (`1`), `diff_for_review` (`2`), and `inconclusive` (`4`) remain strictly distinct.
   - Enforces bundle `max_opens` consistency in companion `.slime` tests and surfaces `slime_heap` and `http_copies` JSON reports when present.
   - Fixed `reduce()` in `portable_case.rs` to also reject `dropped_bytes != 0` and `excluded_requests != 0` and run delta-debugging under the original failure predicate when applicable.

3. **`crates/slime-cli/src/portable_case/replay_batch.rs`** (new parallel batch replay / change-vs-history gate for raised bar `from: draft P07`):
   - Reads directories of `.slimerun`/`.slimecase`/`.slmrng` files or single compact `SLMHST01` packs of thousands of saved runs.
   - Compiles candidate MIR once and replays saved runs across `std::thread::scope` workers with zero shared mutable state, zero live I/O, and deterministic sorted output (worker panics propagate as errors rather than silently dropping runs).
   - Groups differences deterministically by `cause_key` (`verdict|error_code|effect_or_gap|site`), classifying each group as `wanted`, `unwanted`, or `missing_evidence` under an explicit TOML approval policy (`--policy APPROVALS`).
   - Refuses to guess unrecorded world queries (`Clock`, `Db`, `Fs`, `Net`, missing inputs, redaction gaps -> `inconclusive`, exit `4`) and refuses policies that place `inconclusive|` keys inside `[wanted]`.
   - Deployment gate exit codes (`--require-approved`): `0` (`pass` or `approved_changes`, `deploy_allowed: true`), `1` (`fail`, unwanted regression), `2` (`diff_for_review`, unapproved diff), `4` (`inconclusive`, missing evidence / unrecorded world query).

4. **`crates/slime-cli/src/behavior_diff.rs`**:
   - Added resource observation projections to `watch`: `resource.steps`, `resource.alloc_count`, `resource.live_cells`, `resource.reserved_bytes`, `resource.live_tables`, `resource.live_chans`, `resource.live_locks`, and intra-step peak observations (`resource.peak_live_cells`, `resource.peak_live_tables`, `resource.peak_live_objects`, `resource.peak_reserved_bytes`) captured via `debug_begin` / `debug_step_one`.
   - Added optional `budget <resource_path> <= <u64>` directive (preserved in `--prefix` and `--reduce`) that flags violations even when final state/return bytes agree.
   - Stateful `mut self` steps requesting intra-step peak projections honestly return `missing_coverage` (exit `4`) instead of fabricating post-step values.

5. **`crates/slime-cli/src/v05_cli/request.rs`, `commands/keep/mod.rs`, `commands/prove/mod.rs`, `tests/golden/help.txt`**:
   - Exposed `load_module` and `execute_candidate_offline` as `pub(crate)` and extended `prove_v007_render` to decode `SLMCASE2` and enforce embedded `max_opens` budgets without overriding `inconclusive`/`fail`/`diff_for_review`.
   - Wired `slime keep RUN.slimerun --expect CONTRACT --out TEST.slimecase [--bundle] [--source FILE]... [--fixture FILE]... [--max-opens N] [--reduce-with BAD]`.
   - Wired `slime prove --history PATH --candidate PKG [--expect CONTRACT] [--policy APPROVALS] [--jobs N] [--require-approved] [--json]`.
   - Kept `slime keep --help` and `slime prove --help` golden outputs exact and updated `crates/slime-cli/tests/golden/help.txt`.

6. **Tests**:
   - `crates/slime-cli/tests/t04_portable_case.rs` (3 tests)
   - `crates/slime-cli/tests/t04_batch_replay.rs` (1 comprehensive 40-change × 2,000-run test)

## Controls (failing vs passing)

- **Portable bundle (`t04_portable_case::slmcase2_bundle_packages_reduces_enforces_32_vs_30_and_runs_clean_offline`)**:
  - Reduction: 4-request `SLMRUN02` (`noise_1`, `noise_2`, `A`, `A_retry`) reduces to `4 -> 2 requests` under `bad.slime`; passing `good.slime` rejected for `--reduce-with` (exit `1`, no output file); `dropped_bytes > 0` rejected as incomplete.
  - Clean runner (`env_clear()` in fresh empty temp directory with only bundle, companion `.slime`, and candidates):
    - Passing control: `good.slime` -> exit `0`, `pass` (both `.slimecase` and companion `.slime`).
    - Failing control (wrong transient/extra write behind HTTP `201`): `bad.slime` -> exit `1`, `fail`, `E_DURABLE_MISMATCH`.
    - Handle budget control (`32` opens vs `--max-opens 30`): `expensive.slime` -> exit `1`, `fail`, `E_HANDLE_BUDGET` (`actual: 32`, `expected: 30` on `.slimecase`; `opened: 32`, `max_opens: 30`, `budget_exceeded: true` on `.slime`).
    - Diff control (uncontracted `SLMRUN02`): `diff.slime` -> exit `2`, `diff_for_review`.
    - Missing-evidence control (unrecorded `Clock.now_ns`): `clock.slime` -> exit `4`, `inconclusive`.
    - Integrity & policy controls: flipped byte rejected (`integrity check failed`), external `readonly_digests` rejected, `../order.contract` traversal rejected, `slime open --json` hides `content_hex` and `payload`.
- **Resource peaks (`t04_portable_case::behavior_diff_catches_transient_resource_peak_and_enforces_peak_budget`)**:
  - Catches `resource.steps` divergence and enforces `budget resource.steps <= 5` (exit `1`).
  - Catches transient `Vec` allocation spike via `resource.peak_live_objects` when both return value (`0u32`) and final `live_cells`/`live_tables` match; enforces `budget resource.peak_live_objects <= 0` against self (exit `1`).
  - Returns `missing_coverage` (exit `4`) for stateful `mut self` intra-step peak queries.
- **Backward compatibility (`t04_portable_case::slmcase1_dispatch_incident_remains_compatible`)**:
  - `apps/dispatch/replay/incident.slimecase` inspects cleanly as `SLMCASE1` / `native_http_sql_v1`.
- **Raised bar (`t04_batch_replay::batch_replay_catches_all_20_harmful_passes_all_20_harmless_and_gates_on_policy`)**:
  - 2,000-run `SLMHST01` pack of varied `shop_orders_v1` `SLMCASE1` cases.
  - **20/20 harmful** planted changes caught (exit `1`, `deploy_allowed: false`, `unwanted_groups >= 1`). `h02_double_charge` collapses all 2,000 identical failures into `1` cause group (`count: 2000`).
  - **20/20 harmless** refactors passed (exit `0`, `deploy_allowed: true`, `passed_runs: 2000`, `unwanted_groups: 0`, `missing_evidence_groups: 0`).
  - Approval policy (`approvals.toml`) marks `h02_double_charge`'s exact `cause_key` as `wanted` -> exit `0`, `approved_changes`, `deploy_allowed: true`.
  - Policy placing `inconclusive|...` in `[wanted]` rejected (exit `1`, `cannot approve missing-evidence`).
  - Unrecorded `Clock.now_ns` candidate -> exit `4`, `inconclusive`, `missing_evidence_groups: 1`, `deploy_allowed: false`.
  - Determinism: `jobs=1` and `jobs=4` match identically on `groups`, `history_blake3`, and `candidate_sha256`.

## Commands and observed results

Executed on `boat.dev` Linux x86-64 (`bx_fntrmd9s`, `CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0`):

```sh
cargo test --locked -p slime-cli --bin slime portable_case
cargo test --locked -p slime-cli --test t04_portable_case --test t04_batch_replay -- --nocapture
cargo test --locked -p slime-cli --test cli_registry_contract
cargo test --locked -p slime-cli --test v007_proof_matrix_e2e
cargo test --locked -p slime-cli --test cli_command_goldens global_help_and_version_match_goldens
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
```

Results:
- `portable_case::source::tests::binds_exact_case_and_runs_both_assertions`: **1 passed, 0 failed** (`0.01s`).
- `t04_portable_case`: **3 passed, 0 failed** (`0.18s`).
- `t04_batch_replay`: **1 passed, 0 failed** (`38.46s`; 40 changes × 2,000 runs = 80,000 offline replays completed in **`14,023.9 ms`** total across 4 workers in unoptimized debug mode, `~350.6 ms` per 2,000-run check / `~5,705 runs/sec`).
- `cli_registry_contract`: **3 passed, 0 failed** (`0.40s`).
- `v007_proof_matrix_e2e`: **1 passed, 0 failed** (`1.46s`).
- `cli_command_goldens::global_help_and_version_match_goldens`: **1 passed, 0 failed** (`0.03s`); `slime keep --help` and `slime prove --help` outputs matched `golden/commands/{keep,prove}/help.txt` verbatim.
- `cargo clippy --locked --offline --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors** (`7.15s`).
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)**.

Pre-existing unrelated failures observed in `bx_fntrmd9s` (neither caused by `T04` nor modified here):
- `behavior_diff::stdout_is_an_explicit_exact_byte_projection`: 11/12 passed; fails with `E0315` because the existing fixture `pub fn show() { println("A") }` omits `uses { Console }`.
- `cli_command_goldens::every_command_has_golden_help_and_output`: fails on `build` because `slime-v010-base` provides `lld-23` rather than `wasm-ld-18`.

## Applicable scorecard rows

| Row | Status for T04 | Notes |
| --- | --- | --- |
| A01 | Partial (T04 scope green) | Self-contained `SLMCASE2` bundles, causal minimization, 4 distinct outcomes, transient peak detection, and 20/20 harmful vs 20/20 harmless batch replay all pass with zero live I/O. |
| A09 | Partial (offline case & verdict green) | Offline replay keeps `pass`/`fail`/`diff_for_review`/`inconclusive` distinct, enforces handle budgets (`32 > 30`), refuses unrecorded world queries, and runs cleanly with `env_clear()`. Sustained recording throughput belongs to `T02`/A30. |
| A03, A04, A07, A17, A18, A20, A22, A23, A26 | Downstream | Full campaigns belong to their respective qualification orders (`T08`, `L09`, `S05`, `R18`, `A20`, `S06`, `Y01`, `Q01`, `P03`). |

## Costs and remaining risks

- Compiled Slime user binary size impact: **0 B** (`portable_case` and `behavior_diff` live only in `slime-cli`).
- Unrecorded runtime hot-path overhead: **0%** (zero changes to `slime-vm`, `slime-cranelift`, `slime-llvm`, or `runtime/`).
- Batch replay speed (unoptimized debug, 4 workers on 8 vCPU Linux x86-64): **`14.02 s`** across 40 planted changes × 2,000 runs (80,000 offline replays, `~5,705 runs/sec`). Full-day request volume and release-mode timing will be measured once in `P03` per the raised bar.
- Intra-step peak tracking in `slime diff` currently supports stateless steps only; stateful `mut self` steps honestly return `missing_coverage` (exit `4`) because `Vm::alloc_temp` / `take_temp` are `pub(crate)` in `slime-vm` (currently claimed by `C03`).
- `SLMCASE2` bundles embed `SLMRUN02` traces and caller-supplied sources/fixtures; full native `http_sql_v1` compilation/re-execution inside `replay_batch` delegates serially per run to `prove_recording_render` (`sqlite3` + loopback), whereas `ServiceOutcome` VM replays execute fully in-process in parallel.
- macOS ARM64, Windows x86-64, and Linux ARM64 re-verification deferred per `#840`.

## Round 2 review fixes (`#1167` + `.slimecase` CLI routing)

Verified in isolated `/tmp/t04r2/` on `HELD_FOR_REUSE:bx_udnz3mxd` (`/tmp/t04r2` removed and confirmed absent; sandbox left alive per `#1146`; zero local Mac builds per `#840`; zero local `target/`/`.slime/`):

1. **`v05_cli/request.rs` (`prove_v007_render`):** always runs `prove_recording_render(..., true)` internally when `bundle_max_opens.is_some()` so `max_opens` is enforced identically whether or not `--json` is passed; parses JSON strictly; fails `diff_for_review` + `over_opens` identically across `prove_v007_render`, `source.rs`, and `replay_batch.rs` (`fail` / `E_HANDLE_BUDGET` / exit `1`).
2. **`portable_case/bundle.rs` (`decode_bundle`):** cross-validates `CostAssertions::from_contract(&parsed_contract, manifest.assertions.max_opens)? == manifest.assertions`, rejecting `max_opens_without_cleanup` and `manifest_contract_alloc_drift`.
3. **`portable_case/source.rs` (`export`):** rejects contradictory `--max-opens` conflicting with a `SLMCASE2` bundle's `max_opens` before creating the companion `.slime` file.
4. **`portable_case/replay_batch.rs` (`native_http_sql_v1`):** forwards external `--expect` contract TOML (`embedded_contract.as_deref().or(external_contract_toml)`), enforces `SLMCASE2` `max_opens` (including `diff_for_review` + `over_opens`), uses collision-free `AtomicU64` + BLAKE3 temp filenames under parallel workers, and extracts `missing_evidence` into `cause_key` for `inconclusive` outcomes.
5. **`portable_case/bundle.rs` & `portable_case.rs`:** guards both Step 1 (`preserve_contract_causal_requests`) and Step 2 (`minimize_request_archive`) with `!contract.require_all_requests` so explicit `require_all_requests = true` on `contract_version = 1` never prunes requests.
6. **`commands/prove/mod.rs`:** routes `*.slimecase` files to `prove_v007_render` (matching `mcp.rs`) instead of falling through to the legacy `SLMRUN01` branch.

Round 2 verification results:
- `portable_case::bundle::tests::decode_bundle_rejects_assertion_contract_drift`: **1/1 PASS**
- `portable_case::source::tests::binds_exact_case_and_runs_both_assertions`: **1/1 PASS**
- `t04_portable_case`: **3/3 PASS** (`0.36s`; incl. plain non-`--json` `slime test` and `slime prove` `E_HANDLE_BUDGET` `32 > 30`, `--max-opens 999` conflict refusal, and `require_all_requests = true` v1 `4 -> 4` retention)
- `t04_batch_replay`: **2/2 PASS** (`75.60s` shared VM; `40 x 2,000 = 80,000` replays in `31,228.2 ms` unoptimized debug across 4 workers; `native_http_sql_batch_forwards_external_contract_and_separates_colliding_ids` PASS)
- `v007_proof_matrix_e2e`: **1/1 PASS** (`1.41s`); `cli_registry_contract`: **3/3 PASS** (`0.24s`); `cli_command_goldens::global_help_and_version_match_goldens`: **1/1 PASS** (`0.04s`)
- `cargo clippy --locked --offline --workspace --all-targets -- -D warnings`: **0 warnings** (`44.95s`)
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)**
