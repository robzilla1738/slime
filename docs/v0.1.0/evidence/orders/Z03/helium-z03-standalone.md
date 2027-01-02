# Z03 Round 3: Standalone Self-Hosted Compiler Execution & Performance (`helium-z03-standalone`)

- **Branch:** `v0.1.0/fix/helium-z03-standalone`
- **Base commit:** `81055641` (`origin/v0.1.0/fix/helium-z03-u32lit`)
- **Scope:** Strictly `compiler/` (`parser.slime`, `check.slime`, `mir.slime`, `backend_c.slime`, `backend_vm.slime`, `rt/slime_selfhost_rt.c`, `tests/helium_z03_standalone.py`) and `docs/v0.1.0/evidence/orders/Z03/helium-z03-standalone.md`. Zero edits to `crates/`, `std/`, `packages/`, or `runtime/`.
- **Environment:** Apple M5 Max (arm64), macOS 27.3.1, `rustc 1.100.1`, Homebrew Clang 23.1.8, Node v26.15.1, Python 3.15.3.

## Root Causes Fixed

1. **Multiline dot-chaining (`compiler/src/parser.slime`):**
   - `is_newline_enum_short` previously treated lowercase `\n .method()` lines as a new `EnumShort` statement, dropping chained calls such as `.slice_axis(...).unwrap()\n.slice_axis(...).unwrap()` in `packages/tensor/tests/tensor_suite.slime`.
   - Fixed to require an ASCII uppercase leading byte (`65..=90`), matching `crates/slime-syntax/src/parser.rs`.
2. **Unimported cross-module receiver methods (`compiler/src/check.slime`):**
   - When `resolve_type` returned `None` for an unqualified return/field type from another module (such as `WelfordStats` or `TensorRoute` in `tensor_suite.slime`), `receiver_symbol` returned `None`.
   - Added an unambiguous cross-module fallback preferring inherent `impl` methods (`impl_trait == NO_NODE`) and refusing ambiguity.
3. **Struct `const` literals (`compiler/src/check.slime`, `mir.slime`, `backend_c.slime`):**
   - Added `names` and `field_tys` to `LiteralConstant` and handled `.StructLit` in `constant_tree`, `lower_constant`, and `emit_constant` (emits designated C11 compound literals `((sl_t_<Ty>){ .f_<mangled> = ... })`).
   - Fixes the 9 `const ED_*: Fe = Fe { ... }` constants in `std/crypto/src/lib.slime`.
4. **`AtomicU64` and `AtomicBool` in VM and native C (`compiler/src/check.slime`, `backend_c.slime`, `backend_vm.slime`, `compiler/rt/slime_selfhost_rt.c`):**
   - Added C11 `stdatomic.h` `memory_order_seq_cst` heap-backed cell types `slime_atomic_u64` / `slime_atomic_bool` and inline helpers (`new`, `load`, `store`, `fetch_add`, `swap`, `compare_exchange`) matching `std/atomic` semantics.
   - Mapped `AtomicU64`/`AtomicBool` in `backend_c.slime` (`c_ty`, `infer_ty` incl. `.Path`, `emit_call`, `emit_method_call`) and added `AtomicBool.new` typing in `check.slime`.
   - Added `atomics: Vec<u64>` to VM `Runtime` and handled `AtomicU64`/`AtomicBool` `.new` (via `.MethodCall` and `.Call`) and methods with shared-cell semantics.
5. **`Gpu.Null` sink (`compiler/src/backend_vm.slime`):**
   - `parser.slime` already strips `with { Gpu.Null }` before lowering; VM `.MethodCall` now treats `Gpu.draw_instanced` and `Gpu.dispatch` as unit no-ops, matching `backend_c.slime` and `Gpu.Null`.
6. **VM cloning bottlenecks & `.StoreField` soundness (`compiler/src/backend_vm.slime`):**
   - `peek_chain` now takes `depth: usize` so stopping at `depth == 0` returns `val_unit()` instead of cloning `base` only to discard it, and recurses through plain vector/array `.Index` projections.
   - Added `read_index_chain` (`plain_vec_elem_index`/`plain_vec_index`) so `.Index`-rooted chains such as `slots[header.primary].cdf[i]` borrow instead of cloning `Slot` and `cdf`.
   - Extracted `eval_unary` and `eval_binary` from `exec_flow` (zero duplication) and added `exec_bridged_field_index_chain` / `follow_field_hops_to_index` to fuse `a.b.c[pure_expr]` when up to 8 pure `_t` `.Use`/`.Unary`/`.Binary` statements sit between `.Field` and `.Index` (fixes `decoder.r.cdf[j - 1usize]` and `self.r.cdf[base + i - 1usize]` in `packages/media/src/av1.slime`, which previously spent 98.7% of sampled CPU cloning and freeing `cdf`).
   - Replaced the adjacent-only 3-statement mut-call fast path with `can_move_field_to_mut_call` (moving `root_lid.field` into a single-block `_t` temp across non-mutating intervening `.Assign` statements, allowing reads of unrelated fields on `root_lid`) plus `.StoreField` `take_local` guarded by `assigned_in_block_before` and non-`.Schedule` terminator.

## Bootstrap Determinism & Size

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export SLIMEC_CC="$(command -v clang)"
export SLIME="<rust-seed>/debug/slime"
export Z03_WORK="target/z03_sa_b3"
bash compiler/tests/stage_bootstrap.sh
```

| Metric | Base (`81055641`) | After (`helium-z03-standalone`) | Delta |
| --- | ---: | ---: | ---: |
| `stage1_bytes` | `2,950,616` | `3,001,672` | `+51,056` |
| `stage2_bytes` == `stage3_bytes` | `1,459,656` | `1,476,632` | `+16,976` (`+1.16%`, Mach-O 16 KB segment step) |
| `stage2.c` == `stage3.c` bytes | `4,296,957` | `4,403,923` | `+106,966` (`+2.49%`) |
| `stage1_to_stage2_sec` | — | `11.761 s` | — |
| `stage2_to_stage3_sec` | — | `11.534 s` | — |

- `stage2.c == stage3.c` SHA-256: `ff4da6f0fbfdb7d044c13603f9078e1e5203bc1676248a1824abea760ebcff37`
- `stage2 == stage3` SHA-256: `48093ca5fea2bf6278a1705346051ddb90ec3da771a35232f3c4ddc54e19708f`
- `stage2_self_check`: `{"modules":22,"diags":[]}`
- Negative controls: `20/20 PASS`
- Differential execution: `7/7 PASS` + `25/25` generated corpus (`traps=3`)

## Before / After Standalone Targets

```sh
S2="target/z03_sa_b3/s2/slimec"
"$S2" test examples/02_particle_arena.slime --backend vm
"$S2" test examples/02_particle_arena.slime --backend native -o <tmp>
"$S2" test packages/tensor/tests/tensor_suite.slime --backend vm
"$S2" test packages/tensor/tests/tensor_suite.slime --backend native -o <tmp>
"$S2" test std/crypto/src/lib.slime --backend vm
"$S2" test std/crypto/src/lib.slime --backend native -o <tmp>
"$S2" test std/atomic/src/lib.slime --backend vm
"$S2" test std/atomic/src/lib.slime --backend native -o <tmp>
"$S2" test packages/mobile_core/src/lib.slime --backend vm
"$S2" test packages/media/src/lib.slime --backend vm --filter "AV1 keyframe streams"
"$S2" test packages/media/src/lib.slime --backend vm
"$S2" test packages/media/src/lib.slime --backend native -o <tmp>
```

| Target | VM Before | VM After | Native Before | Native After |
| --- | --- | --- | --- | --- |
| `examples/02_particle_arena.slime` | `0/1` (`draw_instanced`) | **`1/1` (`0.01 s`)** | `1/1` | **`1/1` (`0.16 s`)** |
| `packages/tensor/tests/tensor_suite.slime` | `3/6` | **`6/6` (`0.10 s`)** | `5/6` | **`6/6` (`0.67 s`)** |
| `std/crypto/src/lib.slime` | `6/7` (`unknown VM field f0`) | **`7/7` (`1.79 s`)** | clang err | **`7/7` (`0.44 s`)** |
| `std/atomic/src/lib.slime` | `2/4` (`unsupported VM method 'new'`) | **`4/4` (`0.02 s`)** | `2/4` (exit `2` / `SIGSEGV`) | **`4/4` (`0.16 s`)** |
| `packages/mobile_core/src/lib.slime` | `4/4` | **`4/4` (`0.09 s`)** | — | — |
| `packages/media/src/lib.slime` (`AV1 keyframe streams`) | `TIMEOUT >45 s` | **`1/1` (`8.54 s`)** | pass | pass |
| `packages/media/src/lib.slime` (full suite) | timeout | **`27/27` (`12.09 s`)** | `27/27` | **`27/27`** |

## Regression Suites

```sh
export Z03_SLIMEC="$PWD/target/z03_sa_b3/s2/slimec"
export SLIME="<rust-seed>/debug/slime"
python3 -B compiler/tests/helium_z03_standalone.py -v
python3 -B compiler/tests/helium_z03_closures.py -v
python3 -B compiler/tests/test_review_helium_z03.py
python3 -B compiler/tests/helium_wasm.py -v
bash compiler/tests/w4a_selfhost_checks.sh
bash compiler/tests/w4a2_enums_for_checks.sh
python3 -B compiler/tests/vm_projection_cost.py
```

- `compiler/tests/helium_z03_standalone.py`: **`7/7 OK`** (`1.376 s`) — multiline dot-chaining vs `.Variant`, cross-module unimported receiver methods, distinct same-named receiver structs across modules, struct `const` literals, `AtomicU64`/`AtomicBool` parity, nested 2-item table loop (guards `.StoreField` `assigned_in_block_before`), bridged `o.r.vals[base + i] - o.r.vals[base + i - 1usize]` parity and `j - 1usize` underflow trap.
- `compiler/tests/helium_z03_closures.py`: **`7/7 OK`** (`11.963 s`).
- `compiler/tests/test_review_helium_z03.py`: **`11/11 OK`** (`86.314 s`).
- `compiler/tests/helium_wasm.py`: **`3/3 OK`** (`3.094 s`).
- `compiler/tests/w4a_selfhost_checks.sh`: **ALL PASSED**.
- `compiler/tests/w4a2_enums_for_checks.sh`: **`34/34 PASSED`**.
- `compiler/tests/vm_projection_cost.py`: **`5/5 OK`** (`1.874 s`).
- Core 16 Python suites (`stage_testing.py` .. `generic_calls.py`): **`16/16 OK`** (`25.2 s`).
- Full `.slime` `check` sweep across `std/`, `packages/`, `examples/`: **`542/543` ok** (`21.4 s`; only the expected invalid fixture `packages/priority_queue/tests/invalid/src/lib.slime` failed with `E0301`/`E0405`).

## Honest Open Items

- `examples/04_landing_flight.slime`: VM fails `0/5` (`unsupported VM method 'generate'` for `Tape.generate`); native fails clang (`undeclared identifier 'sl_t_uint8_95_t'` on tuple destructuring from the unresolved `Tape.generate` call). Not stubbed; full deterministic replay `Tape` API remains open.
- `with { Gpu.Null }` executes as a null sink on standalone `slimec` VM/C (not real GPU shader execution).
- `std/atomic` executes as `memory_order_seq_cst` (sound strengthening matching existing VM/runtime docs; weak hardware reorderings remain outside standalone `slimec`). `backend_vm.slime`/`backend_c.slime` also support `AtomicBool.compare_exchange`, whereas the Rust seed compiler exposes `AtomicBool.{new,load,store,swap}`.
- `backend_c.slime` continues to print integer codepoints for `println(char)` (matches VM, Wasm32, and Rust seed).
- `backend_c.slime` latent `let _ = ctx` drop-on-borrow case noted in earlier rounds remains open.
- `stage2_bytes` vs `63495054` already included the Round 1/2 Wasm32 backend (`+6.24%`); this round adds `+16,976 B` (`+1.16%`) vs `81055641`.
- Linux and Windows CI verification of these Round 3 standalone changes remain open (tested on macOS arm64).
