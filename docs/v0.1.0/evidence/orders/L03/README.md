# L03 · Make recursive structures ordinary — Evidence

- **Agent:** `l03-builder`
- **Branch:** `v0.1.0/work/L03-make-recursive-structures-ordinary`
- **Base integration commit:** `e21f1bc2eaa6a3fcd34d3c2595b995b5de5d298d` (includes `B04` `3f142c0a`, `L07` `6f89b044`, `T06` `feee0976`, `L05` `27485e45`, and `Y01` `e21f1bc2`; Round 1 branched from `27485e45b2c7b8d8a1c83612ab609828fb0b2f4c`)
- **Code commits:**
  - `eb06451f` — Phase A: composite `Map`/`Set` keys, Tarjan SCC iterative heap-worklist drop in LLVM, `docs/spec/02-memory-and-tables.md`, `bench/l03/` (5 matched Slime + zero-`unsafe` Rust benchmarks + `run.py`), initial `l03_recursive_structures.rs`
  - `c4f5e997` — iterative VM drop (`dismantle_value`) and non-cloning `step_replace`
  - `4813c218` — Phase B: `Box<T>` exclusive projection and methods, `Weak<T>` across HIR/check/MIR/lower/LLVM/Wasm32/Cranelift/VM, `Rvalue::HandleParts` + `Id<T>` keys in `Map`/`Set`, escaping-handle `E0409`, `table.remove`/`swap_remove`/`set`/`pair_mut`, `match` arm `T10` drop leak fix, `std/graph.slime`, expanded 22-test `l03_recursive_structures.rs`
  - `1fedccec` — test-only update of `crates/slime-stdlib/tests/{source_no_tests,stdlib_check}.rs` (`31 -> 32` modules, `Collections 8 -> 9`, `"graph.slime"`)
  - `13756d9a` — factored `pub(crate) type SharedCell` for `clippy::type_complexity`
  - `a7a893ee` — covered `Ty::Weak` in `crates/slime-check/src/t10.rs` (`interior_mut_inner`, `dyn_trait_inner`, `heap_feature_inner`)
  - `3b4ff8bc` — Round 1 evidence README
  - `2aba8448` — Round 2: fixed all 8 `#350` review defects and expanded `l03_recursive_structures.rs` from 22 to 30 tests (`50 files changed, +1,095 / -176` vs `3b4ff8bc`)
  - `f379d43b` — clean merge of `origin/v0.1.0/integration` (`Y01` `e21f1bc2`, zero conflicts)
  - `5032b955` — Round 2 evidence README (exact `shop.binary_bytes` checkout-path diagnosis)
  - Round 3 commit (see `git log -1`) — borrowed `ColumnData::Generic` in VM `inspect_target_dyn` (`crates/slime-vm/src/patterns/places.rs`) and iteratively dismantled fallback temps to fix `match c.get()` stack overflow on deep `Box<Tree>`, plus `round3_vm_match_deep_box_tree_view` (`30 -> 31` tests)
- **Diff vs `e21f1bc2` (excluding this evidence README):** 95 files changed (Round 3 edits only `crates/slime-vm/src/patterns/places.rs` and `crates/slime-cli/tests/l03_recursive_structures.rs`, both already in the diff)
- **Dependency / lockfile changes:** None (`Cargo.toml` and `Cargo.lock` untouched)
- **Safety / policy:** Zero `unsafe`, zero `trusted` in `std/graph.slime` and `bench/l03/*.slime`, zero `unsafe` in `bench/l03/*.rs`, zero `SLIME_PERF_OVERRIDE`
- **Scorecard rows addressed:** `A01`, `A02`, `A03`, `A04`, `A14`, `A17` (plus inherited Ticket `18`)

## Hosts and Toolchains

### macOS ARM64 (local development & verification)
- Darwin arm64, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, `Python 3.15.3`, `node v26.15.1`
- Dev build env: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`

### Linux x86-64 (disposable `boat.dev` sandbox `--from slime-v010-base --type large`, deleted after run)
- Ubuntu 24.04 x86-64, `rustc 1.101.0`, `clang 23.1.8`
- `bx_8rb2x378` (Round 2 `f379d43b` vs `e21f1bc2`: `l03_recursive_structures` 30/30 passed in `5.27s` and both paired `ci_perf_guard.py` JSON runs finished before a `:+d` float format bug in the inline Python summary; deleted cleanly)
- `bx_y7gbgewx` (Round 1 paired `ci_perf_guard.py` + 30-run interleaved `bench/l03/`, `exit 0`, deleted cleanly)
- `bx_ymx5phwe` (Round 1 Linux `l03_recursive_structures` 22/22 passed in `7.66s` before failing on a typoed `--json-out` flag to `ci_perf_guard.py`; deleted cleanly)

## Summary of Changes

1. **Exclusive projection into `Box<T>` and in-place mutation (zero allocation, no clone):**
   - `crates/slime-check/src/checker/access.rs`: unwraps `Ty::View` / `Ty::MutView` / `Ty::Box` in `check_field_access`.
   - `crates/slime-check/src/calls/methods.rs`: added `Box::{get_mut, replace, set, into_inner}` with exclusivity check, `invalidate_place_views`, and `mark_moved_if_non_copy`.
   - `crates/slime-check/src/views/loans.rs`: added `(Ty::Box(_), "get_mut") => Some(true)` and `(Ty::Box(_), "get") if ret_has_view => Some(false)`.
   - `crates/slime-lower/src/core/expr.rs`: auto-derefs `Box` (`Type::Table` buffer) via `buffer_view` index `0` in `place_for_access`, and unwraps `Ty::Box` in `field_idx_for_ty`.
   - `crates/slime-lower/src/t10.rs`: lowered `Box::{get_mut, replace, set, into_inner}` (returns `Operand::Move` on `get_mut` ref temp; `Swap` + optional `Drop` on `replace`/`set`; moves into a mutable temp + `TableGetAt` + `TableSwapRemove` on `into_inner` so immutable pattern bindings work).
2. **Arenas, generational `Id<T>`, escaping handles, and `std/graph.slime`:**
   - `crates/slime-check/src/layout/aliases.rs`: added `check_escaping_table_handle` at the end of `check_escaping_return` rejecting returning `Id<T>` (direct or wrapped in `Option`/`Tuple`/`Struct`/etc.) from a local `table<T>` with `E0409` unless the owning `table<T>` is returned or passed in as a parameter.
   - `crates/slime-lower/src/calls/method.rs` & `crates/slime-check/src/calls/builtins.rs`:
     - Fixed `table.remove` and `table.swap_remove` to check `TableContains`, read via `TableGet`, remove, and return `Option<T>` (previously returned `Unit`).
     - Added `table.set(id, val) -> bool`.
     - Lowered `table.pair_mut(a, b, cb)` with `BinOp::And` + `Statement::TablePairMut` returning `Option<()>` and trapping `AliasedPairMut` when `a == b`.
   - `std/graph.slime` (registered in `crates/slime-stdlib/src/lib.rs` as Layer 2 `StdLayer::Collections`, zero `trusted`): `GNode`, `GEdge`, `Graph` over `table<GNode>`, `table<GEdge>`, `Id<GNode>`, `Id<GEdge>`, `Set<Id<GNode>>`, `Map<Id<GNode>, i32>`, iterative BFS `reachable_count`, iterative 3-color DFS `has_cycle`, `remove_node`, and inline test block.
3. **Explicit sharing, `Weak<T>`, cycles, and `match` arm `T10` drop fix:**
   - Added `BuiltinSym::Weak` (`slime-hir`), `Ty::Weak` (`slime-check`, incl. `t10.rs` at `a7a893ee`, `generics`, `traits`, `layout/{contracts,cycles,aliases}`, `output/transfer`, `t12`, `t13_t14_t20_t21`, `views/return_loans`, `checker/incremental`).
   - Added `MirIntrinsic::{WeakDowngrade, WeakClone, WeakUpgrade, WeakStrongCount, WeakWeakCount, WeakDrop}` (`slime-mir` ops, semantics, `no_alloc`, `shake`, verify). `WeakUpgrade` returns `u64` (`0` = expired, nonzero = live handle with strong count incremented); `slime-lower/src/t10.rs` constructs `Option<Shared<T>>` using standard MIR branches/aggregates.
   - Upgraded control block layout from `[strong: i64]` to `[strong: i64, weak: i64, payload @ align_up(16, al)]` across LLVM (native atomics/CAS + single-threaded Wasm32; explicit `br label %entry; entry:` for valid phi in native `WeakUpgrade`), Cranelift (`SharedCell` alias), and VM (`SharedCell` alias).
   - `crates/slime-lower/src/patterns/match_lower.rs`: pushes/pops `bc.owned_scopes` per `match` arm (including guard-fail and terminated paths), calls `t10::mark_moved_expr(bc, &arm.body)` before popping when returning a value, and registers non-ref bindings in `bind_pattern_mir` via `t10::track_owned_local`. Fixed `Shared<T>`/`Weak<T>`/`Box<dyn Trait>` refcount leak on `match w.upgrade() { Some(s2) => ... }`.
   - Updated `docs/spec/02-memory-and-tables.md` (removed `"Proposed"` label).
4. **Composite struct/tuple/enum and `Id<T>` keys in `Map<K, V>` and `Set<K>`:**
   - Added `Rvalue::HandleParts(Operand)` returning `(u32, u32, u32)` = `(table_id, slot, gen)` (12 bytes matching `%slime.Handle = type { i32, i32, i32 }` and `HandleValue`) across MIR, verify, shake, borrow/liveness, `slime-wasm/src/mir_format.rs`, LLVM (`rvalue.rs`, `slow_loop.rs`, `table_retain.rs`, `facts/types.rs`), Cranelift, VM, and `slime-cli/{test_plan,codegen_explain}.rs`.
   - Enabled `Ty::Id(_)` in `crates/slime-check/src/collections.rs`, `Type::Handle(_)` in `crates/slime-lower/src/collections/{storage,mod}.rs` (`hash_into`), and `Type::Handle(_)` in `crates/slime-lower/src/patterns/mod.rs` (`require_equal`).
   - Added `|| !is_type_copy(&key_ty)` in `core/types.rs`, `collections/mod.rs`, and `collections/storage.rs` so `Map<NonCopyKey, CopyVal>` uses the 3-tuple split layout.
   - Fixed missing `if method == "get"` in `crates/slime-lower/src/collections/methods.rs` (previously `m.get(k)` on split layouts accidentally ran `erase_index` + `remove_and_drop`).
   - Fixed `enum_tag_is` in `crates/slime-lower/src/numeric/ops.rs` to materialize non-place operands into a temp rather than `unreachable!`.
5. **Iterative deep destruction (bounded stack, including early exits):**
   - `crates/slime-llvm/src/runtime/tables.rs`: Tarjan SCC iterative heap-worklist drop using `__slime_alloc` / `__slime_memcpy` / `__slime_free` (libc-free for Wasm32; returns early with identical IR when `recursive_sccs.is_empty()`).
   - `crates/slime-vm/src/{vm.rs,patterns/value.rs,patterns/places.rs}`: iterative `dismantle_value` and non-cloning `step_replace` (removed unused `step_write`), plus `take_target_value` in `Operand::Move` / `Statement::Drop`.
6. **Raised-bar benchmarks (`bench/l03/`):**
   - Five matched Slime (zero `trusted`) + Rust (zero `unsafe`) programs: `balanced_tree`, `doc_undo`, `lru_cache`, `scene_graph`, `compiler_ir`, plus `bench/l03/run.py`.
7. **Round 2 fixes (`2aba8448`, addressing all 8 `#350` review defects):**
   - **Cross-table `Id<T>` isolation:** Added per-instance `arena_id: u32` on non-buffer `table<T>` across VM (`TableInstance.arena_id`, `vm.next_arena_id`), Cranelift (`iter/{table,columns}.rs`), and LLVM (`@__slime_next_table_id` + `@__slime_alloc_table_id` inside `crates/slime-llvm/src/runtime/tables.rs` with zero edits to `ops/module.rs`; native `atomicrmw add`, Wasm32 single-threaded load/add/store). Preserves Slime's `None`/`false`/`None` rejection contract while keeping both keys distinct in `Map<Id<T>, V>`.
   - **No UAF / double-free on non-`Copy` take:** Added `Statement::TableTake { table, handle, swap, dst, span }` across MIR, `slime-db`, `slime-wasm/src/mir_format.rs`, LLVM (`i1 %do_drop` only when `!is_buf && needs_drop`; buffer-safe `extractvalue`), Cranelift (buffer-aware `rt_table_get`), VM (zero-clone non-dropping `ColumnData::remove_stable_take`/`swap_remove_take` + `TableInstance::take_row`), and `slime-cli`; switched `table.remove`/`swap_remove`, `Box::into_inner`, and `remove_and_drop` to `Statement::TableTake`.
   - **`Shared<T>.get()` returns `View<T>` for non-`Copy` `T` + `View`/`MutView` read methods + drop cycle fix:** Updated `slime-check/src/calls/methods.rs`, `views/loans.rs` (`| Ty::Shared(_)`), `slime-lower/src/t10.rs` (both `ensure_shared_stub` and `lower_t10_method`; broke recursive `emit_t10_drop_place` cycles via `ensure_t10_drop_fn` call), LLVM `calls/intrinsics.rs`, Cranelift `calls/{intrinsics,rt}.rs`, and VM (`RefTarget::Shared`).
   - **Tightened `check_escaping_table_handle` (`E0409`):** Tracks wrapped locals, verifies the *exact* owning arena local is returned, and records method-call receivers on arena-containing structs (`crates/slime-check/src/layout/aliases.rs`).
   - **`Set<Tuple>` key lowering:** Replaced `!matches!(self.rows.elem, Type::Tuple(_))` with explicit `is_set: bool` on `OrderedIndex` (`crates/slime-lower/src/collections/mod.rs`).
   - **VM deep `Box<Node>` return & match stack overflow:** Non-cloning `Terminator::Return` move when `!popped.is_boundary && !has_lock_guard_at`, `TableInstance::take_row`, and borrowed `Rvalue::EnumTag` (`inspect_target` + `step_ref` instead of deep-cloning via `read_place`). Verified up to `d=20000` `Box<Node>` and `d=5000` mutual `Even`/`Odd` (10,000 nodes) on VM.
   - **Nested `Box.into_inner()` + `mut Box` params:** `materialize_place(..., true, ...)` in `Box::into_inner` (`slime-lower/src/t10.rs`) and `Operand::Move` on auto-borrowed `Box<T>` call args (`slime-lower/src/calls/direct.rs`).
   - **Unhashable `Map`/`Set` without method calls -> `E0301`:** Added `validate_collection_keys_in_ty` on `Map`/`Set` constructors (`slime-check/src/collections.rs`) and `let` type annotations (`slime-check/src/checker/items.rs`).
8. **Round 3 fix (addressing `#362`):**
   - `crates/slime-vm/src/patterns/places.rs`: in `inspect_target_dyn`, `RefTarget::TableRow` borrows `&vals[dense]` directly for single-column `ColumnData::Generic` tables (and for `struct_id.is_some()` `RefStep::Field(f)` reads only column `f`, borrowing `Generic` or reading scalar `col.get(dense)` without cloning sibling columns), and `RefTarget::ColumnSlice` borrows `&vals[row_idx]` directly for `ColumnData::Generic`. Fallback owned temps call `dismantle_value`. Fixes VM `match c.get()` stack overflow (`EXIT=134`) at depth `1,500+` on `Box<Tree>` without affecting `slime-llvm` or `slime-cranelift`.

## Failing Controls & Root Causes Fixed

1. **Deep VM destruction stack overflow:** Before `c4f5e997`, 200k `Box<List>` on `--backend vm` crashed with `VM_EXIT=134` (stack overflow + recursive clone in `write_place`). After `c4f5e997`, the same workload exits `VM_EXIT=0` (`real 2.79s`, `user 1.12s`, `sys 0.05s`).
2. **Negative controls kept rejected:**
   - Direct unboxed recursive cycle -> `E0408` (`control_direct_unboxed_cycle_rejected_e0408`)
   - `Shared<T>` interior mutability -> `E0330` (`control_shared_interior_mutability_rejected_e0330`)
   - Float-containing struct key & unhashable nested keys -> `E0301` (`control_non_hashable_struct_key_with_float_rejected_e0301`, `map_rejects_unhashable_nested_types_e0301`)
   - Overlapping `Box` mutation and escaping `view` -> rejected (`box_overlapping_mutation_and_escaping_view_rejected`)
   - Returning `Id<T>` from local `table<T>` (direct or wrapped in `Option`) -> `E0409` (`arena_escaping_handle_rejected_e0409_and_bundled_allowed`)
   - Stale / wrong-table handles and aliased `table.pair_mut(a, a, ...)` -> trapped (`control_table_stale_and_wrong_table_rejected_safely`, `table_pair_mut_rejects_aliased_ids_on_all_backends` asserting `AliasedPairMut`/`aliased`/`trap`)
3. **Additional defects caught and fixed while writing proofs:**
   - `collections/methods.rs`: `Map.get` deleted entries on `map.keys.is_some()` split layouts.
   - `calls/method.rs`: `table.remove` / `swap_remove` returned `Unit` instead of `Option<T>`, and `table.pair_mut` was unlowered.
   - `patterns/match_lower.rs`: `match` arm bindings never entered `owned_scopes`, leaking `Shared<T>`/`Weak<T>`/`Box<dyn Trait>` refcounts.

## Verification Commands and Observed Results

### Test suites & checks

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-cli --test l03_recursive_structures
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-cli --test ticket18_language_gaps
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-check --lib
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-check --test h08_module_layout
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-lower --test d01_collections --test t06_collections_parity --test t10_dyn_closures_shared_parity
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-stdlib
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-llvm --test codegen_opt --test differential
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-cranelift --test differential
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration
```

Observed (Round 2 `2aba8448` / `f379d43b` & Round 3 VM fix):
- `slime-cli::l03_recursive_structures`: **31/31 passed** on macOS ARM64 (Round 3, `5.07s`, adding `round3_vm_match_deep_box_tree_view` at depth `2,000` for `Box<Tree>` and `Box<Wrap>` across `vm`/`jit`/`native`); **30/30 passed** on Linux x86-64 (Round 2 `f379d43b`, `bx_8rb2x378`, `5.27s`). Covers all 22 Round 1 tests, all 8 Round 2 regressions (`round2_cross_table_id_isolation_and_map_keys`, `round2_table_remove_non_copy_row_no_uaf`, `round2_shared_get_returns_view_for_non_copy`, `round2_escaping_table_handle_bypasses_rejected_e0409`, `round2_set_tuple_keys_on_all_backends`, `round2_vm_return_deep_box_chain`, `round2_nested_box_into_inner_and_mut_box_params`, `round2_unhashable_map_and_set_without_method_call_rejected_e0301`), and `round3_vm_match_deep_box_tree_view`.
- `slime-vm` (Round 3): **46/46 passed** (`lib` `6/6`, `gpu_oracle` `5/5`, `preflight` `1/1`, `ref_table_model` `2/2`, `s02_parked_waits` `16/16`, `s02_review_adversarial` `10/10`, `task_identity` `1/1`, `vm_tests` `5/5`).
- Standalone VM deep-chain smoke tests: `d=20000` `Box<Node>` return+match+unbox -> `20000 EXIT=0` (Round 2); mutual `Even`/`Odd` `d=5000` (10,000 nodes) -> `5000 EXIT=0` (Round 2); `d=10000` `Box<Tree>` `match c.get()` -> `9999 EXIT=0` (Round 3).
- `slime-cli::ticket18_language_gaps`: **8/8 passed** (Round 2).
- `slime-check --lib`: **23/23 passed**; `h08_module_layout`: **2/2 passed** (Round 2).
- `slime-lower`: `d01_collections` **23/23 passed**; `t06_collections_parity` **2/2 passed** (incl. 4-backend + ASan/UBSan); `t10_dyn_closures_shared_parity` **3/3 passed** (incl. 4-backend + fused iterator ≤2%) (Round 2).
- `slime-stdlib`: `module_editions` **2/2**, `source_no_tests` **1/1**, `std_prune_review_scanner` **2/2**, `stdlib_check` **4/4** (includes `std/graph.slime` format roundtrip and bundled test execution), `v05_stdlib` **3/3**, `verify_release_and_replay` **4/4** (Round 2).
- `slime-llvm`: `codegen_opt` **12/12 passed**; `differential` **15/15 passed** (Round 2).
- `slime-cranelift`: `differential` **15/15 passed** (Round 2).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings** (`f379d43b`, Round 2); `cargo clippy --locked -p slime-vm -p slime-cli --all-targets -- -D warnings`: **0 warnings** (Round 3).
- `bash tools/check_docs_codeblocks.sh`: `OK: verified 92 slime code blocks (check=11, run=44, compile_fail=37, ignore=0, legacy_spec_fragments=0)` (`f379d43b`, after merging `Y01` `docs/book/*.md`).
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: `Nothing was dropped or reworded since origin/v0.1.0/integration.` (`177 work orders, 45 gates and 28 inherited tickets`, `427 source items traced, none left over`, `56 accepted, 0 in review, 4 active in v0.1.0/ledger at 6305457400ca`).
- `git diff --check origin/v0.1.0/integration`: clean.

### Wasm32 Build and Execution (`f379d43b`, macOS ARM64 + Node.js `v26.15.1`)

Round 2 program combining `Box<List>` + `into_inner`, `Shared<Payload>` + `Weak<Payload>` + `View<Payload>` `get()`, cross-table `Id<Node>` isolation (`__slime_alloc_table_id` Wasm32 path), `table.remove` (`TableTake`), `Map<Id<Node>, i32>`, `Map<Coord, i32>`, and `Set<(i32, i32)>` built with `target/release/slime build --release --target web`:

```sh
target/release/slime build --release --target web "$TMP/main.slime" --out "$TMP/web"
gzip -c "$TMP/web/main.wasm" | wc -c
node -e 'const fs = require("fs"); const bytes = fs.readFileSync(process.argv[1]); WebAssembly.compile(bytes).then(mod => { console.log("IMPORTS:", JSON.stringify(WebAssembly.Module.imports(mod))); console.log("EXPORTS:", JSON.stringify(WebAssembly.Module.exports(mod).map(e => e.name))); return WebAssembly.instantiate(mod, {}); }).then(inst => { const r = inst.exports.main(); console.log("WASM_MAIN_RESULT=" + r); if (r !== 45) process.exit(1); });' "$TMP/web/main.wasm"
```

Observed:
- Raw size: `24955 B (24.37 KiB)` (`Code size: 24788 B`, `code` section `24792 B`)
- Gzip size: `6694 B (6.54 KiB)` reported by `slime` (`gzip -c | wc -c` reported `6703`)
- `IMPORTS: []` (zero host imports)
- `EXPORTS: ["memory","__slime_trap_code","__slime_bump_alloc","main"]`
- `WASM_MAIN_RESULT=45` (`exit 0`)

*(Round 1 smaller snippet at `a7a893ee`, without `table.remove`, second `table<Node>`, `into_inner`, non-`Copy` `Shared.get()`, or `Set<(i32, i32)>`: `12264 B` raw / `4638 B` gzip, `IMPORTS: []`, `WASM_MAIN_RESULT=45`.)*

### Raised-Bar Benchmarks (`bench/l03/`, Round 1 `a7a893ee`, 30 interleaved runs, exact stdout parity)

Built with `slime build --release --opt speed --target native` (`--target-cpu native`) vs `rustc -C opt-level=3 -C target-cpu=native -C overflow-checks=yes` (checked) and without `-C overflow-checks=yes` (default).

#### macOS ARM64 (`a7a893ee`, `rustc 1.100.1`, `clang 23.1.8`)

| Benchmark | Slime med | Slime min | Rust chk med | Rust chk min | med ratio | min ratio | Rust def med | def ratio |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `balanced_tree` | 12.85 ms | 12.12 ms | 12.27 ms | 11.37 ms | 1.047x | 1.066x | 12.08 ms | 1.063x |
| `doc_undo` | 3.57 ms | 3.08 ms | 3.46 ms | 2.88 ms | 1.031x | 1.069x | 3.52 ms | 1.014x |
| `lru_cache` | 6.21 ms | 5.66 ms | 5.89 ms | 5.17 ms | 1.055x | 1.097x | 5.78 ms | 1.074x |
| `scene_graph` | 3.84 ms | 3.37 ms | 3.53 ms | 3.08 ms | 1.087x | 1.094x | 3.44 ms | 1.114x |
| `compiler_ir` | 3.54 ms | 2.95 ms | 4.13 ms | 3.27 ms | 0.856x | 0.902x | 3.98 ms | 0.889x |

#### Linux x86-64 (`a7a893ee`, `boat.dev` `bx_y7gbgewx`, `rustc 1.101.0`, `clang 23.1.8`)

| Benchmark | Slime med | Slime min | Rust chk med | Rust chk min | med ratio | min ratio | Rust def med | def ratio |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `balanced_tree` | 37.13 ms | 20.43 ms | 28.43 ms | 18.15 ms | 1.306x | 1.125x | 28.68 ms | 1.295x |
| `doc_undo` | 5.15 ms | 2.67 ms | 3.64 ms | 2.08 ms | 1.417x | 1.284x | 3.52 ms | 1.463x |
| `lru_cache` | 13.74 ms | 7.76 ms | 10.80 ms | 6.52 ms | 1.272x | 1.191x | 10.78 ms | 1.275x |
| `scene_graph` | 5.68 ms | 2.94 ms | 3.88 ms | 2.12 ms | 1.465x | 1.386x | 3.75 ms | 1.515x |
| `compiler_ir` | 4.26 ms | 2.45 ms | 5.75 ms | 3.22 ms | 0.742x | 0.761x | 5.73 ms | 0.744x |

*Note:* The shared Linux VM exhibited wide subprocess jitter (`balanced_tree` `20.43..37.13 ms`). Four benches on Linux and two (`lru_cache` `1.055x`, `scene_graph` `1.087x`) on macOS exceed the 5% target; see **Remaining Risks & Open Gaps**.

### `ci_perf_guard.py` Measurements

```sh
python3 tools/ci_perf_guard.py --slime target/release/slime --out /tmp/head_perf.json
```

#### macOS ARM64 paired delta (`f379d43b` vs `e21f1bc2`, relative paths — zero checkout-path skew)

```sh
slime build apps/dispatch/server/dispatch.slime --target native --release --out "$OUT"
slime build apps/slime_shop/server/main.slime --target native --release --out "$OUT"
slime build apps/order_service/slime_native/src/main.slime --target native --release --out "$OUT"
```

| Metric | Base (`e21f1bc2`) | Head (`f379d43b`) | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` | `29,855,504` | `30,073,856` | **`+0.731%`** (`+218,352 B`) |
| `dispatch.binary_bytes` (rel) | `138,712` | `138,712` | **`+0.000%`** (`+0 B`) |
| `dispatch.cache_bytes` (rel) | `29,004` | `29,004` | **`+0.000%`** (`+0 B`) |
| `shop.binary_bytes` (rel) | `155,800` | `155,800` | **`+0.000%`** (`+0 B`) |
| `shop.cache_bytes` (rel) | `44,750` | `44,750` | **`+0.000%`** (`+0 B`) |
| `order_service.binary_bytes` (rel) | `273,096` | `273,096` | **`+0.000%`** (`+0 B`) |
| `order_service.cache_bytes` (rel) | `158,323` | `158,339` | **`+0.010%`** (`+16 B`) |

#### Linux x86-64 paired delta (`f379d43b` vs `e21f1bc2`, same VM `bx_8rb2x378`)

| Metric | Base (`e21f1bc2`) | Head (`f379d43b`) | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` | `39,139,760` | `39,398,232` | **`+0.660%`** (`+258,472 B`) |
| `dispatch.binary_bytes` | `116,864` | `116,864` | **`+0.000%`** |
| `dispatch.cache_bytes` | `35,676` | `35,676` | **`+0.000%`** |
| `dispatch.check_ms` | `17.40` | `19.64` | `+12.874%` (`+2.24 ms`) |
| `dispatch.release_build_ms` | `2,174.82` | `1,786.07` | `-17.875%` |
| `hello.binary_bytes` | `4,816` | `4,816` | **`+0.000%`** |
| `hello.check_ms` | `2.24` | `2.03` | `-9.375%` |
| `hello.release_build_ms` | `147.07` | `200.28` | `+36.180%` |
| `order_service.binary_bytes` | `288,616` | `288,648` | **`+0.011%`** (`+32 B`) |
| `order_service.cache_bytes` | `190,062` | `190,026` | **`-0.019%`** (`-36 B`) |
| `order_service.check_ms` | `44.90` | `45.31` | `+0.913%` |
| `order_service.release_build_ms` | `3,406.86` | `2,883.08` | `-15.374%` |
| `shop.binary_bytes` | `153,696` | `155,344` | **`+1.072%`** (`+1,648 B` — checkout-path artifact, see below) |
| `shop.cache_bytes` | `54,882` | `55,101` | `+0.399%` (`+219 B`) |
| `shop.check_ms` | `18.35` | `17.27` | `-5.886%` |
| `shop.release_build_ms` | `1,201.04` | `1,204.19` | `+0.262%` |

`shop.cache_ledger` object bytes (`unit0`..`unit7`, base -> head, identical in both Round 1 `27485e45 -> a7a893ee` and Round 2 `e21f1bc2 -> f379d43b`): `unit0` `3632 -> 3632` (`+0`), `unit1` `15552 -> 15688` (`+136`), `unit2` `1912 -> 2016` (`+104`), `unit3` `27864 -> 27968` (`+104`), `unit4` `23416 -> 23728` (`+312`), `unit5` `36200 -> 36656` (`+456`), `unit6` `19328 -> 19432` (`+104`), `unit7` `19088 -> 19512` (`+424`). Compressed group deltas: `application + runtime` `5351 -> 5382` (`+0.579%`), `application + runtime + std.http` `9066 -> 9106` (`+0.441%`), `runtime` `21529 -> 21604` (`+0.348%`), `runtime + std.http` `18936 -> 19009` (`+0.386%`).

#### Exact diagnosis of Linux `shop.binary_bytes` `+1,648 B` (`+1.072%`)

`tools/ci_perf_guard.py:173` passes the absolute path `repo_root / "apps/slime_shop/server/main.slime"` to `slime build`, which embeds the full checkout prefix in every `l_.slime.trap.*` string in `unit1..unit7`. On `boat.dev`, the head checkout (`/var/lib/ascii-lazy/retired/home/slime-v100-L03/`, 48 bytes) is **35 bytes longer** than the detached base worktree (`/tmp/base_wt/`, 13 bytes). Counting embedded path occurrences across all 8 `shop` units yields exact agreement with every single unit delta (within 8-byte ELF section alignment):

| Unit | Trap path hits | `hits × 35 B` | Observed Linux delta (`e21f1bc2 -> f379d43b`) |
| --- | ---: | ---: | ---: |
| `unit0` | `0` | `0` | `+0` |
| `unit1` | `4` | `140` | `+136` |
| `unit2` | `3` | `105` | `+104` |
| `unit3` | `3` | `105` | `+104` |
| `unit4` | `9` | `315` | `+312` |
| `unit5` | `13` | `455` | `+456` |
| `unit6` | `3` | `105` | `+104` |
| `unit7` | `12` | `420` | `+424` |
| **Total** | **`47`** | **`1,645 B`** | **`+1,640 B`** objects / **`+1,648 B`** binary |

Confirming directly on macOS ARM64 with the same binary (`target/release/slime`), building `shop` with a relative path produces `155,800 B` vs `172,312 B` with an absolute 45-byte checkout path (`+16,512 B`), while `order_service` is invariant (`273,096 B` both ways). Comparing `e21f1bc2` vs `f379d43b` with relative paths gives **`+0 B` (`+0.000%`)** for `shop`, `dispatch`, and `order_service`. `tools/ci_perf_guard.py` was left untouched (outside L03 scope).

## Remaining Risks & Open Gaps

1. **`tools/ci_perf_guard.py` checkout-path sensitivity (`shop.binary_bytes`):** Passing an absolute path to `slime build` embeds checkout-path length in `shop`'s 47 trap strings (`+1,648 B` on `boat.dev` solely from `/var/lib/ascii-lazy/retired/home/slime-v100-L03` vs `/tmp/base_wt`; true delta at identical path on macOS is `+0 B`, `+0.000%`). Switching `tools/ci_perf_guard.py` to invoke `slime build` with repo-relative paths (`cwd=repo_root`) or equal-length worktree directories is a separate follow-up. Single-run timing deltas on the shared `boat.dev` VM also show high variance in both directions (`dispatch.release_build_ms -17.88%`, `hello.release_build_ms +36.18%`).
2. **Raised-bar 5% speed target vs Rust (`bench/l03/`, Round 1 `a7a893ee`):**
   - `bench/l03/` was not re-run after Round 2 (`2aba8448` / `f379d43b`).
   - On macOS ARM64 (median vs checked Rust): `balanced_tree` (`1.047x`), `doc_undo` (`1.031x`), and `compiler_ir` (`0.856x`) meet ≤ 1.05x; `lru_cache` (`1.055x`) and `scene_graph` (`1.087x`) exceed by 0.5% and 3.7% respectively.
   - On the noisy shared Linux VM (min / med vs checked Rust): `compiler_ir` (`0.761x` / `0.742x`) is faster than Rust, while `balanced_tree` (`1.125x` / `1.306x`), `lru_cache` (`1.191x` / `1.272x`), `doc_undo` (`1.284x` / `1.417x`), and `scene_graph` (`1.386x` / `1.465x`) exceed 1.05x.
   - `doc_undo`, `scene_graph`, and `compiler_ir` are 2–6 ms subprocess wall-time runs; isolated in-process / pinned-core benchmarking and closing the remaining runtime overhead gap are still open.
3. **GPU copy/replay of `Id<T>`:** Compact 12-byte `(table_id, slot, gen)` representation, `Rvalue::HandleParts`, `Map`/`Set` keys, and deterministic execution are proven, but an end-to-end live GPU hardware `gpu_buf<Id<T>>` dispatch test was not added.
4. **Escaping `Id<T>` coverage:** `check_escaping_table_handle` (`crates/slime-check/src/layout/aliases.rs`) rejects returning `Id<T>` (direct, wrapped in locals/structs/tuples/`Option`, or from method calls on arena-containing structs) unless the exact owning arena local is returned or passed in as a parameter, but does not yet reject general escapes into outer-scope mutable variables across nested blocks.
5. **Non-`Copy` in-place row edits:** `table.with_mut(id, |mut row| -> R) -> Option<R>` is not yet added; `Copy` rows use `table.set` and `table.pair_mut`.
6. **Multi-platform / full-scorecard gaps:** Windows x86-64 and Linux ARM64 CI were not run; full `A01`–`A04`/`A14`/`A17` campaigns (e.g. 100k-program fuzzing, 1M audio blocks, F100 100k-line daemon measurements) belong to downstream gate orders.
7. **Non-blocking review notes (`#362`):** `std/graph.slime` `remove_node` retains removed IDs in `node_ids` and leaves dangling edge references (follow-up candidate for `L09`); `view Item.label == "alive"` equality is pre-existing (`x.label.as_str() == "alive"` works). Linux x86-64 was not re-run for the 2-file Round 3 VM-only fix (Round 2 `f379d43b` passed 30/30 on Linux x86-64).
