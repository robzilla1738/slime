# Z03 Evidence — Corpus Check Closure, VM Copy Elimination, and Self-Hosted Wasm32 Backend

- **Order:** `Z03` (`docs/v0.1.0/work/Z03.md`), scorecard rows `A01`, `A17`, `A41`
- **Branch:** `v0.1.0/fix/helium-z03`
- **Base commit:** `origin/v0.1.0/fix/jan-progress` (`63495054`)
- **Author / Agent:** `helium-z03`
- **Scope:** Strictly `compiler/` and `docs/v0.1.0/evidence/orders/Z03/` (`crates/`, `std/`, `packages/`, `runtime/` untouched).

## Machine and Tool Versions

- **Host:** Apple M5 Max (`arm64`), macOS `27.3.1`
- **Toolchain:**
  - `rustc 1.100.1 (20ddd0171 2026-11-25)`
  - `Homebrew clang version 23.1.8`
  - `Node v26.15.1`
  - `Python 3.15.3`

## Commits (TDD Order)

1. `4bc77ffb` — `test(z03): add failing tests for corpus check, VM, and native closures`
2. `62e19735` — `fix(z03): close all 9 corpus check gaps, vector len, Vec coercion, and VM copying`
3. `67b53195` — `test(z03): add failing parity and trap tests for self-hosted Wasm32 backend`
4. `00f61cfa` — `feat(z03): add standalone deterministic Wasm32 backend (emit-wasm, build --target wasm)`
5. `1841257e` — `fix(z03): satisfy Rust seed borrow/view checks in backend_wasm.slime`

## Changes

### 1. Corpus `check` Closure (9/9 valid failures fixed; 503/504 = 100% of valid targets)

- **`compiler/src/check.slime`:**
  - Added `"int"` and `"float"` to `is_copy_primitive`, clearing `E0407` on `[0.0; N]` in `examples/03_audio_synth.slime` and `packages/game_sdk/tests/y07_text3d_rayquery.slime`.
  - Qualified nominal return types from module-qualified associated calls (`av1_blend.Wedge.new(...)` -> `av1_blend.Wedge`) when the caller has not imported the type directly, fixing `mask.weight(...)` in `packages/media/src/lib.slime`.
  - Added built-in namespaces `AtomicU64` and `Secret` (`AtomicU64.new`, `Secret.new`, `Secret.declassify_ct_bit`, `Secret.declassify_ciphertext`), clearing `std/atomic/src/lib.slime`, `std/crypto/src/lib.slime`, `packages/web/src/escape.slime`, and `packages/web/src/routing.slime`.
- **`compiler/src/borrow.slime` + `compiler/src/specialize.slime`:**
  - Deferred `E0407` on `[init; N]` only when the element type is an uninstantiated generic type parameter (matching Rust seed `slime check`), and added `check_generic_repeats` in `specialize.slime` so instantiating `f<T>(x: T) -> [T; 2] { [x; 2] }` with `String` still fails with `E0407`. Clears `packages/dsp_ring/src/lib.slime` without weakening concrete `E0407` checks.
  - Updated `bound_target` in `specialize.slime` to locate nominal types declared outside the generic callee's module (e.g., `SimBus` in `hal_sim` passed to `hal_drivers.bme280_init<B: I2cBus>`), keeping exact trait/method/mode/signature matching. Clears all 68 false `E0301` errors in `packages/hal/sim/src/lib.slime`.
- **`compiler/src/resolve.slime`:**
  - Added cycle-bounded `pub use` re-export traversal (`declared_item_rec`, cap 16) so `@copy` and nominal lookups resolve through re-exports (`media.MediaLimits` -> `media.common.MediaLimits`). Clears all 70 false `E0401` errors in `packages/media/tests/cli/src/main.slime`.

### 2. VM Correctness, Native `Vec` Coercion, and VM Performance

- **`compiler/src/backend_vm.slime`:**
  - Guarded the `reads_receiver` local fast path with `!vector(locals[lid])` so `vec2.len()` / `vec3.len()` / `vec4.len()` return Euclidean `f32` length rather than `val_int(kids.len())`. Fixes `invalid mixed numeric operation` in `examples/02_particle_arena.slime`, `packages/sdf_2d/src/lib.slime`, and `std/render.slime`.
  - Stored `TableIndex` inside `table: Vec<TableIndex>` (empty for all non-table values), removing `sl_walk_TableIndex` from scalar and vector clones/drops.
  - Added scalar fast path in `clone_val`, zero-copy `args <-> locals` moves in `exec_func`, zero-copy unique `.Local` argument moves in `.Call` (when `runtime.env.len() == 0`), fused `Field` + `Call(mut)` + `StoreField` pointer swaps (`self.r.symbol(...)`), and zero-copy `read_field_chain` peeking for single-block `_t` temporaries (`decoder.r.cdf[j]`, `self.r.mv_base`).
  - Result: `mobile_core` VM dropped from `0.42 s` to **`0.09 s`** (4.7× faster); `AV1 track header at byte zero` went from >30 s timeout to **`18.19 s` PASS**; `AV1 inverse quantization` dropped from `2.63 s` to `1.60 s`; `AV1 reduced still picture` dropped from `2.24 s` to `1.99 s`.
- **`compiler/src/backend_c.slime`:**
  - Coerced `.Array` literals (both `[a, b, ...]` and `[v; N]`) to `Vec<T>` (`slime_bytes_vec` for `Vec<u8>`, `sl_g_vec_<T>` otherwise) when `expected.starts_with("Vec<")`. Advances `packages/tensor/tests/tensor_suite.slime` native from a clang type error to `5/6` pass.

### 3. Standalone Deterministic Wasm32 Backend (`compiler/src/backend_wasm.slime`, `compiler/src/main.slime`)

- Emits valid WebAssembly 32-bit binary modules (`\0asm\x01\0\0\0`) directly from verified `MirModule` via `slimec emit-wasm -o <out.wasm> <file>` and `slimec build --target wasm -o <out.wasm> <file>` (gated on `check`, `borrow`, and `verify_mir`).
- Matches the existing `runtime/slime-rt-web/slime_host.mjs` import ABI (`env.__slime_print_str(ptr, len)` and `env.__slime_panic(code, ptr, len)` using `SLIME_TRAP.{OVERFLOW=1, DIV_ZERO=2, PANIC=5, ASSERT=6}`, exporting `memory` and `main`).
- Supports `i8`/`u8`/`i16`/`u16`/`i32`/`u32`/`i64`/`u64`/`usize`/`isize`/`bool`/`char`/`()`/`str`/`String` (strings packed `(ptr << 32) | len` in `i64` with deduplicated data segment), arbitrary CFG basic blocks via `br_table` loop dispatcher, `Range<T>` loops, direct/recursive calls, exact checked arithmetic/div/rem/neg/shift traps (`SlimeTrapError`), and `i64::MIN` decimal formatting.
- Fails loudly with an explicit error on unsupported types/opcodes/calls (zero silent fallbacks).

## Reproducible Verification Commands

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export SLIMEC_CC="$(command -v clang)"
cargo build --locked --offline -p slime-cli
export SLIME="$CARGO_TARGET_DIR/debug/slime"
export Z03_WORK="target/z03_final"
bash compiler/tests/stage_bootstrap.sh
export Z03_SLIMEC="$PWD/target/z03_final/s2/slimec"
export Z03_SLIMEC_S3="$PWD/target/z03_final/s3/slimec"
python3 -B compiler/tests/helium_wasm.py -v
bash compiler/tests/w4a_selfhost_checks.sh
bash compiler/tests/w4a2_enums_for_checks.sh
for suite in stage_testing stdlib_execution package_execution generic_calls vm_projection_cost vector_math math_calls owned_utf8 native_maps buffer_lifetime payload_lifetime payload_loans receiver_moves compound_lifetime constant_arrays compound_views; do
    python3 -B "compiler/tests/$suite.py" || exit 1
done
```

## Before vs After Results

| Check | Baseline (`63495054`) | After (`helium-z03`) |
| --- | ---: | ---: |
| `stage2.c` == `stage3.c` (SHA-256) | `8f58b7ef...6d69` (identical) | **`45f64a228b45648d1d299924ca0936eb00526f392bf1932362c3f3b9e42c0f89`** (identical) |
| `stage2` == `stage3` binary (SHA-256) | `2ba5c548...d628` (identical) | **`fa190400d19d26afeb08845120015c9ccfdcc70ed63386611ca7189675972915`** (identical) |
| `stage2_self_check` | `{"modules":21,"diags":[]}` | **`{"modules":22,"diags":[]}`** |
| `check std` | `59/61` | **`61/61`** |
| `check packages` | `427/434` | **`433/434`** (only intentional invalid test `priority_queue/tests/invalid`) |
| `check examples` | `8/9` | **`9/9`** |
| `check TOTAL` (478 direct files + 329 manifests = 504 unique targets) | `494/504` | **`503/504`** (`+9`, 0 regressions) |
| VM `test` sweep (`check ok` + has `test`) | `369/379` (9 fail, 1 timeout) | **`375/385`** (8 fail, 2 timeout; `+6`, 0 regressions) |
| `packages/media/src/lib.slime` native | `27/27` (10.31 s) | **`27/27`** |
| `packages/media/src/lib.slime` VM | `24/27` (1 fail, 2 timeout) | **`26/27`** (`wedge` 0.47 s, `track header` 18.19 s; 1 timeout open) |
| `packages/mobile_core/src/lib.slime` VM | `4/4` (`0.42 s`) | **`4/4` (`0.09 s`)** |
| `packages/tensor/tests/tensor_suite.slime` native | compile error | **`5/6`** (1 runtime trap open) |
| `helium_wasm.py` (4-way parity + `s2.wasm == s3.wasm` + 6 traps + gating + `--target wasm`) | `0/3` (`unknown command`) | **`3/3` OK** (`8/8` parity, `6/6` traps, `E0301` gated, `build --target wasm`) |
| 25 generated differential programs (Wasm32 == Rust, `s2.wasm == s3.wasm`) | N/A | **`25/25` PASS** (`traps=3`) |
| `stage_bootstrap.sh` negative controls / differential | `20/20`, `7/7` + `25/25` | **`20/20`, `7/7` + `25/25`** (`traps=3`) |
| `w4a_selfhost_checks.sh` / `w4a2_enums_for_checks.sh` | pass | **PASS** (`34/34`) |
| 16 core Python suites (`stage_testing` .. `compound_views`) | — | **16/16 suites PASS** |

## Cost (Size and Time)

| Metric | Baseline (`63495054`) | After (`helium-z03`) | Delta |
| --- | ---: | ---: | ---: |
| `stage1` binary size (Rust→native) | `2,848,440 B` | `2,918,232 B` | `+2.45%` |
| `stage2` / `stage3` binary size | `1,358,376 B` | `1,442,968 B` | `+6.23%` (`backend_wasm.slime` accounts for `+67,584 B`; Batch 1+2 alone was `1,375,384 B`, `+1.25%`) |
| `stage2.c` generated C size | `4,022,480 B` | `4,269,611 B` | `+6.14%` |
| `rust_build_sec` (Stage 1) | `62.807 s` | `63.931 s` | `+1.8%` |
| `stage1_to_stage2_sec` | `12.478 s` | `11.064 s` | `-11.3%` |
| `stage2_to_stage3_sec` | `15.540 s` | `10.472 s` | `-32.6%` |

## Honest Remaining Gaps (Not Nerfed)

1. **`backend_wasm.slime` scope:** Covers integer/bool/char/unit/string scalars, `Range<T>`, CFG control flow, direct calls, and checked traps. Floats, structs, payload enums, `Vec`, slices, maps, tables, closures, `mut` params, and `Fs`/`Process` remain explicit errors (not silent fallbacks).
2. **`backend_c.slime` latent bug spotted during Wasm development:** Writing `let _ = ctx` on a borrowed owning parameter `ctx: WasmCtx` emitted `sl_t_WasmCtx_take(&(*v_ctx)); sl_t_WasmCtx_drop(...)`, stealing the caller's struct. Avoided in `backend_wasm.slime` by removing the unused parameter; the `backend_c.slime` root cause remains open for a dedicated fix.
3. **Remaining standalone VM test failures (`4` non-submodule suites + `2` timeouts):**
   - `examples/02_particle_arena.slime`: `Gpu.draw_instanced` inside `with { Gpu.Null }` (passes native `1/1`).
   - `examples/04_landing_flight.slime`: `Tape.generate` (not yet lowered in VM or C).
   - `packages/tensor/tests/tensor_suite.slime`: `unwrap` / `variance_sample` on VM; `5/6` on native (`slime trap: missing success payload` in test 3).
   - `std/atomic/src/lib.slime`: `AtomicU64.new` not yet in VM runtime.
   - `packages/media/src/lib.slime`: `26/27` pass on VM; `"AV1 keyframe streams enforce frame count and cumulative planar bytes"` still exceeds timeout (native passes `27/27`).
   - `std/crypto/src/lib.slime`: exceeds VM 10M step budget / 10 s timeout (matches Rust VM budget gap being worked separately).
   - The other 4 VM failures are submodule files under `packages/media/src/{av1,mp4,video,vp8}.slime` run without parent module context.
4. **`backend_c.slime` `println(char)`:** Native C prints integer codepoints (`65`, `233`, `20013`, `129408`) for `char` rather than UTF-8 glyphs (`'A'`, `'é'`, `'中'`, `'🦀'`); Wasm32 (`FN_PRINT_CHAR`), VM, and Rust seed match.

## Round 2 Rework (Review `dd1c0574` from `@rev-port25`)

Fast-forwarded `origin/v0.1.0/review/helium-z03` (`dd1c0574`, `compiler/tests/test_review_helium_z03.py` untouched) onto `v0.1.0/fix/helium-z03` and fixed every reported issue plus two additional parity gaps caught during Round 2 testing:

### Fixes Applied

1. **`compiler/src/backend_wasm.slime`:**
   - Replaced `env.__slime_trap(ptr, len)` import with `env.__slime_panic(code, ptr, len)` matching `runtime/slime-rt-web/slime_host.mjs`, passing `TRAP_OVERFLOW=1` (add/sub/mul/neg/MIN÷-1/shift overflow), `TRAP_DIV_ZERO=2` (div/rem by zero), `TRAP_PANIC=5` (`.Trap`), and `TRAP_ASSERT=6` (`.Assert`).
   - Rejected `mut` parameters (`f.locals[i].mode == .Mut`) and `mut` call arguments (`f.arg_modes[modes + ai] == .Mut`) with explicit errors; local `mut` variables remain supported.
   - Used unsigned `i64.le_u` (`0x58`) / `i64.lt_u` (`0x54`) in `.Range` and `#range_take` (via `is_unsigned_ty(generic_inner(rty))`) for unsigned ranges (`Range<u64>`, `Range<u8>`, etc.), copied all 4 `range_base` slots on `.Use` of `Range<T>` locals (`let r = lo..hi; for i in r`), and explicitly rejected `Range<T>` parameters and return types.
   - Included `is_unsigned_ty(rt.as_str())` in binary comparison/arithmetic signedness while keeping shift signedness strictly from `lt`/`dst_ty` (`shift_uns`), so `0 < u64::MAX` is unsigned and `(-8i32) >> 1u32` stays arithmetic.
   - Added `emit_subword_norm` for `~` and `<<` (`u8` `& 0xff`, `u16` `& 0xffff`, `i8`/`i16` sign-extend).
   - Rejected ordered string comparisons (`<`, `<=`, `>`, `>=`) explicitly instead of falling through into integer opcodes.
   - Added helper `FN_PRINT_CHAR` (UTF-8 encodes Unicode scalars into linear memory `[16..20)` and calls `__slime_print_str`) for `print`/`println` on `char`.
   - Checked wide shift counts with `i64.ge_u` (`0x5a`) **before** `i32.wrap_i64`, trapping with `TRAP_OVERFLOW` (`1`) instead of truncating `4294967296u64` to `0`.
2. **`compiler/src/check.slime`:**
   - Tightened shift binary typing to pass `"u32"` as expected count type and accept only `u32`/`u8`/`u16`/`usize`/`int`/`unknown`, emitting `E0301: expected u32 shift count` on `u64 << u64` (matching `crates/slime-check/src/numeric/mod.rs:366-374`).
3. **`compiler/src/backend_vm.slime`:**
   - Tightened the fused `Field` + `Call(mut)` + `StoreField` check to require `rvals[s_rvi].kind == .Use && rvals[s_rvi].ops_len == 1u32`.
   - Masked `~` results on `u8` (`& 0xff`), `u16` (`& 0xffff`), and `u32` (`& 0xffffffff`) in the `.Int` branch so `~0u8 == 255`, `~0u16 == 65535`, and `~0u32 == 4294967295`.
4. **`compiler/src/backend_c.slime`:**
   - Cast `~` on `u8`/`u16`/`u32` back to `uint8_t`/`uint16_t`/`uint32_t` to avoid C11 integer promotion printing `18446744073709551615` for `println(~0u8)`.
5. **`compiler/tests/helium_wasm.py`:**
   - Strengthened `assert_trap` to verify exact `SLIME_TRAP` codes (`1` overflow, `2` div-zero, `6` assert) instead of only checking `"SlimeTrapError"`.

### Round 2 Verification Commands & Results

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export SLIMEC_CC="$(command -v clang)"
cargo build --locked --offline -p slime-cli
export SLIME="$CARGO_TARGET_DIR/debug/slime"
export Z03_WORK="target/z03_r2"
bash compiler/tests/stage_bootstrap.sh
export Z03_SLIMEC="$PWD/target/z03_r2/s2/slimec"
export Z03_SLIMEC_S3="$PWD/target/z03_r2/s3/slimec"
python3 -B compiler/tests/test_review_helium_z03.py
python3 -B compiler/tests/helium_wasm.py -v
bash compiler/tests/w4a_selfhost_checks.sh
bash compiler/tests/w4a2_enums_for_checks.sh
```

| Check | Round 1 (`f08b486a`) | Round 2 |
| --- | ---: | ---: |
| `stage1` binary size | `2,918,232 B` | `2,918,312 B` (`+80 B`) |
| `stage2` / `stage3` binary size | `1,442,968 B` | `1,443,192 B` (`+224 B`, `+6.24%` vs `63495054`) |
| `stage2.c` == `stage3.c` size | `4,269,611 B` | `4,296,909 B` |
| `stage2.c` == `stage3.c` SHA-256 | `45f64a22...2c0f89` | **`8168351cb5fd8f3b4c952b6ef39d8527fff04cc93661d75c0ffd145f64928444`** (identical) |
| `stage2` == `stage3` SHA-256 | `fa190400...972915` | **`5c39d10105584cfc916f5bff7de8323767658a67deddb1f83de7839d64b3749e`** (identical) |
| `stage2_self_check` | `{"modules":22,"diags":[]}` | **`{"modules":22,"diags":[]}`** |
| `test_review_helium_z03.py` | `4/11` (review) | **`11/11 OK`** (`14.018 s`) |
| `helium_wasm.py` (with exact trap codes) | `3/3` (code unchecked) | **`3/3 OK`** (`11.216 s`, codes `1`/`2`/`6` verified) |
| `stage_bootstrap.sh` neg / diff / gen | `20/20`, `7/7`, `25/25` | **`20/20`, `7/7`, `25/25`** (`traps=3`) |
| `w4a_selfhost_checks.sh` / `w4a2_enums_for_checks.sh` | pass | **PASS** |
| 16 core Python suites (`stage_testing` .. `compound_views`) | `16/16` | **`16/16` suites (`119/119` tests)** |
| Corpus `check` sweep (`std`/`packages`/`examples` + manifests) | `503/504` | **`514/515`** (only intentional invalid `packages/priority_queue/tests/invalid/src/lib.slime`; 0 regressions) |
| Extra edge checks (`u8 << 8u32` trap `CODE=1`, `Range<T>` param rejected, `u64 << u64` `E0301`, Unicode `char`/sub-word/`Range<u8>` copy 3-way `wasm==vm==rust`) | — | **PASS** |
| `packages/mobile_core/src/lib.slime` / `packages/media` `wedge` VM | `0.09 s` / `0.47 s` | **`0.09 s` (`4/4`) / `0.49 s` (`1/1`)** |

4. **Still open from Z03:** full 285k-line Rust compiler replacement, Cranelift/LLVM/GPU/LSP/incremental DB (`A17`) in `compiler/`, Linux/Windows 3-stage bootstraps, and non-`slimec` guarded release binaries.
