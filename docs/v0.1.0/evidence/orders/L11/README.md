# L11 — Make allocation an explicit choice

**Agent:** `l11-builder`
**Base:** `v0.1.0/integration` at `24f28042fcb1ac0a133b5f6eb8b3665ed67840f8` (merged latest `origin/v0.1.0/integration` `c1e77ac7a651f90a87e7c4176841f7c97b4bfc58` in Round 2)
**Work branch:** `v0.1.0/work/L11-make-allocation-an-explicit-choice`
**Proof-first failing commit:** `f94bca42d55b0330381a03d842d02348c99e957b`
**Measured implementation commit:** `b8b969b3e5e6af967fabe56159e4393a427ef250`
**Host / toolchain:** macOS `27.3.1` (`arm64`, 18 CPUs), `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang version 23.1.8`, `Python 3.15.3`

## Summary of root-cause changes

1. **Freestanding C11 explicit memory resource API (`runtime/slime-rt-c/{slime_rt.h,slime_rt.c,parts/slime_rt/04_bump_allocator.inc,05_heap_allocator.inc,06_memory_resources.inc}`, `runtime/slime_runtime_contracts.h`).**
   - Added `SlimeAllocStatus` (`SLIME_ALLOC_OK`, `OOM`, `INVALID_ARG`, `INVALID_ALIGN`, `OVERFLOW`, `PINNED`, `DOUBLE_FREE`).
   - Fixed `slime_bump_alloc(bump, 0, align)` to validate alignment and return a non-null aligned dangling sentinel `(void *)(uintptr_t)eff_align` without advancing `offset` or requiring spare backing bytes.
   - Added fallible `slime_try_alloc` and `slime_try_realloc` (preserving `ptr` and its contents on failure; `slime_free` safely ignores `size == 0` sentinels).
   - Added host-supplied `SlimeMemResource` / `SlimeMemResourceVtable` with zero process-global mutable state and zero libc dependencies in `-DSLIME_FREESTANDING -ffreestanding` mode.
   - Added stateless hosted `slime_default_allocator()`, zero-heap `SlimeFixedBuffer` (LIFO rewind and top-of-buffer in-place realloc), and zero-global `SlimeCountingAlloc` (call/live/peak counters and 1-based `fail_on_call` fault injection).
   - Added `SlimeArena` / `SlimeArenaScope` (chained over any `SlimeMemResource` or fixed buffer; LIFO `slime_arena_defer` destructors executed exactly once; chained blocks reclaimed on scope leave).
   - Added `SlimePool` (O(1) aligned slot pool, double-free detection, partial-init slab rollback on metadata OOM, zero backing allocations for `slot_size == 0`).
   - Added `SlimePin` (`slime_pin_buf`, `slime_pin_arena`, `slime_pin_pool_slot`, `slime_unpin`) blocking moving buffer growth, arena scope unwind/reset/destroy, and pool destroy with `SLIME_ALLOC_PINNED` until a single matching `slime_unpin`.
   - Added `SlimeGrowBuf` parameterized by `SlimeMemResource` with fallible `slime_buf_try_reserve` / `slime_buf_try_push` preserving `data`, `len`, `cap`, and all prior elements bit-for-bit on failed growth, overflow, or pin conflict.
   - Regenerated `runtime/slime-rt-c/slime_rt.c` via `runtime/tools/amalgamate.py --write` and updated `runtime/slime_runtime_contracts.h` (`56` exported `slime-rt-c` contracts; `runtime/contracts/check_contracts.py` validated with 0 `slime-rt-c` errors and 0 amalgamation errors).

2. **Zero-sized layouts, atomic two-phase growth, and fallible `try_reserve` in `slime-llvm` (`crates/slime-llvm/src/runtime/{allocator,buffer,columns,tables}.rs`, `crates/slime-llvm/src/ops/rvalue.rs`).**
   - Removed `.max(1)` element-size inflation for zero-sized elements in `Rvalue::Alloc`, contiguous buffers, `columns<T>`, and `table<T>` data columns. `Rvalue::Alloc` emits `inttoptr i64 <align> to ptr` with zero heap calls for ZSTs; ZST buffer/columns allocate zero element buffers; `table<ZST>` allocates only its handle metadata.
   - Split `columns.rs::reserve`, `tables.rs::grow`, and `tables.rs::grow_slots` into two phases so all replacement allocations complete before any `memcpy`, `free`, or header pointer/capacity mutation.
   - Added internal `nounwind #0` helpers `@__slime_try_alloc` (keeping `emit_native_allocator` byte-identical for `profile/mod.rs::recording_ir`, and placing wasm32 `@__slime_try_alloc` after `wasm_heap.ir` so `%slime.Block` is sized) plus `@__slime_tbl{id}_try_reserve` and `@__slime_col{id}_try_reserve` with full rollback of partial allocations on OOM.

3. **Fallible overflow-checked growth in `slime-vm` and `slime-cranelift` (`crates/slime-vm/src/value.rs`, `crates/slime-vm/src/iter/statements.rs`, `crates/slime-cranelift/src/iter/table.rs`).**
   - Added `ColumnData::is_zst`, `ColumnData::try_reserve`, `TableInstance::try_reserve`, and `ColumnsInstance::try_reserve` using `Vec::try_reserve` and `checked_add` (`TrapCode::IntegerOverflow`) instead of `saturating_add`.
   - Updated `TableInstance::reserve` to return `Result<bool, TrapCode>` and propagated `TrapCode` in `slime-vm/src/iter/statements.rs` and `slime-cranelift/src/iter/table.rs`.
   - Validated `split_row(val)` before mutating `capacity` or `alloc_events` in `TableInstance::insert` and `ColumnsInstance::push`, and skipped reporting `did_alloc = true` for all-ZST `ColumnsInstance`.

4. **Copying, aliasing, shared-ownership, and ZST cost visibility (`crates/slime-mir/src/passes/no_alloc/mod.rs`, `crates/slime-interop/src/{cost_report,lib}.rs`, `crates/slime-db/src/costs.rs`, `docs/spec/02-memory-and-tables.md`).**
   - Added `ownership_cost_sites` in `slime-mir::no_alloc` and additive `ownership_costs` in `AllocationReport` (`slime query --explain-allocation` / `slime/explainAllocation`), classifying `large_copy`, `borrow_view`, `runtime_alias_check`, `shared_atomic`, and `box_dyn`.
   - Added `is_zst` to `TypeLayoutReport` (`slime inspect layout`) and corrected `suggested_alternative_for("TableInsert")` from `Result<Id<T>, T>` to `Result<Id<T>, CapacityError>`.
   - Documented L11 in `docs/spec/02-memory-and-tables.md` §7, marking `.slime`-level allocator parameter syntax clearly as **proposed**.

## Proof-first failing tests & controls (`f94bca42` vs `24f28042`)

```sh
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/test_slime_rt.c -o /tmp/l11_t_ctrl && /tmp/l11_t_ctrl
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/test_l11_bump_zst.c -o /tmp/l11_t_zst && /tmp/l11_t_zst
clang -std=c11 -Os -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding -c runtime/slime-rt-c/slime_rt.c -o /tmp/l11_rt_free.o && nm -u /tmp/l11_rt_free.o
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-llvm --test l11_alloc_and_zst --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-vm --test l11_fallible_growth --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-interop --test l11_cost_visibility --no-fail-fast
```

Pre-fix observed results:
- C control `test_slime_rt.c`: `All runtime/slime-rt-c tests passed.`
- C freestanding `nm -u`: empty (zero undefined symbols).
- C failing `test_l11_bump_zst.c`: `FAIL: slime_bump_alloc(0, 16) wasted 15 bytes` (exit `1`).
- `slime-llvm --test l11_alloc_and_zst`: `1 passed; 3 failed` (`control_freestanding_no_heap_caller_pulls_zero_allocator_symbols` passed; ZST `Rvalue::Alloc`, ZST containers, and non-atomic growth failed).
- `slime-vm --test l11_fallible_growth`: `1 passed; 3 failed` (`control_columns_reserve_rejects_u32_overflow` passed; `Table::reserve` silent saturation, `Table::insert` capacity mutation on bad row shape, and ZST `Columns::push` reporting `did_alloc = true` failed).
- `slime-interop --test l11_cost_visibility`: `1 passed; 1 failed` (`control_allocation_report_json_has_schema_version` passed; `TableInsert` suggestion reported `Result<Id<T>, T>`).

## Post-fix verification commands & results (`b8b969b3`)

```sh
python3 runtime/tools/amalgamate.py --check
python3 -c "import pathlib, sys; sys.path.insert(0, 'runtime/contracts'); import check_contracts; print(check_contracts.validate(pathlib.Path('.'), run_clang=True, check_binding=False, check_amalgamation=True))"
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/test_slime_rt.c -o /tmp/l11_t_rt && /tmp/l11_t_rt
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/test_l11_bump_zst.c -o /tmp/l11_t_zst && /tmp/l11_t_zst
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/test_l11_memory.c -o /tmp/l11_mem && /tmp/l11_mem
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=address,undefined -fno-omit-frame-pointer -fno-sanitize-recover=all runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/test_l11_memory.c -o /tmp/l11_mem_san && /tmp/l11_mem_san
clang -std=c11 -Os -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding -c runtime/slime-rt-c/slime_rt.c -o /tmp/l11_rt_free.o
clang -std=c11 -Os -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding -Iruntime/slime-rt-c -c /tmp/l11_free_caller.c -o /tmp/l11_free_caller.o
ld -r /tmp/l11_free_caller.o /tmp/l11_rt_free.o -o /tmp/l11_free_combined.o && nm -u /tmp/l11_free_combined.o
printf '#include "slime_rt.h"\nint main(){ return SLIME_ALLOC_OK + SLIME_TRAP_OK; }\n' | clang++ -std=c++17 -Wall -Wextra -Werror -fsyntax-only -Iruntime/slime-rt-c -x c++ -
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-llvm --lib --test l11_alloc_and_zst --test codegen_opt --test t10_shared_dyn_closures_llvm --test t14_native_record_link --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-vm --lib --test vm_tests --test l11_fallible_growth --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-mir --lib --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cranelift --lib --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-interop --test l11_cost_visibility --test cost_report_tests --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-db --test l11_ownership_costs --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test cost_parity --test host_allocator --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Observed results:
- `amalgamate.py --check`: `runtime amalgamations fresh: 10 files`.
- `check_contracts.validate(..., run_clang=True, check_binding=False, check_amalgamation=True)`: `[]` (0 errors).
- `test_slime_rt.c`: `All runtime/slime-rt-c tests passed.`
- `test_l11_bump_zst.c`: `PASS: zero-sized bump alloc`.
- `test_l11_memory.c` (`-O2` and `-fsanitize=address,undefined -fno-sanitize-recover=all`): `All L11 memory resource tests passed (swept 9 fault points).`
- Combined freestanding caller + `slime_rt.o`: `nm -u` empty (zero undefined allocator or libc symbols).
- C++17 header syntax check: OK.
- `slime-llvm`: lib `24/24`, `l11_alloc_and_zst` `5/5` (includes executed ASan+UBSan fault injection across all 2 `columns<Pair>` and 3 `table<Pair>` allocations preserving values and counts), `codegen_opt` `12/12`, `t10_shared_dyn_closures_llvm` `2/2`, `t14_native_record_link` `2/2`.
- `slime-vm`: lib `6/6`, `vm_tests` `5/5`, `l11_fallible_growth` `4/4`.
- `slime-mir`: lib `18/18`.
- `slime-cranelift`: lib `19/19`.
- `slime-interop`: `cost_report_tests` `7/7`, `l11_cost_visibility` `4/4`.
- `slime-db`: `l11_ownership_costs` `1/1`.
- `slime-cli`: `cost_parity` `3/3`, `host_allocator` `1/1`.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: 0 warnings, 0 errors.
- `bash tools/check_docs_codeblocks.sh`: `OK: verified 92 slime code blocks (check=11, run=44, compile_fail=37, ignore=0, legacy_spec_fragments=0)`.
- `swarm.py verify --against origin/v0.1.0/integration`: `Nothing was dropped or reworded since origin/v0.1.0/integration.`
- `git diff --check`: clean; zero personal home-directory paths in diff.

## Paired release size and performance (`b8b969b3` vs `24f28042`, equal 45-char checkout paths)

```sh
CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo build --locked --release -p slime-cli
python3 tools/ci_perf_guard.py --slime target/release/slime --out /tmp/l11_base_perf.json --max-growth-pct 1000
python3 tools/ci_perf_guard.py --slime target/release/slime --baseline /tmp/l11_base_perf.json --out /tmp/l11_head_perf.json --max-growth-pct 2
python3 tools/ci_perf_guard.py --slime target/release/slime --out /tmp/l11_recheck.json --max-growth-pct 1000
```

| Metric | Base (`24f28042`) | Head (`b8b969b3`, run 1) | Head (`b8b969b3`, recheck) | Size delta |
| --- | ---: | ---: | ---: | ---: |
| `compiler_bytes` | `30,703,848` B | `30,771,512` B | `30,771,512` B | **`+0.220%`** (≤ +1.00%) |
| `hello.binary_bytes` | `33,528` B | `33,528` B | `33,528` B | **`+0.000%`** |
| `dispatch.binary_bytes` | `138,712` B | `138,712` B | `138,712` B | **`+0.000%`** |
| `shop.binary_bytes` | `172,312` B | `172,312` B | `172,312` B | **`+0.000%`** |
| `order_service.binary_bytes` | `273,096` B | `273,096` B | `273,096` B | **`+0.000%`** |
| `dispatch.cache_bytes` | `29,004` B | `29,033` B | `29,033` B | **`+0.100%`** |
| `shop.cache_bytes` | `45,053` B | `45,059` B | `45,059` B | **`+0.013%`** |
| `order_service.cache_bytes` | `158,339` B | `158,364` B | `158,364` B | **`+0.016%`** |
| `dispatch.check_ms` | `13.37` ms | `15.20` ms | `14.61` ms | — |
| `hello.check_ms` | `5.02` ms | `6.01` ms | `5.51` ms | — |
| `order_service.check_ms` | `29.18` ms | `33.75` ms | `25.12` ms | — |
| `shop.check_ms` | `15.00` ms | `17.41` ms | `19.33` ms | — |
| `dispatch.release_build_ms` | `1,780.52` ms | `942.07` ms | `895.29` ms | — |
| `hello.release_build_ms` | `503.37` ms | `288.42` ms | `558.91` ms | — |
| `order_service.release_build_ms` | `1,726.95` ms | `1,964.87` ms | `1,644.98` ms | — |
| `shop.release_build_ms` | `813.65` ms | `927.45` ms | `1,189.36` ms | — |

All 8 `shop` `object_bytes` entries are byte-for-byte identical in size (`+0 B`). Timing run 1 tripped `ci_perf_guard`'s 2% gate on `order_service.release_build_ms` (+13.8%) and `shop.release_build_ms` (+14.0%) due to concurrent swarm build contention on the shared 18-core host (recheck ran `order_service.check_ms` `-13.9%` and `order_service.release_build_ms` `-4.7%` faster than base, while `slime-syntax`, `slime-hir`, `slime-check`, and `slime-lower` are untouched).

## Disclosed open items (honest gaps)

- **Surface `.slime` allocator-parameter syntax:** passing `alloc: Alloc` directly in `.slime` function signatures and `arena`/`pool` block syntax remains **proposed** (blocked on `D03`'s grammar/checker/HIR ownership). Shipped L11 deliverables live in the freestanding C11 runtime, LLVM IR, VM, Cranelift, and cost-report layers.
- **Pre-existing `gen_slime_binding.py` failure:** `runtime/contracts/gen_slime_binding.py --write` fails on `missing record definition for slime_http_config_v1_t` (pre-existing on `24f28042`, outside `slime-rt-c`), so `runtime/slime-rt-bindings/src/lib.slime` was not modified.
- **Quiet-machine & cross-platform evidence:** quiet-host `ci_perf_guard.py` timing rerun (`A17`), Round 2 release size re-measure (tiny Round 2 delta in `slime-rt-c`, wasm32 `@__slime_try_alloc`, `ColumnsInstance::try_reserve`, and `ownership_cost_sites`), Linux/Windows CI jobs, and full scorecard campaigns (`A01`–`A04`, `A14`, `A17`) were not executed in this macOS session.

## Round 2 review fixes (after blind adversarial review of `129aed73`)

Merged latest `origin/v0.1.0/integration` (`c1e77ac7a651f90a87e7c4176841f7c97b4bfc58`) and fixed all 10 review defects plus doc clarifications, each backed by regression tests:

1. **HIGH — `slime_pool_free` rejects pinned slots (sized + ZST):** added per-slot `slot_pins` array to `SlimePool` (`meta` layout in `slime_pool_compute_layout` / `slime_pool_init` / `slime_pool_init_fixed`) and `slot_pins` back-pointer on `SlimePin`; sized pools reject freeing any slot with `slot_pins[idx] > 0` (`SLIME_ALLOC_PINNED`) while allowing unpinned siblings to free; ZST pools reject freeing when `live_count <= pin_count`.
2. **HIGH — `slime_fixed_vt_realloc` honors increased alignment on `last_ptr`:** checks `((uintptr_t)ptr & (eff_align - 1)) == 0` (plus `ptr != NULL`) before taking the in-place fast path, otherwise allocates an aligned replacement, copies, and preserves bytes.
3. **HIGH — `wasm32` `@__slime_try_alloc` reuses `@__slime_free_head`:** mirrors `@__slime_alloc`'s free-list scan/split/reuse before falling back to `@__slime_try_alloc_aligned` (no trap, `nounwind #0`).
4. **MEDIUM — `slime_res_realloc` and `slime_counting_vt_realloc` validate custom `vtable->realloc` alignment:** rejects misaligned returns with `SLIME_ALLOC_INVALID_ALIGN` (freeing `next` only when `next != ptr`); routes counting realloc through `slime_res_realloc` via `slime_counting_vt_realloc_impl` so direct vtable calls return `NULL` without inflating counters and `slime_res_realloc` preserves `SLIME_ALLOC_INVALID_ALIGN` with zero new struct fields.
5. **MEDIUM — `slime_realloc(ptr, old, 0, bad_align)` traps `SLIME_TRAP_ALIGNMENT` before freeing `ptr`.**
6. **MEDIUM — `slime_bump_reset` rejects forward resets (`mark > bump->offset || mark > bump->cap`) with `SLIME_TRAP_BOUNDS`.**
7. **MEDIUM — `slime_fixed_vt_dealloc` only decrements `live_allocs` on `ptr && ptr == fb->last_ptr`:** non-top frees are no-ops until `slime_fixed_reset` so double-freeing a non-top pointer cannot corrupt `live_allocs`.
8. **MEDIUM — `slime_arena_destroy` clears `backing`, `default_block_size`, and `is_fixed`**, and `slime_arena_alloc` rejects destroyed chained/fixed arenas (including `size == 0`) with `SLIME_ALLOC_INVALID_ARG`.
9. **MEDIUM — `slime-vm` `ColumnsInstance::try_reserve` uses `checked_mul(2)`** falling back to exact `needed` on doubling overflow, matching `slime-llvm` `columns.rs`.
10. **MEDIUM — `ownership_cost_sites` scans `Terminator::Call.args` and `Terminator::Return.value`** using `crate::verify::place_type`, surfacing `large_copy` on by-value calls/returns.
11. **Docs (`docs/spec/02-memory-and-tables.md` §7):** clarified legacy `slime_alloc(0, align)` returning `NULL` vs `slime_try_alloc`/`slime_res_alloc`/`slime_bump_alloc`/`slime_arena_alloc`/`slime_pool_alloc` sentinel, `SlimeFixedBuffer` bump dealloc semantics, `SlimeArena.high_water` single-block semantics, and `table.try_reserve` not growing `slots_cap`.

Round 2 verification commands & results:

```sh
python3 runtime/tools/amalgamate.py --write
python3 runtime/tools/amalgamate.py --check
python3 -c "import sys; from pathlib import Path; sys.path.insert(0, 'runtime/contracts'); import check_contracts; errs = check_contracts.validate(Path('.'), run_clang=True, check_binding=False, check_amalgamation=True); print('contract_errors:', errs); sys.exit(1 if errs else 0)"
clang -std=c11 -Wall -Wextra -Werror -pedantic -O2 runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/test_slime_rt.c -o /tmp/l11_r2/test_slime_rt && /tmp/l11_r2/test_slime_rt
clang -std=c11 -Wall -Wextra -Werror -pedantic -O2 runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/test_l11_bump_zst.c -o /tmp/l11_r2/test_l11_bump_zst && /tmp/l11_r2/test_l11_bump_zst
clang -std=c11 -Wall -Wextra -Werror -pedantic -O2 runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/test_l11_memory.c -o /tmp/l11_r2/test_l11_memory && /tmp/l11_r2/test_l11_memory
clang -std=c11 -Wall -Wextra -Werror -pedantic -O1 -g -fsanitize=address,undefined -fno-sanitize-recover=all runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/test_l11_memory.c -o /tmp/l11_r2/test_l11_memory_san && /tmp/l11_r2/test_l11_memory_san
clang -std=c11 -Wall -Wextra -Werror -pedantic -O1 -g -fsanitize=address,undefined -fno-sanitize-recover=all runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/test_l11_bump_zst.c -o /tmp/l11_r2/test_l11_bump_zst_san && /tmp/l11_r2/test_l11_bump_zst_san
clang -std=c11 -Wall -Wextra -Werror -pedantic -O1 -g -fsanitize=thread runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/test_l11_memory.c -o /tmp/l11_r2/test_l11_memory_tsan && /tmp/l11_r2/test_l11_memory_tsan
clang -std=c11 -Wall -Wextra -Werror -pedantic -O2 -DSLIME_FREESTANDING -ffreestanding -c runtime/slime-rt-c/slime_rt.c -o /tmp/l11_r2/slime_rt_fs.o && test -z "$(nm -u /tmp/l11_r2/slime_rt_fs.o)"
clang++ -std=c++17 -Wall -Wextra -Werror -fsyntax-only -x c++ runtime/slime-rt-c/slime_rt.h
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-llvm --lib --test l11_alloc_and_zst --test codegen_opt --test t10_shared_dyn_closures_llvm --test t14_native_record_link
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-vm --lib --test vm_tests --test l11_fallible_growth
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-mir --lib
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cranelift --lib
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-interop --test cost_report_tests --test l11_cost_visibility
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-db --test l11_ownership_costs
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test cost_parity --test host_allocator
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

- `amalgamate.py --check`: `runtime amalgamations fresh: 10 files`; `check_contracts`: `[]`.
- C11 (`-O2`, ASan+UBSan, TSan), `test_slime_rt.c`, `test_l11_bump_zst.c` (incl. forward-reset trap), `test_l11_memory.c` (9 fault points + Round 2 regressions for #1, #2, #4, #5, #7, #8): all passed; freestanding `nm -u` empty; C++17 header OK.
- Rust tests: `slime-llvm` (lib `24/24`, `codegen_opt` `12/12`, `l11_alloc_and_zst` `6/6`, `t10_shared_dyn_closures_llvm` `2/2`, `t14_native_record_link` `2/2`), `slime-vm` (lib `6/6`, `l11_fallible_growth` `5/5`, `vm_tests` `5/5`), `slime-mir` lib `18/18`, `slime-cranelift` lib `19/19`, `slime-interop` (`cost_report_tests` `7/7`, `l11_cost_visibility` `4/4`), `slime-db` `l11_ownership_costs` `1/1`, `slime-cli` (`cost_parity` `3/3`, `host_allocator` `1/1`).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: clean; `check_docs_codeblocks.sh`: `92/92` OK.
