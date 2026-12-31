# V02 Evidence — Beat C where the compiler knows more

## Summary

- **Order:** `V02` (unblocks `V04`, `M02`, `Q03`, `Z03`)
- **Branch:** `v0.1.0/work/V02-beat-c-where-the-compiler-knows-more`
- **Base commit:** `6194d74f724949665f67fe3d9f611d8c4ead8ce6`
- **Latest `origin/v0.1.0/integration` checked (clean `merge-tree`):** `a843bad30d5dcb368205fbef06d84a993f09761a`
- **Target hardware & toolchains:**
  - **Final v4 run (macOS ARM64):** Apple M5 Max (`--target-cpu apple-m1`), `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew LLVM 23.1.8` (`llvm-as`), `Apple clang 21.0.0`, `Python 3`
  - **Earlier v1/v2 progression (Linux x86-64, prior to `#1347` sandbox shutdown):** `--target-cpu x86-64-v3`, `rustc 1.101.0`, `LLVM 23.1.8`
- **SHA-256 digests (v4 macOS ARM64 artifacts):**
  - `target/release/slime`: `226b3c97a3872271374f17c5f8dd6d213abe51685f0e5657fc0c5e7faeb81bbb`
  - `bench/v02_kernels/kernels.slime`: `20fcfb3277e8f29296d15d8a1b3d9813559252766c996b31466e55d53d57af91`
  - `bench/v02_kernels/kernels_rust.rs`: `956acae2d5627eb72ce22535dcd1c0fc10352fd9ac791d683ea393dfe72930f5`
  - `bench/v02_kernels/run_v02_kernels.py`: `589876dd64ccc8f8f60e4e1aec1a8ed53bbedd61621bfa585f06a77adc4badaa` (updated after removing `0/0` sub-tick inflation)

## Changes Implemented

1. **LLVM proved facts (`crates/slime-llvm/src/facts/{mod.rs,proved.rs,tbaa.rs}`, `calls/{abi.rs,function.rs}`, `ops/{module.rs,place.rs,table_gen.rs}`):**
   - Computes transitive effect summaries (`memory(none|argmem: read|read|argmem: readwrite)`, `mustprogress`, `nosync`, `speculatable`, `willreturn`) using `slime_mir::infer_mir_contracts` and `slime_mir::ops::{binop_spec,unop_spec,cast_spec}`.
   - Factors the module-wide attribute intersection into `attributes #0` so existing `codegen_opt` IR checks stay intact while functions emit `#0..#N`.
   - Emits `noalias`, `nonnull`, `readonly`, `nocapture`, `align`, `dereferenceable`, and internal scalar `range(iN lo, hi_excl)` parameter attributes (conservative on escaping, extern, indirect, global-writing, or trapping functions).
   - Emits explicit `align` on every `alloca`, `load`, and `store`, plus `!alias.scope` / `!noalias` metadata stored on `Tbaa` (no edits to `emit.rs` or `ops/emitter.rs`). Mutable ref/slice parameters exclude all others; immutable ref/slice parameters exclude only mutable parameters so `f(&mut out, &x, &x)` remains legal.
   - **Strict IEEE-754 boundary NaN canonicalization deferral (`defer_canon_nan`):** Zero fast-math flags (`fast`/`nnan`/`ninf`/`contract`/`fma`) are emitted. When a function has no `from_bits`/`to_bits`, no float return, no float call arguments, no float globals/print/caps/tables/columns, and no escaping float aggregates/borrows, intermediate `fadd`/`fsub`/`fmul`/`fdiv`/`fsqrt`/etc. skip per-op NaN canonicalization, and `store_place` canonicalizes once at escaping scalar `Deref`/`Index` stores — keeping every observable IEEE-754 bit identical to per-op canonicalization.
2. **MIR proved passes (`crates/slime-mir/src/passes/{mod.rs,proved_opt/{mod.rs,bounds_hoist.rs,cross_pkg_inline.rs,private_layout.rs}}`):**
   - `private_layout`: reorders fields of strictly private, non-ABI, non-GPU, non-table, non-drop structs by `(-align, -size, orig_idx)` only when 64-bit layout improves without regressing 32-bit Wasm layout. Recorded honestly under `fallback_count` (`verify_module`-validated only, not B03-proved).
   - `cross_pkg_inline`: fixed-point (up to 4 rounds) acyclic single- and multi-block inlining (`max_inline_blocks=16`, `max_inline_stmts=64`, `max_caller_stmts=512`), enforcing `is_fast_math`, `is_may_park`, `is_worker_blocking`, `is_no_alloc`, `is_real_time`, capability subset checks, and non-escaping ref rules.
   - `bounds_hoist`: exact `i128` forward interval propagation with widening/narrowing, induction-variable overflow elimination (`i < limit => i + 1`), interval/dominance assert removal, loop-closed preheader assert hoisting, and single-block + multi-block acyclic DAG counting-loop versioning (supporting lowered 2-statement `tmp = CheckedAdd(x, k); x = Copy(tmp);`, constant-masked `BitAnd(c, mask)` safe shifts, and signed `i32`/`i64` unit counters guarded with `cnt >= 0` and `(lim - idx) <= (MAX - cnt) / k`).
   - Profile gating in `ops/module.rs`: `enable_inline`, `enable_bounds_hoist`, and `enable_loop_versioning` run in `BuildProfile::Release` (`O2`/`O3`; versioning on `O3`), keeping `Dev` `-O0` vs `-O3` trap and `nsw`/`nuw` counts aligned for `b03_llvm_slices`.
3. **60-kernel A33 benchmark suite (`bench/v02_kernels/{kernels.slime,kernels_rust.rs,run_v02_kernels.py}`):**
   - 60 matched `@no_alloc` `@export` kernels across 6 families of 10 (N-body/particles, checked integer loops, disjoint slice loops, pure/diamond/cross-module helpers, DSP/audio, hashing/bitwork/private padded structs).
   - Compiles matching Rust with both `-C opt-level=3 -C overflow-checks=on` and default release (`-C opt-level=3 -C overflow-checks=off`), verifies bit-identical `i64` checksums on two seeds across all 3 binaries, and times with rotating 3-way AB/BA rounds.
   - Sub-tick `0 ns` measurements (`CLOCK_MONOTONIC` 1µs tick on macOS) are excluded from ratios and reported as `n/a (<1us)` so `0/0` never inflates `ahead_ovf>=10%`.

## Commands Run

```bash
# Tests & lint (macOS ARM64, rustc 1.100.1, Homebrew LLVM 23.1.8)
cargo test --locked --offline -p slime-mir --test v02_proved_passes -- --nocapture
cargo test --locked --offline -p slime-llvm --test v02_proved_facts --test codegen_opt --test differential
cargo test --locked --offline -p slime-lower --test review_l07_raised_bar_adversarial
cargo clippy --locked --offline -p slime-mir -p slime-llvm --no-deps --all-targets -- -D warnings

# Release CLI, 60-kernel benchmark, LLVM 23 IR verifier, docs check
cargo build --locked --offline --release -p slime-cli --bin slime
python3 bench/v02_kernels/run_v02_kernels.py --slime target/release/slime --target-cpu apple-m1 --rounds 31 --warmup 7
target/release/slime build bench/v02_kernels/kernels.slime --lib --target c --target-cpu apple-m1 --release --emit-llvm --out "$OUT"
llvm-as "$OUT/kernels.ll" -o /dev/null
SLIME_BIN="$PWD/target/release/slime" SLIME_BIN_PREBUILT=1 bash tools/check_docs_codeblocks.sh
```

## Verification Results

### Unit, Integration, IR, Lint, and Docs

- `slime-mir --test v02_proved_passes`: **5/5 PASS** (`0.08s`)
- `slime-llvm --test v02_proved_facts`: **3/3 PASS** (`0.26s`, native execution + `defer_canon_nan` positive/negative controls)
- `slime-llvm --test codegen_opt`: **12/12 PASS** (all prior Linux x86-64 + macOS ARM64 runs)
- `slime-llvm --test differential`: **16/16 PASS**
- `slime-lower --test review_l07_raised_bar_adversarial`: **6/6 PASS** (`1.55s`, incl. `canonical_nans_hold_on_arithmetic`)
- `slime-lower --test b03_llvm_slices`:
  - **Linux x86-64 (v2):** **2/2 PASS** (`0.71s`)
  - **macOS ARM64 (v4):** **1/2 PASS**; `order_policy`, `dsp`, and `particles` OK; pre-existing AArch64 failure on `retain_filter.slime` (`nsw/nuw count drifted (23 -> 41)` from AArch64 `column_loops`)
- `cargo clippy --locked --offline -p slime-mir -p slime-llvm --no-deps --all-targets -- -D warnings`: **0 warnings, 0 errors** (`5.51s`)
- `llvm-as` (LLVM 23.1.8) on emitted 60-kernel `kernels.ll`: **`LLVM_AS_V4_OK`**
- `bash tools/check_docs_codeblocks.sh`: **`OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)`**

### Passing & Failing Controls

- **Negative controls (proved facts):** `escape_to_extern` omits `noalias`/`nocapture`; `impure_trap_global` omits `memory(none)`/`speculatable`/`willreturn`; `PubPadded` stays `24 B` while `PrivPadded` shrinks `24 B -> 16 B`; `fast_caller` is not inlined from non-fast `pkg_math__clamp_pos`; `sum_checked` traps natively with `100 + TrapCode::IntegerOverflow` (`101`) when overflowing `u64::MAX`.
- **Negative controls (canonical NaN deferral):** `fp_interior` emits `0` `canon_nan` checks; `fp_ref_store` emits exactly `1` (at `&mut f32` store boundary, turning `0xffc01234` + `1.0f` into exact `0x7fc00000`); `fp_raw_roundtrip` preserves `0xfff8000000001234`; `fp_add_bits` keeps eager canonicalization and returns exact `0x7ff8000000000000`.
- **Emitted IR check on v4 60 kernels:**
  - `s_k01_planets_nbody`: `len=95600 ovf=0 canon=0` (down from `174225` bytes and `~100` `canon_nan` sequences in v1!)
  - `s_k37_color_tonemap_f32`: `len=10168 ovf=0 canon=0 calls=['llvm.fptosi.sat.i32.f32']`
  - `s_k43_softclip_f32`: `len=10900 ovf=0 canon=0 calls=['llvm.fptosi.sat.i32.f32']`
  - `s_k57_count_gt_i32`: `len=12233 ovf=1 canon=0` (slow fallback retains 1 checked add; fast loop eliminates it)
  - `s_k13_affine_loop_u64`: `len=6983 ovf=2 canon=0` (slow fallback retains 2 checked adds; fast loop folds to closed form)

### B03 Per-Pass Verdicts (`run_proved_passes_checked`)

| Pass / Test | B03 Verdict | Action |
| --- | --- | --- |
| `cross_pkg_inline` (`caller` <- `pkg_math__clamp_pos`) | `Proved` (`rejected_count=0`) | Applied |
| `bounds_hoist` (`check_masked`) | `Mismatch { kind: TrapOrder, detail: "block 0 trap conditions or trap order differ" }` | Rolled back (`reverted=true`) |
| `bounds_hoist` (`sum_step`) | `Mismatch { kind: TrapOrder, detail: "block 0 trap conditions or trap order differ" }` | Rolled back (`reverted=true`) |
| `private_layout` (`PrivPadded`) | Not B03-checked (B03 requires identical field indices) | `verify_module`-validated only (`fallback_count=1`, `proved_count=0`) |

### Linux x86-64 Progression (`--target-cpu x86-64-v3`, `rounds=15, warmup=3`)

| Milestone | `behind_ovf>2%` | `behind_rel>5%` | `k01_planets_nbody` | `k13_affine_loop_u64` | `k40_poly_horner_f64` | `k42_biquad_f32` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| v1 (before `defer_canon_nan` & 2-stmt affine) | 34 | 32 | 38.76 ms (`3.978x`) | 229,150 ns (`7638.333x`) | 6.47 ms (`3.618x`) | 7.76 ms (`2.516x`) |
| v2 (`defer_canon_nan` + 2-stmt affine, `load 9.67`) | 13 | 7 | 11.17 ms (`0.990x`) | 30 ns (`1.000x`) | 1.89 ms (`1.007x`) | 3.35 ms (`0.962x`) |

### Final v4 60-Kernel Table (macOS ARM64, Apple M5 Max, `--target-cpu apple-m1`, `rounds=31, warmup=7`)

**Honest A33 tally (53 measured kernels; 7 sub-1µs closed-form folds excluded as `n/a (<1us)`):**
- `behind_ovf > 2%`: **9** (bar: `0`)
- `ahead_ovf >= 10%`: **6** (bar: `>= 20`) — `k10_momentum_sum` (`0.760x`), `k34_smooth_poly_f32` (`0.345x`), `k43_softclip_f32` (`0.350x`), `k49_waveshape_f32` (`0.874x`), `k54_crc_step_u32` (`0.610x`), `k57_count_gt_i32` (`0.479x`)
- `behind_rel > 5%`: **6** (bar: `0`) — `k03` (`1.105x`), `k26` (`1.143x`), `k28` (`1.454x`), `k29` (`1.192x`), `k33` (`1.153x`), `k38` (`1.464x`)

| Kernel | Slime (ns) | Rust ovf-on (ns) | Slime/Ovf | Rust rel (ns) | Slime/Rel |
| --- | ---: | ---: | ---: | ---: | ---: |
| `k01_planets_nbody` | 4249000 | 4479000 | 0.949x | 4437000 | 0.958x |
| `k02_planets_soa` | 10811000 | 10674000 | 1.013x | 10771000 | 1.004x |
| `k03_particle_step` | 5031000 | 4543000 | 1.107x | 4555000 | 1.105x |
| `k04_particle_bounce` | 3521000 | 3549000 | 0.992x | 3498000 | 1.007x |
| `k05_particle_drag` | 1348000 | 1352000 | 0.997x | 1351000 | 0.998x |
| `k06_spring_hooke` | 7133000 | 7120000 | 1.002x | 7164000 | 0.996x |
| `k07_verlet_step` | 3717000 | 3691000 | 1.007x | 3706000 | 1.003x |
| `k08_kepler_iter` | 6446000 | 6459000 | 0.998x | 6455000 | 0.999x |
| `k09_gravity_pot` | 1424000 | 1424000 | 1.000x | 1634000 | 0.872x |
| `k10_momentum_sum` | 1427000 | 1878000 | 0.760x | 1442000 | 0.990x |
| `k11_sum_u64_checked` | 0 | 0 | n/a (<1us) | 0 | n/a (<1us) |
| `k12_sum_step3_u64` | 0 | 0 | n/a (<1us) | 0 | n/a (<1us) |
| `k13_affine_loop_u64` | 0 | 0 | n/a (<1us) | 0 | n/a (<1us) |
| `k14_tri_sum_u64` | 0 | 0 | n/a (<1us) | 0 | n/a (<1us) |
| `k15_collatz_steps` | 642000 | 642000 | 1.000x | 643000 | 0.998x |
| `k16_gcd_euclid` | 1738000 | 1754000 | 0.991x | 1753000 | 0.991x |
| `k17_fib_checked_u64` | 460000 | 458000 | 1.004x | 459000 | 1.002x |
| `k18_prefix_acc_u64` | 0 | 0 | n/a (<1us) | 0 | n/a (<1us) |
| `k19_stride_sum_u64` | 0 | 0 | n/a (<1us) | 0 | n/a (<1us) |
| `k20_countdown_u64` | 1180000 | 1172000 | 1.007x | 1179000 | 1.001x |
| `k21_saxpy_f32` | 26000 | 26000 | 1.000x | 25000 | 1.040x |
| `k22_dot_f32` | 134000 | 134000 | 1.000x | 134000 | 1.000x |
| `k23_axpby_f32` | 26000 | 26000 | 1.000x | 26000 | 1.000x |
| `k24_vscale_add_f32` | 139000 | 135000 | 1.030x | 135000 | 1.030x |
| `k25_lerp_buf_f32` | 26000 | 26000 | 1.000x | 26000 | 1.000x |
| `k26_clamp_buf_f32` | 32000 | 28000 | 1.143x | 28000 | 1.143x |
| `k27_absdiff_sum_f32` | 137000 | 137000 | 1.000x | 137000 | 1.000x |
| `k28_stencil3_f32` | 32000 | 22000 | 1.454x | 22000 | 1.454x |
| `k29_fma_chain_f32` | 31000 | 26000 | 1.192x | 26000 | 1.192x |
| `k30_norm_sq_f32` | 135000 | 135000 | 1.000x | 135000 | 1.000x |
| `k31_inv_pure_mul` | 0 | 0 | n/a (<1us) | 0 | n/a (<1us) |
| `k32_diamond_clamp_i32` | 1475000 | 1478000 | 0.998x | 1490000 | 0.990x |
| `k33_leaky_relu_i32` | 1745000 | 1522000 | 1.147x | 1514000 | 1.153x |
| `k34_smooth_poly_f32` | 1418000 | 4112000 | 0.345x | 4046000 | 0.350x |
| `k35_branch_weight_i64` | 892000 | 896000 | 0.996x | 890000 | 1.002x |
| `k36_piecewise_tax_i64` | 752000 | 750000 | 1.003x | 752000 | 1.000x |
| `k37_color_tonemap_f32` | 1450000 | 1450000 | 1.000x | 1448000 | 1.001x |
| `k38_saturating_mix_u32` | 1404000 | 955000 | 1.470x | 959000 | 1.464x |
| `k39_hash_round_u64` | 3609000 | 3709000 | 0.973x | 3748000 | 0.963x |
| `k40_poly_horner_f64` | 589000 | 589000 | 1.000x | 589000 | 1.000x |
| `k41_onepole_lp_f32` | 1819000 | 1818000 | 1.001x | 1818000 | 1.001x |
| `k42_biquad_f32` | 1902000 | 1894000 | 1.004x | 1901000 | 1.000x |
| `k43_softclip_f32` | 1424000 | 4070000 | 0.350x | 4135000 | 0.344x |
| `k44_gain_ramp_f32` | 1446000 | 1431000 | 1.010x | 1426000 | 1.014x |
| `k45_pan_mix_f32` | 1428000 | 1420000 | 1.006x | 1416000 | 1.008x |
| `k46_rms_f32` | 1499000 | 1430000 | 1.048x | 1428000 | 1.050x |
| `k47_zero_cross_i32` | 4894000 | 4877000 | 1.004x | 5044000 | 0.970x |
| `k48_env_follow_f32` | 2355000 | 2351000 | 1.002x | 2354000 | 1.000x |
| `k49_waveshape_f32` | 1445000 | 1653000 | 0.874x | 1631000 | 0.886x |
| `k50_dc_block_f32` | 1422000 | 1423000 | 0.999x | 1424000 | 0.999x |
| `k51_fnv1a_u64` | 1900000 | 1899000 | 1.000x | 1899000 | 1.000x |
| `k52_xorshift_sum_u32` | 2810000 | 2937000 | 0.957x | 2940000 | 0.956x |
| `k53_bitmix_u64` | 3024000 | 3029000 | 0.998x | 3075000 | 0.983x |
| `k54_crc_step_u32` | 1836000 | 3011000 | 0.610x | 3012000 | 0.610x |
| `k55_lcg_checksum_u64` | 1892000 | 1904000 | 0.994x | 1903000 | 0.994x |
| `k56_bit_interleave_u32` | 1019000 | 1022000 | 0.997x | 1022000 | 0.997x |
| `k57_count_gt_i32` | 1442000 | 3008000 | 0.479x | 1434000 | 1.006x |
| `k58_find_max_i64` | 1432000 | 1365000 | 1.049x | 1404000 | 1.020x |
| `k59_private_padded_sum_i64` | 664000 | 661000 | 1.004x | 659000 | 1.008x |
| `k60_private_record_step_u64` | 942000 | 946000 | 0.996x | 936000 | 1.006x |

## Missed Targets & Remaining Risks (Honest Disclosure)

- **A33 bar not yet met in full (`--missed` submitted for owner review + second reviewer):**
  - `behind_ovf > 2%`: **9** kernels (`k03`, `k24`, `k26`, `k28`, `k29`, `k33`, `k38`, `k46`, `k58`).
  - `ahead_ovf >= 10%`: **6** measured kernels (below `20`; 7 closed-form sub-1µs loops are reported honestly as `n/a (<1us)`).
  - `behind_rel > 5%`: **6** kernels (`k03`, `k26`, `k28`, `k29`, `k33`, `k38`).
- **Root causes for follow-up (`V04` / V02 closure):**
  - Slice kernels (`k26`, `k28`, `k29`) route `out: &mut [f32]` through a `__slime_record_*` `SlimeMutSlice_F32` wrapper that marks `out` escaped (no `noalias` on `%0`) and still emits 1 `canon_nan` sequence per stored `float` element.
  - `k03` (`struct Particle` local copy/branch lowering) and `k33`/`k38` (ARM64 select/loop scheduling) remain behind Rust on Apple M5 Max.
  - `bounds_hoist` (`check_masked`, `sum_step`) is conservatively flagged `Mismatch { kind: TrapOrder }` by B03 (`opt_verify` was not modified); `private_layout` is `verify_module`-validated only (`fallback_count`).
  - `b03_llvm_slices` passes 2/2 on Linux x86-64; on AArch64 it hits a pre-existing `retain_filter.slime` `nsw/nuw` drift (`23 -> 41`) from `column_loops`.
  - Final v4 changes (`FSqrt` deferral, `max_inline_blocks=16`, masked-shift DAG versioning for `k57`) ran on macOS ARM64; Linux x86-64 v4 re-run remains for CI (v1/v2 ran on Linux x86-64 prior to `#1347`).
  - `P08` landed `targets::lookup_target` in `a90e9757`; `crates/slime-llvm/src/facts/target.rs` was left untouched to avoid merge conflicts.

## Addendum — Wave 1D (`v0.1.0/feat/w1d-backend-m02-v04-t07-v02-b05`)

- **Confirmed resolved on `origin/v0.1.0/integration` (Darwin `arm64`, Apple M5 Max):**
  - `cargo test --locked --offline -p slime-lower --test b03_llvm_slices`: **2/2 ok** (`1.09s`), including `bench/slime/retain_filter.slime` (`o3_slices=27 oz_slices=27 ok=true`) — prior AArch64 `nsw/nuw` drift (`23 -> 41`) is no longer present.
  - `cargo test --locked --offline -p slime-mir --test v02_b03_validation --test v02_proved_passes`: **3/3** (`0.68s`) and **5/5** (`0.08s`) — `check_masked`, `sum_step`, and `private_layout` all assert `proved_count == 1`, `fallback_count == 0`, `rejected_count == 0`, and `ProofMethod::StructuralIdentical`.
- **Still open:** A33 60-kernel performance bar and Linux/Windows cross-OS reruns.
