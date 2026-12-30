# L07 Evidence — Close the value and numerics model

## Summary

Closed Slime's value and numerics model across the checker, MIR verifier, pure-Rust
`slime-math`, freestanding C `wasm_math/cr`, VM, Cranelift JIT, native LLVM (`O3`), and
freestanding `wasm32` (`Oz`, 0 imports), including the full L07 Raised Bar:

- **Phase 1 (`d8b32726`, baseline failing-first tests `f8e7393b`):**
  - Exact IEEE-754 `fmod`/`fmodf` in pure Rust (`crates/slime-math/src/fmod.rs`) and freestanding C (`crates/slime-llvm/src/wasm_math/cr/slime_math_fmod.c`), replacing truncation-multiply remainder approximations.
  - Fixed all `f64` rounding bugs found by 1024-bit MPFR 4.2.2 (`asin`, `acos`, `atan`, `atan2`, `log`, `log2`, `pow` — `185` initial mismatches -> `0` mismatches across `8,960,873` `f32`/`f64` checks).
  - Canonical quiet NaNs (`0x7fc0_0000` for `f32`, `0x7ff8_0000_0000_0000` for `f64`) across `slime-mir/src/semantics.rs`, `slime-vm`, `slime-cranelift`, and `slime-llvm`.
  - Documented strict, reproducible, and `@fast_math` float modes, vector lanes/masks/comparison/reduction order, endianness, checked/wrapping/saturating ops, and literal receiver inference in `docs/spec/01-grammar-and-types.md`.
- **Sound overflow-check elision (`c4c05b70`):**
  - Added `crates/slime-llvm/src/ops/overflow_elide.rs` (interval analysis and guarded counting-loop fast paths) keeping release overflow checks enabled by default and removing a check only when statically proved safe.
- **Raised Bar (`4ad424f9`, `c66fb624`, `5502c1e5`, `234fa924`, `bdbb3d86`, `ec89aa20`, `c7eb8c11`, `7a4b3fb2`, `18336fed`):**
  - Float literal receiver inference (`1.5.to_bits()`, `(-1.5).to_bits()`, `1.5.to_i64()`, `(-1.75).trunc_i64()`, `255.5.clamp_u8()`, `257.25.wrap_u8()`, `1.5.to_string()`).
  - `checked_neg` and explicit integer endian methods (`swap_bytes`, `to_le_bytes`, `to_be_bytes`, `T.from_le_bytes`, `T.from_be_bytes`) across all integer widths.
  - Pure-Rust `#![forbid(unsafe_code)]` zero-dep primitives in `crates/slime-math/src/{f16.rs,bf16.rs,decimal.rs,bigint.rs}` plus freestanding C `crates/slime-llvm/src/wasm_math/cr/slime_math_half.c` with lazy `wasm_math` staging.
  - On-demand pure-MIR `f16` / `bf16` (canonical qNaNs `0x7e00` / `0x7fc0`, round-to-nearest-even), `i128` / `u128` (`__SlimeWide128 { lo: u64, hi: u64 }`), `Wrapping<T>` / `Saturating<T>`, exact base-10 `Decimal` (128-bit significand, scale `0..=38`, rounding modes `0` half-even / `1` half-away / `2` trunc), and arbitrary-precision `BigInt` (`__SlimeBigInt { neg: bool, limbs: Vec<u32> }` with deterministic RAII drop).
  - Updated `crates/slime-lower/tests/integer_conversions.rs` in its own justified commit (`c7eb8c11`) because `1i8.to_u128()` and `1i8.to_i128()` now compile and succeed.
  - Kept `crates/slime-check/src/ty.rs` at `1,491` lines (`18336fed`) to satisfy `h08_module_layout`.
  - Zero `Cargo.toml` / `Cargo.lock` changes attributable to L07, zero `unsafe` in `slime-math`, and zero edits to `HirExprKind::Try` or `lower_try_expr`.

## Environment & Revisions

- Branch: `v0.1.0/work/L07-close-the-value-and-numerics-model`
- Base integration commit: `3f142c0ad4a583d44d44ce0e82b62df3e14185c3` (includes `L01`, `L02`, `L04`, `C02`, `B04`)
- Verified code merge commit: `258d97e554f39db3812c991ebf1571869a35395d`
- Host: `Darwin 27.3.0 arm64` (macOS `27.3.1`)
- Toolchain: `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang version 23.1.8`, `node v26.15.1`, `Python 3.15.3`

## Round 2 Fixes Addressing `@l07-reviewer` (#308)

1. **`overflow_elide.rs` soundness (all 4 adversarial traps now trap at `OptLevel::O3`):**
   - Invalidates `preds_cmp[li]` and any predicate referencing `li` on every local write (including `Bool` overwrites and non-plain/projected writes).
   - Handles every `Statement` variant exhaustively (`Swap`, `Table*`, `Columns*`, `CapabilityCall`, `Drop`, `StorageLive`/`StorageDead`) and resets `Terminator::Call { dst }` in both analysis and rewrite passes.
   - In `try_guard_counting_loop`, tracks `all_written_in_body` (including temporaries), rejects reused temporaries written more than once, records only the exact statement chain feeding the single winning `acc_var` update (plus `idx_inc_stmt`), and rejects loops with any `CheckedAdd` outside that chain.
2. **`Decimal::checked_div` overflow latch (`crates/slime-lower/src/numeric/decimal.rs`):** branches directly to `u_ovf` (exiting the loop with `ovf_flag = true`) when `q10 + d_acc` overflows instead of overwriting `ovf_flag`.
3. **`Saturating<T>` shifts (`crates/slime-check/src/numeric/mod.rs`):** allows `Ty::Saturating(_)` alongside `Ty::Wrapping(_)` on `<<` / `>>`.
4. **Strict-mode canonical quiet NaNs (`slime-vm`, `slime-cranelift`, `slime-llvm`):** canonicalizes scalar `FAdd`/`FSub`/`FMul`/`FDiv`/`FFloor`/`FCeil` outputs in strict mode (`!is_fast_math` in LLVM) across VM, Cranelift JIT, native LLVM `O3`, and freestanding Wasm32 `Oz`.
5. **`Decimal::checked_add` `normalize()` retry (`crates/slime-lower/src/numeric/decimal.rs`):** retries `dec_try_add_sub` after normalizing both operands on overflow, matching `slime-math`.
6. **Non-blocking notes addressed:** removed dead `IntTy::I128 | IntTy::U128 => 64` arm in `crates/slime-lower/src/text/mod.rs:709`; added Z3 `wrap_mul(a, b) / a == b` check-formula proofs across `32`/`64`/`128` bits (`102/102` `unsat`); added isolated native `O3` subprocess and Wasm32 `Oz` `WebAssembly.RuntimeError` trap assertions for `i128_overflow_trap`, `i128_div0_trap`, `decimal_overflow_trap`, and `bigint_div0_trap`.

## Before / After Failing-First Proof

- Baseline failing tests committed in `f8e7393b` before Phase 1 fixes:
  - Initial MPFR 4.2.2 1024-bit sweep found `185` 1-ULP rounding mismatches in `f64` `asin`, `acos`, `atan`, `atan2`, `log`, `log2`, and `pow`, plus non-IEEE `frem` and non-canonical NaNs.
  - After Phase 1 (`d8b32726`): `0` mismatches across all `8,000,000` random + `960,873` edge `f32`/`f64` MPFR checks and `0` mismatches across `3,393,216` `f16`/`bf16` MPFR checks (`12,354,089` total).
- Passing controls retained in `l07_mpfr_1024bit_passing_controls` and `l07_float_controls_pass_across_vm_and_jit`.
- During Phase 2C development, `bigint_suite` caught dead post-terminator `i`/`rem` initializations in `mag_mul` and `mag_div_small` (9 `E_USE_AFTER_MOVE`), and `i128_suite` caught a `from_be_bytes` overwrite when `pos == 0` or `pos == 8`; both were fixed cleanly before committing `ec89aa20`.

## Independent Reference & Solver Results

```sh
python3 docs/v0.1.0/evidence/orders/L07/verify_numerics_z3.py
```

- Observed: `102/102` theorems `PROVED ... (unsat)`, ending with `ALL Z3 PROOFS UNSAT (PASSED)` (checked/wrapping/saturating/shift/rotate/cast roundtrips across 8, 16, 32, 64, and 128 bits, `wrap_mul(a, b) / a == b` overflow-check equivalence across 32/64/128 bits, plus truncating div/rem identity and uniqueness).

MPFR 4.2.2 1024-bit sweeps (standalone C harnesses linked against `crates/slime-llvm/src/wasm_math/cr`):

- `mpfr_sweep_all`: `total_checks=8000000 mismatches=0`
- `mpfr_sweep_edge`: `edge_checks=960873 edge_mismatches=0`
- `mpfr_half_sweep`: `half_checks=3393216 half_mismatches=0`

Rust / C / native LLVM / Wasm32 SHA-256 parity:

```sh
cargo test --locked -p slime-math --test correctness rust_c_native_and_wasm32_bit_exact_sha256_parity -- --nocapture
cargo test --locked -p slime-math --test l07_raised_bar_math half_rust_c_native_and_wasm32_bit_exact_parity -- --nocapture
```

- Observed:
  - `PARITY OK (-O3): f32=4030x15, f64=4035x15, sha256=d49bb851c8292e2d3a396930f5008830c0dfa54cee2c017ce16a4deb947f48d9`
  - `PARITY OK (-Oz): f32=4030x15, f64=4035x15, sha256=d49bb851c8292e2d3a396930f5008830c0dfa54cee2c017ce16a4deb947f48d9`
  - `half_rust_c_native_and_wasm32_bit_exact_parity`: `ok`

## Checked-vs-Unchecked Kernel Benchmark (`<= 3%` Ceiling)

```sh
cargo test --locked -p slime-lower --test l07_numerics_model l07_bench_checked_vs_unchecked_kernels -- --ignored --nocapture
```

Native LLVM `O3`, `n = 20_000_000`, 5 interleaved runs (Round 2):

| Run | `sum_checked` | `sum_unchecked` | Delta | `xor_checked` | `xor_unchecked` | Delta |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 0 | 8.321 ms | 7.846 ms | +6.05% | 1.752 ms | 1.818 ms | -3.63% |
| 1 | 7.962 ms | 7.894 ms | +0.86% | 1.760 ms | 1.760 ms | -0.00% |
| 2 | 7.871 ms | 7.858 ms | +0.17% | 1.743 ms | 1.742 ms | +0.06% |
| 3 | 7.818 ms | 7.812 ms | +0.08% | 1.748 ms | 1.750 ms | -0.11% |
| 4 | 7.821 ms | 7.795 ms | +0.33% | 1.769 ms | 1.748 ms | +1.20% |

- Median deltas: **`+0.33%`** (`sum_checked`) and **`0.00%`** (`xor_checked`), well within the Raised Bar `<= 3%` limit.
- Trap preservation verified by `l07_overflow_elide_preserves_traps_on_overflow_and_negative_inputs` and `l07_round2_overflow_elide_and_strict_canon_nan_regressions` (`stale_pred`, `swap_overwrite`, `call_overwrite`, `loop_dead_wider_add`).

## Verification Commands & Results

```sh
cargo test --locked -p slime-math
cargo test --locked -p slime-lower --test l07_numerics_model --test l07_raised_bar --test float_contract --test gpu_lanes --test integer_contract --test integer_conversions --test math_parity --test numeric --test vector_math --test word_fuzz --test wrapping_fold
cargo test --locked -p slime-check
cargo test --locked -p slime-cranelift --test differential
cargo test --locked -p slime-llvm --test differential
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration..HEAD
```

- `slime-math`: `correctness` 4/4, `l07_mpfr_regressions` 2/2, `l07_raised_bar_math` 5/5.
- `slime-lower`: `float_contract` 1/1, `gpu_lanes` 8/8, `integer_contract` 3/3, `integer_conversions` 2/2, `l07_numerics_model` 8/8 (+1 ignored benchmark run explicitly above), `l07_raised_bar` 3/3 (all 65,536 `f16`/`bf16` bits, all 65,536 `i8`/`u8` `Wrapping`/`Saturating` pairs + `Saturating<u8>` shifts, `i128`/`u128`/`Decimal`/`BigInt` parity + `Decimal` div-overflow & add-normalize regressions + all 4 traps on VM, Cranelift JIT, isolated native LLVM `O3` subprocesses, and freestanding Wasm32 `Oz` `WebAssembly.RuntimeError` with 0 imports), `math_parity` 2/2, `numeric` 2/2, `vector_math` 4/4, `word_fuzz` 7/7, `wrapping_fold` 1/1.
- `slime-check`: all unit and integration suites green including `h08_module_layout` (`ty.rs` = 1,491 lines).
- `slime-cranelift --test differential`: 15/15 passed.
- `slime-llvm --test differential`: 15/15 passed.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: exit 0 (0 warnings).
- `bash tools/check_docs_codeblocks.sh`: `OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)`.
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: clean (`53 accepted, 1 in review, 5 active in v0.1.0/ledger at 0792d1084abc`).
- `git diff --check origin/v0.1.0/integration..HEAD`: clean.

Post-merge smoke after merging `B04` (`3f142c0a` -> `258d97e5`):

```sh
cargo test --locked -p slime-cranelift --test differential --test b04_review_tiered_adversarial
cargo test --locked -p slime-lower --test l07_numerics_model --test l07_raised_bar
cargo clippy --locked --workspace --all-targets -- -D warnings
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

## Size & Performance Costs

- `f16`/`bf16` C helpers (`slime_math_half.c`) are staged lazily by `wasm_math/mod.rs`, and `f16`/`bf16`/`i128`/`u128`/`Decimal`/`BigInt` MIR structs and helpers are emitted only on demand (`ensure_*`), preserving 0 B overhead in programs that do not use them (`differential_fibonacci_and_size_under_15kb` passes).
- Diff size vs `origin/v0.1.0/integration` (`3f142c0a`): 63 code/test/doc files (`+10,271 / -259` before adding this evidence directory), 0 new dependencies, 0 `Cargo.toml`/`Cargo.lock` changes.
- `slime-lower` numerics modules are split cohesively under the 1,500-line ceiling (`bigint.rs` 1,340; `decimal.rs` 1,021; `wide128.rs` 767; `wide128_methods.rs` 684; `half_float.rs` 585; `int_methods.rs` 377; `calls/method.rs` 1,443; `slime-check/src/calls/methods.rs` 1,379; `slime-check/src/ty.rs` 1,491).

## Disclosed Open Gaps

- Verified on macOS ARM64 (`Darwin 27.3.0`); Linux x86-64, Windows x86-64, Linux ARM64, macOS x86-64, and physical GPU (Metal/Vulkan/D3D12/WebGPU) matrix runs remain for the cross-platform/device scorecard campaigns (`A01`–`A04`, `A14`, `A17`, `A32`).
- Checked-vs-unchecked timing delta is measured on the two `l07_bench_checked_vs_unchecked_kernels` loops (`sum_checked`, `xor_checked`); the full 60-kernel Rust comparison (`A33`) and 100k-program language conformance fuzz campaign (`A03`) remain open for later scorecard orders.
- Direct `i128`/`u128` -> `f16`/`bf16` conversion is not yet lowered (`half_float.rs:581` / `wide128_methods.rs` — narrow through `i64`/`u64` or add wide-to-f64 helper in a follow-up).
