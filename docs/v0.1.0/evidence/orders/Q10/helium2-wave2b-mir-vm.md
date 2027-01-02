# Helium 2 Wave 2B Slice 4 — `slime-{hir,check,lower,mir,vm,verify}`

- **Branch:** `v0.1.0/fix/helium2-wave2b-mir-vm`
- **Base commit:** `0b3658dde9ca910b6639f68851161229f3941d93` (`origin/v0.1.0/fix/helium-v2-staging`)
- **Machine:** `Darwin 27.3.0 arm64` (macOS Apple Silicon)
- **Tools:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, LLVM/Clang/LLD 23, `Z3 version 5.5.0 - 64 bit`
- **Owned paths:** `crates/slime-hir/`, `crates/slime-check/`, `crates/slime-lower/`, `crates/slime-mir/`, `crates/slime-vm/`, `crates/slime-verify/`, and this evidence file. Zero `Cargo.lock` or external dependency edits.

## Deliverables & Root-Cause Fixes

### 1. P1 · M02 — Autodiff Soundness & Coverage (`crates/slime-mir/src/autodiff/`)
- **Removed silent `0.0` derivative fallback** in `forward.rs` and `reverse.rs`: audited all `MirIntrinsic` variants (`FAsinF32`, `FAsinF64`, `FAcosF32`, `FAcosF64` are the only math intrinsics, all already implemented in `derivatives.rs`); all other intrinsics now fail closed with `E_AD_UNSUPPORTED_OP`.
- **Differentiable enum payloads** (`types.rs`, `forward.rs`, `reverse/borrow.rs`, `reverse/emit.rs`, `reverse/general.rs`, `reverse/checkpoint_borrow.rs`):
  - Added `TangentEnumLayout` and `TangentMap.enums` with recursive-enum rejection (`E_AD_UNSUPPORTED_TYPE`).
  - Preferred unit variants in `enum_zero_variant` / `emit_zero_value`.
  - Refactored `emit_tangent_add` and `emit_accum_into` to take `&mut EmitCtx<'_>` so tag-checked enum branching advances `ctx.cur_bb` to the merge block instead of leaving orphaned blocks.
  - Wired `Projection::Downcast(variant)` in `tangent_place`, `adj_place`, and `project_borrow_place`, plus `AggregateKind::Enum` in forward and reverse emitters (guarded by `EnumTag == variant` with explicit zeroing in the `else` arm when `is_zero` was set).
- **Borrowed `Ref`/`Slice` loops under `MemoryBudget::Bytes(_)`** (`reverse.rs`):
  - `promote_mut_ref_params`: promotes non-escaping fixed-size `&mut T` parameters mutated inside loops to value locals snapshotted in checkpoint `live_state` (charged at exact ABI bytes), with `*p -> shadow` entry snapshot and `*p = shadow` exit write-back outside all loops (propagates caller incoming cotangents automatically).
  - `write_only_mut_slices_in_loop`: permits idempotent element-indexed writes to `&mut [T]` parameters that are never read (ignoring `Rvalue::Len`), aliased, borrowed, or passed to calls inside the loop body. Read-and-write mutable slice loops (`s[i] = s[i] * x`) still fail closed with `E_AD_BUDGET_EXCEEDED`, and existing cross-block / move-alias escape tests in `m02_autodiff.rs` remain rejected.
- **Before (proof-first run of `helium2_m02_autodiff`):** `0 passed; 5 failed` (silent `0.0` on `MirIntrinsic::HeapBytes`, enum returned `0`/`Unit`, `&mut` ref loop errored `E_AD_BUDGET_EXCEEDED`, write-only slice test fixture had `U64` vs `U32` `Len` mismatch corrected in test).
- **After:** `helium2_m02_autodiff` `7/7`, `m02_autodiff` `9/9`, `m02_review_adversarial` `4/4`, `helium_review_m02_vec_mat` `3/3`, `m02_scalar_storage` `1/1`.

### 2. P1 · G09 — Compute Recovery Checkpoints (`crates/slime-vm/src/compute_recovery.rs`)
- Replaced the `Map`/`Zip`-only guard in `Checkpoint::new` and extended `issue`, `complete`, `finish_scalar`, `publish`, `saved`, `uniforms`, `kernel`, and new `accumulator()` to support `GraphOp::Filter`, `GraphOp::Reduce`, `GraphOp::PrefixScan` (inclusive/exclusive), and `GraphOp::Scatter` (`Sum`, `KeepFirst`, `KeepLast`, `Min`, `Max`, `ErrorOnDuplicate`, `OutOfBounds`).
- Reuses `compute_graph::apply_scan_op` and shared `apply_scatter_entry` so overflow policies, custom operators, conflicts, and global trap element indices match `execute_compute_graph` bit-for-bit.
- Added exact logical checkpoint byte accounting (incl. `Filter` keep flags, `Scatter` target + `written` flags, and per-binding `max_buffer_bytes` using `target_len` for `Scatter` and `1` for `Reduce`) and atomic completion validation (`StagePlan` struct avoids tuple complexity).
- **After:** `helium2_g09_recovery` `4/4`, `g09_recovery` `9/9` (incl. `metal::metal_readback_then_lost_submission_resumes_at_first_unsaved_lane`), `g09_review_dynamic` `3/3`.

### 3. P1 · W03 — `ColumnsView.project(...)` Chaining (`crates/slime-check/src/layout/storage.rs`, `crates/slime-lower/`)
- Added `(Ty::ColumnsView { elem, fields: allowed }, "project")` checking in `slime-check`, validating every projected field is present in the outer view (`E0302` otherwise), and recursed in `extract_place_path_and_cols`.
- Tracked `columns_view_origins: HashMap<LocalId, Place>` in `BodyCtx` (`mir_lower.rs`, initialized in `core/bodies.rs` and `calls/specialize.rs`). `lower_columns_project` resolves chained local and inline `.project(...)` calls back to the root `Columns` place (checking mutability and field subset), emitting zero-copy `Rvalue::ColumnsProject` with zero backend edits.
- Extended `Ty::ColumnsView` guards in `core/expr.rs`, `core/expr_ops.rs` (materializing inline views when projecting a field), `calls/direct.rs`, `calls/method.rs`, and `calls/method/place_methods.rs`.
- **Before:** `w03_columns_view_project_chaining_works` failed with `E0211`/`E0310` while `w03_columns_view_project_rejects_dropped_field` passed.
- **After:** `helium2_w03_p07_g01` W03 tests `3/3` (incl. `w03_columns_view_project_chaining_vm_jit_native_parity`: VM == Cranelift JIT == LLVM Native `O0` == `55`), `slime-check` `columns` `6/6`, `slime-lower` `columns_sparse` `6/6`.

### 4. P1 · G01 — `g01_std_56_gpu_sweep` (`crates/slime-hir/`, `crates/slime-lower/`)
- Root cause of all 8 `frontend_err` std modules (`map`, `option`, `result`, `set`, `str`, `vec` failing `E0316`; `cli`, `serde` failing `E0001`/`E0102`): `g01_std_56_gpu_sweep.rs` compiled std files as non-std Edition V05 instead of using std mode and each module's edition.
- Added `slime_hir::std_module_edition` and `slime_lower::compile_std_source_for_target_with_edition`, and updated `tests/g01_std_56_gpu_sweep.rs`.
- **After:**
  `=== SUMMARY: files=57 frontend_err=0 total_fns=1234 check_ok=537 build_ok=537 lower_err=0 naga_err=0 ===` (`106.53s`).

### 5. P1 · P07 — `mod raw` Flattening & `Ptr<Struct>`/`MutPtr<Struct>` Lending (`crates/slime-hir/`, `crates/slime-check/`, `crates/slime-vm/`)
- Added `ModuleScopes::scope_span` and `LowerCtx::extern_fn_symbols`: when distinct file/module scopes in a scoped package collide between `DefKind::Fn` and `DefKind::ExternFn`, the safe wrapper `Fn` stays in `symbols` while the C `ExternFn` stays in `extern_fn_symbols`. Same-scope duplicates still emit `E0210`.
- Added shared `LowerCtx::qualified_value_def` used across `forms/expression/paths.rs` and `forms/expression/mod.rs` (`ExprKind::Field` and `ExprKind::MethodCall` — Slime parses `raw.foo(a, b)` as `MethodCall`, which caught an initial bug where `raw.slime_p07_add` self-resolved to the wrapper `DefId(1)` instead of `ExternFn` `DefId(0)`).
- Added cycle-safe `is_c_lend_type` in `slime-check/src/t13_t14_t20_t21.rs` accepting C-safe `Ty::Named` structs (and slices/arrays/vecs of them) for `Ptr<Struct>` / `MutPtr<Struct>` lending while preserving `E0406` (call-site `mut`), immutable binding errors, and rejection of structs containing managed fields (`string`, refs, etc.).
- Added ABI-layout `extern_value_byte_size`, `encode_extern_value`, and `decode_extern_value` in `slime-vm/src/calls/ffi.rs` using `slime_mir::layout` with `LayoutRule::Abi`.
- **After:** `p07_mod_raw_flattening_and_duplicate_negative_control` PASS, `p07_ptr_and_mut_ptr_struct_lending_and_negative_controls` PASS (real C-ABI Native binary prints `78`, plus `E0406`, immutable binding, and `Bad` struct negative controls), `t13_extern_c_gating_and_mir_lowering` PASS, all `slime-hir` tests PASS.

### 6. P2 · S05/C05 — Parser Trap-Freedom Proofs (`crates/slime-verify/`)
- Added `ExprKind::Loop` and tail `ExprKind::While` lowering via shared `lower_while_stmt` plus `try_lower_let_if_with_return` in `crates/slime-verify/src/ir.rs` so real `std/http.slime:1113` `chunked_ready` lowers soundly without dropping early `return`s from `let d = if ... { ... } else { return true }`.
- Added 6 positive proofs (all `Proved { vacuous_precondition: false, termination_proved: true }`) and 6 negative controls (all `Counterexample`) in `crates/slime-verify/src/targets.rs`:
  - Positive: `parser.http_chunked_step_guarded`, `parser.h3_decode_varint`, `parser.h3_frame_bounds`, `parser.qpack_decode_ric`, `parser.qpack_prefix_int`, `parser.qpack_static_index`.
  - Negative: `control_fail.http_chunked_ready_overflow` (real `std/http.slime:1113`, `FailureKind::Overflow`, symbolic slice witness), `control_fail.http_chunked_step_overflow` (`Overflow`), `control_fail.h3_decode_varint_oob` (`IndexOutOfBounds`), `control_fail.h3_frame_bounds_overflow` (`Overflow`), `control_fail.qpack_decode_ric_overflow` (`Overflow`), `control_fail.qpack_prefix_int_shift_overflow` (`Overflow | ShiftOutOfRange`, inductive reachable invariant with concretely replayed counterexample).
- Note: H3 and QPACK parsers in this repository live in Rust (`crates/slime-net/src/{quic,http3,qpack,hpack}.rs`), not `.slime`, so those targets are inline Slime mirrors citing exact Rust source lines. `std/http.slime` is outside this slice's ownership, so `chunked_ready` is recorded as a real failing control (overflow at `usize::MAX` lengths) paired with the overflow-safe guarded step proof.
- **After:** `c05_verification_suite` `5/5` (`12.40s` total; all targets `<= 10s`), `helium2_c05_parsers` `2/2` (`5.50s`).

## Commands & Results

```sh
cargo test --locked --offline -p slime-lower --test g01_std_56_gpu_sweep -- --nocapture
# files=57 frontend_err=0 total_fns=1234 check_ok=537 build_ok=537 lower_err=0 naga_err=0 (106.53s)

cargo test --locked --offline -p slime-verify --test c05_verification_suite --test helium2_c05_parsers
# c05_verification_suite: 5 passed; 0 failed (12.40s)
# helium2_c05_parsers: 2 passed; 0 failed (5.50s)

cargo test --locked --offline -p slime-vm --test helium2_g09_recovery --test helium2_m02_autodiff --test m02_autodiff --test m02_review_adversarial
# 4/4, 7/7, 9/9, 4/4 passed

cargo test --locked --offline -p slime-vm --test helium_review_m02_vec_mat
# 3/3 passed

cargo test --locked --offline -p slime-check --test columns
# 6/6 passed

cargo test --locked --offline -p slime-lower --test columns_sparse --test g09_recovery --test helium2_w03_p07_g01
# 6/6, 9/9 (incl. live Metal), 6/6 passed

cargo test --locked --offline -p slime-lower --test g09_review_dynamic --test helium2_z01_closures --test helium2_z01_once
# 3/3, 2/2, 4/4 passed

cargo test --locked --offline -p slime-lower --test t11_t12_t13_t14_t20_t21_parity t13_extern_c_gating_and_mir_lowering
# 1/1 passed

cargo test --locked --offline -p slime-mir --test m02_scalar_storage
# 1/1 passed

cargo test --locked --offline -p slime-hir
# all unit & integration tests passed

cargo clippy --locked --offline -p slime-hir -p slime-check -p slime-lower -p slime-mir -p slime-vm -p slime-verify --all-targets -- -D warnings
# exit 0 (0 warnings, 0 errors)
```

## Round 2 Fixes (`#488`)

Merged verbatim blind review tests from `origin/v0.1.0/review/helium2-wave2b-mir-vm` (`a09bd2938637983db98f0afe843cb9058553f7c5`; `crates/slime-vm/tests/test_rev_gamma_blind_m02_g09.rs` and `crates/slime-lower/tests/test_rev_gamma_blind_w03_p07_c05.rs` left completely untouched).

- **Blocker 1 — W03 `columns_view_origins` soundness (`crates/slime-lower/src/mir_lower.rs`, `crates/slime-lower/src/core/types.rs`):**
  - Changed `BodyCtx::columns_view_origins` from `HashMap<LocalId, Place>` to a monotone lattice `HashMap<LocalId, Option<Place>>`.
  - When a `ColumnsView` local receives conflicting backing `Place`s across control-flow paths (or an unknown origin), `BodyCtx::emit` permanently downgrades its entry to `None`.
  - `lower_columns_project` now requires `Some(Some(origin))` and fails closed with `"cannot re-project a columns view without a unique backing columns local"` instead of silently picking the last lowered branch's columns local (`w03_if_else_distinct_backing_columns_project_soundness`).
- **Blocker 2 — M02 non-unit zero-variant check (`crates/slime-mir/src/autodiff/types.rs`):**
  - Replaced the scalar-only (`F32`/`F64`) check in `emit_tangent_add`'s `diff_bb` branch with recursive `emit_bool_all_zero_fields` and `emit_is_tangent_zero` covering `F32`, `F64`, `Vec2`, `Vec3`, `Vec4`, `Mat4`, `Array`, `Tuple`, `Struct`, and `Enum` (conservatively returning `false` for unknown types so non-zero gradients are never dropped).
  - Fixes `m02_enum_non_unit_zero_variant_vec2_reverse_soundness` where `EV::V(Vec2(3.0, 4.0)) + EV::S(5.0)` previously dropped the non-zero `Vec2` payload.
- **Non-blocking hygiene — exhaustive `Rvalue` matching (`crates/slime-mir/src/autodiff/reverse.rs`):**
  - Removed the `_ => true` and `_ => {}` wildcards in `promote_mut_ref_params` by explicitly matching all 37 `Rvalue` variants: `StaticBytes` / `ReadGlobal` stay safe (`true`), and the 9 allocating/mutating `Table*` / `Columns*` / `Alloc` variants fail closed (`false`).

### Round 2 Commands & Results

```sh
git diff --exit-code a09bd293 -- crates/slime-vm/tests/test_rev_gamma_blind_m02_g09.rs crates/slime-lower/tests/test_rev_gamma_blind_w03_p07_c05.rs
# BLIND_TESTS_UNTOUCHED=ok

cargo clippy --locked --offline -p slime-hir -p slime-check -p slime-lower -p slime-mir -p slime-vm -p slime-verify --all-targets -- -D warnings
# CLIPPY_CLEAN=ok (0 warnings, 0 errors)

cargo test --locked --offline -p slime-vm --test test_rev_gamma_blind_m02_g09 --test helium2_m02_autodiff --test m02_autodiff --test m02_review_adversarial --test helium2_g09_recovery --test helium_review_m02_vec_mat
# test_rev_gamma_blind_m02_g09: 9 passed; 0 failed
# helium2_m02_autodiff: 7 passed; 0 failed
# m02_autodiff: 9 passed; 0 failed
# m02_review_adversarial: 4 passed; 0 failed
# helium2_g09_recovery: 4 passed; 0 failed
# helium_review_m02_vec_mat: 3 passed; 0 failed

cargo test --locked --offline -p slime-lower --test test_rev_gamma_blind_w03_p07_c05 --test helium2_w03_p07_g01 --test columns_sparse --test g09_recovery --test helium2_z01_closures --test helium2_z01_once
# test_rev_gamma_blind_w03_p07_c05: 5 passed; 0 failed
# helium2_w03_p07_g01: 6 passed; 0 failed
# columns_sparse: 6 passed; 0 failed
# g09_recovery: 9 passed; 0 failed (incl. live Metal)
# helium2_z01_closures: 2 passed; 0 failed
# helium2_z01_once: 4 passed; 0 failed

cargo test --locked --offline -p slime-check --test columns
# 6 passed; 0 failed

cargo test --locked --offline -p slime-mir --test m02_scalar_storage
# 1 passed; 0 failed
```

Note: `g01_std_56_gpu_sweep` and `slime-verify` suites (`c05_verification_suite`, `helium2_c05_parsers`) were unchanged in Round 2 (Round 1 results above remain current).

## Open Items & Honest Limitations
- **M02:** Loops performing read-and-write mutations on dynamic `&mut [T]` slices (`s[i] = s[i] * x`) remain rejected with `E_AD_BUDGET_EXCEEDED` under `MemoryBudget::Bytes(_)` because unbounded dynamic element aliasing cannot be snapshotted within a fixed byte budget.
- **P07:** Multi-file `mod raw` root-package flattening is verified via `slime_hir::lower_scoped_module` (matching `slime-pkg`'s `linked_source.rs`); `slime-pkg` itself is outside this slice's ownership. Single-file unlinked `mod raw { ... }` (without `ModuleScopes`) continues to treat items as one flat namespace.
- **C05:** `control_fail.http_chunked_ready_overflow` returns a `SymbolicSlice` counterexample (`replay_confirmed = false`, as expected because `u64::MAX` bytes cannot be materialized in RAM). Guarding `std/http.slime:1142-1153` itself is outside this slice's ownership.
- **Platform/size:** Verified on macOS `arm64` only; release compiler binary size/speed delta against `cdc18ee3` was not measured in this slice (debug/test verification only).
