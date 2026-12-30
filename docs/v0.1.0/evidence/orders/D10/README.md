# D10 · Shared memory for experts — Evidence

## Summary

- **Order:** `D10` (`v0.1.0/work/D10-shared-memory-for-experts`)
- **Base commit (`origin/v0.1.0/integration`):** `d6a732feec3b6350dcb020aaf700aa536b2e006e` (initial worktree at `4e25d22d`, merged `d2ec94b2` in Round 1 and `d6a732fe` in Round 2)
- **Proof-first commit:** `df168d52`
- **Round 1 implementation / submission:** `cf92c69b92dd781085051befda4822fa190e92e0` / `4b7f5d769b8a984e07a798ebb5154196520958ae` (PR #97, returned by `d10-reviewer` for 4 defects fixed in Round 2)
- **Round 2 fixes:**
  1. Extracted shared `compute_c11_hb(events, po)` (`hb = (po ∪ sw)+`) in `crates/slime-replay/src/weakmem/axioms.rs` and returned it in `GraphVerdict.hb` for **all five** models (`SC`, `TSO`, `PSO`, `RC11`, `ARMv8`), fixing blind data-race detection on `SC`, `TSO`, and `PSO`.
  2. Tightened `replay_trace` in `crates/slime-replay/src/weakmem/checker.rs` to reject all 6 tampered-trace classes (`InitWrite` metadata/deps, `Fence` plain/read_val/write_val/data_deps, `Load`/`PlainLoad` order/write_val/data_deps, `Store` read_val, and exact `final_regs` equality matching `collect_written_regs`).
  3. Updated `try_acquire_flag` in `std/atomic/src/lib.slime` to accept `.Acquire | .AcqRel | .SeqCst` (rejecting `.Relaxed | .Release` with `Err(.InvalidLoadOrder)`), matching its doc comment and RMW semantics.
  4. Removed the unreachable `W -> W` fence branch inside `check_tso_or_pso`.
- **Files added/changed:**
  - `std/atomic/slime.toml`
  - `std/atomic/src/lib.slime`
  - `crates/slime-replay/src/weakmem/mod.rs`
  - `crates/slime-replay/src/weakmem/model.rs`
  - `crates/slime-replay/src/weakmem/axioms.rs`
  - `crates/slime-replay/src/weakmem/checker.rs`
  - `crates/slime-replay/src/lib.rs` (+1 line: `pub mod weakmem;`)
  - `crates/slime-replay/tests/d10_proof_first.rs`
  - `crates/slime-replay/tests/d10_lockfree_suite.rs`
  - `docs/v0.1.0/evidence/orders/D10/README.md`
- **Scorecard rows:** `A01` (correctness), `A02` (ownership), `A05` (task progress)
- **No nerfs / overrides:** zero `SLIME_PERF_OVERRIDE`, zero `tools/ci_perf_baseline.json` edits, zero compiler crate changes, `#![forbid(unsafe_code)]`, zero `.unwrap()`.

## Machines and tool versions

- **macOS ARM64:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, LLVM `23.1.8`, Homebrew clang `23.1.8`
- **Linux x86-64 (`boat.dev` ephemeral sandbox, deleted after verification):** kernel `7.0.0-44-generic` (Ubuntu 24.04), `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`, LLVM `23.1.8`, Ubuntu clang `23.1.8`

## Proof-first baseline (before implementation)

Command run on `df168d52`:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-replay --test d10_proof_first -- --nocapture
```

Result (exit 101 — 1 passed control, 2 failed gaps):

- `control_vm_seqcst_sb_never_observes_weak_zero_zero ... ok` (built-in `AtomicU64` + `TaskSchedule` over 32 seeds never observes `(0, 0)` on Store Buffering because VM atomics are serial `SeqCst`)
- `proof_first_std_atomic_declares_named_orderings ... FAILED` (missing `std/atomic/slime.toml`)
- `proof_first_weakmem_module_declared ... FAILED` (missing `crates/slime-replay/src/weakmem/mod.rs`)

## Deliverables

### 1. `std/atomic/` — Named memory orderings and checked atomic wrappers

- `Ordering { Relaxed, Acquire, Release, AcqRel, SeqCst }` with `order_code` matching `SlimeMemOrder` (`0..=4`) in `runtime/slime-rt-c/slime_primitives.h` verbatim.
- `order_from_code`, `order_name`, `order_rank`, `order_is_acquire`, `order_is_release`, `order_is_seq_cst`, `order_join`, `cas_failure_order`.
- `OrderError { InvalidLoadOrder, InvalidStoreOrder, InvalidFenceOrder, InvalidCasFailureOrder, CasFailureStrongerThanSuccess }`.
- Validators: `validate_load_order`, `validate_store_order`, `validate_rmw_order`, `validate_cas_order` (full C11 §7.17.7.4 / L13 5x5 matrix), `validate_fence_order` (rejects `Relaxed`, matching Rust `std::sync::atomic::fence`; header documents L13 C11 `valid_rmw` difference).
- Move-only owned wrappers: `OrderedU64` (`load`, `store`, `swap`, `fetch_add`, `fetch_sub`, `fetch_and`, `fetch_or`, `fetch_xor`, `fetch_max`, `fetch_min`, `compare_exchange`, `compare_exchange_auto`), `OrderedU32` (32-bit wrap), `OrderedI64` (exact two's-complement bijection including `i64::MIN`), `OrderedBool` (`load`, `store`, `swap`, `try_acquire_flag`, `release_flag`), and `atomic_fence`.

### 2. `crates/slime-replay/src/weakmem/` — Axiomatic weak-memory model checker and replay

- Pure safe Rust (`#![forbid(unsafe_code)]`, zero external deps, JSON witness codec reusing `crate::mini_json`).
- Models five consistency semantics:
  - `SC` (`po ∪ rf ∪ co ∪ fr` acyclic)
  - `TSO` (x86-64: `sc-per-loc` + `ghb`, relaxing `W -> R` across distinct locations unless fenced by `SeqCst` fence, `SeqCst` store, or atomic RMW)
  - `PSO` (adds `W -> W` relaxation across distinct locations unless same-loc, `Release`/`SeqCst` store, or `Release`/`SeqCst` fence)
  - `RC11` (Lahav et al. PLDI 2017: `po ∪ rf` no-OOTA, C++20 P0982 RMW-only release sequences, release/acquire fences, `hb; eco` coherence, `psc = psc_base ∪ psc_f` acyclicity, C11 DRF data-race detection)
  - `ARMv8` (`ppo ∪ rf` no-OOTA permitting independent load buffering while forbidding data/ctrl-dependent thin-air, with fixpoint future-read resolution restricted to values from consistent executions)
- RMW-atomic `co` chain enumeration distinguishing `CoOrderError::Impossible` (RMW conflict/cycle) from `CoOrderError::LimitExceeded`.
- Self-contained JSON `ReplayTrace` (`encode_json` / `decode_json` / `format_human`) and independent `replay_trace(&program, &trace)` validating init events, per-thread `po` stream, data/ctrl dependencies, register/memory snapshots, model axioms, and exact `ViolationKind`.

## Ten lock-free structures proved (`crates/slime-replay/tests/d10_lockfree_suite.rs`)

| # | Structure | Good (fully explored, 0 violations, `truncated=false`) | Broken variant caught + JSON round-tripped + replayed |
| --- | --- | --- | --- |
| 1 | `mp_publish` | `Release`/`Acquire` clean on all 5 models | Value-only (`check_data_races=false`): `Relaxed` clean on `SC`/`TSO`, caught on `PSO`; C11 DRF (`true`): caught on all 5 (`DataRace` on `SC`/`TSO`) |
| 2 | `dekker_lock` | `SeqCst`/`SeqCst` clean on `RC11`, `ARMv8` | `Release`/`Acquire` clean on `SC`, caught on `TSO`, `RC11`, `ARMv8` |
| 3 | `treiber_stack` | `Release`/`Acquire` clean on `RC11`, `ARMv8` | Value-only `Relaxed` clean on `SC`; C11 DRF caught on `SC`, `RC11`, `ARMv8` |
| 4 | `ms_queue` | `Release`/`Acquire` clean on `RC11`, `ARMv8` | Value-only `Relaxed` clean on `SC`; C11 DRF caught on `SC`, `RC11`, `ARMv8` |
| 5 | `spsc_ring` (slot reuse) | `Release`/`Release` clean on `RC11`, `ARMv8` | Value-only `Relaxed` clean on `SC`; C11 DRF caught on `SC`, `RC11` (publish & tail) |
| 6 | `seqlock` (relaxed data + fences) | Reader `Fence(Acquire)` clean on `RC11`, `ARMv8` | Missing reader fence clean on `SC`/`TSO`, caught on `RC11`, `ARMv8` |
| 7 | `tas_spinlock` | `Acquire`/`Release` clean on `RC11`, `ARMv8` | Value-only `Relaxed` clean on `SC`; C11 DRF caught on `SC`, `RC11` (acquire & release) |
| 8 | `arc_refcount` (`Arc::drop`) | `FetchSub(Release)` + `Fence(Acquire)` clean on `RC11`, `ARMv8` | Missing `Fence(Acquire)` caught on `SC`, `RC11`, `ARMv8` |
| 9 | `ws_deque` (Chase-Lev pop vs 2 steals) | Owner `Fence(SeqCst)` clean on `TSO`, `RC11`, `ARMv8` | Missing owner `Fence(SeqCst)` clean on `SC`, caught on `TSO`, `RC11`, `ARMv8` |
| 10 | `eventcount` (futex lost wakeup) | `SeqCst`/`SeqCst` clean on `TSO`, `RC11`, `ARMv8` | `Release`/`Acquire` clean on `SC`, caught on `TSO`, `RC11`, `ARMv8` |

Additional litmus and validation coverage in `d10_lockfree_suite.rs`:
- `SB`, `SB+Fence(SeqCst)`, `MP+Fence(Release)+Fence(Acquire)`, `2+2W`
- `LB` independent (forbidden on `SC`/`TSO`/`PSO`/`RC11`, allowed on `ARMv8`), one-sided `Acquire` (allowed on `ARMv8`), two-sided `Acquire` (forbidden on `ARMv8`), data-dependent `LB` and ctrl-dependent `LB` (forbidden on `ARMv8`, no OOTA)
- `IRIW` (`Release`/`Acquire` vs `SeqCst`), `CoRR`, release sequence (`Rmw` vs plain `Store(Relaxed)`), `CAS(SeqCst, Relaxed)` failure ordering
- Concurrent `PlainLoad`s allowed; `PlainStore` + `Load(Relaxed)`, `PlainStore` + `PlainLoad`, and `PlainStore` + `PlainStore` caught as `DataRace` on all 5 models (`SC`, `TSO`, `PSO`, `RC11`, `ARMv8`).
- Full 5x5 `MemoryOrder::validate_cas` matrix, `std/atomic` code parity `0..=4`, invalid program rejection, tampered `ReplayTrace` rejection (incl. `model`, `violation`, `emptied_final_regs`, `duplicated_final_regs`, `forged_load_data_deps`, `forged_plain_load_seqcst_order`, `forged_store_read_val`, `forged_load_write_val`, `forged_init`), and honest `CheckLimits` truncation.

## Verification commands and results

### macOS ARM64

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-replay
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-replay --test d10_proof_first --test d10_lockfree_suite
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo clippy --locked --workspace --all-targets -- -D warnings
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo build --locked --release -p slime-cli
target/release/slime test std/atomic
target/release/slime test examples/01_hello_math.slime
target/debug/slime check std/atomic
target/debug/slime test std/atomic
target/debug/slime fmt --check std/atomic/src/lib.slime
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check d2ec94b2..HEAD
```

Observed results:
- `cargo test --locked -p slime-replay`: **all suites passed, 0 failed, 0 ignored** (Round 2 post-merge `d6a732fe`: `d10_proof_first` 3/3 in 0.00s, `d10_lockfree_suite` 4/4 in 0.13s, `fuzzer` 3/3 incl. `asan_ubsan_native_memory_safety_run` in 11.47s).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **exit 0, 0 warnings** (Round 2 post-merge `d6a732fe`).
- `slime check std/atomic`: **ok: package `atomic` (1 package(s) checked, 0 errors)**.
- `slime test std/atomic`: **4 passed; 0 failed** (19.38 ms debug Round 2; 17.98 ms release Round 1).
- `slime test examples/01_hello_math.slime`: **3 passed; 0 failed** (6.78 ms release, Round 1).
- `slime fmt --check std/atomic/src/lib.slime`: **ok: formatted**.
- Cross-engine `std/atomic` + `tasks` probes (Round 1, run in a temporary directory, not committed):
  - `OrderedU64` + `OrderedBool` + `atomic_fence` without `tasks`: `VM = 427`, `JIT = 427`, `native = 427`.
  - `counter.cell` borrowed across 3 `tasks { spawn { ... } }` + `atomic_fence(.SeqCst)` + `load_u64(counter, .Acquire)`: `VM = 42`, `JIT = 42`, `native = 42`.
  - Ownership negative tests: move-after-move rejected with `E0407` on `OrderedU64`; `Shared.new(OrderedU64)` rejected with `E0330`.
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)**.
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: **Nothing was dropped or reworded; valid plan with 177 work orders, 45 gates, 28 inherited tickets**.
- `git diff --check d6a732fe..HEAD`: **exit 0, clean**.

### Linux x86-64 (`boat.dev`, ephemeral sandbox `bx_dykc8f2t`, deleted after run)

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo test --locked -p slime-replay --test d10_proof_first --test d10_lockfree_suite --test fuzzer -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo clippy --locked -p slime-replay --all-targets -- -D warnings
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo build --locked -p slime-cli
target/debug/slime check std/atomic
target/debug/slime test std/atomic
target/debug/slime fmt --check std/atomic/src/lib.slime
```

Observed results:
- `d10_lockfree_suite`: **4 passed; 0 failed** (0.16s).
- `d10_proof_first`: **3 passed; 0 failed** (0.00s).
- `fuzzer`: **3 passed; 0 failed** (6.81s, incl. `asan_ubsan_native_memory_safety_run` and `1000/1000 valid MIR programs bit-identical (VM == native -O3): 872 OK, 128 traps matched`).
- `cargo clippy --locked -p slime-replay --all-targets -- -D warnings`: **exit 0, 0 warnings** (4.12s).
- `slime check std/atomic`: **ok (0 errors)**.
- `slime test std/atomic`: **4 passed; 0 failed** (47.27 ms).
- `slime fmt --check std/atomic/src/lib.slime`: **ok**.
- Cross-engine `std/atomic` + `tasks` probe: `LINUX VM: 42`, `LINUX JIT: 42`, `LINUX NATIVE: 42`.
- Sandbox cleanup: `boat delete bx_dykc8f2t` completed (`bdop_000ca689d3714e54b7877c9f68d0de97`).

## Costs in time and size

- `d10_lockfree_suite` runtime (all 10 structures good+broken + litmus tests + JSON/replay checks): **0.13s** (macOS ARM64), **0.16s** (Linux x86-64).
- `std/atomic` package tests (4 tests): **17.98 ms** (macOS ARM64 release), **27.95 ms** (macOS ARM64 dev), **47.27 ms** (Linux x86-64 dev).
- Release `target/release/slime` (macOS ARM64): **31,598,448 bytes** (vs `40,722,312` bytes Linux reference in `tools/ci_perf_baseline.json`); `nm` shows 5 ICF-folded `alloc::RawVec`/`BTreeMap` symbols mentioning `weakmem` and zero `weakmem` logic functions linked into `slime`.

## Remaining limits and honest disclosures

- **Built-in runtime ordering strength:** Slime's current VM, Cranelift, and LLVM built-in `AtomicU64`/`AtomicBool` intrinsics execute with `SeqCst` semantics (`docs/v0.0.10-runtime.md`). `SeqCst` is a sound strengthening of weaker orderings; emitting weaker hardware orderings from the compiler builtins requires compiler crate changes outside `std/atomic/` and `crates/slime-replay/src/weakmem/` (currently held by `D07`, `G06`, `L08`, `S03`). `std/atomic` validates ordering legality and provides `order_code` matching `SlimeMemOrder` in `runtime/slime-rt-c/slime_primitives.h`.
- **`tasks` capture of wrapper structs:** On the current compiler, `tasks { spawn { ... } }` borrows raw `AtomicU64`/`AtomicBool` handles directly; capturing an `OrderedU64` wrapper struct triggers `E_USE_AFTER_MOVE` inside `slime-lower/src/conc/env.rs`.
- **Standard library registration:** `std/atomic/` is delivered as a standalone Slime package (`std/atomic/slime.toml`) rather than added to `crates/slime-stdlib/src/lib.rs`, which is held by `L10` in review.
- **Unrun checks:** `tools/ci_perf_guard.py` against a separate equal-length base checkout was not run because D10 touches no compiler hot path, runtime, or CLI code. Windows/Wasm/GPU executions were not run for D10.
- **Unbounded loops / dynamic addresses:** `weakmem` targets bounded small concurrent tests (`MAX_REGS = 64`, static `LocId`s, configurable `CheckLimits` with explicit `SearchOutcome::Truncated`); unbounded loops should be unrolled/bounded explicitly.
- **Scope of structure models:** `treiber_stack` and `ms_queue` in `d10_lockfree_suite.rs` model single-item publication kernels (no concurrent pop/ABA/reclamation loop).
- **Linux x86-64 note:** `boat.dev` verification above ran on Round 1 (`cf92c69b`); Round 2 edits are pure safe Rust and Slime logic verified on macOS ARM64.
