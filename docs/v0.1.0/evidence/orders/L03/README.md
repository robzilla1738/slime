# L03 · Make recursive structures ordinary — Evidence

- **Agent:** `l03-builder`
- **Branch:** `v0.1.0/work/L03-make-recursive-structures-ordinary`
- **Base integration commit:** `27485e45b2c7b8d8a1c83612ab609828fb0b2f4c` (includes `B04` `3f142c0a`, `L07` `6f89b044`, `T06` `feee0976`, and `L05` `27485e45`)
- **Code commits:**
  - `eb06451f` — Phase A: composite `Map`/`Set` keys, Tarjan SCC iterative heap-worklist drop in LLVM, `docs/spec/02-memory-and-tables.md`, `bench/l03/` (5 matched Slime + zero-`unsafe` Rust benchmarks + `run.py`), initial `l03_recursive_structures.rs`
  - `c4f5e997` — iterative VM drop (`dismantle_value`) and non-cloning `step_replace`
  - `4813c218` — Phase B: `Box<T>` exclusive projection and methods, `Weak<T>` across HIR/check/MIR/lower/LLVM/Wasm32/Cranelift/VM, `Rvalue::HandleParts` + `Id<T>` keys in `Map`/`Set`, escaping-handle `E0409`, `table.remove`/`swap_remove`/`set`/`pair_mut`, `match` arm `T10` drop leak fix, `std/graph.slime`, expanded 22-test `l03_recursive_structures.rs`
  - `1fedccec` — test-only update of `crates/slime-stdlib/tests/{source_no_tests,stdlib_check}.rs` (`31 -> 32` modules, `Collections 8 -> 9`, `"graph.slime"`)
  - `13756d9a` — factored `pub(crate) type SharedCell` for `clippy::type_complexity`
  - `a7a893ee` — covered `Ty::Weak` in `crates/slime-check/src/t10.rs` (`interior_mut_inner`, `dyn_trait_inner`, `heap_feature_inner`)
- **Diff vs `27485e45` (before this evidence README):** 75 files changed, `+4,794 / -232`
- **Dependency / lockfile changes:** None (`Cargo.toml` and `Cargo.lock` untouched)
- **Safety / policy:** Zero `unsafe`, zero `trusted` in `std/graph.slime` and `bench/l03/*.slime`, zero `unsafe` in `bench/l03/*.rs`, zero `SLIME_PERF_OVERRIDE`
- **Scorecard rows addressed:** `A01`, `A02`, `A03`, `A04`, `A14`, `A17` (plus inherited Ticket `18`)

## Hosts and Toolchains

### macOS ARM64 (local development & verification)
- Darwin arm64, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, `Python 3.15.3`, `node v26.15.1`
- Dev build env: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`

### Linux x86-64 (disposable `boat.dev` sandbox `--from slime-v010-base --type large`, deleted after run)
- Ubuntu 24.04 x86-64, `rustc 1.101.0`, `clang 23.1.8`
- `bx_y7gbgewx` (paired `ci_perf_guard.py` + 30-run interleaved `bench/l03/`, `exit 0`, deleted cleanly)
- `bx_ymx5phwe` (Linux `l03_recursive_structures` 22/22 passed in `7.66s` before failing on a typoed `--json-out` flag to `ci_perf_guard.py`; deleted cleanly)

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
  cargo test --locked -p slime-lower --test d01_collections --test t10_dyn_closures_shared_parity
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-stdlib
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-llvm --test codegen_opt --test differential
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-cranelift --test differential
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo clippy --locked --workspace --all-targets -- -D warnings
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo clippy --locked -p slime-check --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration
```

Observed:
- `slime-cli::l03_recursive_structures`: **22/22 passed** on macOS ARM64 (`e6553d9b`/`a7a893ee`) and **22/22 passed** on Linux x86-64 (`bx_ymx5phwe`, `7.66s`). Includes `box_nested_inplace_edit_zero_alloc_and_methods` (asserts LLVM IR `@edit_root_val` contains no `@__slime_alloc` or `_insert(`), `weak_shared_lifecycle_drop_and_counts`, `map_and_set_id_keys_distinguish_generations`, `arena_escaping_handle_rejected_e0409_and_bundled_allowed`, `proof_tree_editor_graph_and_dom_on_all_backends`, `table_pair_mut_rejects_aliased_ids_on_all_backends`, 200k `Box<List>`, 100k mutual `NodeA<->NodeB`, and 100k `Vec<VNode>` across native, JIT, and VM.
- `slime-cli::ticket18_language_gaps`: **8/8 passed** (`a7a893ee`).
- `slime-check --lib`: **23/23 passed** (`a7a893ee`); `h08_module_layout`: **2/2 passed**.
- `slime-lower`: `d01_collections` **23/23 passed**; `t10_dyn_closures_shared_parity` **3/3 passed**.
- `slime-stdlib`: `module_editions` **2/2**, `source_no_tests` **1/1**, `std_prune_review_scanner` **2/2**, `stdlib_check` **4/4** (includes `std/graph.slime` format roundtrip and bundled test execution).
- `slime-llvm`: `codegen_opt` **12/12 passed**; `differential` **15/15 passed**.
- `slime-cranelift`: `differential` **15/15 passed**.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings** at `13756d9a`; `cargo clippy --locked -p slime-check --all-targets -- -D warnings`: **0 warnings** at `a7a893ee` (only commit touching code after `13756d9a` was the 3-line `Ty::Weak` addition in `crates/slime-check/src/t10.rs`).
- `bash tools/check_docs_codeblocks.sh`: `OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)`.
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: `Nothing was dropped or reworded since origin/v0.1.0/integration.` (`177 work orders, 45 gates and 28 inherited tickets`, `427 source items traced`).
- `git diff --check origin/v0.1.0/integration`: clean.

### Wasm32 Build and Execution (`a7a893ee`, macOS ARM64 + Node.js `v26.15.1`)

Program combining `Box<List>`, `Shared<T>`, `Weak<T>`, `Map<Coord, i32>`, and `Map<Id<Node>, i32>` built with `target/release/slime build --release --target web`:

```sh
target/release/slime build --release --target web "$TMP/main.slime" --out "$TMP/web"
node -e 'const fs = require("fs"); WebAssembly.instantiate(fs.readFileSync(process.argv[1]), {}).then(({ instance }) => { const r = instance.exports.main(); console.log("WASM_MAIN_RESULT=" + r); if (r !== 45) process.exit(1); });' "$TMP/web/main.wasm"
```

Observed:
- Raw size: `12264 B (11.98 KiB)` (`code` section `12143 B`)
- Gzip size: `4638 B (4.53 KiB)` reported by `slime` (`gzip -c | wc -c` reported `4648`)
- `IMPORTS: []` (zero host imports)
- `EXPORTS: ["memory","__slime_trap_code","__slime_bump_alloc","main"]`
- `WASM_MAIN_RESULT=45` (`exit 0`)

### Raised-Bar Benchmarks (`bench/l03/`, 30 interleaved runs, exact stdout parity)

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

#### macOS ARM64 (`a7a893ee`, standalone)
- `compiler_bytes`: `29,954,256`
- `dispatch`: `binary 138,712 B`, `cache 29,004 B`, `check_ms 11.96`, `release_build_ms 1,989.49`
- `hello`: `binary 33,528 B`, `cache 0 B`, `check_ms 4.32`, `release_build_ms 327.77`
- `order_service`: `binary 273,096 B`, `cache 158,339 B`, `check_ms 26.00`, `release_build_ms 1,547.27`
- `shop`: `binary 172,312 B`, `cache 45,057 B`, `check_ms 13.60`, `release_build_ms 848.34`

#### Linux x86-64 paired delta (`a7a893ee` vs `27485e45`, same VM `bx_y7gbgewx`)

| Metric | Base (`27485e45`) | Head (`a7a893ee`) | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` | `39,042,528` | `39,252,328` | **`+0.537%`** |
| `dispatch.binary_bytes` | `116,864` | `116,864` | `+0.000%` |
| `dispatch.cache_bytes` | `35,676` | `35,676` | `+0.000%` |
| `dispatch.check_ms` | `35.63` | `28.77` | `-19.253%` |
| `dispatch.release_build_ms` | `2,825.55` | `3,317.89` | `+17.425%` |
| `hello.binary_bytes` | `4,816` | `4,816` | `+0.000%` |
| `hello.check_ms` | `3.30` | `4.42` | `+33.939%` |
| `hello.release_build_ms` | `170.23` | `231.57` | `+36.034%` |
| `order_service.binary_bytes` | `288,616` | `288,648` | `+0.011%` |
| `order_service.cache_bytes` | `190,062` | `190,026` | `-0.019%` |
| `order_service.check_ms` | `71.03` | `72.64` | `+2.267%` |
| `order_service.release_build_ms` | `4,545.19` | `4,434.56` | `-2.434%` |
| `shop.binary_bytes` | `153,696` | `155,344` | **`+1.072%`** (`+1,648 B`) |
| `shop.cache_bytes` | `54,882` | `55,101` | `+0.399%` (`+219 B`) |
| `shop.check_ms` | `28.02` | `34.73` | `+23.947%` |
| `shop.release_build_ms` | `1,644.85` | `1,875.94` | `+14.049%` |

`shop.cache_ledger` object bytes (`unit0`..`unit7`, base -> head): `unit0` `3632 -> 3632` (`+0`), `unit1` `15552 -> 15688` (`+136`), `unit2` `1912 -> 2016` (`+104`), `unit3` `27864 -> 27968` (`+104`), `unit4` `23416 -> 23728` (`+312`), `unit5` `36200 -> 36656` (`+456`), `unit6` `19328 -> 19432` (`+104`), `unit7` `19088 -> 19512` (`+424`). Compressed group deltas: `application + runtime` `+0.579%`, `application + runtime + std.http` `+0.441%`, `runtime` `+0.348%`, `runtime + std.http` `+0.386%`.

## Remaining Risks & Open Gaps

1. **`shop.binary_bytes` `+1,648 B` (`+1.072%`) on Linux x86-64:** Within `SCORECARD.md` `A16` (≤ 2% for `shop` and `order_service`, ≤ 15% for `shop` cache), but `+111 B` (`+0.072%`) above `ci_perf_guard.py`'s `compare_release` 1% bar. Not diagnosed to its exact instruction/metadata delta yet (notably `unit2`, `unit3`, and `unit6` each grew by exactly `+104 B`, `unit4` by `+312 B`, while `unit0` stayed `+0 B`, `dispatch` stayed `+0 B`, `hello` stayed `+0 B`, and `order_service` grew only `+32 B`). Single-run timing deltas (`check_ms` / `release_build_ms`) on the shared `boat.dev` VM show high variance in both directions (`dispatch check_ms -19.25%`, `hello check_ms +33.94%`).
2. **Raised-bar 5% speed target vs Rust (`bench/l03/`):**
   - On macOS ARM64 (median vs checked Rust): `balanced_tree` (`1.047x`), `doc_undo` (`1.031x`), and `compiler_ir` (`0.856x`) meet ≤ 1.05x; `lru_cache` (`1.055x`) and `scene_graph` (`1.087x`) exceed by 0.5% and 3.7% respectively.
   - On the noisy shared Linux VM (min / med vs checked Rust): `compiler_ir` (`0.761x` / `0.742x`) is faster than Rust, while `balanced_tree` (`1.125x` / `1.306x`), `lru_cache` (`1.191x` / `1.272x`), `doc_undo` (`1.284x` / `1.417x`), and `scene_graph` (`1.386x` / `1.465x`) exceed 1.05x.
   - `doc_undo`, `scene_graph`, and `compiler_ir` are 2–6 ms subprocess wall-time runs; isolated in-process / pinned-core benchmarking and closing the remaining runtime overhead gap are still open.
3. **GPU copy/replay of `Id<T>`:** Compact 12-byte `(table_id, slot, gen)` representation, `Rvalue::HandleParts`, `Map`/`Set` keys, and deterministic execution are proven, but an end-to-end live GPU hardware `gpu_buf<Id<T>>` dispatch test was not added.
4. **Escaping `Id<T>` coverage:** `check_escaping_table_handle` (`crates/slime-check/src/layout/aliases.rs`) rejects returning `Id<T>` (direct or wrapped) from a local `table<T>` without returning or taking the owning `table<T>`, but does not yet reject general escapes into outer-scope mutable variables across nested blocks.
5. **Non-`Copy` in-place row edits:** `table.with_mut(id, |mut row| -> R) -> Option<R>` is not yet added; `Copy` rows use `table.set` and `table.pair_mut`.
6. **Multi-platform / full-scorecard gaps:** Windows x86-64 and Linux ARM64 CI were not run; full `A01`–`A04`/`A14`/`A17` campaigns (e.g. 100k-program fuzzing, 1M audio blocks, F100 100k-line daemon measurements) belong to downstream gate orders.
