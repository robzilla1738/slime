# T01 Evidence · Give execution stable identities

## Revision and environment

- Work order: `T01` (`v0.1.0/work/T01-give-execution-stable-identities`)
- Starting base: `094b2a55c13a1bc5c8945b175d44fc649b066d40` (`origin/v0.1.0/integration` before merge)
- Merged latest integration: `9ce090ad526e6875b45f069454c2fb20a9f443ed` (includes `L01`, PR #62, `S01`, `B01`, PR #63)
- Proof-first failing test commit: `83e64e5c`
- Implementation commit: `6e76d640e4993295c4b889d17ff9672036a42b73`
- Machine: `Darwin 27.3.0 arm64`
- Tool versions: `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang version 23.1.8`, `Python 3.15.3`
- Note: local `rust-objcopy` emitted a pre-existing `@rpath/libLLVM.dylib` debuginfo-stripping warning on macOS; no compiler/clippy/test errors occurred.

## Changes delivered

- `crates/slime-replay/src/identity.rs` (new, re-exported from `crates/slime-replay/src/lib.rs`):
  - Versioned `SLMEID01` (`EXEC_IDENTITY_VERSION = 1`) identities: `EventIdentity`, `SpanIdentity` (semantic SHA-256 digest separated from normalized basename/line/col locator), `TaskIdentity`, `OperationIdentity` (with `opt_invariant` flag), `ResourceIdentity` (rejects `ptr:`/`fd:`/`addr:` prefixes).
  - Closed `DataClass` (`ObservedExternal`, `Computed`, `SampledMetric`, `Omitted(OmissionReason)`), `Precision` (`BitExact`, `LogicalOrderOnly`, `MonotonicClock`, `LocalFastMath`, `Sampled`, `Coarse`, `Unavailable`), `CausalEdge` / `CausalEdgeKind`, and `CoverageManifest`.
  - Checksummed `SLMEID01` binary codec (`encode_identity_trace_bin`, `decode_identity_trace_bin`) and canonical JSON codec (`encode_identity_trace_json`, `decode_identity_trace_json`) rejecting bad magic, bumped version, nonzero flags, truncation, trailing bytes, checksum mismatch, unknown/duplicate JSON keys, unsorted/duplicate family sets, invalid precision bounds, omitted values, duplicate logical keys, and causal self-loops/dangling edges/cycles (Kahn topological check).
  - Adapters: `IdentityTrace::from_slimerun` (`SLMRUN01`), `IdentityTrace::from_request_archive` (`SLMRUN02`), and `IdentityTrace::from_vm_observations` (`VmTrace`, classifying unavailable outcomes as `Omitted(Redacted)` and uninstrumented provider args as `Omitted(Uninstrumented)`).
  - Cross-engine linker (`link_execution_traces`) returning explicit three-valued `ObservationVerdict::{Match, Mismatch, Inconclusive}` with `E_INCONCLUSIVE_*` codes, and rename-invariant blame resolver (`resolve_blame`).
  - Zero-dependency pure-Rust FIPS 180-4 SHA-256 verified against NIST vectors.
- `crates/slime-replay/src/slimerun.rs`: reject oversized `SLMRUN01` archives (`> MAX_TAPE_BYTES`), reject invalid `portable` flag bytes outside `0`/`1`, bound `ev_count` against remaining stream bytes (`remaining / 34`), and guard `TaskRing::decode_all` against `flushed_cursor > words.len()`.
- `crates/slime-replay/src/native_lifecycle.rs`: preserve monotonic max generation (`(*last).max(handle.generation)`), add `"valid"` to `Lifecycle::report()`, and harden `check_atomicity()` to reject incomplete/truncated archives, out-of-request `TxCommitIntent`/`TxOutcome`, and reused `DbTx` handles.
- `crates/slime-replay/src/request_run.rs`: reject oversized `SLMRUN02` archives (`> MAX_SLMRUN02_BYTES`), record incompatible `format_version` in `reconcile()`, and treat every `RecordGap` as blocking (`!gaps.is_empty()`).
- `crates/slime-replay/src/schema.rs`: validate `plan.new_hash == struct_schema_hash(new_def)` and bounds-check `new_idx` without panicking in `apply_schema_plan`.
- New tests: `crates/slime-replay/tests/t01_execution_identities.rs` and `crates/slime-cli/tests/t01_cross_engine_identities.rs`.

## Before (proof on unmodified base `094b2a55`)

Command run at `094b2a55` with proof-first `crates/slime-replay/tests/t01_execution_identities.rs`:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-replay --test t01_execution_identities -- --nocapture
```

Result: **1 passed, 5 failed** (0.00s):

- `control_valid_slimerun_lifecycle_atomicity_and_schema_pass` ... **ok**
- `bug_slimerun_rejects_invalid_portable_bool_byte` ... **FAILED** (byte `2` coerced to `true`)
- `bug_native_lifecycle_tracks_monotonic_max_generation_after_rollback` ... **FAILED** (`gen=3` after `gen=5` not flagged because `*last` rolled back to `2`)
- `bug_check_atomicity_rejects_truncated_and_out_of_request_tx_and_reused_tx_handle` ... **FAILED** (truncated archive accepted)
- `bug_reconcile_treats_unknown_or_corrupt_or_incompatible_gaps_as_incomplete` ... **FAILED** (`corrupt_frame` returned `complete: true`)
- `bug_apply_schema_plan_rejects_mismatched_hash_and_oob_index_without_panic` ... **FAILED** (mismatched `new_hash` accepted)

## After (verification after merging `9ce090ad`)

Workspace Clippy, documentation code blocks, plan integrity, and whitespace check (run on merged tree):

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Results:
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **PASS** (0 errors, 0 warnings, 9.05s)
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)**
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: **Nothing was dropped or reworded** (177 work orders, 45 gates, 28 inherited tickets, 427 traced items)
- `git diff --check`: **PASS**

Post-merge test runs (with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`):

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-replay
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-debug
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test t01_cross_engine_identities --test v007_proof_matrix_e2e
```

Exact test counts (65 `slime-replay` + 8 `slime-debug` + 2 `slime-cli` = **75/75 PASS**):
- `slime-replay` unit tests: 10/10 (0.00s, includes FIPS 180-4 SHA-256 vectors)
- `fuzzer`: 3/3 (10.68s, includes 200 invalid programs + ASan/UBSan run)
- `prop_tests`: 6/6 (0.00s)
- `replay_tests`: 6/6 (0.01s)
- `t01_execution_identities`: 9/9 (0.00s)
- `t14_native_slimerun_decode`: 1/1 (0.25s, C11 `slime_record.c` -> Rust `decode_slimerun_bin`)
- `t14_t17_phase_a`: 4/4 (1.49s)
- `t18_fast_math_and_fidelity`: 1/1 (0.26s)
- `v007_request_replay`: 6/6 (0.01s)
- `v008_contract`: 11/11 (0.00s)
- `v008_table_history`: 8/8 (0.00s)
- `slime-debug` (`debug_and_prove`): 8/8 (0.06s)
- `slime-cli` `t01_cross_engine_identities`: 1/1 (0.53s)
- `slime-cli` `v007_proof_matrix_e2e`: 1/1 (1.90s)

Re-check on exact commit `6e76d640e4993295c4b889d17ff9672036a42b73` after normalizing a synthetic fixture path literal in `t01_execution_identities.rs` to `"/opt/example/..."`:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-replay --test t01_execution_identities
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked -p slime-replay --all-targets -- -D warnings
```

Result: `t01_execution_identities` **9/9 PASS** (0.00s), `slime-replay` strict Clippy **PASS** (4.14s).

## Cost in size and time

- Compiled Slime user binary size impact: **0 B** (native, web, and Wasm builds do not link `slime-replay`; `SLMRUN01` and `SLMRUN02` wire formats are unchanged and backward compatible with `runtime/slime-rt-record/slime_record.c`).
- Runtime impact on recorded/unrecorded programs: **0%** (no compiler hot-path or runtime C changes).
- Diff scope: `crates/slime-replay/src/{identity.rs,lib.rs,native_lifecycle.rs,request_run.rs,schema.rs,slimerun.rs}` (+10/-0 in `lib.rs` register), `crates/slime-replay/tests/t01_execution_identities.rs`, `crates/slime-cli/tests/t01_cross_engine_identities.rs`, and this evidence file.

## Remaining gaps and risks

1. **Live `SLMEID01` emission from JIT and optimized native runtimes** is not wired yet (recorder/debugger integration belongs to `T02`/`T07`). `t01_cross_engine_identities` compiles and executes real Slime source across VM (with `VmTrace`), Cranelift JIT, and LLVM `-O2` native (`31 == 31 == 31`), proves real VM blame invariance after inserting a comment and renaming an unrelated local while verifying raw `Span.start` shifted, and verifies `SLMEID01` cross-engine linking, optimization elision, and corruption rejection.
2. **Linux x86-64 / Windows verification**: tests ran on macOS ARM64 (`Darwin 27.3.0 arm64`) only; `slime-replay` and `t01_cross_engine_identities` are pure portable Rust + standard C harness without platform-specific code, but Linux/Windows execution remains for CI / reviewer verification.
3. **Downstream scorecard gates** (`A01`, `A03`, `A04`, `A07`, `A09`, `A17`, `A18`, `A20`, `A22`, `A23`, `A26`) remain owned and measured by their respective work orders.
4. **Pure-Rust `SLMEID01` checksum**: uses FNV-1a 64-bit for the outer frame checksum (matching `SLMTAPE1`/`SLMRUN01`/`SLMRUN02`) and SHA-256 for all semantic identity and payload digests.
