# D07 · Let types clean up after themselves

## Summary

Added user-written deterministic type cleanup (`impl Drop for T { fn drop(mut self) [uses { ... }] { ... } }`) across syntax, type/effect/contract checking, MIR ownership/lowering, `slime-lower`, `slime-vm`, and `slime-cli` incremental native reuse, plus the tracked L05 review `#332` fix rejecting non-linear double-moves through `errdefer`.

- **Branch:** `v0.1.0/work/D07-let-types-clean-up-after-themselves`
- **Base:** `origin/v0.1.0/integration` (`9b0c4cab` initial; cleanly merged through `3782d51a` incl. `G06`, `D04`, `D05`)
- **Zero-cost when unused:** O(1) early returns in `slime-check::cleanup` and `slime-mir::cleanup` emit zero glue functions, blocks, or instructions when a module declares no `impl Drop`.
- **Host / toolchain (macOS ARM64):** `Darwin 27.3.0 arm64`, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Apple clang version 21.0.0 (clang-2100.5.3.3)`, Node `v26.15.1`
- **Host / toolchain (Linux x86-64, `boat.dev` `--from slime-v010-base`):** `Linux 7.0.0-44-generic x86_64`, `Ubuntu clang version 23.1.8`, `rustc 1.101.0 (4fe83d837 2026-12-22)`

## Commits

- `60809331` — failing-first proof tests (`crates/slime-check/tests/d07_cleanup_proof.rs`) on baseline `9b0c4cab`
- `f8a82541` — Phase 1 syntax, semantic validation, move-out/destructure refusal, effect/suspension/contract propagation, L05 `#332` `errdefer` double-move fix, and initial MIR cleanup module
- `68e07dff` — 3-pass read-only snapshot-before-rewrite ordering in `crates/slime-mir/src/cleanup/mod.rs` preventing double-drop on asserts and self-referential `call_cleanup`
- `6263e379` — Phase 2 `Module::user_drops` registry, `verify_all` lowering, `borrow/places.rs` move-out guard, `shake.rs` liveness, `generic_sharing.rs` layout-dedup protection & `FuncId` remapping, `generic_structs.rs` generic `impl<T> Drop` monomorphization, `t10.rs` `Shared<Guard>`/`Box<dyn Trait>` drop wiring, `TableRetainMut` lowering for `Table<Guard>`, glue capability propagation (incl. `__t10_drop_*`), `slime-vm` `call_cleanup` unwinding on callee & worker-task traps, and cross-backend E2E suite (`crates/slime-lower/tests/d07_user_drop_e2e.rs`)
- `51e07350` — `#[derive(Hash)]` on `DropRegistry`, hash `user_drops` in `crates/slime-cli/src/native_reuse.rs`, and `clippy::type_complexity` type aliases in `crates/slime-mir/src/cleanup/mod.rs`
- `cbed23eb` — Round 2 root-cause fixes for all 8 independent review defects + regression tests
- `1394fdd6` — Merge `origin/v0.1.0/integration` (`ecfcb32e`, incl. `G06`)
- `9500bcd4` — Round 2 clippy & evidence commit (clean `unnecessary_cast` and `int_plus_one` lints + Round 2 evidence)
- `de3065ce` — Round 3 root-cause fix for partial-move field reinitialization (`drop_places_for_projected_dst` in `crates/slime-mir/src/borrow/{drops,checks}.rs` + `d07_round3_partial_move_field_reinit_straight_cond_call_and_nested`)

## Round 3 Review Fix

Fixed the remaining Round 2 defect across straight-line, call-destination, conditional, and nested partial-move field reinitializations:

- **Root cause (`crates/slime-mir/src/borrow/checks.rs`):** both `Terminator::Call` and `Statement::Assign` projected-destination cleanup previously inserted `Drop(dst)` unconditionally without consulting `state.moves.get(dst.local.index())`, causing VM `invalid projection step`, Cranelift JIT `UninitializedRead`, and LLVM invoking `Drop::drop` on already-moved zeroed fields (`id = 0`).
- **Fix (`crates/slime-mir/src/borrow/{drops,checks}.rs`):** added `drop_places_for_projected_dst`, which returns only currently initialized sub-places (`Init`/`PartialUnknown` -> `dst`, `Uninit`/`Moved`/`MaybeMoved` -> empty, `PartialMoved` -> `collect_live_drop_places` for static paths and static-prefix guard for dynamic projections). On conditional joins (`if flag { consume(take p.a); } p.a = ...`), `borrow/drops.rs` edge drops already destroy `p.a` on the non-moving predecessor edge, so neither branch leaks or double-drops.

### Round 3 macOS ARM64 (`rustc 1.100.1`, `Apple clang 21.0.0`, `node v26.15.1`)

```bash
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked -p slime-mir
cargo test --locked -p slime-lower --test d07_user_drop_e2e --test e2e --test d01_collections --test scoped_collections --test task_borrow_failure
cargo test --locked -p slime-llvm --test differential
cargo test --locked -p slime-cranelift --lib
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration...HEAD
```

- Round 3 batch total (`de3065ce`): **270 passed; 0 failed across 35 suites** (incl. `slime-mir` all suites + `d07_cleanup_proof` **4/4**, `slime-lower::d07_user_drop_e2e` **16/16** across VM64/VM32/JIT `with_verify(true)`/LLVM `-O0`/`-O3`/Wasm32 Node.js, `d01_collections` **23/23**, `e2e` **17/17**, `scoped_collections` **9/9**, `task_borrow_failure` **8/8**, `slime-llvm::differential` **15/15**, `slime-cranelift --lib` **19/19**).
- Post-merge (`3782d51a`, incl. `D04` & `D05`) local checks: `slime-check::d07_cleanup_proof` **5/5**, `slime-lower::d07_user_drop_e2e` **16/16**, `cargo clippy --locked --workspace --all-targets -- -D warnings` **0 warnings**, `check_docs_codeblocks.sh` **95/95**, `swarm.py verify --against origin/v0.1.0/integration` **clean**, `git diff --check` **clean**.

### Round 3 Linux x86-64 & Sanitizers (`boat.dev --from slime-v010-base`, sandbox deleted)

```bash
cargo test --locked -p slime-check --test d07_cleanup_proof
cargo test --locked -p slime-mir --test d07_cleanup_proof
cargo test --locked -p slime-lower --test d07_user_drop_e2e -- --skip d07_wasm32
```

- `slime-check::d07_cleanup_proof`: **5/5 passed**
- `slime-mir::d07_cleanup_proof`: **4/4 passed**
- `slime-lower::d07_user_drop_e2e`: **14/14** native/VM/JIT cases passed (including `d07_round3_partial_move_field_reinit_straight_cond_call_and_nested` VM64/VM32/JIT `with_verify(true)`/LLVM `-O0`/`-O3`; only the embedded Wasm32 link step failed due to `wasm-ld-18` absent on base image, verified on macOS ARM64 Node.js).
- Emitted LLVM IR `reinit` (`18,104 B`, `clang-23` `-O1 -g`): ASan+LSan+UBSan **CLEAN (exit 0)**, TSan **CLEAN (exit 0)**, output `2,3,4,90,12,13,14,91,22,23,24,92,22,23,24,93,32,33,34,94,32,33,34,95,41,42,43,45,44,`.
- Sandbox deleted and confirmed absent (`No sandboxes.`).

## Round 2 Review Fixes

All 8 defects and double-check items returned from Round 1 review were fixed at root cause with regression tests:

1. **`table<Row>` / `columns<Row>` double-drop (`StaleHandle` on Cranelift JIT):** added `skip_collection_drops: bool` to `ensure_glue_fn` / `emit_drop_child` (`crates/slime-mir/src/cleanup/mod.rs`) with `_row` cache key so `TableRetainMut` / `ColumnsWithAt` row callbacks run user destructors without freeing raw nested `Table`/`Columns`/`String` handles that the outer `TableRetainMut(false)` / `Columns` `Statement::Drop` releases once.
2. **`Map.insert` overwrite skipped `Drop::drop`:** in `crates/slime-lower/src/collections/{mod,methods}.rs`, dropped overwritten elements (and user-`Drop` keys) before `set(...)` when `type_has_user_drop` holds; guarded `Statement::TableSetAt` in `crates/slime-llvm/src/ops/stmt.rs` with `!type_has_user_drop` so LLVM never double-frees raw handles already freed by the user drop glue.
3. **Lexical block scope exit delayed user `Drop` until function exit:** added `scope_drop_locals: Vec<(usize, Vec<LocalId>)>` to `BodyCtx` (`crates/slime-lower/src/mir_lower.rs`, `core/bodies.rs`, `calls/specialize.rs`, `t10.rs`, `core/expr.rs`, `patterns/match_lower.rs`, `patterns/control.rs`). User-`Drop` locals route into `scope_drop_locals` instead of `owned_scopes` (preserving path-sensitive conditional/partial moves via `borrow/checks.rs` `StorageDead` lowering), emit `StorageDead` in reverse order on block/match-arm exit (after `defer` cleanups and after materializing any returned local), and emit `StorageDead` for exited inner loop scopes on `break`/`continue`. Wildcard `let _ = Tok(...)` follows Slime's documented block-scope retention rule (`core/expr.rs`).
4. **Non-`assert` VM traps (`div_zero`, `bounds`) leaked live `Drop` locals in the trapping frame:** added `DropRegistry::stmt_trap_cleanup` (`crates/slime-mir/src/cleanup/mod.rs`), `stmt_may_trap` + `RvalueTrapCheck`, coordinate relocation across Pass 3 splits, `FuncId`/owner remapping in `shake.rs` and `generic_sharing.rs`, and trapping-frame lookup at `stmt_idx - 1` in `crates/slime-vm/src/calls/invoke.rs`.
5. **Partial-move `assert` cleanup skipped surviving projected fields:** widened `AssertSite`/`AssertLiveSite`/`SplitKind::Assert` from `LocalId` to full `Place` and removed `.filter(|p| p.is_plain_local())` in `crates/slime-mir/src/cleanup/mod.rs`.
6. **`is_drop_trait_name` hijacked user traits ending in `__Drop`:** tightened `crates/slime-syntax/src/forms/cleanup/mod.rs` to match canonical `Drop` or package/module-mangled `__pkg_*__Drop` / `__module_*__Drop`.
7. **Specialized `impl Drop for Wrap<i32>` ignored generic arguments:** added uniform distinct-type-parameter validation (`check_drop_target_args` in `crates/slime-check/src/cleanup/mod.rs` returning `E0320`, and `drop_impl_target_def` in `crates/slime-lower/src/core/types.rs` reused by `generic_structs.rs`) so invalid specialized `Drop` impls fail cleanly without polluting `Wrap<String>`.
8. **`slime-check` gaps:** expanded `reject_try_expr` and `scan_hir_expr_drops` (`ArrayRepeat`, `FormatString`, `ComptimeFor`, `Range`, `MapLit`, `EnumShorthand`, `Assert`), made `check_pattern_move_out_ty` recursive across `Binding { subpattern }`, `Tuple`, `Slice`, `Or`, `TupleStruct`, `Struct`, and `EnumShorthand`, and wired `check_cleanup_partial_moves` directly inside `crates/slime-check/src/checker/items.rs` while `self.move_access_exprs` is populated so partial field moves inside `defer`/`errdefer` fail with `E0407` in `slime-check`.

**Double-checks completed:**
- Expanded `propagate_glue_capabilities` in `crates/slime-mir/src/cleanup/mod.rs` to include `ColumnsRetainMut`, `TablePairMut`, and `TableForEachPairMut`.
- Verified `crates/slime-cranelift/src/lower.rs` (`emit_table_action_at` zeroes handles before `DropTable`/`DropColumns`/`DropHeapPtr`) and `crates/slime-llvm/src/calls/task_failure.rs` against `call_cleanup`; added `d07_round2_non_assert_traps_partial_assert_and_callee_string_drop` proving a `Holder { id, s: String }` live across a trapping callee drops LIFO once on VM and Cranelift JIT (`with_verify(true)`).
- Confirmed `x = pass_through(take x)` self-overwrite is intentionally rejected with `E0407` in Slime (distinct from legal conditional moves, partial-and-reinit, and partial-only moves).

## Destruction Order Contract

1. For a value of type `T` with user `impl Drop for T`, `Drop::drop(mut self)` runs first before owned children are destroyed.
2. Owned fields of structs and tuples, and the active variant payload of enums, drop in reverse declaration order (LIFO).
3. Fixed-size arrays `[T; N]` drop elements in reverse index order (`N - 1` down to `0`).
4. Generational tables (`table<T>`, `Vec<T>`) drop live rows in increasing index order (`0..len`, via `Statement::TableRetainMut` returning `false` before releasing storage); `columns<T>` drop rows in increasing index order (`0..len`, via `Statement::ColumnsWithAt`).
5. Locals leaving scope drop in reverse declaration order on normal exit, early `return`, `Err`/`?`, `break`, `continue`, overwrite, and conditional moves. `defer` and `errdefer` run LIFO before enclosing scope locals are destroyed.
6. Moving out of a value whose nominal type directly implements `Drop` (including nested field/index/downcast projections and destructuring `let`/`match`) is forbidden (`E0320` in `slime-check`, `E_MOVE_OUT_OF_DROP` in `slime-mir`). Moving fields individually out of a non-`Drop` wrapper struct (`Pair { a: Inner, b: Inner }`) remains permitted and drops only remaining live fields.
7. Direct `.drop()` calls, duplicate `impl Drop for T` (`E0317`), `@copy`/`@params`/`@linear` + `Drop` (`E0320`), extra/missing methods, method generics, receiver other than `mut self`, non-`()` return, and `?` escaping `fn drop` are rejected.
8. Cleanup effects propagate into caller inference, `@real_time`/`@may_park` suspension checks, `E0315` capability checks (respecting `Provide` scopes), MIR `needs` sets on synthesized `__slime_user_drop_*` / `__t10_drop_*` glue, and contract summaries (`cleanup:<Type>::drop`).

## Bugs Caught and Fixed During E2E Proof

1. **`generic_sharing.rs` layout deduplication conflated `Drop` and non-`Drop` structs** (`FileGuard` merged with `Inner`, `Outer` merged with `Pair`). Fixed by adding `module.user_drops.struct_drops.keys()` to `protected`.
2. **Synthesized drop glue lacked callee capabilities** (`E_MISSING_CAPABILITY` on `__slime_user_drop_*` calling `Console` destructors). Fixed via fixed-point `propagate_glue_capabilities` over synthesized glue functions and `__t10_drop_*`.
3. **`TableHandleAt` + `TableGetMut` in collection drop loop failed on Cranelift `host.buffers` (`StaleHandle`) and LLVM multi-column SoA struct tables (`E0426`).** Replaced with `Statement::TableRetainMut` (`BackendSupportMatrix::ALL`), which handles both contiguous buffers and SoA tables in `0..len` order across VM, Cranelift JIT, LLVM native, and Wasm32.
4. **`slime-vm` did not execute `call_cleanup` when unwinding callee or worker-task traps** (only `slime-cranelift` and `slime-llvm` did). Added `Vm::run_call_cleanups_down_to` in `crates/slime-vm/src/calls/invoke.rs` and wired it into `run_nested_call` and `crates/slime-vm/src/conc/scheduler.rs`.
5. **Generic `impl<T> Drop` and `Shared<Guard>`/`Box<dyn Trait>`** were not registered/lowered at monomorphization time. Wired `maybe_register_generic_drop` in `crates/slime-lower/src/generic_structs.rs` and `type_has_user_drop` delegation in `crates/slime-lower/src/t10.rs`.
6. **`crates/slime-cli/src/native_reuse.rs` exhaustive `Module` pattern** needed `user_drops` included in incremental cache hashing. Derived `Hash` on `DropRegistry` and hashed `user_drops`.

## Failing-First Proof (Baseline `9b0c4cab`)

```bash
cargo test --locked -p slime-check --test d07_cleanup_proof
```

Observed on baseline (`60809331`): `1 passed; 3 failed`:
- `d07_controls_pass_on_baseline` — ok
- `d07_nonlinear_errdefer_double_move_rejected` — failed (got `[]`)
- `d07_user_drop_safety_rules` — failed (got `[]`)
- `d07_user_drop_effects_and_contracts` — failed (`E0315: method drop ... requires capability Fs not declared by trait Drop`)

## Verification Commands and Observed Results

### Round 2 macOS ARM64 (`rustc 1.100.1`, `Apple clang 21.0.0`, `node v26.15.1`)

```bash
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked -p slime-syntax -p slime-check -p slime-mir -p slime-vm --no-fail-fast
cargo test --locked -p slime-lower --test d07_user_drop_e2e --test e2e --test expressive_v04 --test task_borrow_failure --test scoped_collections --test d01_collections --test columns_gpu --no-fail-fast
cargo test --locked -p slime-cranelift --lib --no-fail-fast
cargo test --locked -p slime-tasks
cargo test --locked -p slime-llvm --test differential
cargo test --locked -p slime-cli --bin slime native_reuse
```

- Regression batch total (merged tree `1394fdd6`): **755 passed; 0 failed across 117 test suites** (incl. `slime-check::d07_cleanup_proof` **5/5**, `slime-mir::d07_cleanup_proof` **4/4**, `slime-lower::d07_user_drop_e2e` **15/15** with `JitOptions::default().with_verify(true)`, `d01_collections` **23/23**, `e2e` **17/17**, `expressive_v04` **6/6**, `scoped_collections` **9/9**, `task_borrow_failure` **8/8**, `columns_gpu` **1/1**, `slime-cranelift --lib` **19/19**, `slime-llvm::differential` **15/15**, `slime-cli --bin slime native_reuse` **1/1**).
- Round 2 tests added:
  - `slime-check::d07_cleanup_proof::d07_round2_trait_name_generic_drop_and_check_gaps`
  - `slime-lower::d07_user_drop_e2e::d07_round2_table_and_columns_with_string_and_drop`
  - `slime-lower::d07_user_drop_e2e::d07_round2_map_insert_overwrite_and_clear`
  - `slime-lower::d07_user_drop_e2e::d07_round2_lexical_block_scope_drops`
  - `slime-lower::d07_user_drop_e2e::d07_round2_non_assert_traps_partial_assert_and_callee_string_drop`

### Round 2 Linux x86-64 & Sanitizers (`boat.dev --from slime-v010-base`, sandbox deleted)

```bash
cargo test --locked -p slime-check --test d07_cleanup_proof
cargo test --locked -p slime-mir --test d07_cleanup_proof
cargo test --locked -p slime-lower --test d07_user_drop_e2e -- --skip d07_wasm32
```

- `slime-check::d07_cleanup_proof`: **5/5 passed**
- `slime-mir::d07_cleanup_proof`: **4/4 passed**
- `slime-lower::d07_user_drop_e2e`: **14/14 passed** (skipped `d07_wasm32` — base image provides `/usr/bin/wasm-ld-23`, not `wasm-ld-18`; Wasm32 Node.js passed on macOS ARM64).
- Round 2 emitted LLVM IR (`clang-23` `-O1 -g`, ASan+LSan+UBSan and TSan):
  - `tbl_col_str` (`119,420 B` IR, `glue_hits=23`): ASan+LSan+UBSan **CLEAN**, TSan **CLEAN**, output `1,2,90,3,4,91,50,5,`
  - `map_ow` (`344,577 B` IR, `glue_hits=20`): ASan+LSan+UBSan **CLEAN**, TSan **CLEAN**, output `3,5,4,90,13,15,14,91,`
  - `scopes` (`80,415 B` IR, `glue_hits=38`): ASan+LSan+UBSan **CLEAN**, TSan **CLEAN**, output `2,8,1,90,7,3,91,43,42,41,98,92,93,40,4,6,5,94,20,21,95,31,30,96,97,32,11,9,`
  - `shared_and_str` (`26,574 B` IR, `glue_hits=2`): ASan+LSan+UBSan **CLEAN**, TSan **CLEAN**, output `1,2,42,`
- Sandbox deleted and confirmed absent (`No sandboxes.`).

- Round 2 final quality gates (after fixing 2 `clippy::unnecessary_cast` and 2 `clippy::int_plus_one` lints):
  - `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, exit 0**
  - `slime-check::d07_cleanup_proof`: **5/5 passed**
  - `slime-lower::d07_user_drop_e2e`: **15/15 passed**
  - `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks**
  - `swarm.py verify --against origin/v0.1.0/integration`: **clean**
  - `git diff --check origin/v0.1.0/integration...HEAD`: **clean**

### Round 1 Baseline macOS ARM64 (`rustc 1.100.1`, `Apple clang 21.0.0`, `node v26.15.1`)

```bash
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked -p slime-syntax -p slime-check -p slime-mir -p slime-vm --no-fail-fast
cargo test --locked -p slime-lower --test d07_user_drop_e2e --test e2e --test expressive_v04 --test task_borrow_failure --test scoped_collections --test d01_collections --test columns_gpu --no-fail-fast
cargo test --locked -p slime-cranelift --lib --no-fail-fast
cargo test --locked -p slime-tasks --test tasks_suite --test s01_runtime --test s01_reference --no-fail-fast
cargo test --locked -p slime-llvm --test differential
cargo test --locked -p slime-cli --bin slime native_reuse
```

- Regression batch total: **694 passed; 0 failed** (incl. `slime-check::d07_cleanup_proof` **4/4**, `slime-mir::d07_cleanup_proof` **4/4**, `slime-lower::d07_user_drop_e2e` **11/11**, `d01_collections` **23/23**, `e2e` **17/17**, `expressive_v04` **6/6**, `scoped_collections` **9/9**, `task_borrow_failure` **8/8**, `columns_gpu` **1/1**, `slime-cranelift --lib` **19/19**, `s01_reference` **14/14**, `s01_runtime` **5/5**, `tasks_suite` **10/10**).
- `slime-llvm::differential`: **15/15 passed**.
- `slime-cli --bin slime native_reuse`: **1/1 passed**.
- `d07_user_drop_e2e` covers:
  1. `d07_zero_cost_when_no_user_drop` (empty `user_drops`, zero `__slime_user_drop_*` fns)
  2. `d07_lifo_scope_return_err_try_break_continue_overwrite` (VM64, VM32, Cranelift JIT, LLVM `-O0`, LLVM `-O3`)
  3. `d07_resource_guards_and_ordering_and_partial_move` — file, lock, tx commit/rollback, GPU buffer, arena, `Outer` vs field order, `Pair` partial move (VM64, VM32, Cranelift JIT, LLVM `-O0`, LLVM `-O3`)
  4. `d07_enum_array_and_vec_of_drop_guards` (VM64, VM32, Cranelift JIT, LLVM `-O0`, LLVM `-O3`)
  5. `d07_trap_survival_runs_cleanups_lifo` (VM, Cranelift JIT)
  6. `d07_wasm32_and_forced_early_exits_at_every_point` — `exit_at = 0..=6` across file, lock, tx commit/rollback, GPU buffer, arena (VM64, VM32, Cranelift JIT, Wasm32 Node.js)
  7. `d07_generic_drop_struct_and_enum` — `Wrap<i32>`, `Wrap<Guard>`, `MaybeBox<Guard>`, `MaybeBox<i32>` (VM64, VM32, Cranelift JIT, LLVM `-O0`, LLVM `-O3`)
  8. `d07_defer_errdefer_and_drop_order` (VM64, VM32, Cranelift JIT, LLVM `-O0`, LLVM `-O3`)
  9. `d07_vec_clear_pop_and_table_drop` (VM64, VM32, Cranelift JIT, LLVM `-O0`, LLVM `-O3`)
  10. `d07_shared_guard_drops_once_on_last_release` (VM64, VM32, Cranelift JIT, LLVM `-O0`, LLVM `-O3`)
  11. `d07_callee_trap_and_task_cancellation_cleanup` (VM, Cranelift JIT)

### Final Quality Gates

```bash
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration..HEAD
```

- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, exit 0**
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`)
- `swarm.py verify --against origin/v0.1.0/integration`: **clean** (`Nothing was dropped or reworded`, `177 work orders, 45 gates, 28 inherited tickets`)
- `git diff --check`: **clean**

### Linux x86-64 & Sanitizers (`boat.dev --from slime-v010-base`, sandbox deleted)

```bash
cargo test --locked -p slime-check --test d07_cleanup_proof
cargo test --locked -p slime-mir --test d07_cleanup_proof
cargo test --locked -p slime-lower --test d07_user_drop_e2e
```

- `slime-check::d07_cleanup_proof`: **4/4 passed**
- `slime-mir::d07_cleanup_proof`: **4/4 passed**
- `slime-lower::d07_user_drop_e2e`: **10/11 passed** on Linux x86-64 (VM64, VM32, Cranelift JIT, LLVM `-O0`, LLVM `-O3`). Only `d07_wasm32_and_forced_early_exits_at_every_point` failed because the base image provides `/usr/bin/wasm-ld-23` rather than `wasm-ld-18` (Wasm32 Node.js passed on macOS ARM64 above).

```bash
slime build "$f.slime" --emit-llvm -o "/tmp/d07_san/$f"
clang -O1 -g -fsanitize=address,undefined -fno-omit-frame-pointer -Wno-override-module \
    "/tmp/d07_san/${f}_entry.ll" /tmp/d07_san/shim.c -lm -o "/tmp/d07_san/${f}_asan"
ASAN_OPTIONS=detect_leaks=1:halt_on_error=1 UBSAN_OPTIONS=print_stacktrace=1:halt_on_error=1 \
    "/tmp/d07_san/${f}_asan"
clang -O1 -g -fsanitize=thread -fno-omit-frame-pointer -Wno-override-module \
    "/tmp/d07_san/${f}_entry.ll" /tmp/d07_san/shim.c -lm -o "/tmp/d07_san/${f}_tsan"
TSAN_OPTIONS=halt_on_error=1 "/tmp/d07_san/${f}_tsan"
```

- `d07_paths` (`17,978 B` LLVM IR): ASan+LSan+UBSan **CLEAN (exit 0)**, TSan **CLEAN (exit 0)**, output `2,1,3,1,4,2,1,4,10,11,12,20,2100,21,20,21`
- `d07_resources` (`21,467 B` LLVM IR): ASan+LSan+UBSan **CLEAN (exit 0)**, TSan **CLEAN (exit 0)**, output `505,404,302,201,103,505,404,352,201,103,30,3,4,99,2,1`
- `d07_complex` (`73,693 B` LLVM IR — `defer`/`errdefer`, generic `Wrap<T>`/`MaybeBox<T>`, `Vec<Guard>` `.pop()`/`.clear()`, `table<Guard>`, `Shared<Guard>`): ASan+LSan+UBSan **CLEAN (exit 0)**, TSan **CLEAN (exit 0)**, output `10,2,1,20,10,2,1,11,10,99,42,30,31,12,200,200,8,102,7,101`
- `d07_plain` (`5,229 B` LLVM IR, no `impl Drop`): `grep -c __slime_user_drop_` = **`0`** (zero emitted drop glue).
- Sandbox deleted and confirmed absent from `boat list`.

## Performance, Binary Size, and Zero-Cost Guard (Round 1 Baseline Reference)

Paired equal-length-path (`43` chars each) release comparison against `e7788147` (Round 1 reference; Round 2/3 touched zero hot paths for non-`Drop` code; no `SLIME_PERF_OVERRIDE`; `tools/ci_perf_baseline.json` untouched):

```bash
cargo build --locked --release -p slime-cli
python3 tools/ci_perf_guard.py \
    --slime target/release/slime \
    --baseline /tmp/d07_perf_base.json \
    --out /tmp/d07_perf_merged.json \
    --max-growth-pct 2
```

Result: **`ci_perf_guard: OK`**

| Metric | Baseline (`e7788147`) | D07 merged (`1761eb39`) | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` | `31,924,440 B` | `32,099,800 B` | `+175,360 B` (`+0.549%`, includes `G03`) |
| `hello.binary_bytes` | `33,528 B` | `33,528 B` | `+0 B` (`0.00%`) |
| `dispatch.binary_bytes` | `138,712 B` | `138,712 B` | `+0 B` (`0.00%`) |
| `shop.binary_bytes` | `172,312 B` | `172,312 B` | `+0 B` (`0.00%`) |
| `order_service.binary_bytes` | `290,072 B` | `290,072 B` | `+0 B` (`0.00%`) |
| `hello.cache_bytes` | `0 B` | `0 B` | `+0 B` |
| `dispatch.cache_bytes` | `29,033 B` | `29,033 B` | `+0 B` |
| `order_service.cache_bytes` | `158,364 B` | `158,364 B` | `+0 B` |
| `shop.cache_bytes` | `45,053 B` | `45,058 B` | `+5 B` (identical `object_bytes` across `unit0..unit7`) |
| `hello.check_ms` / `release_build_ms` | `39.54` / `764.46` | `5.98` / `280.66` | faster |
| `dispatch.check_ms` / `release_build_ms` | `27.85` / `3029.47` | `15.87` / `959.13` | faster |
| `shop.check_ms` / `release_build_ms` | `20.87` / `2110.95` | `18.06` / `929.20` | faster |
| `order_service.check_ms` / `release_build_ms` | `44.18` / `3263.96` | `29.75` / `1906.55` | faster |

## Disclosed Risks and Open Notes

- **Pre-existing non-user-`Drop` field order:** `crates/slime-llvm/src/ops/stmt.rs` and `crates/slime-cranelift/src/patterns/aggregates.rs` drop raw non-user-`Drop` structs containing owned collections in declaration order, whereas user-`Drop` glue (`crates/slime-mir/src/cleanup/mod.rs`) and `borrow/drops.rs` drop fields in reverse declaration order (matching `docs/spec/02-memory-and-tables.md`).
- **HIR-only contract scan for untyped `MethodCall` returns:** `scan_hir_expr_drops` in `crates/slime-check/src/cleanup/mod.rs` scans annotated `let` types, struct literals, and direct function call returns; untyped `let g = Foo.new()` method-call returns are still checked by `check_body_drop_rules` (with full `expr_types`) for `E0315`/`E0320`.
- **Native LLVM trap unwinding & Windows/Linux-ARM64:** Trap survival (`assert !fail`, callee trap, task cancellation) was verified on VM and Cranelift JIT; native LLVM aborts via `__slime_trap` rather than unwinding user code. Windows MSVC, Linux ARM64, and live GPU hardware runs were not executed in this order.
- **Linux x86-64 Wasm32 link:** `d07_wasm32_and_forced_early_exits_at_every_point` passed on macOS ARM64 Node.js; Linux `boat.dev` base image lacked `wasm-ld-18` (only `wasm-ld-23` present).
- **Spec doc untouched:** `docs/spec/02-memory-and-tables.md` was left untouched; destruction order is documented in `crates/slime-mir/src/cleanup/mod.rs` and this evidence file.
