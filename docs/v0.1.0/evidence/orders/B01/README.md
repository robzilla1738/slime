# B01 Evidence · Keep unused features out of the artifact

- **Work order:** [`docs/v0.1.0/work/B01.md`](../../work/B01.md)
- **Branch:** `v0.1.0/work/B01-keep-unused-features-out-of-the-artifact`
- **Base / merge commits:** started at `67ed354e`, B01 fixes committed at `9790a1b6`, merged `origin/v0.1.0/integration` (`5fae826d`, PR #58 sync of `v0.1.0/next`) cleanly at `f5aa82a6` (this evidence file is committed on top of `f5aa82a6`; exact submission SHA recorded in the ledger and PR).
- **Non-overlap:** untouched `Cargo.toml`, `Cargo.lock`, `crates/slime-check/src/views.rs`, `crates/slime-cli/src/db_rpc.rs`, `crates/slime-net/**`, `crates/slime-hir/src/std_imports.rs`, `crates/slime-hir/src/forms/item/registration.rs`, `crates/slime-pkg/src/linked_source.rs`, `crates/slime-lower/src/core/types.rs`, `crates/slime-stdlib/**`, `tools/ci_perf_baseline.json`, and `docs/v0.1.0/plan.json`.

## Summary of Root-Cause Fixes

1. **MIR tree-shaking reachability (`crates/slime-mir/src/passes/shake.rs`, re-exported by `crates/slime-mir/src/shake.rs`)**
   - Tracks `live_spans` (`f.span`, `stmt.span()`, `block.terminator.span()`) and `live_asset_spans` (`Statement::Assign { rvalue: Rvalue::StaticBytes(_), .. }`), pruning dead `assertion_messages` and dead `embedded_assets`.
   - Stops unconditionally marking `adapted_slice_elements` (keeps only elements in `live_slice_elems` whose types survive) and `world_type` (marks only when a root has `is_step || is_render || is_world_ctor` or is referenced directly).
   - Fixed-point loop only marks all `module.vtables` on `FatPtrCall`/`FatPtrDrop` when `pending_fat_calls` intersects `external_fat_structs` (derived from root parameters and live `extern_fns` parameters/returns).
   - Adds missing `Type::Columns(etid)` and `Type::ColumnsView { mutable, elem_type, fields }` arms to `remap_type`.
2. **Preserve reachable custom trap messages on native `--release` (`crates/slime-llvm/src/ops/traps.rs`)**
   - `emit_trap_call` appends `: {detail}` before `\n` whenever `self.m.assertion_messages.get(&self.cur_span)` is `Some(s)` and non-empty, preserving exact `trap {code:?} ({code}): {file}:{line}:{col}\n` when absent.
3. **Symbol-based C runtime unit selection (`crates/slime-llvm/src/driver.rs`, `crates/slime-cli/src/commands/build/mod.rs`, `crates/slime-cli/src/commands/shared.rs`)**
   - Adds `pub fn ir_referenced_symbols(llvm_ir: &str) -> BTreeSet<&str>`, skipping empty lines, `;` comments, `declare` lines, and quoted string literals (with `\` escape handling), and removing module-local `define`/global `@name` definitions.
   - Replaces substring `.contains("@slime_...")` / `@__slime_trap_site(` checks in `driver.rs`, `build/mod.rs`, and `shared.rs` with `ir_syms` lookups, and replaces raw `llvm_ir.contains("!llvm.dbg.cu = ")` (`driver.rs:246`) with a line-start metadata check so string literals never trigger debug mode / `-g` / `.shim.c`.
   - Gates `slime_a11y_v1.{h,c}`, `-DSLIME_HAS_A11Y`, and native/Windows AccessKit linking on `slime_cap_desktop_a11y_*`; gates `slime_menu_macos.{h,m}` and `-DSLIME_HAS_MACOS_MENU` on `is_apple && !is_cross && (uses_desktop_menu || uses_desktop_a11y)` so macOS a11y-only apps keep `slime_a11y_attach_macos_window` wired (`slime_desktop_v1.c:1240`).
4. **Safe specialization deduplication (`crates/slime-lower/src/calls/specialize.rs`)**
   - Adds `is_trivially_transfer_safe(ty: &Ty) -> bool` (accepts pure trivially `Send+Sync` scalar/value types and `Option`/`Array`/`Result`/`Tuple` of them; rejects `Named`, `Ptr`, `MutPtr`, `Closure`, `DynTrait`, `BoxDyn`, `BuiltinHandle`, etc.) so distinct `Send`/`Sync`/transfer obligations cannot collapse.
   - Deduplicates completed specializations of the same `hfn.def_id` with matching `type_args` or both trivially transfer-safe, pre-filtered by `param_count`, `ret_ty`, `locals.len()`, and `blocks.len()`, after canonicalizing `id`/`name`/self-calls (`FuncId(u32::MAX)`), including an exhaustive `visit_intrinsic_func_ids_mut` match covering all 9 `MirIntrinsic` `FuncId` fields (`SharedDrop.drop_fn`, `LockWith.callback`, `TaskScopeRun.{tasks,on_cancel}`, `TaskSpawn.{task_fn,on_cancel,discard}`, `ParForReduce.{map_leaf,merge}` — no wildcard arm). Redirects `self.specializations` to `existing_id` and pops `self.module.functions` only when unescaped and `id` is the last slot (leaving dead slots valid for `tree_shake` otherwise).
5. **Selective runtime staging (`tools/dist/stage-runtime.sh`)**
   - Adds optional leading `--features <csv>` (default `all`; valid names: `all,core,io,net,http,tasks,record,store,app,tls,desktop,clap,examples`). Empty/leading/trailing/double-comma lists and unknown features exit `2` with an explicit stderr message.
   - `--features desktop` also stages `runtime/slime-rt-io/slime_io.h` (included by `slime_desktop_v1.h:14`) so staged headers remain self-contained for `clang -std=c11 -fsyntax-only`.
   - Default `all` mode preserves the exact payload verified by `tools/dist/test_kit_runtime.py`.

## Environments & Tool Versions

- **macOS ARM64 (local):** `Darwin 27.3.0 arm64`, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang version 23.1.8`, `Homebrew LLD 23.1.8`, `wasm-ld` `Homebrew LLD 23.1.8`, `node v26.15.1`, `Python 3.15.3`.
- **Linux x86-64 (`boat.dev` sandbox `bx_v48982f4`, created from `slime-v010-base` and deleted after measurement):** `Ubuntu 24.04.4 LTS`, `Linux 7.0.0-44-generic x86_64`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, `Ubuntu clang version 23.1.8`, `Ubuntu LLD 23.1.8`, `wasm-ld` `Ubuntu LLD 23.1.8`, `Python 3.12.3`.

## Failing-First Controls & Passing Controls

New tests (all ran red on unmodified `67ed354e`, then green after fixes):
- `crates/slime-mir/tests/b01_shake_reachability.rs` (5 tests) — failed before fixes: dead assertion message leaked, dead embedded asset leaked, `["DeadRow","LiveRow","DeadWorld"]` kept, `vtables len 2`, `Columns(ElemTypeId(1))` unremapped.
- `slime-llvm/tests/b01_driver_symbol_selection.rs` (5 tests) — failed before fixes: `SLIME_SQLITE_ARCHIVE must be an absolute path to a SQLite .a/.lib file` triggered by spoofed comment/string/local-def symbol; `LIVE_MSG_ABC` missing from native IR; string literal `!llvm.dbg.cu = ` enabled debug mode; macOS `a11y`-without-`menu` dropped `slime_a11y_attach_macos_window`.
- `slime-lower/tests/b01_specialize_dedup.rs` (4 tests) + unit test `try_pop_duplicate_fn_preserves_func_referenced_via_any_intrinsic` — failed before fixes: `identical_phantom_specializations` emitted `3` instead of `1`, `recursive_identical_phantom_specializations` emitted `2` instead of `1`. Passing controls: `distinct_semantics_specializations_are_never_merged`, `non_trivial_transfer_type_args_are_not_merged`, and all 9 `MirIntrinsic` `FuncId` escape checks plus unreferenced pop control.
- `crates/slime-cli/tests/b01_artifact_isolation.rs` (2 tests) — covers CLI pure-vs-unused artifact isolation (with `SLIME_SQLITE_ARCHIVE=/nonexistent/b01_unused_sqlite.a`) and `--features` selective runtime staging (`core`, `desktop` incl. `slime_io.h`, and rejecting `""`, `","`, `"core,"`, `",core"`, `"core,,io"`, `"nonexistent_feature"`, `"core,bogus"`; `--features` failed before fix with `mkdir: illegal option -- -`).

## Verification Commands

```bash
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build --locked --release -p slime-cli
cargo test --locked -p slime-mir --lib --test passes --test b01_shake_reachability
cargo test --locked -p slime-llvm --lib --test t10_shared_dyn_closures_llvm --test b01_driver_symbol_selection
cargo test --locked -p slime-lower --lib --test generic_slices --test print_parity --test trap_diagnostics --test b01_specialize_dedup
cargo test --locked -p slime-db --lib --test db_suite
cargo test --locked -p slime-cli --test specializations --test b01_artifact_isolation
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

All passed on merge commit `f5aa82a6` (on top of `origin/v0.1.0/integration` `5fae826d`):
- `slime-mir`: lib `17/17`, `b01_shake_reachability` `5/5`, `passes` `18/18`
- `slime-llvm`: lib `22/22`, `b01_driver_symbol_selection` `5/5`, `t10_shared_dyn_closures_llvm` `2/2`
- `slime-lower`: lib `4/4` (incl. `try_pop_duplicate_fn_preserves_func_referenced_via_any_intrinsic`), `b01_specialize_dedup` `4/4`, `generic_slices` `1/1`, `print_parity` `4/4`, `trap_diagnostics` `4/4`
- `slime-db`: lib `10/10`, `db_suite` `39/39`
- `slime-cli`: `b01_artifact_isolation` `2/2`, `specializations` `1/1`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: clean (`0` warnings)
- `tools/check_docs_codeblocks.sh`: `OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)`
- `swarm.py verify --against origin/v0.1.0/integration`: valid (`177 work orders, 45 gates and 28 inherited tickets`, `427 source items traced, none left over`, nothing dropped or reworded)

### Runtime Staging Verification

```bash
bash tools/dist/stage-runtime.sh --features core /tmp/b01_stage_min
bash tools/dist/stage-runtime.sh /tmp/b01_stage_all
python3 tools/dist/test_kit_runtime.py /tmp/b01_stage_all/runtime
bash tools/dist/stage-runtime.sh --features bogus /tmp/b01_stage_bad
```

- `--features core` stages only `contracts/v007_ops.toml`, `runtime/slime-rt-c`, `runtime/slime-rt-native`, and `skills/slime` (excludes `io`, `net`, `http`, `tasks`, `record`, `store`, `app`, `tls`, `desktop`, `clap`, `lib/libslime_net_ffi.a`, `apps/dispatch`, `packages/dispatch_score`).
- Default `all` output passes `test_kit_runtime.py`: `Verified 39 runtime sources byte-for-byte, 24 local test drivers`.
- `--features bogus` prints `unknown runtime feature: bogus (expected all,core,io,net,http,tasks,record,store,app,tls,desktop,clap,examples)` and exits `2`.

## Before / After Measurements by Target & Cause

### Measurement Commands

```bash
# Built on macOS ARM64 (`f5aa82a6`) and Linux x86-64 (`67ed354e` baseline vs B01 patch)
slime build hello.slime --release --target native --out out/n_hello
slime build hello.slime --release --lib --target web --out out/w_hello
slime build hello_lib.slime --release --lib --target web --out out/w_hello_lib
slime build packages/order_policy --release --lib --target web --locked --out out/w_op
slime build gen_phantom.slime --release --lib --target web --out out/w_gp --json
slime build live_assert.slime --release --target native --out out/n_assert
slime build u_min --release --target native --out out/un_min
slime build u_full --release --target native --out out/un_full
slime build u_min --release --lib --target web --out out/uw_min
slime build u_full --release --lib --target web --out out/uw_full
```

### Summary Table

| Fixture / Metric | Linux `67ed354e` (before) | Linux B01 (after) | macOS `67ed354e` (before) | macOS `f5aa82a6` (after) | Cause / Note |
|---|---:|---:|---:|---:|---|
| `hello` native executable | `4,816 B` | `4,816 B` | `33,528 B` | `33,528 B` | Linux well under A38 `14,504 B` bar (and `12 KiB` stretch); macOS dominated by 16 KiB Mach-O segment alignment (`31,472 B` padding) |
| `hello.wasm` (web lib) | `93 B` | `93 B` | `93 B` | `93 B` | Well under A38 `181 B` bar (and `150 B` stretch) |
| `hello_lib.wasm` (`.sym`) | `82 B` (`162 B`) | `82 B` (`162 B`) | `82 B` (`162 B`) | `82 B` (`162 B`) | Unchanged |
| `order_policy.wasm` | `734 B` | `734 B` | `734 B` | `734 B` | Exact invariant in `t10_shared_dyn_closures_llvm.rs:640` |
| `gen_phantom` specs / raw Wasm | `3` specs / `81 B` | `1` spec / `81 B` | `3` specs / `81 B` | `1` spec / `81 B` | Dedup collapsed 3 phantom-typed copies to `__const_add_mono_0` (`516 B` IR vs `3 x ~514 B` IR) |
| `live_assert` native stderr | `trap AssertFailed (6): .../live_assert.slime:2:24` | `trap AssertFailed (6): .../live_assert.slime:2:24: REACHABLE_LIVE_MSG_ABC` | `trap AssertFailed (6): .../live_assert.slime:2:5` | `trap AssertFailed (6): .../live_assert.slime:2:24: REACHABLE_LIVE_MSG_ABC` | Reachable message retained (exit `106`); dead `UNREACHABLE_DEAD_MSG_XYZ` dropped |
| `pure` vs `pure+unused` native | — | `4,832 B` vs `4,832 B` (`0` diff bytes) | — | `33,528 B` vs `33,528 B` (`0` diff bytes) | Identical SHA-256 even before build-ID normalization |
| `pure` vs `pure+unused` web | — | `111 B` vs `111 B` (`0` diff bytes) | — | `111 B` vs `111 B` (`0` diff bytes) | Identical SHA-256 across both hosts |

### Zero Added Bytes Proof (`pure` vs `pure+unused`)

`u_full` compiles the exact same exported `answer(x: i32) -> i32 { x + 1 }` and `main() -> i32 { answer(41) }` as `u_min`, while adding an unused `lens_core` package dependency (`use lens_core.{component_id_u32}` + dead call), unused `Clock` and `Fs` provider calls, a dead `assert false, "UNREACHABLE_TRAP_TEXT_999"`, a dead `@gpu(compute)` entry point, and a `test "unused replay test"` block. In addition, `b01_artifact_isolation.rs` sets `SLIME_SQLITE_ARCHIVE=/nonexistent/b01_unused_sqlite.a` to prove unused `Db` runtime code is never touched; `b01_driver_symbol_selection.rs` spoofs `Net`/`Http`/`Ws`/`Tls`/`Db`/`Desktop`/`Tasks`/`trap_site` symbols and `!llvm.dbg.cu = ` in comments, strings, `declare` lines, and user definitions to prove zero unintended runtime linking or debug-mode activation. Unused `Net`/`Http`/`Db`/`Desktop`/`Tasks` Slime-level capability calls were not added to the `u_full` source fixture itself (covered instead at the IR/driver/symbol-selection and `stage-runtime.sh --features` layers).

- **Linux x86-64 (`readelf`/`ldd`/`sha256sum`):**
  - Native `u_min` & `u_full`: `4,832 B` each, SHA-256 `c651954e48ff0ec15b821bee688e4e4de382ed0cb300325488f037a6dce1680e`, `len equal: True`, `raw equal: True`, `diff count: 0`.
  - Dynamic deps on both: `linux-vdso.so.1`, `libm.so.6`, `libc.so.6`, `/lib64/ld-linux-x86-64.so.2`.
  - Web `u_min` & `u_full`: `111 B` each, SHA-256 `a594dafcdd7eb76cddbd743e45c3de5c32720d1d5a487c2361297df5abc26954`.
- **macOS ARM64 (`otool -L`/`shasum -a 256`):**
  - Native `u_min` & `u_full`: `33,528 B` each, SHA-256 `a253dade518863ec0b883d78ce453a01603f7caa639e6ef73995a66cfd602624`, `len_eq: True`, `raw_eq: True`, `diff_bytes: 0`.
  - Dynamic deps on both: `/usr/lib/libSystem.B.dylib`.
  - Web `u_min` & `u_full`: `111 B` each, SHA-256 `a594dafcdd7eb76cddbd743e45c3de5c32720d1d5a487c2361297df5abc26954`.
- **Note on earlier macOS ad-hoc codesign variance:** when comparing two differently named outputs (`hello` vs `unused_replay`), only `LC_UUID` and the ad-hoc codesign `Identifier` string length differed (`8 B`). When both packages share the package name `pure`, both macOS and Linux artifacts are bit-for-bit identical with zero diff bytes.

### Examples Web Wasm Sweep (macOS `f5aa82a6`)

```text
01_hello_math: 1140 B
02_particle_arena: 6842 B
03_audio_synth: 13343 B
04_landing_flight: build-err (multi-file/non-standalone-lib example)
05_web_physics_lib: 1548 B
06_indexed_mesh: 1626 B
07_cpu_gpu: 149 B
v007_single_file_server: 101 B
```

## Residual Section Breakdown

### Linux x86-64 `hello` (`4,816 B`, `readelf -S -W`)

```bash
readelf -S -W /tmp/b01_meas/p_hello/hello
readelf -d /tmp/b01_meas/p_hello/hello | grep NEEDED
```

| Section / Structure | File Offset | Size (B) | Explanation |
|---|---:|---:|---|
| ELF header + program headers | `0x000..0x2a8` | `680` | Mandatory ELF64 header (`64 B`) and `PT_*` segment headers |
| `.interp` | `0x2a8..0x2c4` | `28` | Dynamic loader path `/lib64/ld-linux-x86-64.so.2` |
| `.note.ABI-tag` | `0x2c4..0x2e4` | `32` | Linux ABI version note from CRT |
| `.note.gnu.build-id` | `0x2e4..0x308` | `36` | LLD build-ID note (excluded when normalizing IDs) |
| `.dynsym` | `0x308..0x3c8` | `192` | Dynamic symbols for CRT startup / libc linkage |
| `.gnu.version` | `0x3c8..0x3d8` | `16` | Symbol version indices |
| `.gnu.version_r` | `0x3d8..0x408` | `48` | Required `GLIBC_*` version records |
| `.gnu.hash` | `0x408..0x424` | `28` | Dynamic symbol hash table |
| `.dynstr` | `0x424..0x4c5` | `161` | Dynamic symbol/library string table (`libm.so.6`, `libc.so.6`) |
| Align pad (`.dynstr` -> `.rela.dyn`) | `0x4c5..0x4c8` | `3` | 8-byte alignment |
| `.rela.dyn` | `0x4c8..0x5a0` | `216` | PIE relative / GOT relocations |
| `.rela.plt` | `0x5a0..0x5d0` | `48` | PLT relocation entries |
| `.rodata` | `0x5d0..0x5d4` | `4` | Minimal CRT/program read-only constant |
| `.eh_frame_hdr` | `0x5d4..0x5f0` | `28` | Unwind lookup header from CRT |
| `.eh_frame` | `0x5f0..0x63c` | `76` | Unwind CIE/FDE records from CRT |
| Align pad (`.eh_frame` -> `.text`) | `0x63c..0x640` | `4` | 16-byte alignment |
| `.text` | `0x640..0x757` | `279` | CRT startup (`_start`, `__libc_start_main` trampoline) + `main` returning `0` |
| Align pad (`.text` -> `.init`) | `0x757..0x758` | `1` | 4-byte alignment |
| `.init` | `0x758..0x773` | `27` | CRT init stub |
| Align pad (`.init` -> `.fini`) | `0x773..0x774` | `1` | 4-byte alignment |
| `.fini` | `0x774..0x781` | `13` | CRT fini stub |
| Align pad (`.fini` -> `.plt`) | `0x781..0x790` | `15` | 16-byte alignment |
| `.plt` | `0x790..0x7c0` | `48` | Procedure linkage stubs |
| `.fini_array` | `0x7c0..0x7c8` | `8` | CRT finalizer pointer slot |
| `.init_array` | `0x7c8..0x7d0` | `8` | CRT initializer pointer slot |
| `.dynamic` | `0x7d0..0x980` | `432` | Dynamic linking entries (`NEEDED libc.so.6`, `NEEDED libm.so.6`, relro, etc.) |
| `.got` | `0x980..0x9b0` | `48` | Global offset table (RELRO) |
| `.data` | `0x9b0..0x9b8` | `8` | CRT `__dso_handle` / data slot |
| `.got.plt` | `0x9b8..0x9e0` | `40` | PLT GOT entries |
| `.comment` | `0x9e0..0xa7e` | `158` | Compiler/linker version comment strings |
| `.shstrtab` | `0xa7e..0xb90` | `274` | Section header name strings |
| Section Header Table (29 × 64 B) | `0xb90..0x12d0` | `1,856` | ELF64 section header table |
| **Total** | `0x000..0x12d0` | **`4,816`** | `0` bytes from unused runtime features, packages, GPU, GUI, or replay |

Note: `.relro_padding` (`0x650`), `.tm_clone_table` (`0`), and `.bss` (`1`) are `NOBITS`/zero-sized in the file. `NEEDED: libm.so.6` appears because `crates/slime-llvm/src/driver.rs:895,988` passes `-lm` unconditionally on Linux (tracked as a residual follow-up, not a runtime code leak).

### macOS ARM64 `hello` (`33,528 B`, `size -m`)

```bash
size -m /tmp/b01_mac_meas/n_hello/hello
otool -L /tmp/b01_mac_meas/n_hello/hello
```

- `__PAGEZERO`: 4 GiB virtual (`0 B` on disk).
- `__TEXT` (`16,384 B` file page): header + load commands (`1,088 B`), `__text` (`80 B`), `__stubs` (`12 B`), `__cstring` (`4 B`), `__unwind_info` (`96 B`), plus `15,104 B` mandatory 16 KiB arm64 Mach-O segment alignment padding.
- `__DATA_CONST` (`16,384 B` file page): `__got` (`16 B`), plus `16,368 B` mandatory 16 KiB segment alignment padding.
- `__LINKEDIT` (`760 B` in file): `symtab` (`64 B`), `strtab` (`64 B`), chained fixups / ad-hoc code signature / linkedit metadata (`632 B`).
- Total file size: `16,384 + 16,384 + 760 = 33,528 B` (`15,104 + 16,368 = 31,472 B`, 93.87%, is mandatory 16 KiB arm64 Mach-O alignment padding; only `/usr/lib/libSystem.B.dylib` is linked).

### Cross-Cutting Residual Finding: Shop Native Binary (`libslime_net_ffi.a`)

Per independent swarm investigation (`@perf-investigator` #33), the Linux Shop binary (`413,784 B` stripped / `414,832 B` CI, `447.68 B` headroom under the 1% cap `415,279.68 B`) carries `177,006 B` (42.8%) of `backtrace`/`gimli`/`miniz` plus `69,767 B` of `rust_std_other` because `crates/slime-net/ffi/Cargo.toml:22` compiles with `panic = "unwind"` to support `catch_unwind` around the `10,224 B` `slime-net` parser. B01 intentionally leaves `crates/slime-net/**` untouched because a dedicated parallel builder (`net-ffi-size-builder`) owns that change.

## Applicable Scorecard Rows & Remaining Gaps

- **Selected rows:** `A01`, `A03`, `A08`, `A15`, `A16`, `A17`, `A18`, `A19`, `A38` (with B01 proving zero unused-feature leakage, safe specialization dedup, reachable trap messages, and selective runtime staging; B05 runs the full A38 bar and 0.0.10-vs-0.1.0 app comparisons).
- **Remaining gaps / follow-ups (explicitly open, not hidden):**
  1. `crates/slime-llvm/src/driver.rs:895,988` unconditionally passes `-lm` on Linux (adds `NEEDED: libm.so.6` metadata entry even when unused).
  2. `tools/release_size.mjs` pre-existing failure at line 63 (`unreported output: .slime-native` directory created by `slime build`); out of B01 scope (B05 / script fix).
  3. `examples/04_landing_flight.slime` fails standalone `--lib --target web` build (`build-err`).
  4. Shop `libslime_net_ffi.a` unwind bloat (`177,006 B` `backtrace`/`gimli`/`miniz`) is owned by `net-ffi-size-builder` (addressed in parallel PR #62).
  5. Lift `visit_intrinsic_func_ids_mut` from `crates/slime-lower/src/calls/specialize.rs` into `Function::visit_func_ids_mut` (`crates/slime-mir/src/ops/function.rs`) once `L01` unlocks `function.rs`, so `remap_function_ids` / `has_allowed_func_ids` / `references_any_func` share the single intrinsic walker.
  6. Full 50-sample + every-app cross-target matrix and 0.0.10 size deltas belong to **B05** (`docs/v0.1.0/work/B01.md:30`).
