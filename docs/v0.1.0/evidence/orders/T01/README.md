# T01 Evidence · Give execution stable identities

## Revision and environment

- Work order: `T01` (`v0.1.0/work/T01-give-execution-stable-identities`, PR #65)
- Starting base: `094b2a55c13a1bc5c8945b175d44fc649b066d40` (`origin/v0.1.0/integration` before merge)
- Merged latest integration: `9ce090ad526e6875b45f069454c2fb20a9f443ed` (includes `L01`, PR #62, `S01`, `B01`, PR #63)
- Proof-first failing test commit: `83e64e5c`
- Round 1 implementation commit: `6e76d640e4993295c4b889d17ff9672036a42b73` (returned in board #135; coordinator decision in #137)
- Round 2 fix commit: `c7d5cb81031e17d4cd52e69c63a0f124ecab4940`
- Machine: `Darwin 27.3.0 arm64`
- Tool versions: `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang version 23.1.8`, `Python 3.15.3`
- Note: local `rust-objcopy` emitted a pre-existing `@rpath/libLLVM.dylib` debuginfo-stripping warning on macOS; no compiler/clippy/test errors occurred.

## Changes delivered

### Round 1 foundation

- `crates/slime-replay/src/identity.rs` (new, re-exported from `crates/slime-replay/src/lib.rs`, `+14/-1`):
  - Versioned `SLMEID01` (`EXEC_IDENTITY_VERSION = 1`) identities: `EventIdentity`, `SpanIdentity` (semantic SHA-256 digest separated from normalized basename/line/col locator), `TaskIdentity`, `OperationIdentity` (with `opt_invariant` flag), `ResourceIdentity`.
  - Closed `DataClass` (`ObservedExternal`, `Computed`, `SampledMetric`, `Omitted(OmissionReason)`), `Precision` (`BitExact`, `LogicalOrderOnly`, `MonotonicClock`, `LocalFastMath`, `Sampled`, `Coarse`, `Unavailable`), `CausalEdge` / `CausalEdgeKind`, and `CoverageManifest`.
  - Checksummed `SLMEID01` binary and canonical JSON codecs rejecting bad magic, bumped version, nonzero flags, truncation, trailing bytes, checksum mismatch, unknown/duplicate JSON keys, unsorted/duplicate family sets, invalid precision bounds, omitted values, duplicate logical keys, and causal self-loops/dangling edges/cycles (Kahn topological check).
  - Adapters: `IdentityTrace::from_slimerun` (`SLMRUN01`), `IdentityTrace::from_request_archive` (`SLMRUN02`), and `IdentityTrace::from_vm_observations` (`VmTrace`).
  - Cross-engine linker (`link_execution_traces`) returning `ObservationVerdict::{Match, Mismatch, Inconclusive}` with `E_INCONCLUSIVE_*` codes, and rename-invariant blame resolver (`resolve_blame`).
  - Zero-dependency pure-Rust FIPS 180-4 SHA-256 verified against NIST vectors.
- `crates/slime-replay/src/slimerun.rs`: reject oversized `SLMRUN01` archives (`> MAX_TAPE_BYTES`), invalid `portable` flag bytes outside `0`/`1`, unbounded `ev_count`, and `flushed_cursor > words.len()`.
- `crates/slime-replay/src/native_lifecycle.rs`: preserve monotonic max generation, add `"valid"` to `Lifecycle::report()`, and harden `check_atomicity()` against incomplete/truncated archives, out-of-request `TxCommitIntent`/`TxOutcome`, and reused `DbTx` handles.
- `crates/slime-replay/src/request_run.rs`: reject oversized `SLMRUN02` archives (`> MAX_SLMRUN02_BYTES`), record incompatible `format_version` in `reconcile()`, and treat every `RecordGap` as blocking.
- `crates/slime-replay/src/schema.rs`: validate `plan.new_hash == struct_schema_hash(new_def)` and bounds-check `new_idx` without panicking in `apply_schema_plan`.

### Round 2 fixes (all 5 defect groups from #135, per #137)

1. **`seq`-independent cross-engine/edit identity (`identity.rs`)**:
   - Excluded raw `logical_seq` from `EventIdentity::logical_key()` (now hashes version, `task.canonical_id()`, and `op.digest()`); kept `logical_seq` only in `instance_id()`.
   - Keyed `op_counts` by `(fam, target, func, task_id)` in `from_slimerun`, `from_request_archive`, and `from_vm_observations` so inserting or eliding unrelated ops cannot shift observable event keys.
2. **Removed synthetic stubs from `crates/slime-cli/tests/t01_cross_engine_identities.rs`**:
   - Removed hand-built `observable_trace(...)` stubs.
   - Runs real VM (`VmTrace`), Cranelift JIT, and LLVM `-O2` native for value parity (`31 == 31 == 31`).
   - Proves real VM blame invariance after inserting a comment, renaming an unrelated local, and inserting an extra unrelated local store before `target` (confirming raw `Span.start` and `obs.len()` shift while `target`'s `event_key`, `op.digest()`, `span.semantic_digest()`, and `OperationKind::LocalStore` stay identical).
   - Compiles and executes real `-O0` (extra elidable `SLIME_EV_ATOMIC_LOAD` at `seq=1`) and `-O2` (naturally compacted `seq=1..3`) native binaries linked with `runtime/slime-rt-record` via `compile_native_with_record(..., true)`, decodes their on-disk `SLMRUN01` archives via `decode_slimerun_bin` + `IdentityTrace::from_slimerun`, round-trips `SLMEID01`, links them to `Match` (`3` events + `ChannelSendRecv` causal edge), and rejects corrupted archives with `InconclusiveReason::Corrupt`.
3. **Strict completeness, precision, causal resource, and blame checks (`identity.rs`)**:
   - `CoverageManifest::is_truly_complete()` now requires `redacted_fields.is_empty()`, `sampled_families.is_empty()`, and `fidelity == ReplayFidelity::Exact`.
   - `link_execution_traces` requires exact `Precision` equality on matched events (`InconclusiveReason::FidelityDowngrade`) and compares `edge.resource` on `CausalEdge`s.
   - `resolve_blame` validates both target events and all BFS causal ancestors, rejecting `Omitted`, `SampledMetric`, `Precision::Unavailable`, and `Precision::Sampled`.
4. **Adapter, codec, and lifecycle gaps**:
   - `request_run.rs`: reject unknown `fidelity` (must be `exact | local_fast_math | boundary_tainted`), use `u32::try_from` for `gen`/`slot`/`task_id`, validate `packed == logical.pack()`, reject malformed non-null `span`, and emit `missing_observation:seq_gap:{prev}_to_{cur}` on `seq == 0` or skipped `seq` in `reconcile()`.
   - `request_proof.rs` (`+22/-0`, disjoint from PR #66 at line 2318): renumber `seq` contiguously (`1..=n`) after pruning in `minimize_request_archive` (both `trial` and final archive) and v1 `preserve_contract_causal_requests`, only when the original archive was already contiguous so pre-existing gaps remain inconclusive.
   - `slimerun.rs`: `decode_slimerun_bin` rejects `portable && fidelity == ReplayFidelity::BoundaryTainted` (`from_slimerun` rejects both `LocalFastMath` and `BoundaryTainted` with `portable = true`).
   - `identity.rs`: added `OperationKind::{RunEvent(RunEventKind), LocalStore}` so ordinary local VM stores are no longer mislabeled as `AtomicStore`; made `resource_for_slimerun()` bijective across `0..=u32::MAX`; classified `SLMRUN01` events via `classify_run_event()` (`ObservedExternal` vs `Computed` vs `Omitted(Truncated)`) and flagged `seq` gaps; keyed `tx_intent_key` by `(request_id, handle)` and flagged recursive `<REDACTED>` payloads in `from_request_archive`.
   - `native_lifecycle.rs`: `check_atomicity()` rejects stray `HandleOpen("DbTx")` outside an active `RequestStart`.
5. **Validation, canonical JSON, and schema integrity**:
   - `IdentityEvent::validate()` enforces `(Omitted(_), Unavailable)` and `(SampledMetric, Sampled { .. })`.
   - `SpanIdentity::validate()` rejects inverted line/column ranges.
   - `ResourceIdentity::validate()` / `new()` reject case-insensitive `ptr:`/`fd:`/`addr:` and Unix/Windows absolute paths.
   - `IdentityTrace::validate()` enforces strictly sorted unique `redacted_fields`, rejects uncovered/omitted/sampled event families when `manifest.complete`, and rejects duplicate `CausalEdge`s.
   - `decode_identity_trace_json` enforces canonical compact sorted-key JSON byte equality against `encode_identity_trace_json`.
   - `schema.rs`: added cycle-safe `struct_schema_hash_in_module(def, structs)` (re-exported in `lib.rs`); `validate_schema_transition` rejects duplicate field names in `old`/`new` and duplicate `src` or `dst` in `explicit_renames`.

## Before (proof on unmodified base `094b2a55`)

Command run at `094b2a55` with proof-first `crates/slime-replay/tests/t01_execution_identities.rs`:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-replay --test t01_execution_identities -- --nocapture
```

Result: **1 passed, 5 failed** (0.00s):

- `control_valid_slimerun_lifecycle_atomicity_and_schema_pass` ... **ok**
- `bug_slimerun_rejects_invalid_portable_bool_byte` ... **FAILED** (byte `2` coerced to `true`)
- `bug_native_lifecycle_tracks_monotonic_max_generation_after_rollback` ... **FAILED** (`gen=3` after `gen=5` not flagged)
- `bug_check_atomicity_rejects_truncated_and_out_of_request_tx_and_reused_tx_handle` ... **FAILED** (truncated archive accepted)
- `bug_reconcile_treats_unknown_or_corrupt_or_incompatible_gaps_as_incomplete` ... **FAILED** (`corrupt_frame` returned `complete: true`)
- `bug_apply_schema_plan_rejects_mismatched_hash_and_oob_index_without_panic` ... **FAILED** (mismatched `new_hash` accepted)

Round 1 was then returned in #135 after blind adversarial review caught 11/13 failing cases across the 5 defect groups above. All 5 groups are now covered by `round2_review_regressions_seq_independence_completeness_precision_and_schema` in `t01_execution_identities.rs` and the real-engine test in `t01_cross_engine_identities.rs`.

## After (Round 2 verification on `c7d5cb81031e17d4cd52e69c63a0f124ecab4940`)

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-replay
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-debug
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test t01_cross_engine_identities --test v007_proof_matrix_e2e
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-llvm --test t14_native_record_link
```

Exact test counts (66 `slime-replay` + 8 `slime-debug` + 2 `slime-cli` + 2 `slime-llvm` = **78/78 PASS**):
- `slime-replay` unit tests: 10/10 (0.00s, includes FIPS 180-4 SHA-256 vectors)
- `fuzzer`: 3/3 (11.19s, includes 200 invalid programs + ASan/UBSan run)
- `prop_tests`: 6/6 (0.00s)
- `replay_tests`: 6/6 (0.01s)
- `t01_execution_identities`: 10/10 (0.00s; re-run PASS in 0.00s after fixing 3 `clippy::cloned_ref_to_slice_refs` lints)
- `t14_native_slimerun_decode`: 1/1 (0.28s)
- `t14_t17_phase_a`: 4/4 (1.68s)
- `t18_fast_math_and_fidelity`: 1/1 (0.26s)
- `v007_request_replay`: 6/6 (0.01s)
- `v008_contract`: 11/11 (0.00s)
- `v008_table_history`: 8/8 (0.00s)
- `slime-debug` (`debug_and_prove`): 8/8 (0.07s)
- `slime-cli` `t01_cross_engine_identities`: 1/1 (1.71s)
- `slime-cli` `v007_proof_matrix_e2e`: 1/1 (1.90s)
- `slime-llvm` `t14_native_record_link`: 2/2 (0.74s)

Workspace Clippy, documentation code blocks, plan integrity, and whitespace check (run after the 3 `std::slice::from_ref` test cleanups in `c7d5cb81031e17d4cd52e69c63a0f124ecab4940`):

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-replay --test t01_execution_identities
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Results:
- `t01_execution_identities`: **10/10 PASS** (0.00s)
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **PASS** (0 errors, 0 warnings, 3.77s)
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)**
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: **Nothing was dropped or reworded** (177 work orders, 45 gates, 28 inherited tickets, 427 traced items)
- `git diff --check`: **PASS**

## Cost in size and time

- Compiled Slime user binary size impact: **0 B** (native, web, and Wasm builds do not link `slime-replay`; `SLMRUN01` and `SLMRUN02` wire formats remain backward compatible with `runtime/slime-rt-record/slime_record.c`).
- Runtime impact on recorded/unrecorded programs: **0%** (no compiler hot-path or runtime C changes).
- Diff scope vs `9ce090ad`: `crates/slime-replay/src/{identity.rs,lib.rs,native_lifecycle.rs,request_proof.rs,request_run.rs,schema.rs,slimerun.rs}` (`lib.rs` register `+14/-1`, `request_proof.rs` `+22/-0`), `crates/slime-replay/tests/t01_execution_identities.rs`, `crates/slime-cli/tests/t01_cross_engine_identities.rs`, and this evidence file.

## Remaining gaps and risks

1. **Live compiler-emitted `SLMRUN01`/`SLMEID01` events from Cranelift JIT and optimized LLVM native Slime functions** are not wired yet (recorder/debugger integration belongs to `T02`/`T07`). `t01_cross_engine_identities` runs VM (`VmTrace`), Cranelift JIT, and LLVM `-O2` native for value parity (`31 == 31 == 31`), proves real VM blame invariance across edits/renames/extra local store, and links real `-O0` vs `-O2` native `SLMRUN01` archives produced via `compile_native_with_record(..., true)` and `runtime/slime-rt-record/slime_record.c` (where the C harness calls `slime_record_*`).
2. **Legacy C T14 fixtures** (`crates/slime-replay/tests/t14_native_slimerun_decode.rs:68` and `crates/slime-llvm/tests/t14_native_record_link.rs:164`) hardcode `fidelity = 1u` (`LocalFastMath`) with `portable = 1u`. `decode_slimerun_bin` therefore rejects `(BoundaryTainted, true)` while preserving those untouched legacy fixtures, and `IdentityTrace::from_slimerun` strictly rejects both `(LocalFastMath | BoundaryTainted, true)`.
3. **`reduce_optional_gets` / `preserve_typed_requests` in `crates/slime-replay/src/request_proof.rs`** intentionally keep original `seq` offsets (`v008_contract.rs:443` asserts `reduced.events == archive.events[4..]`, and `reduce_optional_gets` is untouched to avoid overlapping PR #66).
4. **Linux x86-64 / Windows verification**: tests ran on macOS ARM64 (`Darwin 27.3.0 arm64`) only; Linux/Windows execution remains for CI / reviewer verification.
5. **Downstream scorecard gates** (`A01`, `A03`, `A04`, `A07`, `A09`, `A17`, `A18`, `A20`, `A22`, `A23`, `A26`) remain owned and measured by their respective work orders.
6. **Outer `SLMEID01` frame checksum**: uses FNV-1a 64-bit (matching `SLMTAPE1`/`SLMRUN01`/`SLMRUN02`) and SHA-256 for all semantic identity and payload digests.
