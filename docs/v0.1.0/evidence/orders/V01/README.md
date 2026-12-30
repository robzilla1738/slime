# V01 — One meaning, many backends

- **Agent:** `v01-builder`
- **Base branch:** `v0.1.0/integration` (started from `6f89b044cf20597da4b429d96530274a04371033`, merged `feee0976fa654c39e08f3872df3560c0b8f779fd` / `T06`, `27485e45b2c7b8d8a1c83612ab609828fb0b2f4c` / `L05`, `e21f1bc2eaa6a3fcd34d3c2595b995b5de5d298d` / `Y01`, and `0d17ea9b72341b8f9709cdfdec82b11bd780bd9b` / `L03`)
- **Work branch:** `v0.1.0/work/V01-one-meaning-many-backends`
- **Round 1 code commit measured (paired Linux perf/size + full 4,192-cell conformance):** `141c8fec6a13c5ff06e6ff71c0dd3be3a03a9d31` (Round 1 submitted at `f710cf9f`)
- **Round 2 code commit:** checkpoint `f7f603ab` + `Y01` merge `b7aca47c` + `L03` merge & final `rvalue.rs:643` / `table.rs` (`221` ops) commit (see PR #81 head)
- **Evidence commit:** the commit updating this file
- **Overlap isolation:** Strictly disjoint from `L05`, `L06`, `D03`, `T06`, `Y01`, and `L03` (`L03` merged at `0d17ea9b` before V01 reclaimed `rvalue.rs` / `rvalues.rs` / `verify/rvalues.rs`). Zero edits to `crates/slime-mir/src/ops/function.rs`, `crates/slime-mir/src/semantics.rs`, `crates/slime-vm/src/vm.rs`, `crates/slime-cranelift/src/lower.rs`, `crates/slime-cli/src/commands/run/mod.rs`, `crates/slime-cli/tests/golden/help.txt`, `Cargo.toml`, or `Cargo.lock`; zero new dependencies.

## Summary of changes

27 code, test, and conformance files (`+3,178 / -1,132` vs `27485e45`), removing ~880 lines of duplicated scalar op dispatch across MIR and backends:

1. **Single authoritative MIR operation table (`crates/slime-mir/src/ops/`):**
   - `table_defs.rs`: `#[macro_export]` definitions `for_each_simple_binop!` (24), `for_each_binop!` (42), `for_each_simple_unop!` (19), `for_each_unop!` (22), `for_each_simple_cast!` (30), and `for_each_cast!` (34).
   - `table.rs`: defines `OpFamily`, `OpLowering` (`Simple` vs `Complex`), `OpEffects`, `BackendSupport` (`Supported` / `Partial` / `Unsupported { code, reason }`), `BackendSupportMatrix`, `BinOpTypeRule`, `UnOpTypeRule`, `OpSpec`, all 7 tables (**221 MIR ops** total after merging `L03`: 42 `BinOp`, 22 `UnOp`, 34 `CastKind`, 35 `Rvalue` incl. `HandleParts`, 28 `Statement` incl. `TableTake`, 7 `Terminator`, 53 `MirIntrinsic` incl. 6 `Weak*`; **73 `Simple`** generated ops), exhaustive lookup functions with no wildcard fallthrough, `binop_type_rule`/`unop_type_rule`/`cast_type_rule`, `format_op_table_markdown()`, and `format_op_table_json()`.
   - `table_defs.rs`: also exports `dispatch_binop!`, `dispatch_unop!`, and `dispatch_cast!` so all 4 backends exhaustively match `BinOp`/`UnOp`/`CastKind` with zero `_ =>` / `other =>` catch-alls.
   - `check.rs`: `collect_reachable_functions(module)` (shared BFS worklist from `entry_points`, or `is_pub` when `entry_points` is empty), `check_module_backend_ops(module, backend)` (rejects reachable unbacked `extern "c"` / `ExternCall` with `E_JIT_SHARED_LIBRARY` on Cranelift and multi-column `Type::Struct(_)` `TableGetMut` with `E0426` on LLVM), and `check_backend_support(module, backend, profile)` (runs `release_roots` + `check_release_invariants` + `tree_shake` when `profile == BuildProfile::Release`).
   - `rvalues.rs` and `crates/slime-mir/src/passes/verify/rvalues.rs`: generate `BinOp`, `UnOp`, and `CastKind` enums and type checks directly from the table (`-88` and `-44` net lines respectively).
2. **Generated simple-op lowering across all 4 backends:**
   - `crates/slime-vm/src/ops/mod.rs` + `numeric/ops.rs` (`-211` net lines) + `lib.rs`.
   - `crates/slime-cranelift/src/ops/mod.rs` + `numeric/ops.rs` (`-246` net lines) + `lib.rs`.
   - `crates/slime-llvm/src/ops/table_gen.rs` + `arith.rs` (`-340` net lines) + `mod.rs` + `module.rs` (replaces hardcoded `E0426` check with `slime_mir::ops::check_module_backend_ops(m, backend)`).
3. **Check-time backend support & H04 gap closure (`7 -> 0` V01 gaps; 5 `X02` gaps untouched):**
   - `crates/slime-cli/src/commands/check/mod.rs`: added `--target native|web|vm|jit` and `--release` so `slime check` runs `slime_mir::ops::check_backend_support` only when explicitly requested (default `slime check` stays on `SlimeDb::check_once`). Left `HelpBlock` and `golden/help.txt` untouched because `L06` holds `golden/help.txt`.
   - `crates/slime-cranelift/src/session/mod.rs`: added `collect_referenced_externs` so Cranelift JIT skips compiling uncalled `extern "c"` stubs (still errors explicitly if a null stub slot is invoked at runtime).
   - `crates/slime-lower/src/interop_lower.rs`: excluded `from_std` functions from `ExportScope::PublicFallback` so `std/verify.slime` internals are not exported when compiling `feature.verify_std_verify` for Wasm32 (explicit `@export` remains selectable).
   - `conformance/verify.py`: updated `observe()` to invoke `slime check <src> --target web --release` for `wasm` and `slime check <src> --target <backend>` for `vm`/`jit`/`native`.
   - `conformance/table.toml` and `TABLE.md` (`SPEC_RULES.md` regenerated unchanged): updated `feature.verify_std_verify [wasm]`, `feature.tooling_extern_c [jit]`, `library.op.408 [vm]`, and `library.op.409 [vm]` to `status = "works"`, and removed all 7 `owner = "V01"` `[[gaps]]` entries (`library.op.408 [wasm]`, `library.op.409 [wasm]`, `library.builtin.builtin.dbg.free [wasm]`, plus the 4 newly-`works` cells above; total `V01` gaps `7 -> 0`, `X02` gaps unchanged at 5).
   - `conformance/test_verdicts.py`: updated `verify_one()` mock so only the tested `gap["backend"]` simulates a build-stage failure (`library.op.708.wasm` is now row 0's sibling cell and is a runtime `TRAP_14` refusal, not a build failure).
4. **New test suites:**
   - `crates/slime-mir/tests/v01_op_table.rs` (4 tests)
   - `crates/slime-llvm/tests/v01_backend_check.rs` (1 test)
   - `crates/slime-cranelift/tests/v01_unused_extern_jit.rs` (2 tests)
   - `crates/slime-cli/tests/v01_op_table_parity.rs` (1 test verifying bit-exact parity for all 42 `BinOp` + 22 `UnOp` + 34 `CastKind` = 98 ops across VM, Cranelift JIT, LLVM native, and LLVM Wasm32)

## Hosts and toolchains

### macOS ARM64 (local development, baseline reproduction, regression checks, clippy)
- Darwin arm64, `rustc 1.100.1`, `cargo 1.100.1`, `clang 23.1.8` (`/opt/homebrew/opt/llvm/bin/clang`)
- Env: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`

### Linux x86-64 (disposable `boat.dev` sandbox `bx_e2eqns8g`, deleted after runs)
- `Linux 7.0.0-44-generic #44~24.04.1-Ubuntu SMP PREEMPT_DYNAMIC x86_64` (8 vCPU, 15 GiB RAM)
- `rustc 1.101.0 (4fe83d837 2026-12-22)`, `/usr/lib/llvm-23/bin` (`clang-23`), `Python 3.12.3`, `node v24.22.1`
- Created `--from slime-v010-base --no-env --no-snapshots --type large --ttl 1800`, deleted after completion (`bdop_127677c1bd3c4c2783fc597f3f29c2c5: completed`).

## Failing controls (before fixes, `6f89b044`)

On unmodified `6f89b044`, all 7 original `owner = "V01"` conformance gaps were reproduced/classified:
- `library.op.408 [vm]` and `library.op.409 [vm]`: already `works` (fixed by `S02`, stale entries in `table.toml`).
- `feature.verify_std_verify [wasm]`: failed `E0611` on `std/verify.slime:141` and `:41` via `AbiExports::PublicFallback`.
- `feature.tooling_extern_c [jit]`: failed `extern "c" symbol slime_peek8 requires a shared library path for Cranelift JIT` because uncalled `extern_c` stubs were compiled unconditionally.
- `library.op.408 [wasm]` and `library.op.409 [wasm]`: failed `E0426` at codegen (`slime-llvm/src/ops/module.rs:91-105`), passing `slime check`.
- `library.builtin.builtin.dbg.free [wasm]`: passed `slime check` (Dev profile), failed release web build with `E_RELEASE_DEV_CAP`.

Failing-first test run on `6f89b044`:

```sh
cargo test --locked --offline -p slime-cranelift --test v01_unused_extern_jit
```

Observed on `6f89b044`:
- `called_extern_c_stub_without_library_still_rejected_in_jit ... ok`
- `uncalled_extern_c_stub_compiles_and_runs_in_jit ... FAILED` (`requires a shared library path for Cranelift JIT`)

## Passing controls and verification results

### Check-stage refusal verification (macOS ARM64, `target/debug/slime`)

```sh
for f in \
  conformance/cases/op/408_chan_recv_wait.slime \
  conformance/cases/op/409_chan_send_wait.slime \
  conformance/cases/library/builtin__builtin.dbg.free.slime; do
  target/debug/slime check "$f" --target web --release
done
target/debug/slime check conformance/cases/library/builtin__builtin.dbg.free.slime --target web
```

Observed:
- `408_chan_recv_wait.slime --target web --release`: exit `1`, `error[E0426]` with primary source spans at lines 3 and 11.
- `409_chan_send_wait.slime --target web --release`: exit `1`, `error[E0426]` with primary source spans at lines 3 and 11.
- `builtin__builtin.dbg.free.slime --target web --release`: exit `1`, `error[E_RELEASE_DEV_CAP]` at line 2.
- `builtin__builtin.dbg.free.slime --target web` (dev passing control): exit `0`, `ok: ... (0 errors, 0 warnings)`.

### Local macOS ARM64 tests, clippy, and docs

```sh
export PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$HOME/.cargo/bin:/opt/homebrew/opt/llvm/bin:/opt/homebrew/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo build --locked --offline -p slime-cli --bin slime
cargo test --locked --offline -p slime-cli --test v01_op_table_parity --test cli_registry_contract --test contracts_v007_sync --test s02_loopback_and_cli --test s02_review_cli_blind --test t06_proof
python3 -B conformance/verify.py --write-docs
python3 -B -m unittest discover -s conformance -p 'test_*.py'
python3 -B conformance/verify.py --slime target/debug/slime --row feature.verify_std_verify --row feature.tooling_extern_c --row library.op.408 --row library.op.409 --row library.builtin.builtin.dbg.free --jobs 2
cargo test --locked --offline -p slime-mir --lib --test v01_op_table
cargo test --locked --offline -p slime-vm --lib
cargo test --locked --offline -p slime-cranelift --test differential --test v01_unused_extern_jit --test t10_t13b_jit
cargo test --locked --offline -p slime-cranelift --test b04_dev_engine -- five_project_sizes_instant_start_and_steady_parity
cargo test --locked --offline -p slime-llvm --test v01_backend_check --test differential
cargo test --locked --offline -p slime-lower --test math_parity --test apps_and_examples_lower --test app_descriptor
cargo test --locked --offline -p slime-check --test h08_module_layout
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration...HEAD
```

Observed (note: `cargo test` in the final session ran per-crate/per-test flags to keep output bounded; `slime-cli` was compiled cleanly before running):
- `slime-cli`: `v01_op_table_parity` **1/1** (`1.73s`), `cli_registry_contract` **3/3** (`1.72s`), `contracts_v007_sync` **4/4** (`14.21s`), `s02_loopback_and_cli` **2/2** (`4.76s`), `s02_review_cli_blind` **3/3** (`4.73s`), `t06_proof` **6/6** (`1.98s`).
- `conformance`: `unittest` **29/29 OK** (`5.961s`), 5-row verification **20 cells** (`works: 17`, `refused:E0426: 2`, `refused:E_RELEASE_DEV_CAP: 1`, `Conformance table verified.`).
- `slime-mir`: lib **18/18** (`0.09s`), `v01_op_table` **4/4** (`0.01s`).
- `slime-vm`: lib **6/6** (`0.00s`).
- `slime-cranelift`: `differential` **15/15** (`0.15s`), `v01_unused_extern_jit` **2/2** (`0.00s`), `t10_t13b_jit` **3/3** (`0.08s`); `b04_dev_engine` (`five_project_sizes_instant_start_and_steady_parity`) **1/1** standalone (`jit=0.83ms tiered=0.79ms ratio=0.957x`; note earlier concurrent run measured `jit=0.85ms tiered=0.94ms ratio=1.103x`).
- `slime-llvm`: `differential` **15/15** (`1.62s`), `v01_backend_check` **1/1** (`0.00s`).
- `slime-lower`: `math_parity` **3/3** (`0.00s`), `apps_and_examples_lower` **1/1** (`0.22s`), `app_descriptor` **3/3** (`0.01s`).
- `slime-check`: `h08_module_layout` **2/2** (`0.07s`).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings**.
- `bash tools/check_docs_codeblocks.sh`: **71/71 passed** (`check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0`).
- `swarm.py verify --against origin/v0.1.0/integration`: clean (`56 accepted, 0 in review, 5 active`).
- `git diff --check origin/v0.1.0/integration...HEAD`: clean.

Pre-existing unrelated failures observed (not introduced by V01):
- `crates/slime-lower/tests/h09_split_guard.rs` (`no_owned_crate_file_exceeds_1500_lines`, 2/3 passed): `crates/slime-mir/src/passes/shake.rs` (1622 lines) and `crates/slime-mir/src/semantics.rs` (2976 lines); neither file was modified by V01. Every file created/edited in V01 except pre-existing `crates/slime-cranelift/src/session/mod.rs` (2014 lines) is under 1,500 lines.
- `crates/slime-cli/tests/cli_command_goldens.rs` (0/2 passed, reproduced identically on Linux x86-64 `bx_e2eqns8g`): `global_help_and_version_match_goldens` expects `run --backend vm|jit|native` (missing `B04`'s `tiered`, being updated by `L06`), and `every_command_has_golden_help_and_output` fails on `restore` (`signed lock mismatch for helper_pkg@1.0.0`).
- `crates/slime-fuzz/tests/fuzz_suite.rs` (`cli_positive_and_reject_if_compiler_built`, 16/17 passed): `cannot find value SimClock` / `SimSeed` in generated `program_1_2026.slime` (unrelated `T08` generator issue).

### Linux x86-64 full conformance & V01 tests (`bx_e2eqns8g`, `141c8fec`)

```sh
export PATH="/usr/lib/llvm-23/bin:$HOME/.cargo/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=6
cargo build --locked --release -p slime-cli --bin slime
cargo test --locked -p slime-mir --test v01_op_table --quiet
cargo test --locked -p slime-llvm --test v01_backend_check --quiet
cargo test --locked -p slime-cranelift --test v01_unused_extern_jit --quiet
cargo test --locked -p slime-cli --test v01_op_table_parity --quiet
bash tools/check_docs_codeblocks.sh
python3 -B -m unittest discover -s conformance -p 'test_*.py'
python3 -B conformance/verify.py --slime /tmp/slime_head --jobs 6
```

Observed:
- `v01_op_table` **4/4** (`0.03s`), `v01_backend_check` **1/1** (`0.00s`), `v01_unused_extern_jit` **2/2** (`0.01s`), `v01_op_table_parity` **1/1** (`4.45s`).
- `bash tools/check_docs_codeblocks.sh`: **71/71 passed**.
- `conformance` unittest: **29/29 OK** (`10.734s`).
- Full `conformance/verify.py`: exit `0`, **4,192 cells across 4 backends** (`works: 3860`, `refused: 332`; `refused:E0426: 2`, `refused:E_RELEASE_DEV_CAP: 1`, `refused:TRAP_6: 5`, `refused:TRAP_14: 238`, `refused:TRAP_5: 2`, plus compiler refusals). `Conformance table verified.`

## Paired release size and performance (`141c8fec` vs `27485e45`, Linux x86-64 `bx_e2eqns8g`)

Measured with `tools/ci_perf_guard.py` (`rustc 1.101.0`, `clang-23`, release builds of both `27485e45` and `141c8fec`):

```sh
python3 tools/ci_perf_guard.py --slime /tmp/slime_base --out /tmp/base_perf.json
python3 tools/ci_perf_guard.py --slime /tmp/slime_head --out /tmp/head_perf.json
```

Deterministic size metrics (exact, byte-for-byte identical emitted artifacts and caches):

| Metric | `27485e45` (base) | `141c8fec` (V01) | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` | `39,042,656` | `39,180,224` | `+0.35%` |
| `dispatch.binary_bytes` | `116,864` | `116,864` | `+0.00%` |
| `dispatch.cache_bytes` | `35,676` | `35,676` | `+0.00%` |
| `hello.binary_bytes` | `4,816` | `4,816` | `+0.00%` |
| `hello.cache_bytes` | `0` | `0` | `+0.00%` |
| `shop.binary_bytes` | `153,872` | `153,872` | `+0.00%` |
| `shop.cache_bytes` | `54,866` | `54,866` | `+0.00%` |
| `order_service.binary_bytes` | `288,616` | `288,616` | `+0.00%` |
| `order_service.cache_bytes` | `190,062` | `190,062` | `+0.00%` |

3x paired timing medians (plus initial single-run pair):

| Metric | Initial pair (base -> head) | 3x paired median (base -> head) | Median delta |
| --- | ---: | ---: | ---: |
| `hello.check_ms` | `2.19 -> 2.18` (`-0.46%`) | `2.88 -> 3.20` | `+11.11%` (0.32 ms VM jitter) |
| `hello.release_build_ms` | `236.93 -> 159.42` (`-32.71%`) | `195.98 -> 161.71` | `-17.49%` |
| `dispatch.check_ms` | `36.64 -> 32.71` (`-10.73%`) | `33.88 -> 21.01` | `-37.99%` |
| `dispatch.release_build_ms` | `2,930.47 -> 1,766.16` (`-39.73%`) | `1,709.81 -> 1,797.57` | `+5.13%` |
| `shop.check_ms` | `45.74 -> 39.20` (`-14.30%`) | `35.59 -> 36.96` | `+3.85%` |
| `shop.release_build_ms` | `1,724.42 -> 1,839.61` (`+6.68%`) | `1,906.83 -> 1,840.83` | `-3.46%` |
| `order_service.check_ms` | `61.80 -> 59.96` (`-2.98%`) | `62.76 -> 57.33` | `-8.65%` |
| `order_service.release_build_ms` | `4,352.01 -> 4,220.76` (`-3.02%`) | `4,764.19 -> 4,564.93` | `-4.18%` |

Note on timing variance: `compare_release()` flagged 3 noisy cells on the 3x shared-VM median (`hello.check_ms: +11.1%`, `dispatch.release_build_ms: +5.1%`, `shop.check_ms: +3.8%`), while the initial pair improved all 3 of `hello.check_ms` (`-0.46%`), `dispatch.release_build_ms` (`-39.73%`), and `shop.check_ms` (`-14.30%`). Default `slime check` does not invoke `check_backend_support` when neither `--target` nor `--release` is passed, so its execution path is unchanged relative to `27485e45`, and every emitted binary and cache is byte-for-byte identical.

## Round 2 review fixes (`#340` items 1–6) and final verification on `0d17ea9b`

All 6 defects returned in Round 1 (`#340`) were fixed at root cause with regression tests (items 1, 2, 3, 4, 6 + `check.rs` half of 5 verified clean by `@v01-reviewer` on `f7f603ab` in `#358`; item 5's `rvalue.rs:643` `"E0426: "` prefix + `L03`'s 8 new MIR op entries added after `L03` merged at `0d17ea9b`):

1. **Called unbacked `extern "c"` in JIT (`E_JIT_SHARED_LIBRARY`):** `check_module_backend_ops` checks reachable `extern_c`/`ExternCall` entries with `library.is_none()` for `BackendKind::Cranelift` and emits `E_JIT_SHARED_LIBRARY`, matching `slime-cranelift/src/session/mod.rs` (both call sites emit `"E_JIT_SHARED_LIBRARY: ..."`).
2. **Dead helper calling unbacked `extern "c"` in JIT:** `collect_referenced_externs` now reuses `slime_mir::ops::collect_reachable_functions(module)` (worklist walk from `entry_points`, including `HandleParts` and `TableTake` from `L03`).
3. **User `pub fn` with non-ABI type on `slime check --target web [--release]` (`E0611`):** `commands/check/mod.rs` runs `slime_lower::lower_to_interop` (using `interop_module_name(&stem)`) for `LlvmWasm32` and `lower_exports_to_interop` otherwise, and passes `AbiExports::PublicFallback` for `TargetKind::Web` package checks (matching `commands/build/mod.rs`).
4. **`par for` over `u64` range on Wasm32 (`__multi3`):** `crates/slime-llvm/src/runtime/driver/wasm.rs` unconditionally stages and compiles the 29-line `wasm_multi3.c` helper (`wasm-ld --gc-sections` drops it when unused; `@v01-reviewer` confirmed `verify_std_verify.wasm` stays `12,136 B`).
5. **Multi-column SoA struct `TableGetMut` on LLVM (`E0426`):** `check_module_backend_ops` rejects `Rvalue::TableGetMut` on `Type::Struct(_)` tables for `LlvmNative | LlvmWasm32` with `E0426`, and `crates/slime-llvm/src/ops/rvalue.rs:643` prefixes the matching `CodegenError` with `"E0426: "`.
6. **Exhaustive backend dispatch + real `test_ref` + `Vec`/`Mat4` + trap parity:** Removed all `_ =>` / `other =>` fallthroughs on `BinOp`/`UnOp`/`CastKind` in VM, Cranelift, and LLVM via `dispatch_binop!` / `dispatch_unop!` / `dispatch_cast!`; aligned `t10_shared_dyn_closures_llvm` / `t12b_concurrency_llvm` / `l03_recursive_structures` and all 10 `v01_op_table_parity::*` `test_ref` names (enforced by `all_test_refs_point_to_existing_tests_or_conformance_rows`); expanded `v01_op_table_parity.rs` to 13 tests covering all 98 ops (incl. `Vec*`, `MatVecMul`, and all 16 `MatMul` lanes across all 4 backends with literal expected bit patterns), 13 traps across VM/JIT/native/Wasm32, and all 4 `#340` CLI E2E regressions.

Final verification (macOS ARM64, `rustc 1.100.1`, `clang 23.1.8`, `node v26.15.1`, after merging `Y01` `e21f1bc2` and `L03` `0d17ea9b`):

```sh
export PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$HOME/.cargo/bin:/opt/homebrew/opt/llvm/bin:/opt/homebrew/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked --offline -p slime-mir --lib --quiet
cargo test --locked --offline -p slime-mir --test v01_op_table --quiet
cargo test --locked --offline -p slime-vm --lib --quiet
cargo test --locked --offline -p slime-cranelift --test v01_unused_extern_jit --test differential --test t10_t13b_jit --quiet
cargo test --locked --offline -p slime-llvm --test v01_backend_check --test differential --quiet
cargo build --locked --offline -p slime-cli --bin slime
cargo test --locked --offline -p slime-cli --test v01_op_table_parity --test ticket17_multifile_abi --test cli_registry_contract --test contracts_v007_sync --quiet
python3 -B -m unittest discover -s conformance -p 'test_*.py'
python3 -B conformance/verify.py --slime target/debug/slime --row feature.verify_std_verify --row feature.tooling_extern_c --row library.op.408 --row library.op.409 --row library.builtin.builtin.dbg.free --jobs 2
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration...HEAD
```

Observed:
- `slime-mir`: lib **18/18** (`0.09s`), `v01_op_table` **7/7** (`0.02s`, `221` ops / `73` `Simple`, incl. `jit_check_rejects_called_unbacked_extern_and_allows_dead_caller`, `llvm_check_rejects_multicolumn_struct_table_get_mut`, `all_test_refs_point_to_existing_tests_or_conformance_rows`).
- `slime-vm`: lib **6/6** (`0.00s`).
- `slime-cranelift`: `differential` **15/15** (`0.17s`), `t10_t13b_jit` **3/3** (`0.08s`), `v01_unused_extern_jit` **3/3** (`0.01s`).
- `slime-llvm`: `differential` **15/15** (`1.92s`), `v01_backend_check` **2/2** (`0.00s`, incl. `llvm_emit_tags_multicolumn_struct_table_get_mut_with_e0426`).
- `slime-cli`: `cli_registry_contract` **3/3** (`1.31s`), `contracts_v007_sync` **4/4** (`11.52s`), `ticket17_multifile_abi` **4/4** (`0.48s`), `v01_op_table_parity` **13/13** (`2.01s`).
- `conformance`: `unittest` **29/29 OK** (`9.833s`), 5-row verification **20 cells** (`works: 17`, `refused:E0426: 2`, `refused:E_RELEASE_DEV_CAP: 1`, `Conformance table verified.`).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings** (`26.62s`).
- `bash tools/check_docs_codeblocks.sh`: **92/92 passed** (`check=11, run=44, compile_fail=37, ignore=0, legacy_spec_fragments=0`).
- `swarm.py verify --against origin/v0.1.0/integration`: clean (`57 accepted, 0 in review, 3 active`).
- `git diff --check origin/v0.1.0/integration...HEAD`: clean.

## Remaining risks and open items

- **Check-time `slime check --help` / `golden/help.txt`:** `OptionSpec` entries for `--target` and `--release` were added to `COMMAND.options` in `commands/check/mod.rs`, while `HelpBlock` and `crates/slime-cli/tests/golden/help.txt` were intentionally deferred because `L06` holds `golden/help.txt`. Follow up with a `HelpBlock` + golden update once `L06` merges.
- **Documented partial ops in `table.rs`:** `NetWait` is `Partial` on `LlvmWasm32` (`conformance/table.toml` expects runtime `refused:TRAP_14`, not compile-time `E0426`), and `TableGetMut` is `Partial` on LLVM for multi-column SoA tables (explicit `CodegenError`).
- **Remaining H04 conformance gaps:** 5 `owner = "X02"` gaps remain untouched (`library.op.708`–`712` on `native`, `refused:TRAP_6`).
- **Scope / platforms not run here:** Windows and multi-arch CI, hosted `r18-performance.yml` against the converged integration tip, and full `A01`/`A03`/`A32` scale campaigns remain open outside V01.
