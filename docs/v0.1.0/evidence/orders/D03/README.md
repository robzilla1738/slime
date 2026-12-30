# D03 Evidence · Loops and closures that go anywhere

- **Work order:** `docs/v0.1.0/work/D03.md`
- **Branch:** `v0.1.0/work/D03-loops-and-closures-that-go-anywhere`
- **Base commit (`origin/v0.1.0/integration`):** `24f28042` (merged `P02` `c1e77ac7`, `L11` `35341d32`, and `L09` `115b7d6b` prior to Round 2 submit)
- **Proof-first failing commit:** `1047286f`
- **Tested Round 1 code commit:** `42f7b542`
- **Round 2 review fixes:** addresses all 12 defects + 4 minors from early blind review (`#428`) plus `contracts/v007_ops.toml` `sort_by_key` entries and `std/iter.slime` `i64::MIN` `rev()` fix
- **Host / toolchain:** `Darwin 27.3.0 arm64`, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang version 23.1.8`, `node v26.15.1`, `Python 3.15.3`
- **Status of `yield`:** **proposed** (pure-MIR stackless state-machine lowering implemented behind `-> Iter<T>` functions; syntax/semantics remain marked proposed pending spec finalization)

## Summary of Changes

1. **User `Iterator<T>` trait and lending safety (`std/iter.slime`, `slime-check/src/iteration/`, `slime-lower/src/iter/`):**
   - `trait Iterator<T> { fn next(mut self) -> Option<T> }` usable directly in `for` loops, including non-Copy owned iterators with drop safety.
   - `BuiltinSym::Iter => Self::Iter(Box::new(arg0(Self::Error)))` and `Ord`-bounded `Vec.sort_by_key`.
   - Added `Vec.sort_by_key` and `{Array, Slice}.sort_by_key` entries to `contracts/v007_ops.toml` (`std_mod = "collections"`, `std_helper = true`) and removed the temporary `sort_by_key -> collections` fallbacks from `std_imports.rs`, `forms/item/registration.rs`, and `relower.rs`.
   - Fixed `RangeIter.rev()` in `std/iter.slime` when `step == i64::MIN` (avoids `-self.step` overflow).
2. **`yield` generator functions (**proposed**):**
   - Contextual `yield` parsing, formatting, incremental span relocation, and AST/HIR/DB hashing (`ExprKind::Yield`, `HirExprKind::Yield`, tag `34`).
   - Checker rules: `E0314` outside `-> Iter<T>` or inside a closure, `E0510` inside `@gpu`. Allows `Unit` body tail when `saw_yield` is set.
   - Pure-MIR stackless state-machine lowering in `crates/slime-lower/src/iter/yield_gen.rs` (zero heap allocation for scalar generators; `Option<T>` + `Statement::Swap` for non-Copy `take` parameters live across `yield`; lazy initialization on first `next`).
3. **Labelled `break` and `continue`:**
   - `TokenKind::Label` lexing and `label: Option<Ident>` / `Option<String>` on `For`, `While`, `Loop`, `Break`, and `Continue` across syntax, formatter, incremental relocation, HIR, DB hash/index/patch/queries/workspace, checker, and lowering.
   - Checker rules: `E0314` for unknown label, value `break` targeting non-`loop`, or jump crossing `defer`/`errdefer`; `E0510` for outer-label jump inside `@gpu`; frame-targeted `linear.rs` and `views/storage.rs` checks.
   - Lowering: flushes writebacks `[idx..].rev()` (`break`) / `[(idx+1)..].rev()` (`continue`) and runs `cleanup_snapshot_to_loop(bc, idx + 1)` in LIFO order.
4. **40-chain iterator fusion (including single-latch `zip` fix):**
   - Inline pull-stepper fusion in `crates/slime-lower/src/iter/zip.rs` with zero allocations.
   - Live speed-lab measurement caught `c38_zip_filtered_zero_alloc` producing a nested loop (`46/241` static instructions, `+76.02%` retired instructions vs unrolled hand-written loop). Routing `PullIter::Filter`/`Skip` retries through a single outer `latch` block turned `c38` into the same flat unrolled loop (`243/241`, `+0.8%` static, `-0.00%` retired).
5. **Complete closures (`Fn`, `FnMut`, `FnOnce`) and zero-alloc non-capturing closures:**
   - Added `needs: Vec<String>` to `Ty::Closure` (printed as `uses { ... }`, checked in unification/coercion `na ⊆ nb` and call sites `E0315`).
   - Added `Fn -> FnMut -> FnOnce` coercions (`t10.rs`), `Box.new` closure hints, `Map.insert` coercion, callable `View`/`MutView`/`Box` targets, generic `F: Fn*` / `impl Fn*` bounds, `FnMut` mutability enforcement (`E0405`), and callable struct-field capability checks.
   - Dedicated `__t10_env_drop_N(&mut env)` fixes non-Copy captured-closure leaks (e.g., `Box<Fn>` capturing another `Box<Fn>`).
   - Root-cause fix for vtable compaction mismatch under `shake.rs`: always route empty-env closures through `MirIntrinsic::FatPtrMake` so `shake.rs` keeps and remaps `VtableId`, while LLVM, Cranelift, and VM fast-path empty no-drop `data_ty` to data word `0` with zero heap allocation and zero free.
   - Minimal exhaustive-match updates in `crates/slime-check/examples/conformance_receivers.rs`, `crates/slime-cli/src/upgrade.rs` (4 lines), and `crates/slime-pkg/src/trust.rs` (2 lines after merging `P02` `c1e77ac7`).

## Failing-First Proof vs Passing Controls

At `1047286f` (before D03 implementation), failing proof tests were committed alongside passing controls covering:
- `Iterator<T>` user types and lending safety (`slime-check/tests/d03_proof.rs`, `slime-lower/tests/d03_proof.rs`)
- Labelled loops and `yield` (**proposed**) syntax/check/lowering (`slime-syntax/tests/d03_labels_yield.rs`, `slime-check/tests/d03_proof.rs`, `slime-lower/tests/d03_proof.rs`)
- Closure ownership/mutation/effects/`Box<Fn*>`/generic `F: Fn*` and 5 everyday patterns without helper types (`slime-lower/tests/d03_proof.rs`)
- Passing controls confirmed baseline struct-field closures and basic array iteration worked prior to edits.

During Phase B2b/B2c, two real bugs were caught and fixed at root cause:
1. **LLVM `-O0` ASan SEGV in `five_patterns`:** `shake.rs` dropped and compacted non-capturing closure vtables because Phase B2 emitted a raw `Rvalue::Aggregate([0, vt_id])` bypassing `MirIntrinsic::FatPtrMake`. Routing empty-env closures through `FatPtrMake` with zero-alloc ZST no-drop fast paths across VM, Cranelift, and LLVM fixed ASan/UBSan cleanly while keeping `alloc_count == 0`.
2. **Speed-lab `c38_zip_filtered_zero_alloc` `+76.02%` retired instructions:** `PullIter::Filter` emitted a nested loop that blocked LLVM `-O3` unrolling. Introducing a shared `latch` block in `emit_fused_pull_zip` matched the hand-written loop (`243` vs `241` static instructions, `-0.00%` retired instructions).

## Round 2 Fixes (Blind Review `#428`)

1. **Duplicate `__t10_env_drop_0` symbol (`crates/slime-lower/src/t10.rs`):** allocate unique IDs from `self.synth_counter` instead of unused `self.t10.drop_fns.len()`. Verified with 2+ `String`-capturing `Box<Fn>` closures across all 4 backends + ASan/UBSan + Wasm32 (`two_string_box_fn`).
2. **`sort_by_key(|it| it.name.as_str())` borrow escape (`crates/slime-lower/src/sort.rs`):** inline borrowed-`str` key closures inside `sort_key_operation` (avoiding returning a borrowed `Slice` from `__sort_key_N`) and deref `Ty::View(Ty::String)` before `buffer_view`. Verified across all 4 backends (`sort_by_key_str`).
3. **Generator `defer` on early `break` & `defer { yield }` (`crates/slime-lower/src/iter/yield_gen.rs`, `core/expr.rs`, `checker/expr.rs`):** reject `yield` inside `defer`/`errdefer` (`E0314`); record active `defer` snapshots per yield block and synthesize an idempotent `__gen_drop_<fid>` called at `exit_bb` (`gen_defer_break` prints `"10\ndefer\n"`).
4. **2-binder user iterator (`crates/slime-lower/src/iter/for_loop.rs`):** allocate sequential `usize` counter local incremented with `CheckedAdd` in `step_bb` for non-tuple 2-binder user iterators (`user_iter_2binder` = `360` across all 4 backends).
5. **Non-`Copy` user iterator reuse (`crates/slime-check/src/iteration/mod.rs`):** call `mark_moved_if_non_copy(iter, &iter_res)` when `!borrows_self` so reuse after `for` fails with `E0407`.
6. **`FnMut` `Copy` capture snapshot (`crates/slime-check/src/closures/mod.rs`):** mark mutably captured outer bindings (even `Copy`) moved in `self.moved_locals` for stored/boxed `FnMut`/`FnOnce` closures so subsequent reads fail with `E0407` instead of seeing a stale snapshot (preserving `make_counter` which returns the closure without re-reading the moved local).
7. **Stored, chained, and generic generators (`crates/slime-check/src/checker/items.rs`, `calls/mod.rs`, `iteration/mod.rs`):** reject generic `yield` functions and generator calls outside direct `for x in gen(...)` with `E0510`.
8. **Double `yield` of non-`Copy` value (`crates/slime-check/src/checker/expr.rs`):** use `mark_moved_if_non_copy` instead of `record_move` so the second `yield s` fails with `E0407`.
9. **`skip`/`take` past `u32::MAX` (`crates/slime-lower/src/iter/mod.rs`):** saturate `U64`/`I64` counts `> u32::MAX` to `u32::MAX` instead of trapping (`big_skip_take` passes VM64, Cranelift JIT, LLVM `-O3`).
10. **`zip`+`filter` over non-`Copy` `Vec<String>` (`crates/slime-lower/src/iter/zip.rs`):** borrow non-`Copy` items as `&T` inside `PullIter::Filter` instead of calling `clone_place` (note: `PullIter::Seq` still clones row elements into tuple storage — `zip_filter_str` runs with `allocs=12, frees=12` for 7 initial allocs, zero leaks; disclosed below).
11. **Unrelated trait with `fn next` (`crates/slime-check/src/iteration/mod.rs`, `crates/slime-lower/src/iter/for_loop.rs`):** removed generic `trait_impl_methods` fallback so only `Iterator`, `LendingIterator`, or inherent `next` qualify (`E0322`).
12. **Effectful `sort_by_key` closure (`crates/slime-check/src/collections.rs`):** reuse `expr_callable_caps_with_env` and reject effectful key closures with `E0315`.
- **Minor items fixed:** `yield - 1i32` binary subtraction vs `yield -1i32` unary negation (`loops.rs`); order-insensitive `Ty::Closure.needs` unification (`ty.rs`); `HirStmtKind::Assign` scan in `for_each_loop_break_expr_for` (`views/storage.rs`); `IterTerm::Count` switched to `CheckedAdd` (`iter/mod.rs`).

## Verification Commands & Results

```bash
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked -p slime-syntax
cargo test --locked -p slime-hir -p slime-db
cargo test --locked -p slime-check --lib --test d03_proof --test h08_module_layout --test l04_traits_and_inference --test l05_linear_and_errors_proof --test l06_effects_proof --test l06_review_effects_adversarial --test linear --test negative_tests --test ownership_matrix --test t05_views --test s01_task_semantics
cargo test --locked -p slime-lower --lib --test collections --test ranges --test t06_collections_parity --test trait_generics --test l04_lowering_parity --test l04_review_adversarial --test l05_cleanup_and_from --test l05_review_adversarial --test d03_proof --test d03_full_parity --test d03_iter_fusion_40 --test t10_dyn_closures_shared_parity
cargo test --locked -p slime-stdlib --test stdlib_check --test v05_stdlib
cargo test --locked -p slime-cranelift --test differential --test t10_t13b_jit
cargo test --locked -p slime-llvm --test differential --test t10_shared_dyn_closures_llvm
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Observed results:
- `slime-syntax`: all 11 suites passed (including `d03_labels_yield` 3/3, `parser_fuzz`, `repo_corpus_roundtrip`, `form_layout`, `incremental`).
- `slime-hir`: all 6 suites passed.
- `slime-db`: `lib` 12/12, `apps_check` 1/1, `b02_incremental_soundness` 2/2 (1 ignored), `b02_review_db_adversarial` 7/7, `db_suite` 39/39, `embedded_inputs` 2/2, `h14_incremental_literal_coercion` 1/1, `incremental_trials` 2/2 (8 ignored), `pkg_incremental` 7/7, `r06_edition_roundtrip` 1/1. (`r13_repo_attack` failed on pre-existing `L03` bug — see Open Items.)
- `slime-check`: `lib` 24/24, `d03_proof` 7/7 (incl. `d03_round2_review_regressions`), `h08_module_layout` 2/2, `l04_traits_and_inference` 11/11, `l05_linear_and_errors_proof`, `l06_effects_proof`, `l06_review_effects_adversarial`, `linear`, `negative_tests`, `ownership_matrix` 3/3, `s01_task_semantics` 4/4, `t05_views` — all passed.
- `slime-lower`: `d03_full_parity` 5/5 (incl. Round 2 regressions across VM + Cranelift JIT `verify_memory: true` + LLVM `-O0` ASan/UBSan + LLVM `-O3` + freestanding Wasm32 Node.js, including 32-bit `compile_to_mir_for_target` on `five_patterns`), `d03_proof` 8/8 (`allocs == frees`, 0 allocs on non-capturing closures), `d03_iter_fusion_40` 1/1 (all 40 chains parity + 0 VM allocs + `<= +1.5%` static LLVM `-O3` instructions), `t10_dyn_closures_shared_parity` 3/3 (preserves `order_policy.wasm == 734 B`), `collections` 8/8, `ranges` 2/2, `t06_collections_parity` 2/2, `trait_generics` 2/2, `l04_lowering_parity` 5/5, `l04_review_adversarial` 7/7, `l05_cleanup_and_from` 4/4, `l05_review_adversarial` 5/5. (`lists_maps_closures::{fix3a,fix4}` failed on pre-existing `L06` `E0315` rule — see Open Items.)
- `slime-stdlib`: `stdlib_check` 4/4, `v05_stdlib` 3/3.
- `slime-cranelift`: `differential` 15/15, `t10_t13b_jit` 3/3.
- `slime-llvm`: `differential` 15/15, `t10_shared_dyn_closures_llvm` 2/2.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: 0 warnings, 0 errors (re-run on `slime-lower`, `slime-check`, `slime-cli` after `zip.rs` edit: 0 warnings, 0 errors).
- `bash tools/check_docs_codeblocks.sh`: `OK: verified 94 slime code blocks (check=11, run=46, compile_fail=37, ignore=0, legacy_spec_fragments=0)`.
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: passed (177 work orders, 45 gates, 28 inherited tickets, 427 source items traced).
- `git diff --check`: clean.

## 40-Chain Fusion Proof (Static LLVM `-O3` + Live Speed Lab)

Measured on commit `42f7b542` via:
- Static instruction counts: `cargo test --locked -p slime-lower --test d03_iter_fusion_40 -- --nocapture` (`clang -O3 -c`, `llvm-nm`, `llvm-objdump`).
- Runtime counters: `bench/lab/speedlab/measure.py` (`run_process`, macOS XNU `RUSAGE_INFO_V6` `ri_instructions`, `wall_ns`, `ri_lifetime_max_phys_footprint`), 2,000,000 iterations per binary, best of 5 runs, output checksums verified identical for every `(chain, loop)` pair. All 40 chains recorded `vm.alloc_count == 0` and identical peak footprint (`1,343,824` B; `1,327,440` B on `c28`/`c39`).

```bash
cargo test --locked -p slime-lower --test d03_iter_fusion_40 -- --nocapture
cargo build --locked --release -p slime-cli
python3 d03_speedlab.py . target/release/slime d03_speedlab_results.json 2000000
```

| Chain | Static Chain | Static Loop | Static Δ | Retired Chain | Retired Loop | Retired Δ | Chain ms | Loop ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| c01_sum | 47 | 47 | +0.0% | 121,435,458 | 121,399,422 | +0.03% | 14.257 | 13.940 |
| c02_count | 2 | 2 | +0.0% | 33,365,347 | 33,366,461 | -0.00% | 3.946 | 4.074 |
| c03_filter_sum | 72 | 72 | +0.0% | 143,436,380 | 143,430,037 | +0.00% | 13.076 | 11.203 |
| c04_map_sum | 126 | 126 | +0.0% | 279,411,360 | 279,360,892 | +0.02% | 9.763 | 10.040 |
| c05_filter_map_sum | 156 | 156 | +0.0% | 235,366,004 | 235,428,658 | -0.03% | 12.268 | 12.285 |
| c06_map_filter_sum | 106 | 106 | +0.0% | 207,365,565 | 207,383,191 | -0.01% | 10.493 | 14.082 |
| c07_double_filter_sum | 72 | 72 | +0.0% | 73,380,149 | 73,416,338 | -0.05% | 17.451 | 15.379 |
| c08_double_map_sum | 115 | 115 | +0.0% | 257,630,703 | 257,562,838 | +0.03% | 16.869 | 14.651 |
| c09_fold | 85 | 85 | +0.0% | 197,754,312 | 197,565,950 | +0.10% | 15.384 | 21.034 |
| c10_filter_fold | 78 | 78 | +0.0% | 141,564,694 | 141,552,637 | +0.01% | 9.670 | 8.327 |
| c11_filter_count | 13 | 27 | -51.9% | 55,501,978 | 83,455,574 | -33.50% | 17.628 | 21.718 |
| c12_any_true | 30 | 30 | +0.0% | 85,524,223 | 85,442,700 | +0.10% | 7.220 | 6.304 |
| c13_any_false | 31 | 31 | +0.0% | 87,434,675 | 87,383,768 | +0.06% | 6.095 | 8.318 |
| c14_all_true | 30 | 30 | +0.0% | 85,396,637 | 85,464,587 | -0.08% | 4.692 | 5.467 |
| c15_all_false | 29 | 29 | +0.0% | 39,410,787 | 39,377,760 | +0.08% | 5.101 | 11.075 |
| c16_find_hit | 50 | 50 | +0.0% | 81,379,629 | 81,424,522 | -0.06% | 5.124 | 4.642 |
| c17_find_miss | 50 | 50 | +0.0% | 129,548,219 | 129,532,869 | +0.01% | 7.052 | 8.835 |
| c18_filter_find | 67 | 66 | +1.5% | 97,396,872 | 97,398,703 | -0.00% | 9.091 | 27.459 |
| c19_skip_sum | 35 | 35 | +0.0% | 97,373,381 | 97,432,851 | -0.06% | 10.986 | 5.425 |
| c20_take_sum | 17 | 17 | +0.0% | 61,421,577 | 61,383,443 | +0.06% | 10.080 | 12.152 |
| c21_skip_take_sum | 14 | 14 | +0.0% | 55,365,575 | 55,481,299 | -0.21% | 7.896 | 7.149 |
| c22_filter_skip_take_sum | 197 | 197 | +0.0% | 167,441,640 | 167,417,236 | +0.01% | 9.853 | 9.059 |
| c23_rev_sum | 47 | 47 | +0.0% | 121,384,244 | 121,407,120 | -0.02% | 6.150 | 5.863 |
| c24_rev_fold | 107 | 107 | +0.0% | 241,908,851 | 241,747,830 | +0.07% | 18.394 | 14.540 |
| c25_rev_rev_sum | 47 | 47 | +0.0% | 121,899,978 | 121,812,194 | +0.07% | 18.077 | 14.826 |
| c26_filter_rev_fold | 134 | 134 | +0.0% | 199,424,360 | 199,418,087 | +0.00% | 9.022 | 11.381 |
| c27_map_rev_fold | 111 | 140 | -20.7% | 249,418,936 | 307,388,402 | -18.86% | 15.202 | 14.933 |
| c28_rev_filter_map_sum | 109 | 109 | +0.0% | 177,381,336 | 177,422,008 | -0.02% | 11.941 | 11.482 |
| c29_take_rev_fold | 31 | 31 | +0.0% | 89,415,509 | 89,378,665 | +0.04% | 5.011 | 6.095 |
| c30_skip_rev_fold | 38 | 38 | +0.0% | 103,404,039 | 103,386,279 | +0.02% | 6.282 | 5.039 |
| c31_enumerate_map_sum | 104 | 104 | +0.0% | 235,390,916 | 235,424,781 | -0.01% | 10.385 | 11.088 |
| c32_enumerate_filter_fold | 75 | 75 | +0.0% | 137,453,068 | 137,518,348 | -0.05% | 13.280 | 10.467 |
| c33_chain_sum | 95 | 95 | +0.0% | 217,503,035 | 217,522,746 | -0.01% | 22.106 | 24.231 |
| c34_chain_filter_find | 160 | 160 | +0.0% | 83,415,432 | 83,364,393 | +0.06% | 4.741 | 5.134 |
| c35_chain_rev_fold | 37 | 37 | +0.0% | 101,426,843 | 101,390,720 | +0.04% | 5.249 | 5.337 |
| c36_zip_sum | 96 | 96 | +0.0% | 219,465,046 | 219,450,275 | +0.01% | 10.697 | 8.616 |
| c37_zip_rev_fold | 96 | 96 | +0.0% | 219,411,018 | 219,393,978 | +0.01% | 12.826 | 9.464 |
| c38_zip_filtered_zero_alloc | 243 | 241 | +0.8% | 297,468,179 | 297,472,881 | -0.00% | 12.308 | 12.023 |
| c39_flat_map_option_sum | 109 | 109 | +0.0% | 177,425,276 | 177,420,536 | +0.00% | 10.468 | 9.820 |
| c40_flat_map_array_sum | 179 | 179 | +0.0% | 313,490,195 | 313,541,914 | -0.02% | 15.369 | 15.790 |

Every chain is within `+1.5%` static instructions (37/40 at `+0.0%`), within `+0.10%` retired instructions (`-33.50%` to `+0.10%`), and allocates zero heap bytes. (Host scheduling caused `wall_ms` jitter between runs because sibling swarm builds were active; retired-instruction counts stayed deterministic within `±0.2%`.)

## Five Closure Patterns & Generic Closure Direct-Call Cost

All five patterns compile and execute with zero helper types and zero leaks (`vm.alloc_count == vm.free_count`) across VM, Cranelift JIT (`verify_memory: true`), LLVM `-O0` (ASan + UBSan), LLVM `-O3`, and freestanding Wasm32 (Node.js) in `crates/slime-lower/tests/d03_full_parity.rs`:
1. Event handlers (`Vec<FnMut(i32) -> i32>` with capturing and non-capturing closures)
2. Middleware (`Box<Fn(i32) -> i32>` wrapping another `Box<Fn(i32) -> i32>`, dedicated `__t10_env_drop_N`)
3. Sort keys (`xs.sort_by_key(|x| ...)` with capturing target; stable sort result `41`)
4. Retries (`fn retry<T, E, F: FnMut() -> Result<T, E>>(attempts: usize, mut op: F) -> Result<T, E>`)
5. Plugin table (`Map<str, Fn(i32) -> i32>`)
6. Non-capturing `Fn(i32) -> i32` (`vm.alloc_count == 0`, passes all 4 backends + ASan/UBSan + Wasm32)

Generic closure direct-call cost (`bench/lab/speedlab/measure.py`, 8,000,000 iterations, best of 5 runs):

| Pattern | Static Generic Insns | Static Direct Insns | Retired Generic | Retired Direct | Retired Δ | Generic Cycles | Direct Cycles |
|---|---:|---:|---:|---:|---:|---:|---:|
| `nocap_Fn` | 11 | 11 | 121,440,497 | 121,462,262 | -0.02% | 24,571,124 | 29,268,559 |
| `cap_Fn` | 11 | 11 | 129,456,734 | 129,543,474 | -0.07% | 37,829,812 | 37,763,299 |
| `cap_FnMut` | 15 | 15 | 129,629,736 | 129,691,721 | -0.05% | 55,659,244 | 55,743,219 |

## Paired Release Binary Size & Latency (`tools/ci_perf_guard.py`)

Measured across equal 45-character worktree paths (`slime-v100-B24` at `24f28042` vs `slime-v100-D03` at `42f7b542`) to avoid the known checkout-path-length skew in `tools/ci_perf_guard.py:173`:

```bash
python3 tools/ci_perf_guard.py --slime target/release/slime --out perf_b24.json
python3 tools/ci_perf_guard.py --slime target/release/slime --baseline perf_b24.json --out perf_d03.json
```

| Metric | `24f28042` | `42f7b542` | Delta | Budget |
|---|---:|---:|---:|---|
| `compiler_bytes` | 30,450,320 | 30,668,896 | +0.72% | <= +1.00% PASS |
| `hello.binary_bytes` | 33,528 | 33,528 | +0.00% | <= +1.00% PASS |
| `dispatch.binary_bytes` | 138,712 | 138,712 | +0.00% | <= +1.00% PASS |
| `shop.binary_bytes` | 172,312 | 172,312 | +0.00% | <= +1.00% PASS |
| `order_service.binary_bytes` | 273,096 | 273,096 | +0.00% | <= +1.00% PASS |
| `hello.cache_bytes` | 0 | 0 | +0.00% | PASS |
| `dispatch.cache_bytes` | 29,004 | 29,004 | +0.00% | PASS |
| `shop.cache_bytes` | 45,058 | 45,057 | -0.00% (-1 B) | PASS |
| `order_service.cache_bytes` | 158,339 | 158,339 | +0.00% | PASS |

The initial concurrent-load `ci_perf_guard.py` run showed single-run timing spikes (e.g. `hello.release_build_ms` fell `3331.12 -> 364.15` while `shop.release_build_ms` rose `975.99 -> 1221.36` and `check_ms` rose 21–69%). Follow-up interleaved measurements (8x `slime check` with macOS XNU retired instructions; 3x `shop` release build):

| Interleaved Check | Wall Min (`24f28042` -> `42f7b542`) | Wall Min Δ | Retired Insns Min (`24f28042` -> `42f7b542`) | Insns Δ |
|---|---:|---:|---:|---:|
| `dispatch` | 11.21 -> 10.85 ms | -3.20% | 159,574,393 -> 160,368,357 | +0.50% |
| `shop` | 12.55 -> 12.61 ms | +0.46% | 200,388,219 -> 201,553,793 | +0.58% |
| `order_service` | 21.67 -> 21.55 ms | -0.53% | 443,296,921 -> 442,548,465 | -0.17% |

- `shop.release_build_ms` 3x interleaved: baseline `[906.02, 832.54, 882.23]` (median `882.23`, min `832.54`) vs D03 `[898.80, 872.77, 877.80]` (median `877.80` / `-0.50%`, min `872.77` / `+4.83%`).

## File Size Checks

- `crates/slime-check/src/ty.rs`: 1,498 lines (`<= 1,500`)
- `crates/slime-check/src/views/return_loans.rs`: 1,498 lines (`<= 1,500`)
- `crates/slime-lower/src/mir_lower.rs`: 1,479 lines (`<= 1,500`)
- `crates/slime-check/src/linear.rs`: 1,466 lines (`<= 1,500`)
- `crates/slime-lower/src/t10.rs`: 1,701 lines (already `> 1,500` on `24f28042` after `L03`; net reduced by 18 lines in Phase B2c/ZST cleanup)

## Remaining Risks & Open Items

- **`yield` status:** explicitly **proposed**; full language-level stabilization belongs to spec review.
- **`zip`+`filter` over non-`Copy` `Vec<String>`:** predicate clones in `PullIter::Filter` are eliminated by shared borrowing (`&T`); `PullIter::Seq` still clones non-`Copy` row elements into tuple storage (`zip_filter_str` runs with `allocs=12, frees=12` for 7 initial allocs, zero leaks). Borrowing rows through `PullIter::Zip` tuples is left as follow-up.
- **Generator consumer early-`return`:** `__gen_drop_<fid>` runs active `defer` cleanups on consumer early `break` (and normal exhaustion as a no-op); early `return` from inside `for v in gen()` is not yet hooked into `owned_scopes` custom drop calls.
- **`contracts/v007_ops.toml` `Vec.sort_by_key` & `{Array, Slice}.sort_by_key`:** now added directly in `contracts/v007_ops.toml` after `L09` merged at `115b7d6b`; temporary `slime-hir` fallbacks removed.
- **`crates/slime-cli/src/upgrade.rs` & `crates/slime-pkg/src/trust.rs`:** minimal exhaustive-match updates claimed on D03 after `P02` merged at `c1e77ac7`.
- **Pre-existing upstream failures (not introduced by D03):**
  - `slime-db --test r13_repo_attack`: panics at `crates/slime-lower/src/collections/storage.rs:54` (`L03` commit `4813c218`) on `conformance/cases/feature/ownership_clone_derive.slime` step 1.
  - `slime-lower --test lists_maps_closures` (`fix3a`, `fix4`): fails `L06` commit `c6c7ca68` `E0315` requiring explicit `uses { Console }` on `pub fn run()`.
  - `slime-lower --test h09_split_guard`: upstream `shake.rs` (1,666 lines) and `semantics.rs` (>1,500 lines).
  - `trap_diagnostics::trig_stale_handle` (`L03`). (`cli_command_goldens::restore` was fixed in `P02` `c1e77ac7`.)
  - `tools/ci_perf_guard.py:173` checkout-path-length skew (mitigated here with equal 45-char worktree paths).
- **Deferred host/campaign checks:** quiet-machine rerun of `shop.release_build_ms`, Linux and Windows CI verification, and full scorecard campaigns for `A01`, `A04`, and `A33`.
- **Note on source landmarks:** `docs/v0.1.0/work/D03.md` cites reference snapshot `cdc18ee3`; actual edits target the post-`H08`/`H09` split layout on `v0.1.0/integration` (`24f28042`).
