# C03 Evidence — Give running out a defined answer

- **Work order:** C03 (`docs/v0.1.0/work/C03.md`)
- **Branch:** `v0.1.0/work/C03-give-running-out-a-defined-answer`
- **Start base:** `1201c701296c784d73f0e0f99cfede5be64a6579` (`origin/v0.1.0/integration`)
- **Proof-first failing commit:** `1313eb77` (`test(C03): add proof-first failing tests for depth, stack growth, and TLS frames`)
- **Core implementation commit:** `c52be2c1` (`feat(C03): unify call-depth parity, growing fiber stacks, TLS frames, and scope memory budgets`)
- **Follow-up commits:**
  - `6ca432ac` — deduplicate POSIX fiber `mmap`/`mprotect` and `ST_FIBER_NOINLINE` so full runtime C stays under the post-`C01-A` ratchet (`45,089` -> later `45,113` -> `46,887` on integration; zero ratchet bump by C03)
  - `afd11635` — define `ST_FIBER_NOINLINE` outside sanitizer `#if` block and add Linux `_GNU_SOURCE` / `_DARWIN_C_SOURCE` guards in `c03_growing_stack.c`
  - `354f4769` — replace `.unwrap()`/`.unwrap_err()` in `crates/slime-mir/src/limits/budget.rs` unit tests for `clippy::unwrap_used`
  - `d0d217f9` — fix `buffer.rs` `phi` predecessor `%allocate -> %new_go` after checked multiplication (caught by `ci_perf_guard.py` on `apps/dispatch/server/dispatch.slime`) and replace remaining test `.unwrap()`/`.unwrap_err()` calls
- **Merged integration commits:** `f2e20845`, `376ced7f`, `ff6491cc`, `7fab8ce6` (latest merge `8a2dad10e7aaffe718d23c1afdb6bcc9d026acae`, zero file overlap with `ff6491cc..7fab8ce6`)
- **Applicable scorecard rows:** `A01`, `A03`, `A22` (stricter inherited limits preserved)

## Environments

- **Primary (macOS ARM64, pre-throttle baseline + post-fix runs):** Apple M5 Max, Homebrew Clang `23.1.8`, Homebrew rustup (`cargo`/`rustc`).
- **Secondary (Linux x86-64, remote `boat.dev --from slime-v010-base`):** Ubuntu `24.04` (`7.0.0-44-generic`), `PAGESIZE=4096`, `vm.max_map_count=1048576`, `clang 23.1.8`, `rustc 1.101.0` (`4fe83d837 2026-12-22`), `node v24.22.1`. All remote sandboxes (`bx_pswqysep`, `bx_t6vpmmc9`, `bx_vhr2k7g2`, `bx_mksutvek`, `bx_y97j9cjv`, `bx_4wm8cg4g`, `bx_rra8vh3b`) were auto-deleted by `boat run`.

## Changes

1. **Shared limits & memory-budget core (`crates/slime-mir/src/limits/{mod,budget}.rs`, `crates/slime-mir/src/lib.rs`):**
   - Unified constants: `DEFAULT_MAX_CALL_DEPTH = 512`, `DEFAULT_TASK_STACK_INITIAL_BYTES = 256 KiB`, `DEFAULT_TASK_STACK_MAX_BYTES = 8 MiB`, `DEFAULT_MAX_STACK_BYTES = 6 MiB`, `UNLIMITED_MEMORY_BYTES = u64::MAX`, `STACK_FRAME_TRACK_THRESHOLD_BYTES = 1024`.
   - Added `AllocErrorKind`, `AllocError`, `checked_alloc_bytes`, `MemoryBudgetStats`, `MemoryScopeToken`, and monotonic nested `MemoryBudget` (inner scopes can only tighten, never loosen enclosing limits; `set_fail_on_alloc(nth)` fault injection).
   - Added `CallDepthPlan` and `analyze_call_depth(module, extra_roots, max_depth)` (Kahn topological sort, cycle/indirect/address-taken detection, forward propagation to callees and backward propagation to callers) so small acyclic DAG functions emit zero depth-tracking overhead while every function on a path reaching `max_depth` counts frames identically across backends.
2. **VM (`crates/slime-vm/src/limits/mod.rs`, `lib.rs` +1 line, `vm.rs`, `value.rs`, `iter/rvalues.rs`, `iter/statements.rs`):**
   - `VmConfig::default` uses `DEFAULT_MAX_CALL_DEPTH`; `Vm` embeds `MemoryBudget` synced with `max_memory_bytes`/`reserved_bytes`.
   - `Rvalue::Alloc` uses `checked_alloc_bytes`, guards `total > (1u64 << 40)` against lazy OS virtual overcommit OOM-kills, and uses `Vec::try_reserve_exact` + `resize_with`.
   - Added fallible `TableInstance::try_new`, `ColumnsInstance::try_new`, and `slots.try_reserve(1)?`.
   - Fixed `vm_type_bytes` -> recursive `vm_type_bytes_in(module, ty, depth)` so `Type::Array`, `Struct`, `Tuple`, and `Enum` charge full element bytes instead of `size_of::<Value>()`.
   - Switched `TableNew`, `ColumnsNew`, `TableInsert`, `TableReserve`, `ColumnsReserve`, and `ColumnsPush` to checked byte math and budget tracking.
3. **Cranelift JIT (`crates/slime-cranelift/src/limits/mod.rs`, `lib.rs`, `runtime.rs`, `session/mod.rs`, `trampoline/mod.rs`, `lower.rs`, `patterns/rt.rs`, `iter/{buffer,table,columns}.rs`):**
   - `JitOptions::default` and `call_simd_kernel` use `DEFAULT_MAX_CALL_DEPTH` (fixing `1024 -> 512`).
   - Added `stack_bytes` and `max_stack_bytes` to `JitContext` with `safe_max_stack_bytes()` (queries `pthread_get_stackaddr_np`/`pthread_get_stacksize_np` on macOS and `pthread_getattr_np`/`pthread_attr_getstack` on Linux, subtracting `256 KiB` headroom, capped at `DEFAULT_MAX_STACK_BYTES`).
   - Tracked and restored cumulative `stack_bytes` in `lower.rs` when `frame_bytes > DEFAULT_MAX_STACK_BYTES || frame_bytes >= STACK_FRAME_TRACK_THRESHOLD_BYTES`.
   - Exposed `enter_memory_scope`, `leave_memory_scope`, `set_alloc_fail_on`, and `memory_budget_stats` on `LiveSession`, charged `rt_alloc` / `rt_table_*` / `rt_columns_*` via `type_size_abi`, and switched to fallible `AlignedBuf::try_new_zeroed_for` and `try_new`.
4. **LLVM Native & Wasm32 (`crates/slime-llvm/src/limits/mod.rs`, `lib.rs`, `emit.rs`, `calls/function.rs`, `ops/{module,term,emitter}.rs`, `runtime/{allocator,buffer,columns,tables}.rs`):**
   - Emits thread-local (native) / global (wasm32) `@__slime_depth` and `@__slime_stack_bytes` only when required by `analyze_call_depth` / `needs_stack_guard`.
   - Enforces `DEFAULT_MAX_CALL_DEPTH` (512) and cumulative stack-byte guards across all `TrapMode`s (`TrapCode`, `TrapSite`, `Unreachable`) and targets (`Native`, `Wasm32`); restores depth/stack on `Return`; guards `__slime_frame_set_site` to `TrapMode::TrapSite`.
   - Guarded native `__slime_alloc` and `__slime_try_alloc` against `bytes > PTRDIFF_MAX` (`9223372036854775807`).
   - Replaced unchecked `mul i64` with `@llvm.umul.with.overflow.i64` in `buffer.rs`, `columns.rs`, and `tables.rs` (fixing `%data = phi ptr [ null, %entry ], [ %storage, %new_go ]` in `buffer.rs`), and changed `tables.rs` `grow_slots` to fallible `__slime_try_alloc` freeing `%new_s` via `gs_oom_free_s:` if `%new_fl` allocation fails.
5. **Trusted C Runtime (`runtime/slime-rt-c/parts/slime_rt/01_trap_table_parser.inc`, `slime_rt.c`):**
   - Made `g_frame_depth`, `g_frame_funcs`, `g_frame_sites`, and `g_last_site_id` `_Thread_local` via `SLIME_TLS` under C11 non-freestanding (omitting `!defined(__STDC_NO_THREADS__)` because macOS Clang defines it while supporting `_Thread_local`).
   - Compacted early-return guards in `format_float_operand` (`slime-rt-c` core `4,116 / 8,000`, `-10` lines below `4,126`).
6. **Growing POSIX Fiber Stacks (`runtime/slime-rt-tasks/parts/slime_tasks/02_fibers.inc`, `slime_tasks.c`):**
   - Default `256 KiB` POSIX fiber stacks reserve an `8 MiB` `PROT_NONE` mapping with `256 KiB` initially writable; `st_guard_sigaction` doubles writable stack pages in place with `mprotect` on demand up to `8 MiB`, preserving hard guard-page overflow trace and `_exit(134)` beyond `8 MiB`. Explicit `slime_task_pool_set_stack_size` retains fixed caps.
   - Under ASan/TSan, maps `PROT_READ|PROT_WRITE` up to `want_max` (guard remains `PROT_NONE`) and defines `ST_FIBER_NOINLINE` unconditionally.

## Proof-First Before vs After

Baseline failing controls were captured on macOS ARM64 at `1201c701` (`1313eb77`):

| Test | Baseline (`1201c701`) | Post-fix |
| --- | --- | --- |
| `c03_tls_frames` | FAIL (`depth corrupted across threads`) | PASS (macOS & Linux `-O2 -Werror -pedantic`, ASan+LSan+UBSan, TSan) |
| `c03_growing_stack` `control_64k_fiber_stack` | PASS | PASS (macOS & Linux) |
| `c03_growing_stack` `proof_1_28mib_fiber_stack_growth` | FAIL (`exit=134`, fixed `262144 B`) | PASS (macOS & Linux `-O2`, Linux ASan+LSan+UBSan & TSan) |
| `c03_growing_stack` `control_16mib_guard_overflow_trace` | — | PASS (macOS & Linux `-O2`; skipped under ASan/TSan by design) |
| `slime-llvm::c03_limits_proof_first` `control_vm_and_native_shallow_recursion_succeed` | PASS | PASS (macOS & Linux) |
| `slime-llvm::c03_limits_proof_first` `proof_native_trap_code_deep_recursion_traps_oom_not_sigsegv` | FAIL (`exit=0`, expected `107`) | PASS (macOS & Linux) |
| `slime-llvm::c03_limits_proof_first` `proof_native_mutual_recursion_depth_matches_vm` | FAIL (`exit=0`, expected `107`) | PASS (macOS & Linux) |
| `slime-llvm::c03_limits_proof_first` `proof_native_big_frame_under_512_traps_oom_not_sigsegv` | FAIL (`exit=2`, expected `107`) | PASS (macOS & Linux) |
| `slime-llvm::c03_limits_proof_first` `proof_wasm32_trap_code_emits_depth_check_and_buffer_uses_checked_mul` | FAIL | PASS (macOS & Linux) |

## Verification Commands & Results

### Contracts, Amalgamation, Static & Docs Checks

```bash
python3 runtime/tools/amalgamate.py --check
python3 runtime/contracts/check_contracts.py --trusted-only
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration...HEAD
```

- `amalgamate.py --check`: `runtime amalgamations fresh: 10 files` (on `8a2dad10`).
- `check_contracts.py --trusted-only`: `trusted contracts OK: slime-rt-c (4116 / 8000 lines), inventory & witnesses verified, generated wrappers fresh` (on `8a2dad10`).
- `swarm.py verify --against origin/v0.1.0/integration` and `git diff --check`: clean (re-verified on final evidence commit before submit).

### Linux x86-64 C & Sanitizer Suites (`boat.dev --from slime-v010-base`)

```bash
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -pthread -Iruntime/slime-rt-tasks runtime/slime-rt-tasks/tests/c03_growing_stack.c -lm -o /tmp/c03_gs_o2 && /tmp/c03_gs_o2
clang -std=c11 -O1 -g -fsanitize=address,undefined -fno-omit-frame-pointer -Wall -Wextra -Werror -pedantic -pthread -Iruntime/slime-rt-tasks runtime/slime-rt-tasks/tests/c03_growing_stack.c -lm -o /tmp/c03_gs_asan && ASAN_OPTIONS=detect_leaks=1 /tmp/c03_gs_asan
clang -std=c11 -O1 -g -fsanitize=thread -fno-omit-frame-pointer -Wall -Wextra -Werror -pedantic -pthread -Iruntime/slime-rt-tasks runtime/slime-rt-tasks/tests/c03_growing_stack.c -lm -o /tmp/c03_gs_tsan && /tmp/c03_gs_tsan
clang -std=c11 -O2 -pthread -Iruntime/slime-rt-tasks runtime/slime-rt-tasks/tests/s04_proof_first.c -lm -o /tmp/s04_pf && /tmp/s04_pf
clang -std=c11 -O2 -pthread -Iruntime/slime-rt-tasks runtime/slime-rt-tasks/slime_tasks.c runtime/slime-rt-tasks/tests/s04_scale_suite.c -lm -o /tmp/s04_scale_o2 && /tmp/s04_scale_o2
clang -std=c11 -O1 -g -fsanitize=address,undefined -fno-omit-frame-pointer -pthread -Iruntime/slime-rt-tasks runtime/slime-rt-tasks/slime_tasks.c runtime/slime-rt-tasks/tests/s04_scale_suite.c -lm -o /tmp/s04_scale_asan && ASAN_OPTIONS=detect_leaks=1 /tmp/s04_scale_asan
clang -std=c11 -O1 -g -fsanitize=thread -fno-omit-frame-pointer -pthread -Iruntime/slime-rt-tasks runtime/slime-rt-tasks/slime_tasks.c runtime/slime-rt-tasks/tests/s04_scale_suite.c -lm -o /tmp/s04_scale_tsan && /tmp/s04_scale_tsan
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -pthread -Iruntime/slime-rt-c runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/tests/c03_tls_frames.c -lm -o /tmp/c03_tls_o2 && /tmp/c03_tls_o2
clang -std=c11 -O1 -g -fsanitize=address,undefined -fno-omit-frame-pointer -pthread -Wall -Wextra -Werror -pedantic -Iruntime/slime-rt-c runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/tests/c03_tls_frames.c -lm -o /tmp/c03_tls_asan && ASAN_OPTIONS=detect_leaks=1 /tmp/c03_tls_asan
clang -std=c11 -O1 -g -fsanitize=thread -fno-omit-frame-pointer -pthread -Wall -Wextra -Werror -pedantic -Iruntime/slime-rt-c runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/tests/c03_tls_frames.c -lm -o /tmp/c03_tls_tsan && /tmp/c03_tls_tsan
clang -std=c11 -O2 -DSLIME_FREESTANDING -ffreestanding -pedantic -Wall -Wextra -Iruntime/slime-rt-c -c runtime/slime-rt-c/slime_rt.c -o /tmp/slime_rt_fs.o
clang -std=c11 -O2 -pthread -Iruntime/slime-rt-tasks bench/v010/s04_concurrency_scorecard.c -lm -o /tmp/s04_sc && /tmp/s04_sc --max-tasks 100000 --fibers 256
```

- `c03_growing_stack` (`afd11635`, `bx_t6vpmmc9`): `-O2 -Werror -pedantic` **3/3 PASS**; ASan+LSan(`detect_leaks=1`)+UBSan **PASS** (guard overflow skipped in sanitizer build); TSan **PASS**.
- `s04_proof_first` (`afd11635`, `bx_t6vpmmc9`): **6/6 PASS**.
- `s04_scale_suite` (`afd11635`, `bx_t6vpmmc9`): **7/7 PASS** under `-O2`, ASan+LSan+UBSan, and TSan.
- `c03_tls_frames` (`c9c30f36`, `bx_vhr2k7g2`): **PASS** under `-O2 -Werror -pedantic`, ASan+LSan+UBSan, and TSan; `slime_rt.c` freestanding compile **PASS**.
- `s04_concurrency_scorecard --max-tasks 100000 --fibers 256` (`d0d217f9`, `bx_mksutvek`): **PASS** (`[bursts] rounds=5 n=100000 plateau_bytes=256 max_rss_mib=45.17 PASS`, `[fibers] n=256 page_sz=4096 stack_b=262144 park_ms=2.82 reserved_mib=2049.05 committed_mib=1.05 rss_delta_mib=0.00 rss_b_per_fiber=0.0 idle_reserved_kib=8196.2`).

### Linux x86-64 Rust, Clippy & Docs Suites (`boat.dev --from slime-v010-base`)

```bash
cargo test --locked -p slime-mir --lib limits
cargo test --locked -p slime-vm --lib --test w04_vm_exec_snapshot
cargo test --locked -p slime-cranelift --test c03_limits_parity
cargo test --locked -p slime-llvm --test c03_limits_proof_first
cargo test --locked -p slime-llvm --test c03_limits_parity
cargo test --locked -p slime-llvm --test l11_alloc_and_zst
cargo test --locked -p slime-lower --test trap_diagnostics
cargo test --locked -p slime-lower --test l08_comptime_and_derives round2_memory_budget_enforced_on_with_capacity
cargo test --locked -p slime-cranelift --test differential diff_fibonacci_and_call_depth
cargo clippy --locked --workspace --all-targets -- -D warnings
SLIME_BIN=/tmp/slime_bins/slime_cand SLIME_BIN_PREBUILT=1 bash tools/check_docs_codeblocks.sh
```

- `slime-mir --lib limits` (`c9c30f36`, `bx_vhr2k7g2`): **3/3 PASS**.
- `slime-vm --lib --test w04_vm_exec_snapshot` (`36e48c2f`, `bx_y97j9cjv`, post-W04 merge): **7/7 + 3/3 PASS**.
- `slime-cranelift --test c03_limits_parity` (`d0d217f9`, `bx_mksutvek`): **4/4 PASS** (0.15s).
- `slime-llvm --test c03_limits_proof_first` (`d0d217f9`, `bx_mksutvek`): **5/5 PASS** (0.35s).
- `slime-llvm --test c03_limits_parity` (`d0d217f9`, `bx_mksutvek`): **3/3 PASS** (0.18s).
- `slime-llvm --test l11_alloc_and_zst` (`d0d217f9`, `bx_mksutvek`): **6/6 PASS** (1.13s).
- `slime-lower --test trap_diagnostics` (`c9c30f36`, `bx_vhr2k7g2`, after PR #123 merge): **4/4 PASS** (0.83s).
- `slime-lower --test l08_comptime_and_derives round2_memory_budget_enforced_on_with_capacity` (`c9c30f36`, `bx_vhr2k7g2`): **1/1 PASS**.
- `slime-cranelift --test differential diff_fibonacci_and_call_depth` (`c9c30f36`, `bx_vhr2k7g2`): **1/1 PASS**.
- `cargo clippy --locked --workspace --all-targets -- -D warnings` (`d0d217f9`, `bx_mksutvek`): **0 warnings**.
- `check_docs_codeblocks.sh` (`36e48c2f`, `bx_y97j9cjv`): **95/95 OK** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`).

### Paired Equal-Length Size & Perf Guard (`ff6491cc` vs `36e48c2f`, Linux x86-64 `boat.dev`)

Both checkouts used equal-length paths (`/tmp/slime_base` and `/tmp/slime_cand`, 15 chars each) and separate release `CARGO_TARGET_DIR`s. No `SLIME_PERF_OVERRIDE` was used and `tools/ci_perf_baseline.json` was untouched.

**Sizes (`bx_y97j9cjv` & `bx_rra8vh3b`, exact across all pairs):**

| Metric | Base (`ff6491cc`) | Candidate (`36e48c2f`) | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` | `41,756,656` | `41,806,216` | `+49,560 B` (`+0.119%`) |
| `hello.binary_bytes` | `4,816` | `4,816` | `+0 B` (`+0.000%`) |
| `dispatch.binary_bytes` | `119,664` | `119,664` | `+0 B` (`+0.000%`) |
| `dispatch.cache_bytes` | `35,737` | `35,732` | `-5 B` (`-0.014%`) |
| `shop.binary_bytes` | `150,672` | `150,672` | `+0 B` (`+0.000%`) |
| `shop.cache_bytes` | `50,230` | `50,239` | `+9 B` (`+0.018%`; all 7 CGU `object_bytes` exact `+0 B`) |
| `order_service.binary_bytes` | `317,488` | `317,776` | `+288 B` (`+0.091%`) |
| `order_service.cache_bytes` | `191,319` | `191,328` | `+9 B` (`+0.005%`; all 8 CGU `object_bytes` exact `+0 B`) |

**Timings (`bx_rra8vh3b`, 20 alternating pairs `check_ms`, 8 alternating pairs `release_build_ms`):**

| Target | `check_ms` (med / p10 / min) | `release_build_ms` (med / p25 / min, `cand<=base`) |
| --- | --- | --- |
| `dispatch` | `25.67 -> 24.75` (`-3.58%`) / `-4.53%` / `-19.92%` | `1654.4 -> 1663.6` (`+0.56%`) / `-3.43%` / `+1.42%` (`5/8`) |
| `shop` | `33.13 -> 33.56` (`+1.30%`) / `+14.99%` / `-8.20%` | `1656.5 -> 1706.0` (`+2.99%`) / `-0.72%` / `+1.99%` (`3/8`) |
| `order_service` | `57.58 -> 56.16` (`-2.47%`) / `-2.00%` / `-1.28%` | `4465.2 -> 4540.7` (`+1.69%`) / `-3.81%` / `-3.80%` (`5/8`) |

Note on shared-host VM jitter: an earlier single-run `ci_perf_guard.py` (`bx_mksutvek`) showed `shop +18.6%` / `order_service +25.0%` alongside `hello.check_ms -38.7%`, and an earlier 6-pair run (`bx_y97j9cjv`) showed `+4.2%..+9.0%` on `check_ms` (even though `slime check` invokes zero C03 code) and `+5.3%..+6.4%` on `release_build_ms`. Re-measuring on `bx_rra8vh3b` confirmed `dispatch`/`order_service` medians within `+1.7%` and `shop` `p25 -0.72%` / `min +1.99%` (`object_bytes` exact `+0 B` on every CGU of `shop` and `order_service`).

### Earlier macOS ARM64 Post-Fix Runs (before host memory throttle)

- `c03_growing_stack` (`-O2`): **3/3 PASS**; `s04_proof_first` (`-O2`): **6/6 PASS**.
- `c03_tls_frames` (`-O2 -Werror -pedantic`, ASan+UBSan, TSan): **PASS**; freestanding compile: **PASS**.
- `s04_scale_suite` (`-O2`, ASan+UBSan, TSan), `test_slime_rt`, `test_l11_memory`: **PASS**.
- `slime-mir --lib limits`: **3/3 PASS**; `slime-llvm --test c03_limits_proof_first`: **5/5 PASS**.

## Remaining Risks & Honest Disclosures

- **Green fibers vs OS-thread-local `g_frame_depth`:** `g_frame_depth` in `slime-rt-c` is `_Thread_local` per OS thread. Saving/restoring it across cooperative `st_fiber_swap` yields in `slime-rt-tasks` was intentionally omitted to avoid coupling standalone `slime_tasks.c` to `slime_rt.c`.
- **Wasm32 runtime execution:** `TrapMode::TrapCode` depth-check IR emission (`@__slime_depth`, `icmp ult i32`) and checked buffer multiplication are verified in `slime-llvm::c03_limits_proof_first`; live Node/Wasmtime execution of deep recursion in Wasm32 was not run in C03.
- **Cold fiber count:** `s04_concurrency_scorecard` ran `--max-tasks 100000 --fibers 256` on Linux (not `100,000` cold fibers under C03's `8 MiB` virtual growing-stack reservations).
- **Platform coverage & macOS rerun:** Windows x86-64 and Linux ARM64 were not run in C03. Final post-fix macOS ARM64 reruns of `crates/slime-vm/src/lib.rs`, `slime-cranelift::c03_limits_parity`, `slime-llvm::c03_limits_parity`, `buffer.rs` phi fix, and final `02_fibers.inc` were paused under the active local macOS memory throttle (`boat.dev` Linux x86-64 verified all of them).
- **Quiet-host timing:** `shop.release_build_ms` median showed `+2.99%` on shared-VM 8-pair runs (`p25 -0.72%`, `min +1.99%`, exact `+0 B` `object_bytes`); a quiet dedicated-host run can confirm `<= 2.0%`.
- **Campaign scorecard rows:** Full `A01`, `A03`, and `A22` campaign-level scale rows outside C03's test suite remain open.
