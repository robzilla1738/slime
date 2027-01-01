# S07 Evidence — Make task composition natural

- **Work order:** S07 (`docs/v0.1.0/work/S07.md`)
- **Branch:** `v0.1.0/work/S07-make-task-composition-natural`
- **Base commit at start:** `1201c701296c784d73f0e0f99cfede5be64a6579`
- **Merged integration commit:** `ff6491cc` (Round 3 merge `53dcd3dd`, incl. `C01-E`, `C01-A`, `P05` re-exports, `Z01`, PR #123 `fixed_clock`/CI fixes, PR #124 `p07-closure`, `W04`, `C06`, PR #131 `-1.14 MB` compiler size)
- **Proof-first commit:** `471d104f`
- **Core implementation commit:** `a4488cc6`
- **Round 1 PR head:** `c4611cbc`
- **Round 2 fixes:** `df5b448f` + `65bc73a6` (fixes all 7 blind review defects from `#873`)
- **Round 3 fix:** `42856b7c` (fixes P0 Cranelift JIT handle UAF from `#904` by requiring `@copy` handle-free elements for disjoint `par for` writes)
- **Round 3 evidence commit (final PR head):** updates this evidence file; see PR head for exact submitted SHA.
- **C runtime / binary size delta:** zero S07 edits to `runtime/` (0 B S07 delta on `slime-rt-c`, full-runtime ratchet `45,113` untouched from `ff6491cc`, 0 B S07 delta on `hello`, `dispatch`, `shop`, and `order_service`). No new Cargo dependencies (`Cargo.toml` / `Cargo.lock` untouched). No `SLIME_PERF_OVERRIDE`; `tools/ci_perf_baseline.json` untouched.

## Environments

- **Primary (macOS ARM64):** Apple M5 Max (18 cores), `rustc 1.100.1`, `cargo 1.100.1`, Homebrew Clang `23.1.8`, Node.js.
  - Note: per swarm host memory throttle (`#840`), macOS ran `s07_proof_first`, `s07_proof_par_writes`, `s07_par_disjoint_writes` (VM + Cranelift JIT + LLVM `-O0` ASan/UBSan + `-O3` + freestanding `wasm32`), and full `slime-tasks` before the throttle; remaining CLI E2E, solo 4-core release benchmarks, docs check, and full workspace `clippy -D warnings` ran on Boat Linux x86-64.
- **Secondary (Linux x86-64):** Ubuntu 24.04 (`7.0.0-44-generic`), 4 vCPU, 7.8 GiB RAM (`boat.dev --from slime-v010-base`), `rustc 1.101.0`, Ubuntu Clang `23.1.8`, Node.js `v24.22.1`.

## Deliverables & Root-Cause Changes

### 1. Rust task composition runtime (`crates/slime-tasks`, `#![forbid(unsafe_code)]`, 0 new deps)

- `crates/slime-tasks/src/frame.rs`: added `TaskError::TimedOut` with `Display`.
- `crates/slime-tasks/src/sync.rs`: added generation-counted `SelectNotify` (`Mutex<u64>` + `Condvar`, `version`, `notify`, `wait_since`), `Chan::is_closed()`, `Chan::has_send_waiter()`, `Chan::attach_select_waiter()`, `Chan::detach_select_waiter()`, and lazily allocated `select_waiters: Option<Box<SelectWaiters>>` (zero heap allocation when unused). Notifies select waiters strictly after releasing `self.state` lock in `recv_state`, `try_send_owned`, `poll_send_wait` (including rendezvous `cap == 0` parks), `poll_recv_wait_sequenced`, and `close`.
- `crates/slime-tasks/src/scheduler.rs`: added `TaskStatusSnapshot` (`Runnable`, `Parked`, `Done`, `Cancelled`, `Trapped`), `TaskSnapshot`, `ScopeSnapshot`, hierarchical scope tracking (`parent_scope`, `child_scopes`, `cancel_flag`, `timed_out`, `deadline_timer`), iterative subtree `cancel_scope` (no recursion overflow; timers cancelled after releasing the `scopes` lock), `TaskPool::{scope_with_deadline, inspect_tasks, inspect_scope, inspect_scopes}`, and `TaskScope::{id, child_scope, cancel_token, is_cancelled, timed_out, set_deadline, snapshot, ctx}`. `join_all` reports `Err(TaskError::Trapped)` before `Err(TaskError::TimedOut)`. Dropping a scope detaches it from its parent and cancels any armed `deadline_timer`.
- `crates/slime-tasks/src/compose.rs` (new): typed scoped results (`ScopedHandle<T>`, `spawn_result`, `spawn_result_with_priority`, `join_results`), cancellable races (`RacePoll`, `RaceStep`, `RaceBranch`, `race_tasks`, `race_in_scope`), non-busy-waiting multi-channel select (`SelectOutcome`, `select_recv`, `SelectSet`, `SelectResult`), deadline-bounded child scopes (`run_with_deadline`), concurrent bounded scoped map (`par_map_scoped` with `Arc<F>` — no mutex held across worker calls), backpressured pipelines (`spawn_producer`, `pipe_stage` with `state_tag == 1` resume and `cancel_send_waiter` cleanup on cancellation), and structured single-owner bounded-mailbox actors (`ActorHandle`, `spawn_actor` with once-only `on_stop`).
- `crates/slime-tasks/src/par_for.rs`: added zero-`unsafe` `par_for_disjoint` (recursive `split_at_mut`, `MAX_PAR_WORKERS = 64`, inline `workers == 1` fast path) and order-preserving `par_map` (contiguous overflow-safe `(w * q + w.min(r))..` partitioning with `Vec::extend` slice iteration when `leaf_size == 0`, reusing the main thread's `Vec::with_capacity(len)` buffer directly; dynamic work-stealing with chunk-0 reuse when `leaf_size > 0`).
- `crates/slime-tasks/src/lib.rs`: re-exported the new public APIs.

### 2. Compiler `par for` with proved separate writes (zero C changes, all 4 backends)

- `crates/slime-check/src/t12.rs`: added `ParDisjointAnalysis` in `check_par_for` permitting `out[i] = ...` (for `Vec<T>`, `mut [T]`, `[T; N]`) keyed by the unshadowed unique loop index binder `i` (range or enumerated sequence `par for i, v in arr`). Checks element `Boundary::Scoped` (`E0422`), rejects aliasing with any other captured local via `borrowed_views` (`E0421`), rejects `out[i + 1]`, `out[0]`, `out[j]`, `out[i - 1]`, mutating methods, mutable call arguments, shadowed/mutated `i`, mixed outer scalar mutation, escape of `out` outside `out[i]` (`E0421`), and non-unit return (`E0301`).
- `crates/slime-lower/src/conc/env.rs`: disabled `implicit_ref` for `Type::Slice { mutable: true, .. }` fields unpacked from task environments (1-line change).
- `crates/slime-lower/src/conc/par.rs`: added `extract_disjoint_write_caps` + `collect_disjoint_write_targets_{block,expr}` (recursing across blocks, loops, branches, closures, unary/binary/index/call/method/tuple/array/struct expressions), reborrowing `Vec` via `buffer_view(..., true)`, `mut [T]` via full-length `Rvalue::Subslice`, and `[T; N]` via `0..N` `Rvalue::Subslice`, passing `Operand::Move` (never `Copy`) into the `ParForReduce` environment, and checking `write_caps.is_empty()` in `lo_source`. Reuses existing `MirIntrinsic::ParForReduce` and `slime_par_for_reduce` with zero C changes.
- `crates/slime-mir/src/passes/verify/mod.rs`: added structural anti-spoofing `is_par_disjoint_env(module, sid)` permitting `Type::Slice { mutable: true, elem }` (non-borrow `elem`) in a `view_struct` strictly when the struct never appears in user structs/enums/tables/signatures, uses only `SharedNew`/`SharedGet`/`SharedDrop { drop_fn: None }`, neither `SharedGet` nor `map_leaf` is in `entry_points`, and no `Operand::FuncRef` referencing `SharedGet` or `map_leaf` appears outside `ParForReduce` `map_leaf` workers.

## Proof-First Before vs After (`471d104f` vs S07)

| Test | Baseline (`1201c701`) | Post-fix |
| --- | --- | --- |
| `slime-tasks::s07_proof_first::control_flat_scope_cancel_and_join_cleans_up` | PASS | PASS |
| `slime-tasks::s07_proof_first::control_trapped_child_cancels_sibling_no_detached_task` | PASS | PASS |
| `slime-lower::s07_proof_par_writes::control_par_for_reduction_checks_cleanly` | PASS | PASS |
| `slime-lower::s07_proof_par_writes::proof_par_for_disjoint_vec_write_checks_cleanly` | FAIL (`E0421: par for body cannot mutate outer local out`) | PASS |

## Round 2 Review Fixes (`#873`)

1. **`collect_disjoint_write_targets_expr` (`crates/slime-lower/src/conc/par.rs`):** added missing `Range`, `MapLit`, `Assert`, `FormatString`, and `EnumShorthand` arms and replaced the wildcard `_ => {}` with an exhaustive match over all remaining leaf variants so future `HirExprKind` additions cannot silently drop disjoint write targets.
2. **Sequence `iter` aliasing check (`crates/slime-check/src/t12.rs`):** for non-range `par for` loops, collects free locals in `iter` and checks every disjoint-write target against both `iter`'s root and its `borrowed_views` sources (`E0421`), closing `self_iter_and_write_same_vec`, `aliased_iter_slice_and_write`, `self_iter_mut_param_slice`, and `self_iter_mut_array` while keeping `0usize..out.len()` valid.
3. **`par_map(0, &items, 0, f)` auto-threads (`crates/slime-tasks/src/par_for.rs`):** calls `effective_worker_count(threads, len)` directly when `leaf_size == 0` instead of clamping `0 -> 1` beforehand.
4. **`run_with_deadline` prompt cancel & error preservation (`crates/slime-tasks/src/compose.rs`):** calls `scope.cancel_all()` when `body` returns `Err(...)` before `join_all()`, preserving `body_res` over `TaskError::TimedOut` (child `TaskError::Trapped` still wins).
5. **Cancelled pipeline/producer/actor payload cleanup (`crates/slime-tasks/src/compose.rs`):** `spawn_producer` and `pipe_stage` `on_cancel` handlers drop both `cancel_send_waiter(f.id)` and `take_send_wait_outcome(f.id)` before `close(Some(f.id))`; `pipe_stage` and `spawn_actor` also drop `cancel_recv_waiter(f.id)` before `close(Some(f.id))`, eliminating leaked parked items and rendezvous handoffs when channels remain alive.
6. **`par_map_scoped` prompt cancellation (`crates/slime-tasks/src/compose.rs`):** calls `cancel_all()` in the `Err(TaskError::Cancelled)` arm so remaining items are not run and discarded.
7. **Fair round-robin `select_recv` / `SelectSet::wait` (`crates/slime-tasks/src/compose.rs`):** added `NEXT_SELECT_START` rotation across probes and timeout re-probes so continuously ready channels are never starved.

## Round 3 Review Fix (`#904`)

- **P0 Cranelift JIT `JitHost` handle UAF on `String` / handle-bearing disjoint writes (`crates/slime-check/src/t12.rs:817-829`):** because `crates/slime-cranelift/src/conc/scope.rs:745-757` runs each `rt_par_for_reduce` `map_leaf` inside a fresh temporary child `JitHost` dropped on leaf return, writing a `HandleValue`-backed element (`String`, `Vec`, `Map`, `Option<String>`, etc.) into parent `out[i]` freed the child allocation on return and collided with parent `table_id`s (`StaleHandle` / wrong `len`). Fixed at the checker boundary by requiring `!elem_ty.is_copy(self.hir)` rejection with `E0422` (`disjoint par for writes require @copy elements without owned handles`), reusing `Ty::is_copy` alongside `linear_handle_reason` and `Boundary::Scoped`. Value types (`u64`, `i32`, `f64`, `[u8; 4]`, `@copy struct Pair { a: u64, b: u64 }`, etc.) stay accepted across all 4 backends.

## 4-Core Speedup & Serial Parity (Linux x86-64, 4 vCPU, Release)

Target (`S07` raised bar): `>= 3.60x` speedup on 4 cores for even work, exact match with serial loop.

| Workload | 1 Core / Serial | 4 Cores / Parallel | Speedup | Parity |
| --- | ---: | ---: | ---: | --- |
| `slime_tasks::par_for_disjoint` (Round 1 `bx_w7autuu6`, `262,144 x 128`, 1 warmup + 7 median) | `76.302 ms` | `19.708 ms` (`[19.20, 19.38, 19.70, 19.71, 19.86, 19.92, 19.94]`) | **`3.87x`** | Exact `Vec<u64>` equality |
| `slime_tasks::par_map` (Round 1 `bx_w7autuu6`, `262,144 x 128`, 1 warmup + 7 median) | `77.343 ms` | `21.043 ms` (`[20.42, 20.60, 20.96, 21.04, 21.22, 23.49, 23.94]`) | **`3.68x`** | Exact `Vec<u64>` equality |
| `slime_tasks::par_for_disjoint` (Round 3 `bx_3aqdtj6m`, `262,144 x 128`, 1 warmup + 7 median) | `89.712 ms` | `23.447 ms` (`[22.45, 22.71, 23.00, 23.45, 24.40, 24.44, 28.98]`) | **`3.83x`** | Exact `Vec<u64>` equality |
| `slime_tasks::par_map` (Round 3 `bx_3aqdtj6m`, `262,144 x 128`, 1 warmup + 7 median) | `90.107 ms` | `25.003 ms` (`[23.83, 24.16, 24.23, 25.00, 25.19, 25.53, 28.41]`) | **`3.60x`** | Exact `Vec<u64>` equality |
| Native compiled Slime `par for i in 0usize..262144usize { b[i] = mix(i.to_u64()) }` (`13.12 KiB` ELF, `--release`, 7 samples median) | `72.7 ms` | `18.7 ms` | **`3.89x`** | Exact checksum `1090920917288013821` (`sum_a == sum_b`) |

Note: the Round 2 sandbox (`bx_qgymvvgr`) ran under shared-host contention (`load average: 2.56, 2.08, 1.18`, `1c=129.762 ms / 131.717 ms`, bimodal `4c` `33.19–64.30 ms`), tripping `3.60x` (`3.18x / 2.16x`). Both uncontended Round 1 (`bx_w7autuu6`) and Round 3 (`bx_3aqdtj6m`) passed the unmodified `>= 3.60x` assertion in `s07_speedup_bench.rs`.

Optimization note: an initial `par_map` draft allocated one `Vec` per work-stealing leaf and copied all chunks into a fresh `Vec`, measuring `3.25x–3.46x` on 4 vCPU (`22.96–23.42 ms`). Replacing the default `leaf_size == 0` path with 4 overflow-safe contiguous partitions writing worker 0 directly into `out` and using `Vec::extend` over slices cut overhead to reach **`3.68x` (`21.04 ms`)**.

## End-to-End Proofs & Test Summary

### New S07 tests

- `crates/slime-tasks/tests/s07_composition.rs` (**8/8** on Linux Round 2; **7/7** on macOS Round 1):
  - `cancellation_tree_propagates_and_unwinds_lifo` (4-level tree, inspection snapshots, late-child starts cancelled, LIFO cleanup, 0 live/parked/scopes after drop)
  - `deep_cancellation_tree_iterative_no_overflow` (200-level nested tree, deterministic mode, cleanup verified, 0 live)
  - `scoped_results_collect_values_and_propagate_cancel_and_trap`
  - `race_cancels_losers_runs_cleanup_and_handles_deadlines` (winner cancels losers, wall-clock deadline expiry, deterministic virtual deadline)
  - `select_handles_ready_wait_rendezvous_close_cancel_and_timeout` (round-robin fairness, closed skip, `AllClosed`, timeout, cancel token, rendezvous sender wake, heterogeneous `SelectSet`)
  - `bounded_crawler_streaming_build_graph_and_actor` (cyclic graph crawler `max_in_flight=2`, 100-unit 3-stage pipeline `src -> obj -> bin` with `cap=2` backpressure, bounded-mailbox FIFO actor with once-only `on_stop`)
  - `par_for_disjoint_and_par_map_match_serial` (1/2/4/8 threads, `leaf_size=128` and `leaf_size=0`, lengths `0, 1, 2, 3, 5, 7, 17, 4099`)
  - `round2_regressions_parallel_auto_deadlines_cancel_drops_and_fair_select` (`par_map(0,..,0,..)` concurrency, `run_with_deadline` prompt cancel & body error, `spawn_producer` / `pipe_stage` / rendezvous cancel drop counts, `par_map_scoped` cancel short-circuit, fair `select_recv` & `SelectSet`)
- `crates/slime-tasks/tests/s07_speedup_bench.rs` (**1/1** release on Linux 4 vCPU `bx_w7autuu6` & `bx_3aqdtj6m`, **1/1** debug on macOS & Linux).
- `crates/slime-lower/tests/s07_par_disjoint_writes.rs` (**3/3** on Linux Round 3 & macOS Round 1):
  - `disjoint_write_rejects_all_aliasing_and_non_index_patterns` (18 negative cases: offset, const, inner, cross-read, mutating method, shadowed index, aliased view read, mixed scalar mut, non-unit return `E0301`, non-Sync `File` `E0422`, Round 2 `self_iter_and_write_same_vec`, `aliased_iter_slice_and_write`, `self_iter_mut_param_slice`, `self_iter_mut_array`, plus Round 3 `vec_string_disjoint_write`, `mut_slice_string_disjoint_write`, `vec_vec_disjoint_write`, `vec_opt_string_disjoint_write` all `E0422`)
  - `disjoint_write_executes_identically_on_all_4_backends` (`Vec<u64>`, `mut [u64]`, `[i32; 64]`, enumerated `par for i, v in arr`, Round 2 `assert`, `FormatString`, and `EnumShorthand` nested writes, plus Round 3 `@copy struct Pair` `Vec<Pair>` across VM with exact leak check, Cranelift JIT with structural+memory verify, LLVM `-O0` ASan+UBSan and `-O3`, freestanding `wasm32` via Node.js)
  - `spoofed_view_struct_with_mut_slice_is_rejected_by_verifier` (bare `view_struct` and indirect `FuncRef` smuggling of `SharedGet` both rejected with `E_BORROW_ESCAPE`)
- `crates/slime-cli/tests/s07_task_composition.rs` (**3/3** on Linux):
  - `slime_bounded_crawler_local_loopback_fixture` (loopback TCP server + `tasks(max: 2, running: 2)` BFS crawler with deadlines across `jit` and `native`, `crawled=6 mask=63`)
  - `slime_streaming_build_graph_backpressure` (4-task `cap=2` streaming pipeline across `vm`, `jit`, and `native`, `build=64 sum=6688`)
  - `slime_cancellation_tree_propagates_without_hang` (3-level nested `tasks(max: 2)` tree with parked siblings and leaf divide-by-zero trap across `vm`, `jit`, and `native`, prompt exit with non-zero status and no hang)

### Existing regression suites

- **macOS ARM64 (`rustc 1.100.1`, pre-`#840`):** full `slime-tasks` (**18/18** binaries, **83/83** tests incl. `chan_v007_stress`, `g03_*`, `r09_parked_query`, `s01_*`, `s04_*`, `t12_tcp_echo_bench`, `tasks_suite`, `timeout_order`).
- **Linux x86-64 Round 3 (`rustc 1.101.0`, `boat.dev`, merged `ff6491cc`):**
  - `slime-lower`: `s02_vm_parity` **4/4**, `s07_par_disjoint_writes` **3/3**, `s07_proof_par_writes` **2/2**, `t11_t12_t13_t14_t20_t21_parity` **8/8**, `t12_parity_part2` **24/24**
  - `slime-check`: `s01_review_adversarial` **9/9**, `s01_task_semantics` **4/4**
  - `slime-cli`: `contracts_v007_sync` **4/4**, `s07_task_composition` **3/3** (`fix_spawn_jit_chan` **4/4**, `r09_task_admission` **16/16**, `task_trap_replay` **1/1**, and full `slime-tasks` **18/18** / **84/84** verified unchanged on Round 2)
  - `slime-tasks`: `s07_speedup_bench --release` **1/1** (`3.83x` / `3.60x`)
  - `tools/check_docs_codeblocks.sh`: **95/95** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`)
  - `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings**
  - `swarm.py verify --against origin/v0.1.0/integration`: clean
  - `git diff --check`: clean

## Post-Merge Follow-Up PRs (Merged on Cand #3 `f5646d35`)

The following follow-up PRs landed after the initial `ff6491cc` merge and closed prior open items #1 (`Chan` inspection, `select`, `race`, `tasks(deadline:)`) and #3 (`SelectCancelToken` immediate external cancel wake):

- **PR #210 (`6776e052`, commit `7565337d`; `25 files, +1506/-20`):** added `SelectCancelToken` immediate wake (`crates/slime-tasks/tests/s07_select_cancel.rs`) and source-level `Chan.{len,cap,is_closed,send_waiters,recv_waiters}` backed by `MirIntrinsic::ChanStat` (`crates/slime-mir/src/ops/table.rs:569`, `crates/slime-lower/tests/s07_chan_inspect.rs`, `crates/slime-lower/tests/s07_review_chan_stat_adversarial.rs`).
- **PR #213 (`2f99840a`, commits `8d872d80` + `f21d960c`; `35 files, +1681/-81`):** added `tasks(deadline:)`, contextual `race`, and owned `Chan` transfers in Cranelift (`crates/slime-cranelift/src/conc/channels.rs:17`), and fixed empty/double deadline parity across VM/JIT/Native, Wasm32 double-deadline trap, stale `send_wait`, and cancel assertions (`crates/slime-mir/src/ops/table.rs:570`, `crates/slime-lower/tests/s07_deadline_race.rs`).
- **PR #216 (`cacffe53`, commits `2de7a742` + `dde13421`; `38 files, +1755/-24`):** added contextual `select` with zero-poll waits across all 4 backends (`MirIntrinsic::ChanSelectWait`, `crates/slime-mir/src/ops/table.rs:572`, `crates/slime-lower/tests/s07_select.rs`), and fixed the Wasm32 phi label, replay `Select` validation / `wait_kind 9` (`crates/slime-replay/tests/w04_snapshot_suite.rs`), Windows `WSAPoll`, and `next_select_token()` sharing.

## Honest Open & Out-of-Scope Items (as of `f5646d35`)

1. **Non-`@copy` / handle-bearing elements in disjoint `par for` writes (`crates/slime-check/src/t12.rs:1090-1108`, shifted from `:817-829` in `42856b7c`):** `linear_handle_reason` (`@linear` handles) and `check_boundary(Boundary::Scoped)` (raw pointers / non-`Sync` types) remain genuine language ownership and thread-safety restrictions (`E0422`). The extra `!elem_ty.is_copy(self.hir)` guard (`String`, `Vec`, `Map`, `Set`, `Option<String>`, etc.) is a Cranelift JIT `JitHostState` isolation restriction: `crates/slime-cranelift/src/conc/scope.rs:809-828` executes each `map_leaf` inside a fresh `spawn_child_host` dropped on return with per-host `tables`/`buffers`/`columns`/`heap_cells`/`fat_cells` and `next_table_handle` (`crates/slime-cranelift/src/runtime.rs:62-79`). Lifting it soundly requires: (a) a shared monotonic handle ID counter on `JitSyncState`, (b) per-range detach/re-attach of existing `out[start..end]` handles into/from child `JitHostState` (mirroring `channels.rs:17-60`), including trap-unwind reclamation, and (c) verified `out[i]` overwrite-drop semantics and allocator thread-safety across all 4 backends.
2. **Wasm32 task parking & native C multi-core `par_for` thread pool reuse:** on `f5646d35`, `slime_tasks.c`'s `slime_par_for_reduce` spawns worker threads per call (capped at 64), and freestanding Wasm32 runs `par for` sequentially with no parked waits (PR #268 R2 `e3097115`, approved `#2210`, is queued for Cand #4 to add freestanding Wasm32 heap-frame coroutines for `ChanRecvWait`, `ChanSendWait`, and `TaskScopeSetDeadline`).
3. **Scorecard campaigns & remaining platforms:** full `A01`, `A02`, `A03`, `A05`, `A06`, `A07`, `A08`, `A09`, `A19`, `A22` acceptance campaigns and Windows x86-64 / Linux ARM64 runs are not executed in S07.

## Reproduction Commands

```bash
# Rust task composition & 4-core speedup
cargo test --locked -p slime-tasks
cargo test --locked --release -p slime-tasks --test s07_speedup_bench -- --nocapture

# Compiler disjoint par-for writes (4 backends + ASan/UBSan + anti-spoofing)
cargo test --locked -p slime-lower --test s07_proof_par_writes --test s07_par_disjoint_writes

# End-to-end Slime crawler, streaming build graph, and cancellation tree
cargo test --locked -p slime-cli --test s07_task_composition

# Workspace gates
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration
```

### Candidate 7 native reduction worker reuse

This updates the native thread reuse item above. Commit `29cd2bc5` adds the
unchanged nested, concurrent, resize and fork cases from `257b8e18`. A new
two-leaf rendezvous uses thread-local state to distinguish reused workers from
recycled thread IDs. On the old runtime the first call passed and the next
call failed the lifetime check.

Commit `169c142f` reuses at most 63 POSIX helpers plus the caller. A nested
or competing call uses its own caller when the pool is busy. Idle helpers
retire before fork. Children use their own calling thread. The Windows
implementation submits work to the system thread pool and waits for all
active callbacks before returning. Commit `12ffa582` publishes the parent
PID atomically after both exit and fork handlers register. A failed
registration leaves the calling thread responsible for all leaves.

The reduction keeps its binary partitioning and merge order. Exact leaf
counts replace repeated reallocations. One scratch accumulator replaces
per-merge heap storage. The full runtime is 46,396 C lines against an
unchanged 46,397 limit. The core remains 4,151 lines. The API is unchanged.

#### Measurements

On Apple M5 Max, macOS 27.3.1 arm64 and Homebrew LLVM 23.1.8, `12ffa582`
passed the original native tests and all seven S04 scale cases, including the
512-worker request. The independent ordered-tree check passed 4,386 shapes
using a 96-byte accumulator. Both new executables passed ASan with leak checks,
TSan and UBSan. The original native suite passed TSan and UBSan. The
coordinator reported Linux ASan and UBSan passes for all three binaries on
`169c142f`. Linux verification of the atomic PID change remains separate.

The new release benchmark checks each result element and the reduction
against serial execution. It uses the same 262,144 elements and 128 rounds
as the Rust benchmark, one warmup and seven timed samples per worker count.
Median times were 103.795 ms at one worker and 27.385 ms at four workers,
a **3.790×** speedup against the 3.6× threshold. Sanitizer runs verify the
same outputs without measuring the release target under instrumentation.

```sh
set -e
rt=runtime/slime-rt-tasks
out=$(mktemp -d)
python3 runtime/tools/amalgamate.py --check
python3 runtime/contracts/check_contracts.py
python3 runtime/contracts/test_contracts.py
python3 runtime/contracts/run_sanitizers.py --test slime-rt-tasks/tests/s07
git diff --exit-code 257b8e18 HEAD -- "$rt/test_slime_tasks.c"
for target in test_slime_tasks tests/s04_scale_suite tests/s07_worker_lifetime tests/s07_reduce_bench
do
  clang -std=c11 -O3 -Wall -Wextra -Werror -pthread -I"$rt" "$rt/$target.c" "$rt/slime_tasks.c" -lm -o "$out/test"
  "$out/test"
done
for san in thread undefined
do
  clang -std=c11 -O1 -g -Wall -Wextra -Werror -pthread -fsanitize="$san" -fno-sanitize-recover=all -I"$rt" "$rt/test_slime_tasks.c" "$rt/slime_tasks.c" -lm -o "$out/main"
  TSAN_OPTIONS=halt_on_error=1 "$out/main"
done
```

The Windows check produced a COFF object with the system thread-pool calls
using MinGW headers, including errno explicitly for the existing Windows I/O
code and allowing the existing MSVC library pragma. Windows execution is pending.

```sh
out=$(mktemp -d)
clang --target=x86_64-w64-windows-gnu --sysroot=/opt/homebrew/opt/mingw-w64/toolchain-x86_64 -include errno.h -std=c11 -O2 -Wall -Wextra -Werror -Wno-unknown-pragmas -c runtime/slime-rt-tasks/slime_tasks.c -o "$out/tasks.obj"
llvm-nm -u "$out/tasks.obj" | grep ThreadpoolWork
```

#### Open macOS leak-sanitizer failure

Homebrew LLVM 23 ASan with leak checks still fails the original five-second
child-exit assertion. The same local configuration kills the child of a
standalone program with signal 14, with no Slime code linked. Apple Clang
reports that leak detection is unsupported on this platform. The test retains
the original alarm, exit path and status assertion. These commands reproduce
both failures on the development Mac.

```sh
out=$(mktemp -d)
rt=runtime/slime-rt-tasks
clang -std=c11 -O1 -g -fsanitize=address -fno-sanitize-recover=all -fno-omit-frame-pointer -pthread "$rt/test_slime_tasks.c" "$rt/slime_tasks.c" -lm -o "$out/main"
ASAN_OPTIONS=detect_leaks=1:abort_on_error=0 "$out/main"
clang -std=c11 -O1 -g -fsanitize=address -fno-sanitize-recover=all -fno-omit-frame-pointer -pthread -x c - -o "$out/fork" <<'C'
#include <stdlib.h>
#include <unistd.h>
#include <stdio.h>
#include <sys/wait.h>
int main(void) {
    int status = 0;
    pid_t pid = fork();
    if (!pid) {
        alarm(5);
        exit(0);
    }
    if (pid < 0 || waitpid(pid, &status, 0) != pid) return 1;
    printf("child signal %d\n", WIFSIGNALED(status) ? WTERMSIG(status) : 0);
    return status != 0;
}
C
ASAN_OPTIONS=detect_leaks=1:abort_on_error=0 "$out/fork"
```

## Wave 2A Reconciliation Addendum (`893c32c7` + `v0.1.0/feat/w2a-s04-s07-v03-w01`)

Updates the historical open items above against live `origin/v0.1.0/integration` (`893c32c7`):

- **Non-`@copy` disjoint `par for` writes already landed:** `crates/slime-check/src/t12/par_for.rs:122-133` no longer carries the `!elem_ty.is_copy` restriction (retaining only genuine `linear_handle_reason` / `Boundary::Scoped` checks), and `crates/slime-cranelift/src/conc/par_handles.rs` (716 lines) implements disjoint handle transfer, ID remapping, atomic attach rollback, memory-budget charging, orphan cleanup, and collection-trace preservation across worker `JitHostState`s.
- **Wasm32 task parking already landed:** `crates/slime-llvm/tests/s07_wasm_select_park.rs` verifies freestanding `wasm32` cooperative `ChanSelectWait` parking with zero host imports.
- **Verified (macOS `arm64`, `rustc 1.100.1`, LLVM `23.1.8`):**
  ```sh
  cargo test --locked --offline -p slime-cranelift --lib conc::tests
  cargo test --locked --offline -p slime-lower --test s07_par_disjoint_writes
  cargo test --locked --offline -p slime-llvm --test s07_wasm_select_park
  ```
  - `slime-cranelift --lib conc::tests`: **4/4 PASS** (`0.00s`, incl. both `par_handles_*` tests).
  - `slime-lower::s07_par_disjoint_writes`: **5/5 PASS** (`43.33s`, incl. `disjoint_write_non_copy_owned_types_all_4_backends` and `disjoint_write_non_copy_trap_reclaims_handles_and_rejects_outer_vec_capture`).
  - `slime-llvm::s07_wasm_select_park`: **1/1 PASS** (`0.68s`).
- **Still open:** Windows x86-64 / Linux ARM64 runs and downstream scorecard campaigns (`A01`–`A22`).
