# S07 Evidence — Make task composition natural

- **Work order:** S07 (`docs/v0.1.0/work/S07.md`)
- **Branch:** `v0.1.0/work/S07-make-task-composition-natural`
- **Base commit at start:** `1201c701296c784d73f0e0f99cfede5be64a6579`
- **Merged integration commit:** `f2e20845f0a85a2dbb3afcfdcbdf1de258cfee70` (merge `702c9ae8`, incl. `C01-E`, `C01-A`, `P05` re-exports, `Z01`)
- **Proof-first commit:** `471d104f`
- **Core implementation commit:** `a4488cc6`
- **Polish commit (final PR head):** adds `par_map` contiguous slice `extend` optimization, `clippy::type_complexity` / `clippy::unwrap_used` / `dead_code` cleanups, and this evidence file; see PR head for exact submitted SHA.
- **C runtime / binary size delta:** zero edits to `runtime/` (0 B delta on core `slime-rt-c`, full-runtime ratchet `45,089` untouched, 0 B delta on `hello`, `dispatch`, `shop`, and `order_service`). No new Cargo dependencies (`Cargo.toml` / `Cargo.lock` untouched). No `SLIME_PERF_OVERRIDE`; `tools/ci_perf_baseline.json` untouched.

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

## 4-Core Speedup & Serial Parity (Linux x86-64, 4 vCPU, Release)

Target (`S07` raised bar): `>= 3.60x` speedup on 4 cores for even work, exact match with serial loop.

| Workload | 1 Core / Serial | 4 Cores / Parallel | Speedup | Parity |
| --- | ---: | ---: | ---: | --- |
| `slime_tasks::par_for_disjoint` (`262,144 x 128` mix rounds, 1 warmup + 7 samples median) | `76.302 ms` | `19.708 ms` (`[19.20, 19.38, 19.70, 19.71, 19.86, 19.92, 19.94]`) | **`3.87x`** | Exact `Vec<u64>` equality |
| `slime_tasks::par_map` (`262,144 x 128` mix rounds, 1 warmup + 7 samples median) | `77.343 ms` | `21.043 ms` (`[20.42, 20.60, 20.96, 21.04, 21.22, 23.49, 23.94]`) | **`3.68x`** | Exact `Vec<u64>` equality |
| Native compiled Slime `par for i in 0usize..262144usize { b[i] = mix(i.to_u64()) }` (`13.12 KiB` ELF, `--release`, 7 samples median) | `72.7 ms` | `18.7 ms` | **`3.89x`** | Exact checksum `1090920917288013821` (`sum_a == sum_b`) |

Optimization note: an initial `par_map` draft allocated one `Vec` per work-stealing leaf and copied all chunks into a fresh `Vec`, measuring `3.25x–3.46x` on 4 vCPU (`22.96–23.42 ms`). Replacing the default `leaf_size == 0` path with 4 overflow-safe contiguous partitions writing worker 0 directly into `out` and using `Vec::extend` over slices cut overhead to reach **`3.68x` (`21.04 ms`)**.

## End-to-End Proofs & Test Summary

### New S07 tests

- `crates/slime-tasks/tests/s07_composition.rs` (**7/7** on macOS & Linux):
  - `cancellation_tree_propagates_and_unwinds_lifo` (4-level tree, inspection snapshots, late-child starts cancelled, LIFO cleanup, 0 live/parked/scopes after drop)
  - `deep_cancellation_tree_iterative_no_overflow` (200-level nested tree, deterministic mode, cleanup verified, 0 live)
  - `scoped_results_collect_values_and_propagate_cancel_and_trap`
  - `race_cancels_losers_runs_cleanup_and_handles_deadlines` (winner cancels losers, wall-clock deadline expiry, deterministic virtual deadline)
  - `select_handles_ready_wait_rendezvous_close_cancel_and_timeout` (tie-break, closed skip, `AllClosed`, timeout, cancel token, rendezvous sender wake, heterogeneous `SelectSet`)
  - `bounded_crawler_streaming_build_graph_and_actor` (cyclic graph crawler `max_in_flight=2`, 100-unit 3-stage pipeline `src -> obj -> bin` with `cap=2` backpressure, bounded-mailbox FIFO actor with once-only `on_stop`)
  - `par_for_disjoint_and_par_map_match_serial` (1/2/4/8 threads, `leaf_size=128` and `leaf_size=0`, lengths `0, 1, 2, 3, 5, 7, 17, 4099`)
- `crates/slime-tasks/tests/s07_speedup_bench.rs` (**1/1** release on Linux 4 vCPU, **1/1** debug on macOS & Linux).
- `crates/slime-lower/tests/s07_par_disjoint_writes.rs` (**3/3** on macOS & Linux):
  - `disjoint_write_rejects_all_aliasing_and_non_index_patterns` (10 negative cases: offset, const, inner, cross-read, mutating method, shadowed index, aliased view read, mixed scalar mut, non-unit return `E0301`, non-Sync `File` `E0422`)
  - `disjoint_write_executes_identically_on_all_4_backends` (`Vec<u64>`, `mut [u64]`, `[i32; 64]`, enumerated `par for i, v in arr` across VM with exact leak check, Cranelift JIT with structural+memory verify, LLVM `-O0` ASan+UBSan and `-O3`, freestanding `wasm32` via Node.js)
  - `spoofed_view_struct_with_mut_slice_is_rejected_by_verifier` (bare `view_struct` and indirect `FuncRef` smuggling of `SharedGet` both rejected with `E_BORROW_ESCAPE`)
- `crates/slime-cli/tests/s07_task_composition.rs` (**3/3** on Linux):
  - `slime_bounded_crawler_local_loopback_fixture` (loopback TCP server + `tasks(max: 2, running: 2)` BFS crawler with deadlines across `jit` and `native`, `crawled=6 mask=63`)
  - `slime_streaming_build_graph_backpressure` (4-task `cap=2` streaming pipeline across `vm`, `jit`, and `native`, `build=64 sum=6688`)
  - `slime_cancellation_tree_propagates_without_hang` (3-level nested `tasks(max: 2)` tree with parked siblings and leaf divide-by-zero trap across `vm`, `jit`, and `native`, prompt exit with non-zero status and no hang)

### Existing regression suites

- **macOS ARM64 (`rustc 1.100.1`, pre-`#840`):** full `slime-tasks` (**18/18** binaries, **83/83** tests incl. `chan_v007_stress`, `g03_*`, `r09_parked_query`, `s01_*`, `s04_*`, `t12_tcp_echo_bench`, `tasks_suite`, `timeout_order`).
- **Linux x86-64 (`rustc 1.101.0`, `boat.dev`):**
  - `slime-tasks` full suite (**18/18** binaries, **83/83** tests PASS)
  - `slime-lower`: `s02_vm_parity` **4/4**, `t11_t12_t13_t14_t20_t21_parity` **8/8**; `t12_parity_part2` **18/24** (all `t12_parallel_*`, `t12_bound_spawns_*`, `r09_dual_bounds_*`, and `verifier_225_regression_tests` PASS; 6 failures are pre-existing `fixed_clock` `E_MISSING_CAPABILITY: {"Clock"}` on `origin/v0.1.0/integration` tracked by PR #123 — `mutable_array_callbacks_preserve_the_backing_storage`, `private_clock_returns_*`, `runtime_clock_callbacks_*`)
  - `slime-check`: `s01_review_adversarial` **9/9**, `s01_task_semantics` **4/4**
  - `slime-cli`: `fix_spawn_jit_chan` **4/4**, `r09_task_admission` **16/16**, `task_trap_replay` **1/1**, `contracts_v007_sync` **3/4** (1 failure is the same pre-existing `contracts/examples/pos_clock_fixed.slime` `E_MISSING_CAPABILITY: {"Clock"}` on `origin/v0.1.0/integration`)
  - `tools/check_docs_codeblocks.sh`: **95/95** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`)
  - `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings**
  - `swarm.py verify --against origin/v0.1.0/integration`: clean
  - `git diff --check`: clean

## Honest Open & Out-of-Scope Items

1. **Source-level `Chan` / `TaskScope` inspection & surface syntax (`select`, `race`, `tasks(deadline: ...)`):** `Chan.{len,cap,is_closed,send_waiters,recv_waiters}` and `TaskScope` deadline lowering require adding `MirIntrinsic` variants across `crates/slime-cranelift/src/lower.rs`, `crates/slime-vm/src/vm.rs`, and `crates/slime-vm/src/conc/scheduler.rs`, which were actively held by `C03` and `W04` during S07 execution. All corresponding primitives (`select_recv`, `SelectSet`, `race_tasks`, `race_in_scope`, `run_with_deadline`, `spawn_result`, `join_results`, `par_map_scoped`, `spawn_producer`, `pipe_stage`, `spawn_actor`, `inspect_tasks`, `inspect_scope`, `inspect_scopes`, `set_deadline`, `child_scope`, `par_for_disjoint`, `par_map`) ship in `crates/slime-tasks`, and `par for` disjoint writes ship end-to-end across VM/JIT/LLVM/Wasm32.
2. **Pre-existing `fixed_clock` capability check failures:** 6 tests in `slime-lower::t12_parity_part2` and 1 positive example in `slime-cli::contracts_v007_sync` (`pos_clock_fixed.slime`) fail on `origin/v0.1.0/integration` with `E_MISSING_CAPABILITY: {"Clock"}` (outside S07's diff; fixed separately in PR #123).
3. **`select_recv` / `SelectSet::wait` external cancel wake:** passing `cancel: Some(&flag)` observes cancellation on probe/wake/deadline; callers waking an untimed parked `select` externally should close a watched channel or pass a bounded deadline.
4. **Wasm32 task parking & native C multi-core `par_for` thread pool reuse:** `slime_tasks.c`'s `slime_par_for_reduce` spawns worker threads per call (capped at 64); Wasm32 runs `par for` sequentially in freestanding mode.
5. **Scorecard campaigns & remaining platforms:** full `A01`, `A02`, `A03`, `A05`, `A06`, `A07`, `A08`, `A09`, `A19`, `A22` acceptance campaigns and Windows x86-64 / Linux ARM64 runs are not executed in S07.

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
