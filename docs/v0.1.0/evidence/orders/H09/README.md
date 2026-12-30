# H09 · Split lowering and MIR — evidence

## Result

The lowering and MIR crates are split by construct. Every file in
`crates/slime-lower/` and `crates/slime-mir/` is at most 1,491 lines (was
10,889), and the complete repository proof output is byte-for-byte equal before
and after the split. The full workspace test suite, strict Clippy, wasm tests,
docs code-block check, editor validation and toolchain check pass. Compiler and
guarded-program binary sizes do not grow; guarded check latency stays inside the
2% guard.

- Order: H09, builder `oak`
- Base: `3d0dca12b504af23994f5f674a8b4f2900856fd9` (`v0.1.0/integration`,
  accepted R19 merge; merged into the work branch at
  `0a94199088c917a3147a8b404fce6c7afb069426`).
- Work branch: `v0.1.0/work/H09-split-lowering-and-mir`
- Implementation commits: `7d592196393f5910347336f6e94d6c3a1076818c` (split),
  `f52ea9d64ea150c949a40f6e182b498673577546` (EOF cleanup + backend proof).
- Submitted tip: the pushed HEAD commit containing this file (`git rev-parse HEAD`).
- Final build SHAs (git commits used for base/after comparisons):
  base `3d0dca12b504af23994f5f674a8b4f2900856fd9`; after work tree at
  `0a94199088c917a3147a8b404fce6c7afb069426` (contains the implementation and
  fix commits above).
- Host: BGM-D9NM7V4QQX, macOS 27.3.1 arm64, Apple silicon, Darwin 27.3.0
- Toolchain: `rustc 1.100.1 (20ddd0171 2026-11-25)`,
  `cargo 1.100.1 (3acc79c0c 2026-11-05)`, Homebrew LLVM/Clang/LLD 23.1.8,
  Node v26.15.1, Python 3.15.3, git 2.56.1
- Build environment: `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_INCREMENTAL=0`,
  isolated target directories outside the repository; the host was shared with
  other builders during timing probes.

## What changed and why

### slime-lower

`src/mir_lower.rs` (10,889 lines) now keeps the public entry points, the
lowering context structs and the existing same-bindings tests. Its methods and
helpers moved without logic changes into construct modules:

- `src/calls/`: direct/indirect/known call lowering, method-call dispatch,
  specialization and the extracted Replay method helper (`mod.rs`, `direct.rs`,
  `method.rs`, `replay_methods.rs`, `specialize.rs`).
- `src/iter/`: iterator chains, range helpers and `for` lowering (`mod.rs`,
  `for_loop.rs`, `ranges.rs`).
- `src/text/`: text methods, formatting and owned/span lowering (`mod.rs`,
  `owned.rs`, `fmt/mod.rs`, `fmt/sink.rs`, `fmt/methods.rs`).
- `src/numeric/`: numeric conversions, vector/matrix helpers and shared
  arithmetic/formatting helpers (`mod.rs`, `ops.rs`, `vectors.rs`,
  `matrices.rs`).
- `src/conc/`: atomics, channels, locks, tasks, structured concurrency and
  `par for` (`mod.rs`, `channels.rs`, `tasks.rs`, `par.rs`, `env.rs`), replacing
  the 2,012-line `t12.rs`.
- `src/gpu/`: shader entry/helper lowering, pointwise kernels, range loops and
  value control flow (`mod.rs`, `entry.rs`, `helpers.rs`, `pointwise.rs`,
  `range.rs`, `values.rs`), replacing the 1,689-line `gpu_lower.rs`.
- `src/patterns/`: pattern matching, control flow and local-collection helpers
  (`mod.rs`, `match_lower.rs`, `control.rs`, `collect.rs`).
- `src/core/`: context setup, type lowering, body/expression lowering and
  capability/local helpers (`mod.rs`, `types.rs`, `bodies.rs`, `expr.rs`,
  `expr_ops.rs`, `caps.rs`).
- `src/collections/`: sequence/map/set storage and method lowering split from
  the 2,455-line `collections.rs` (`mod.rs`, `storage.rs`, `methods.rs`).
- `src/callbacks/`: existing callback specialization code moved into the folder
  reserved for D03.

### slime-mir

- `src/borrow/`: ownership analysis split from the 3,347-line `ownership.rs`
  into `mod.rs` (state types), `liveness.rs`, `drops.rs`, `checks.rs`,
  `places.rs`, `tests.rs`, plus the existing `control_flow.rs`,
  `temporary.rs` and `move_states.rs`.
- `src/ops/`: IR operation definitions split from the 1,919-line `ir.rs` into
  `module.rs`, `function.rs` and `rvalues.rs`; `src/ir.rs` stays as the public
  facade and keeps `relocation_tests`.
- `src/passes/`: verification split from the 2,809-line `verify.rs` into
  `verify/{mod,function,statement,rvalues,terminator}.rs`; `shake`, `gpu`,
  `release` and `no_alloc` moved into the same pass folder.
- `src/limits/`: the trap table/formatter moved to `limits/trap.rs`.
- Old public module paths (`ownership`, `verify`, `ir`, `shake`, `gpu`,
  `release`, `no_alloc`, `trap`) remain as re-export facades, so no downstream
  Rust API path or behaviour changed.

### Tests

No test was deleted, skipped, weakened or rewritten. The 1,979-line integration
test file was split into `tests/t11_t12_t13_t14_t20_t21_parity.rs` and
`tests/t12_parity_part2.rs`, with shared helpers moved verbatim into
`tests/support/t11_t12_parity.rs`. Unit tests in `ownership.rs`,
`move_states.rs`, `no_alloc.rs` and the inline `mir_lower.rs` test module are
preserved in their construct folders.

## Proof

### Repository-wide MIR, diagnostics, GPU and interop identity

`crates/slime-lower/examples/h09_mir_identity.rs` walks every `.slime` file in
the repository (excluding `target/`, `.git/`, `node_modules/` and the
check-only directory), compiles each for `V05`/`W64`, `V05`/`W32` and
`V04`/`W64`, and hashes diagnostics, lowered MIR, verified MIR, plus for
`V05`/`W64` release-lowering diagnostics, GPU IR and interop ABI output. For
equal output, only the measured `SpecializationCost.lowering` duration field is
normalised out of the Debug text; all MIR structure and data are hashed. The
same harness produced identical output over all 1,166 files (3,498 rows):

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo run --locked --offline -q \
  -p slime-lower --example h09_mir_identity > baseline.txt
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo run --locked --offline -q \
  -p slime-lower --example h09_mir_identity > after.txt
cmp baseline.txt after.txt
shasum -a 256 baseline.txt after.txt
```

Both the baseline run (on the `3d0dca12` base work tree with the same harness
copied in) and the after run (on the split work tree) produced:

```text
44b3c4b68d8747be0b3c1e76481ba166df1377f66ce513c726d904e253a0debd  baseline.txt
44b3c4b68d8747be0b3c1e76481ba166df1377f66ce513c726d904e253a0debd  after.txt
files=1166 rows=3498
```

Exact commands used for the final base (`3d0dca12`) and after comparison:

```sh
cd <base worktree at 3d0dca12 with the two H09 examples copied in>
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_TARGET_DIR=$PROOF_TARGET \
  cargo run --locked --offline -q -p slime-lower --example h09_mir_identity > $LOGS/mir-base.txt
cd <H09 work branch>
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_TARGET_DIR=$PROOF_TARGET \
  cargo run --locked --offline -q -p slime-lower --example h09_mir_identity > $LOGS/mir-after.txt
cmp $LOGS/mir-base.txt $LOGS/mir-after.txt
```

A second baseline run confirmed the timing-only field was the only source of
run-to-run difference in the harness.

### Backend output identity (VM, JIT, native LLVM, Wasm, GPU)

`crates/slime-lower/examples/h09_backend_identity.rs` executes a representative
corpus of repository `.slime` functions (21 repo files, 33 functions, including
Slimefall cases, examples, shop catalog/payments, varint, CRC, backoff and
APEX Vela core math) on:

- VM (`slime-vm`),
- Cranelift JIT with structural and memory verification,
- native LLVM `-O0` and `-O3` (generated C harness linked by `slime-llvm`),
- wasm32 `-O3` compiled and executed via Node.

It asserts every backend result equals the VM result, and emits a
deterministic row per backend/function/result (165 rows). It also compiles
three representative repository `@gpu` programs (`examples/02_particle_arena.slime`,
`apps/slime_synth/main.slime`, `apps/slime_asteroids/main.slime`) through
`slime_gpu::compile_gpu_module` (Naga validation + WGSL, SPIR-V words, MSL and
HLSL emission) and hashes the emitted backend sources (3 rows; 168 rows total).

Same base/after comparison commands:

```sh
cd <base worktree at 3d0dca12 with the two H09 examples copied in>
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_TARGET_DIR=$PROOF_TARGET \
  cargo run --locked --offline -q -p slime-lower --example h09_backend_identity > $LOGS/backend-base.txt
cd <H09 work branch>
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_TARGET_DIR=$PROOF_TARGET \
  cargo run --locked --offline -q -p slime-lower --example h09_backend_identity > $LOGS/backend-after.txt
cmp $LOGS/backend-base.txt $LOGS/backend-after.txt
shasum -a 256 $LOGS/backend-base.txt $LOGS/backend-after.txt
```

Result: both sides exit 0 and produce byte-identical output:

```text
rows=168 sha256=4c365cff7bdfff47a1beeb565a6190b7e858cca4d325042b845f6d448ca27bdc
4c365cff7bdfff47a1beeb565a6190b7e858cca4d325042b845f6d448ca27bdc  backend-base.txt
4c365cff7bdfff47a1beeb565a6190b7e858cca4d325042b845f6d448ca27bdc  backend-after.txt
```

The after run was repeated twice with the same digest. The base and after runs
took 41.08 s and 26.16 s wall time with the shared proof target on the shared
host.

### Full suite and gates

Full workspace suite (passed on the split work tree after merging `277f87ad`;
the later accepted base `3d0dca12` only changed R19 bench/runtime C/docs/tool
test files, not lowering/MIR or any `.slime` file):

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 SLIME_ENFORCE_TIMING=0 \
  cargo test --locked --offline --workspace --no-fail-fast
```

- Before: exit 0; 325 test result lines, 1,578 passed, 10 ignored
  (log SHA-256 `c28290e86772e9971e78f34c988f1be2eeae1be3ef8536a1e0c72e004416133f`).
- After (split work tree on merged base, clean run): exit 0; 326 test result
  lines, 1,578 passed, 10 ignored (log SHA-256
  `4df138fd05e82993950e4d2e31b96306abd77e8f575ca2de0be9c3ea27dab9a3`). The
  same 1,588 named tests ran before and after; the 13 renamed unit-test paths
  are only `ownership::` -> `borrow::tests::`/`borrow::`, and `no_alloc::` ->
  `passes::no_alloc::`. Wall time on the shared host was 1196.7 s before and
  1234.3 s after.
- `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked --offline -p slime-mir --no-fail-fast`
  exit 0; 41 passed (log SHA-256 `20154ed908fb2bc6c811049a5b2240a3fc6782bfe53f7db17209d78a55fa1d9e`).
- `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked --offline -p slime-lower --no-fail-fast`
  exit 0; 75 test result lines, 372 passed, 1 ignored
  (log SHA-256 `7e60a0e169643d7dda848937fee125454345101a45460e8bee2426fe2609e778`).
- `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy --locked --offline --workspace --all-targets -- -D warnings`
  exit 0, no warnings on the final base (`3d0dca12`) after the fix
  (log SHA-256 `c523c26243ddd7d4c874cf607a502b2c7bd53744a6f747f622b9870c37fb1caa`).
- Focused H09 tests on the final base (`3d0dca12` merged at `0a941990`):
  `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 SLIME_ENFORCE_TIMING=0 cargo test --locked --offline -p slime-mir -p slime-lower --no-fail-fast`
  exit 0; 82 test result lines, 413 passed, 1 ignored (log SHA-256
  `2d49c663fd9638e56c4176e3b0455108bc3a8c906ab7447ebcca98fc287a6e18`).
  Both identity harnesses were also rerun on `3d0dca12` and the split branch:
  MIR/diagnostics `44b3c4b6...0443a0debd`, backend outputs
  `4c365cff...8dca27bdc`, both `cmp` exit 0.
- Trailing-blank-line fix: `git diff --check 3d0dca12b504af23994f5f674a8b4f2900856fd9...HEAD`
  exits 0.
- R19 merged harness tests: `cargo test -p slime-llvm --test t18_asin_acos_parity` 2 passed;
  `cargo test -p slime-cli --test owner_moves` 3 passed.
- `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked --offline --manifest-path crates/slime-wasm/Cargo.toml`
  exit 0; 10 passed (log SHA-256 `d7389bce70a54bc4695983bed26e2bfbd6abaf3398e9b3231199b69dc53a7397`).
- `bash tools/check_docs_codeblocks.sh` exit 0; 71 code blocks verified
  (log SHA-256 `3f1163c1d2328f5302c1a138b372120f992411980c77047d9dfd8f3ca1c270e9`).
- `node tools/validate_editor.mjs` exit 0; 46 regexes, 34/34 keywords
  (log SHA-256 `74d022e4a4ca789bee7b199191ba48ffbd44f260f9ca8232f918ef52ed13d712`).
- `tools/check_env.sh --verify` exit 0; all required checks passed
  (log SHA-256 `1fc904d83ed893b5b0e75e4f0257d2bc85d5afc40292cacbf562309a1e920718`).
- `slime test examples/01_hello_math.slime` with the release build: 3 passed
  (log SHA-256 `ee76e15087f0372e7423aa3baebf395743b8a69d8e1315648cdd66b21ef3e76b`).

A first after-suite run was executed while two release builds and the wasm
suite were compiling on the shared host and hit one existing timing assertion
(`ticket13_context_builtins`: a debug `slime context` launch measured 1.30 s
against its 150 ms budget). The clean rerun is the result above.

### Size, speed and guarded binaries

Release compiler build and guarded-program measurements (`tools/ci_perf_guard.py`):

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo build --locked --offline --release -p slime-cli
python3 -B tools/ci_perf_guard.py --slime target/release/slime --out perf.json
```

- Compiler binary: 26,521,184 bytes before -> 26,515,984 bytes after
  (-5,200 bytes, -0.02%).
- Guarded target binary sizes are byte-count identical: hello 33,528, dispatch
  356,568, shop 390,168, order_service 490,680 (0.00% growth).
- Cache bytes: dispatch 28,965, order_service 157,650, hello 0 (same); shop
  45,470 -> 45,424 (-0.10%).
- Alternating 12-run `slime check` minimum latency (base vs after): dispatch
  13.98 -> 14.03 ms (+0.34%), shop 18.74 -> 18.40 ms (-1.83%), hello
  4.92 -> 4.89 ms (-0.66%); all within the 2% guard. Timings were taken on the
  shared host; binary sizes are the deterministic comparison. Generated
  guarded native binaries differ only by the compiler build directory string
  embedded in the binary (same sizes; identical `strings` lists except that one
  path); MIR and all lowering outputs are identical.
- Release build wall time with `CARGO_BUILD_JOBS=4` on the shared host: 3m05s
  (base) and 2m21s (after). Baseline and after artifacts: baseline compiler
  SHA-256 `b66fb3ced6bcb58fb1796a78cc7a90022d5a581558165212b08d20f26dd83a05`,
  after compiler SHA-256 `d9d41ffdd06c57102f43b64e95e200448a4b0eb2d54bc73f6977db3f24465c96`.

## File and line counts

```sh
find crates/slime-lower crates/slime-mir -type f | xargs wc -l
```

- Before (base `4cc90f0b`): 131 files, 73,350 lines, 9 files over 1,500
  (`mir_lower.rs` 10,889; `ownership.rs` 3,347; `verify.rs` 2,809;
  `collections.rs` 2,455; `t12.rs` 2,012; `t11_t12_t13_t14_t20_t21_parity.rs`
  1,979; `fmt.rs` 1,934; `ir.rs` 1,919; `gpu_lower.rs` 1,689).
- After: 182 files, 73,778 lines, 0 files over 1,500; largest
  `crates/slime-lower/src/calls/method.rs` 1,491 lines, then
  `crates/slime-mir/src/passes/shake.rs` 1,442 and
  `crates/slime-lower/src/mir_lower.rs` 1,375.

## Remaining risks / open checks

- The full `bash tools/ci.sh` aggregate was not rerun after the split; the
  constituent workspace/wasm/clippy/docs/editor checks and the dedicated H09
  identity proof were run directly. CI will run the aggregate on the PR.
- Timing assertions on this shared host can be noisy when other builders
  compile; the clean workspace run is recorded above. No guard or budget was
  changed.
- Plan anchors in `docs/v0.1.0/plan.json` point at the pre-split reference
  snapshot paths (e.g. `text.rs`, `collections.rs`); those files now live in
  their construct folders. `swarm.py verify` (without `--source`) still passes
  the plan and ledger checks; `swarm.py verify --source` is expected to report
  moved anchor paths until future orders follow the folders.
- No engine behaviour changed: MIR is identical for all repository `.slime`
  files, VM/JIT/native/Wasm/GPU backend outputs on representative repository
  files are byte-for-byte identical, all backend and frontend suites pass, and
  guarded output sizes and latencies stay inside limits. Reviewer should
  independently rerun the proof from a clean clone.
- Trailing blank lines at EOF found by review were removed; `git diff --check`
  exits 0.
