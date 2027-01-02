# Z03 Core Parity & Replacement Fixes (`helium2-z03-core`)

- **Base commit:** `64783de04ca17ac8e088f3db6b5e6654b0c8f2bc` (`origin/v0.1.0/integration`)
- **Branch:** `v0.1.0/fix/helium2-z03-core`
- **Owner slice:** `compiler/src/{ast,parser,check,mir,backend_vm,backend_c}.slime`, `compiler/rt/slime_selfhost_rt.c`, `compiler/tests/helium2_z03_core.py` (new), and this evidence file. (`compiler/src/main.slime` untouched.)
- **Machine & tool versions:**
  - OS / CPU: `Darwin 27.3.0 arm64`, `Apple M5 Max`
  - Rust seed compiler: `slime 0.0.10` built from `64783de0`
  - C compilers: `Apple clang version 21.0.0 (clang-2100.5.3.3)` (default `clang`), `Homebrew clang version 23.1.8`
  - Test runtimes: `Python 3.15.3`, Node `v26.15.1`

## Summary of Changes

1. **Deterministic Replay (`examples/04_landing_flight.slime` + general `@world`/`@params`/`@step`)**
   - `ast.slime`, `parser.slime`, `mir.slime`: parsed and preserved `@step` (`is_step`), canonicalized `simulate` positional/labeled arguments (`ticks:`, `params:`), and recognized `Tape` static calls.
   - `check.slime`: added `HistoryError`/`TapeError` as Copy primitives, `Branch<` mutation tracking, `simulate(...) -> Run<W,I>`, `DiffWitness<O>` fields (`.tick`, `.left`, `.right`), and closure/tick contextual hints for `Tape.{generate,len,get,shift}`, `Run.{at,final_state,first,contains,branch,replay,diff}`, and `Branch.{set_params,run}`.
   - `backend_vm.slime`: implemented real `ReplayTape`, `ReplaySeg`, `ReplayCkpt`, `ReplayRun`, `ReplayBranch` execution with periodic checkpoints, branching, parameter overrides, and `DiffWitness` observation comparison.
   - `backend_c.slime` + `slime_selfhost_rt.c`: implemented refcounted deterministic replay runtime (`slime_replay_{tape,run,branch}`) with checkpoint intervals every 8 ticks plus tick 0 and final tick, `slime_walk` deep copy/free for owning worlds/inputs/params/observations, `c_ty_ready` dependency ordering for `DiffWitness<O>`, `Tape` static recognition in `infer_ty`, and cleanup of `w_tmp`/`p_tmp` temporaries after `slime_replay_simulate`, `slime_replay_run_replay`, and `slime_replay_branch_set_params` (which fixed a real 1-byte leak caught by the exact allocation tracker on owning `@world` `String` fields).

2. **Ownership, Atomics, and Console Output Correctness**
   - `backend_c.slime`: fixed `let _ = ctx` drop-on-borrow using `is_place_expr` so discarding a place expression does not steal/drop a caller's borrowed value (`let _ = b` in a `.Read` parameter preserves caller `b`), while `let _ = make_box()` still drops owned temporaries and `borrow.slime` still rejects reuse after `let _ = b` (`E0401`, matching Rust `E0407`).
   - `slime_selfhost_rt.c` + `backend_c.slime`: added `slime_atomic_u64_{drop,take,replace}` and `slime_atomic_bool_{drop,take,replace}`, added `AtomicU64`/`AtomicBool` to `requires_drop` and `order_walkers`, and borrowed receivers in `emit_method_call` so atomic cells are freed deterministically on drop with zero leaks and no premature take/nulling.
   - `check.slime` + `backend_vm.slime` + `backend_c.slime` + `slime_selfhost_rt.c`: aligned `AtomicBool` with Rust `slime` (removed `compare_exchange`, added `AtomicBool`/`AtomicU64` to `static_receiver_kind`, and emitted `E0310` on `AtomicBool.compare_exchange`).
   - `slime_selfhost_rt.c` + `backend_c.slime`: replaced integer-only newline printing with `slime_print_{i64,u64,bool,char}(..., nl)` encoding Unicode scalars as UTF-8 (U+FFFD fallback), matching Rust `slime`, `stage2` VM, and `stage2` Wasm32 (`FN_PRINT_CHAR`).

3. **Native Corpus Parity Fixes (9/9 Previously Failing Suites Fixed)**
   - `backend_c.slime`: deep `.clone()` via `slime_replay_{tape,run}_clone`, `slime_order_clone`, and `sl_walk_<T>(&tmp, SL_DUP, 0)` (fixed `std/cli.slime` double-free exit 134).
   - `backend_c.slime`: forwarded slice `expected` type in `infer_ty` for `.MethodCall` `as_slice`/`as_mut_slice` (fixed `[].as_slice()` -> `sl_g_sl_unknown` in `packages/dataframe/src/lib.slime` and `packages/ml/tests/ml_suite.slime`).
   - `backend_c.slime`: saved `.Index`/`.MethodCall` slice rvalues to stack temps before taking `&(...)` for `mut [T]` arguments in `emit_receiver`, matching `emit_fn_call` (fixed `packages/hal/sim/src/lib.slime`).
   - `backend_c.slime`: borrow-viewed `Vec<T>`/`[T; N]` to `[T]` in `Some(...)` instead of `_take` (fixed `packages/edge_science/tests/{edge_science_suite,review_aspen_x09_adversarial}.slime`).
   - `check.slime`: added `refine_call_local` for backward local-type refinement of `[float; N]`/`[int; N]` literals and `Vec.new()` (`Vec<unknown>`) in `checked_signature` and `.Assign` (fixed `examples/03_audio_synth.slime`, `packages/game_sdk/tests/y07_text3d_rayquery.slime`, and `packages/model_import/tests/import_suite.slime`).

## Before vs After

| Check | Baseline (`64783de0`) | After (`helium2-z03-core`) |
| --- | --- | --- |
| `examples/04_landing_flight.slime` VM | 0/5 (`unsupported VM method 'generate'`) | **5/5 pass** (matches Rust `slime` 5/5) |
| `examples/04_landing_flight.slime` Native | clang error (`undeclared identifier 'sl_t_uint8_95_t'`) | **5/5 pass** + ASan + 0 leaked bytes |
| `println(char)` + `print(...)` parity | Native printed codepoints + extra newlines (`65\n233\n...`) | **4-way byte-identical** (`A\né\n中\n🦀\n42true7!\n`) across Rust, VM, Native, Wasm32 |
| `AtomicBool.compare_exchange` | false green (`diags: []`) | **`E0310`** (matches Rust `E0310`) |
| `std/atomic/src/lib.slime` leaks | 8 B (test 2) & 17 B (test 3) leaked | **0 live allocs / 0 leaked bytes** across all 4 tests |
| `let _ = b` on `.Read` param | Native stole/dropped caller `b` (printed empty line) | Preserves caller `b` (`hello`), ASan + 0B leak; reuse still `E0401` |
| Corpus `check` (381 targets) | 380/381 (only intentional invalid) | **380/381** (only `packages/priority_queue/tests/invalid/src/lib.slime`) |
| Corpus `test --backend vm` (377 targets) | 376/377 | **377/377 (100.0%)** |
| Corpus `test --backend native` (377 targets) | 367/377 (10 failures) | **377/377 (100.0%)** |
| `stage2` vs `stage3` determinism | `stage2.c == stage3.c`, `stage2 == stage3` | **`stage2.c == stage3.c`, `stage2 == stage3`** |

## Exact Verification Commands & Results

```sh
slime check compiler/src/main.slime
# ok: package `slimec` (1 package(s) checked, 0 errors)

SLIME="$SLIME" Z03_WORK=".z03_p4" bash compiler/tests/stage_bootstrap.sh
# stage1_bytes=4742936 rust_build_sec=29.051
# stage2_bytes=1544088 stage2_c_bytes=4665859 stage1_to_stage2_sec=16.232
# stage3_bytes=1544088 stage3_c_bytes=4665859 stage2_to_stage3_sec=15.620
# stage2.c sha256=b542509b50960446af83b53e8bdb2b846b448ad914fdbb4be084875e51092993
# stage3.c sha256=b542509b50960446af83b53e8bdb2b846b448ad914fdbb4be084875e51092993
# stage2   sha256=a744f64ca2fd618546c597c63bba1c6bdc1cbf18971d1dc1ecefe784039d4842
# stage3   sha256=a744f64ca2fd618546c597c63bba1c6bdc1cbf18971d1dc1ecefe784039d4842
# stage2_self_check={"modules":22,"diags":[]}
# neg 20/20, diff 7/7, gen 25/25 (traps=3)
# ALL Z03 BOOTSTRAP CHECKS PASSED

Z03_SLIMEC="$S2" Z03_SLIMEC_S3="$S3" SLIME="$SLIME" Z03_ROOT="$PWD" \
  python3 -B compiler/tests/helium2_z03_core.py -v
# Ran 8 tests in 12.172s - OK

python3 -B compiler/tests/helium_wasm.py -v                   # 3/3 OK (4.853s)
python3 -B compiler/tests/helium_z03_standalone.py -v         # 7/7 OK (1.758s)
python3 -B compiler/tests/helium_z03_closures.py -v           # 7/7 OK (12.685s)
python3 -B compiler/tests/test_review_helium_z03.py           # 11/11 OK (1.939s)
python3 -B compiler/tests/test_review_helium_z03_standalone.py # 6/6 OK (1.594s)
python3 -B compiler/tests/native_console.py -v                # 2/2 OK (0.442s)
python3 -B compiler/tests/stage_testing.py -v                 # 8/8 OK (0.317s)
bash compiler/tests/w4a_selfhost_checks.sh                    # ALL W4A SELFHOST CHECKS PASSED
bash compiler/tests/w4a2_enums_for_checks.sh                  # pass=34 fail=0
```

Full 381-target corpus sweep (`examples/*.slime`, `std/*.slime`, `std/*/src/lib.slime`, `packages/*/src/lib.slime`, `packages/*/*/src/lib.slime`, `packages/*/tests/*.slime`, `packages/*/tests/*/src/lib.slime`):
- `CHECK`: `380/381 ok, 1 fail` (`packages/priority_queue/tests/invalid/src/lib.slime`, intentionally invalid)
- `VM TEST`: `377/377 ok, 0 fail`
- `NATIVE TEST`: `377/377 ok, 0 fail`
- `WASM BUILD`: `0/1 ok, 1 fail` (`examples/v007_single_file_server.slime`: `wasm backend does not support type 'Clock'`)

## Leak-Detection Methodology Note

On this macOS ARM64 host, Apple Clang 21 reports `AddressSanitizer: detect_leaks is not supported on this platform`, Homebrew Clang 23.1.8 exited `0` under `ASAN_OPTIONS=detect_leaks=1` on a deliberate 64-byte leak probe, and `leaks -atExit` reported `0 leaks` on that same restricted probe process. Rather than relying on a silently disabled leak checker, `compiler/tests/helium2_z03_core.py` compiles with **both** ASan (`-fsanitize=address`, `ASAN_OPTIONS=halt_on_error=1`, runtime link asserted via `otool -L`/`nm`) **and** a deterministic `-include` `malloc`/`calloc`/`realloc`/`free` balance tracker (`ALLOC_TRACK_H`) covering 100% of allocations in `slime_selfhost_rt.c` and generated C. Its negative control (`test_alloc_tracker_negative_control`) asserts that a deliberate 64-byte leak exits `97` with `ALLOC_LEAK live=1 bytes=64`. This tracker caught the real 1-byte owning-world leak in `emit_replay_simulate`, and after the fix every ASan+tracker test (`04_landing_flight` 5/5, `std/atomic` 4/4, `std/cli` 1/1, general owning-world/owning-params replay, `let _ = b`, `let _ = make_box()`, deep `.clone()`) exited `0` with `0` live allocations and `0` leaked bytes.

## Size and Speed

- **Self-hosted binary size:**
  - Baseline `64783de0`: `stage2 = 1,476,584 B`, `stage2.c = 4,403,923 B` (sha256 `91c90abe...` / `ff4da6f0...`)
  - After `helium2-z03-core`: `stage2 = 1,544,088 B` (`+67,504 B`, `+4.57%`), `stage2.c = 4,665,859 B` (`+261,936 B`, `+5.95%`)
  - Growth reflects real new compiler and runtime code: deterministic Replay runtime + VM/C emitters, `slime_print_{i64,u64,bool,char}` UTF-8 formatting, atomic drop/take/replace helpers, deep `.clone()`, and backward local-type refinement.
- **Median-of-3 speed (`stage2` vs Rust `slime` on Apple M5 Max):**
  - `check compiler/src/main.slime`: Rust `388.7 ms` vs `stage2` `413.4 ms` (`1.06x`)
  - `check packages/media/src/lib.slime`: Rust `298.2 ms` vs `stage2` `362.1 ms` (`1.21x`)
  - `check examples/04_landing_flight.slime`: Rust `8.2 ms` vs `stage2` `7.5 ms` (`0.92x`)
  - `test --backend vm examples/04_landing_flight.slime`: Rust `15.6 ms` vs `stage2` `11.7 ms` (`0.75x`)
  - `test --backend native examples/04_landing_flight.slime`: `stage2` `311.0 ms` (Rust CLI has no `native` test backend)
  - Full self-host rebuild (`compiler/src/main.slime` -> native): `stage2` `13,578.7 ms` (Rust seed -> Stage 1: `20,593 ms` baseline / `29,051 ms` final)

## Open / Honestly Deferred Items

- `examples/v007_single_file_server.slime` `--target wasm` still fails because `backend_wasm.slime` does not support `Clock` (capability host surface outside this slice).
- Rust `slime`'s `Replay.run_at` traps on out-of-bounds (`OutOfBounds: capability call 'Replay.run_at' failed`) rather than returning `Err(.OutOfBounds)`, and Rust `slime` does not yet lower `Tape.len`, `Tape.get`, `Run.contains`, or `Run.replay`; `stage2` returns `Err(...)` matching the `Result<W, HistoryError>` signature and supports all four methods on both VM and Native.
- Rust `slime` `build --release` and `test --backend native` could not be benchmarked directly against `stage2` on `01_hello_math.slime` (library without `main`) or `04_landing_flight.slime` (Rust `test` accepts `vm|jit` only).
- Linux/Windows CI runs and true Linux LSan (`detect_leaks=1`) were not executed in this macOS-only slice; CI/cross-OS review should verify on Linux x86-64 and Windows.
- `stage2` size grew `+4.57%` vs baseline `64783de0` due to Replay + parity additions; note this tracks the self-hosted compiler prototype (`slimec`), not the guarded Rust `slime` release binary.

## Round 2 Fixes (`rev-eps` Blind Review `cea1f460`)

Merged `origin/v0.1.0/review/helium2-z03-core` (`cea1f46016d746f5cb1038c105021cc97efcbaa8`) verbatim (`compiler/tests/test_rev_eps_blind_z03_core.py` untouched) and fixed all 4 blockers at root cause:

1. **P0 leak in `Run.first(...)` on owning `@world` (`compiler/src/borrow.slime`):** `borrow.slime` treated `.first()`/`.get()` as collection payload `"view"` for all receivers except `table<`. Excluded `Run<` and `Tape<` because both return freshly allocated owned snapshots, fixing both `let (t, st) = r.first(...).expect(...)` and `match r.first(...) { Some(_) => {}, None => {} }` (and preventing the same bug on `Tape<OwningInput>.get`).
2. **P0 C compile error on `Option<DiffWitness<T>> == None` (`compiler/src/backend_c.slime`):** added `DiffWitness<` to `structured_equality` and `compare_members` (field-wise `f_tick`, `f_left`, `f_right`).
3. **P0 silent miscompile on `AtomicU64.swap` (`compiler/src/check.slime`):** enforced exact allowed method sets for both `AtomicU64` (`new`, `load`, `store`, `fetch_add`, `compare_exchange`) and `AtomicBool` (`new`, `load`, `store`, `swap`), emitting `E0310` on unknown static or instance methods (matching `crates/slime-lower/src/conc/channels.rs:320-360`).
4. **P1 missing `[float; N]`/`[int; N]` refinement on `.Assign` (`compiler/src/check.slime`):** extended `.Assign` backward refinement via `refine_call_local` to `[float; N]` and `[int; N]` when array lengths match, preserving `E0301` on mismatched lengths.

### Round 2 Verification Results

```sh
slime check compiler/src/main.slime
# ok: package `slimec` (1 package(s) checked, 0 errors)

SLIME="$SLIME" Z03_WORK=".z03_r2" bash compiler/tests/stage_bootstrap.sh
# stage1_bytes=4745352 rust_build_sec=27.388
# stage2_bytes=1544088 stage2_c_bytes=4675831 stage1_to_stage2_sec=13.137
# stage3_bytes=1544088 stage3_c_bytes=4675831 stage2_to_stage3_sec=13.494
# stage2.c sha256=d323883d36a767c00be52059ab0cfefeff6934973d7ca7bd5e3d52b7d13f5bfa
# stage3.c sha256=d323883d36a767c00be52059ab0cfefeff6934973d7ca7bd5e3d52b7d13f5bfa
# stage2   sha256=b8534b98c49f464a463d6f143e3a6bc80ccd6735bca0830dfdd19f1e8dc7d72a
# stage3   sha256=b8534b98c49f464a463d6f143e3a6bc80ccd6735bca0830dfdd19f1e8dc7d72a
# stage2_self_check={"modules":22,"diags":[]}
# neg 20/20, diff 7/7, gen 25/25 (traps=3)
# ALL Z03 BOOTSTRAP CHECKS PASSED

python3 -B compiler/tests/test_rev_eps_blind_z03_core.py -v   # 9/9 OK (9.111s)
python3 -B compiler/tests/helium2_z03_core.py -v              # 8/8 OK (18.243s)
python3 -B compiler/tests/helium_wasm.py -v                   # 3/3 OK (3.507s)
python3 -B compiler/tests/helium_z03_standalone.py -v         # 7/7 OK (1.330s)
python3 -B compiler/tests/helium_z03_closures.py -v           # 7/7 OK (14.250s)
python3 -B compiler/tests/test_review_helium_z03.py           # 11/11 OK (2.577s)
python3 -B compiler/tests/test_review_helium_z03_standalone.py # 6/6 OK (2.090s)
PYTHONPATH=compiler/tests python3 -B compiler/tests/native_console.py -v # 2/2 OK (0.184s)
python3 -B compiler/tests/stage_testing.py -v                 # 8/8 OK (0.327s)
bash compiler/tests/w4a_selfhost_checks.sh                    # ALL W4A SELFHOST CHECKS PASSED
bash compiler/tests/w4a2_enums_for_checks.sh                  # pass=34 fail=0
```

Round 2 381-target corpus sweep: `CHECK 380/381` (only intentional invalid `packages/priority_queue/tests/invalid/src/lib.slime`), `VM TEST 377/377`, `NATIVE TEST 377/377`, `WASM BUILD 0/1` (`examples/v007_single_file_server.slime`: `Clock` unsupported). `stage2` binary size is unchanged from Round 1 (`1,544,088 B`).

## Round 3 Fix (`rev-eps` Round 2 Probe `ab484fab`)

Merged `origin/v0.1.0/review/helium2-z03-core` (`ab484fab1882d3f0fc7afce4693fdc1e0731d1d2`) verbatim (both `compiler/tests/test_rev_eps_blind_z03_core*.py` files untouched) and fixed the `Run.diff` `memcmp` fallback in `compiler/src/backend_c.slime`:
- Whenever `!structured_equality(prog, obs_ty)`, `emit_method_call` (`Run.diff`) now emits a typed `static bool sl_req<wid>(const void *pa, const void *pb)` wrapper using `emit_bin_op_c(2u32, ...)` instead of passing `NULL` (covering `String`, `str`, `f32`, `f64` with `+0.0 == -0.0`, scalars, `Id<...>`, and float vectors), matching `stage2` VM semantics.

### Round 3 Verification Results

```sh
slime check compiler/src/main.slime
# ok: package `slimec` (1 package(s) checked, 0 errors)

SLIME="$SLIME" Z03_WORK=".z03_r3" bash compiler/tests/stage_bootstrap.sh
# stage1_bytes=4745976 rust_build_sec=34.037
# stage2_bytes=1544088 stage2_c_bytes=4678453 stage1_to_stage2_sec=20.902
# stage3_bytes=1544088 stage3_c_bytes=4678453 stage2_to_stage3_sec=18.299
# stage2.c sha256=0378d67223665a1194bf8fdf623fe06301542c4b432c9b5d5ec071a5ccb17331
# stage3.c sha256=0378d67223665a1194bf8fdf623fe06301542c4b432c9b5d5ec071a5ccb17331
# stage2   sha256=b04a9f59e31ace1e44ceeac16aab8723c4fb3cc1908739a9da1376bbb3b44138
# stage3   sha256=b04a9f59e31ace1e44ceeac16aab8723c4fb3cc1908739a9da1376bbb3b44138
# stage2_self_check={"modules":22,"diags":[]}
# neg 20/20, diff 7/7, gen 25/25 (traps=3)
# ALL Z03 BOOTSTRAP CHECKS PASSED

python3 -B compiler/tests/test_rev_eps_blind_z03_core.py -v    # 9/9 OK (8.018s)
python3 -B compiler/tests/test_rev_eps_blind_z03_core_r2.py -v # 3/3 OK (0.903s)
python3 -B compiler/tests/helium2_z03_core.py -v               # 8/8 OK (12.814s)
"$S2" test --backend vm examples/04_landing_flight.slime       # 5 passed; 0 failed
```

`stage2` binary size remains unchanged at `1,544,088 B`.
