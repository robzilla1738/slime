# E01 experiment: exact GPU arithmetic at a fair price

**Question.** WebGPU allows division to be off by 2.5 units in the last place,
lets tiny numbers become zero and lets the compiler reorder sums. Can Slime
correct that cheaply?

**Short answer.** Portable correction reaches bit-exact results on the full
mixed corpus on both the software device and one physical GPU, but it costs
more than 2 times the raw operation for divide and square root on normal data
(and for several operations on subnormal-heavy data), and 9 to 30 times in
compute-bound loops. On Apple Metal, using the chip's safe division and precise
square root plus a subnormal fallback is roughly free on normal single-pass
maps (1.02 to 1.08 times), but its ALU cost is still greater than 2 times for
divide and square root. Five of the six required GPU chip families were not
available, so this is an Apple-only measurement plus a software model and an
independent WebGPU run on the same Apple M1 Pro.

## Registered conditions

- **Source revision measured:** `654d9cd9b780773d20f5e527716a8be3befd64d8`
  (`Add E01 GPU exact-arithmetic experiment`).
- **Host:** Apple M1 Pro (16-core GPU, 16 GB class SoC), macOS 27.3
  (build 26C60), Darwin 27.3.0 arm64. Physical GPU: Apple M1 Pro (Apple GPU
  family); CPU: Apple M1 Pro arm64.
- **Toolchains:** Apple clang 21.0.0 (clang-2100.4.1.1), Swift 6.4.2, Node
  25.6.1, Python 3.14.6, Rust 1.99.1, Google Chrome 159.0.8154.113 (WebGPU
  adapter vendor `apple`, architecture `metal-3`, not a fallback adapter).
- **Build flags:** C and Objective-C with `-O2 -ffp-contract=off
  -fno-fast-math`; shaders compiled at runtime by Metal
  (`newLibraryWithSource:`) or Chrome's WGSL compiler. No fast-math flags.
- **Data:** deterministic corpus of 1,000,000 `(a, b, c)` bit triples, seed
  `0xE01E01C0FFEE`, written by `gen_corpus`. SHA-256 of `corpus.bin`:
  `57b5529f82725472bab5e3c52a5b1358c37280cb8d90c04b36b74d3e0b3a5ffb`;
  `expected.bin`:
  `bfb5ae5290a7915ccb68073a06a5de3a2f89620308db727bf7d9f821c9a1d9bb`.
  Strata (indices): moderate_normal 0..200000, wide_normal 200000..400000,
  tiny_finite 400000..550000, large_finite 550000..650000, cancel_align
  650000..750000, rounding_ties 750000..850000, special_values 850000..900000,
  subnormal_results 900000..950000, tiny_both 950000..1000000. One million
  pairs for add/mul/div/lt/fma; sqrt uses the first operand of each pair
  (1,000,000 inputs).
- **Measurement boundary:** Metal GPU timestamps (`GPUEndTime - GPUStartTime`)
  and WebGPU timestamp queries (period 1 ns), command-buffer/queue boundaries,
  excluding compilation and allocation, including buffer reads. 5 warmups and
  31 paired trials per pair with alternating raw/candidate order. Single-pass
  kernels dispatch 1,000,000 threads over the supplied buffers. Loop kernels
  dispatch 1,000,000 threads each running `reps` dependent operations
  (reps: 256 for add/mul/div/fma, 64 for sqrt) to expose ALU price. `normal`
  timing dataset repeats the first 200,000 moderate normal pairs 5 times; the
  `mixed` dataset is the full stress corpus.
- **Exit rules:** raw control must show nonzero differences; exact helpers
  must show zero differences (NaN payloads treated as equivalent, signed zeros
  distinguished); independent WebGPU run must reproduce the difference counts
  and also give zero for exact; oracle and helper self-tests must report zero
  failures; split-FMA and reassociation controls must show nonzero differences.
- **Host condition honesty:** the shared Mac was running the rest of the swarm
  during measurement (load average about 100 to 126). Absolute single-pass
  times drifted between runs and many p95 samples include scheduling spikes;
  paired medians and the two independent runs are reported. This is an
  experiment, not a quiet-machine qualification. Raw sample arrays are in the
  evidence logs.

## Method

1. **Independent integer oracle** (`oracle.c`): binary32 add, mul, div, sqrt,
   fma and compare implemented with integer arithmetic only (no host FP).
   `oracle_selftest.c` compares it with arm64 hardware IEEE operations on
   1,500,000 random/structured operands plus all 80x80 edge pairs and fma
   cancellation triples: 0 failures for all six operations.
2. **Software device** (`software_device.c`): models WebGPU-class semantics:
   FTZ/DAZ on inputs and outputs, division and square root perturbed by up to
   +-2 ULP (within the 2.5 ULP allowance), optional split FMA, and an explicit
   reassociation control. It runs the portable helper method from
   `exact_helpers.h` against the oracle on all 1,000,000 pairs.
3. **Portable exact helpers** (`exact_helpers.h`, mirrored in `kernels.metal`
   and `kernels.wgsl` using 32-bit float/integer operations only):
   - add/mul/fma/lt: raw chip op fast path; exact integer fallback whenever an
     operand is subnormal or the raw result has exponent field 0 or 1 (zero,
     subnormal or min-normal boundary).
   - div: 32-bit integer residual correction of a hardware reciprocal estimate
     (`div_rn.wgsl` algorithm) for every input.
   - sqrt: normalized 24-bit significand, 26-step restoring integer square
     root, exact guard/sticky rounding for every input.
4. **Apple chip-native variants** (`kernels.metal`):
   - `native_div`: `#pragma METAL fp math_mode(safe)` `/` fast path plus
     portable fallback for subnormal operands/result.
   - `native_sqrt`: `metal::precise::sqrt` fast path plus integer fallback for
     subnormal inputs (including negative subnormal sign handling).
5. **Runners:** `runner.m` (direct Metal, two library modes default-fast and
   safe; verification and 31-trial paired GPU timestamps) and
   `webgpu_runner.mjs` + `webgpu_page.js` (headless Chrome WebGPU on the same
   physical Apple GPU; independent WGSL implementation, verification and
   timestamp-query timing).

## Controls

- **Oracle self-test (passing):** `oracle_selftest N=1500000 edges=80`,
  failures add/mul/div/sqrt/fma/lt all 0 (`raw/oracle_selftest.txt`).
- **Helper self-test (passing):** portable C helpers against oracle on the
  1,000,000-pair corpus: failures add/mul/div/sqrt/fma/lt all 0
  (`raw/helpers_selftest.txt`).
- **Software device (passing exact, failing raw):** raw differences vs exact
  differences:
  add 72822/0, mul 20868/0, div 764773/0, sqrt 446421/0, fma 49842/0,
  lt 31227/0. Split-FMA control: 206514 raw differences, 0 with full integer
  FMA. Reassociation control `(a+b)+c` vs `a+(b+c)`: 241640 differences in
  1,000,000 triples (`raw/software_device.jsonl`).
- **Metal raw control (failing):** 353026 div differences with default
  compilation; 255245 normal-scope differences. Safe MSL `/` alone drops
  normal-scope div differences to 0 but still has 88664 total (FTZ/NaN cases)
  and 62475 NaN mismatches. Raw `sqrt` has 217350 differences (144259 with
  normal operands/result); `metal::precise::sqrt` has 0 normal-scope
  differences but 73091 total, all FTZ/subnormal cases. `raw_mul` and
  `raw_fma` have 185 and 12 normal-scope min-normal-boundary differences; the
  portable wrappers trigger their integer fallback for those and fix them.
- **Metal exact passing control:** all six portable exact kernels have 0
  differences in both default-fast and safe compilation; `native_div` under
  safe compilation and `native_sqrt` have 0 differences. `native_div` compiled
  without safe mode fails with 254857 differences (proving the safe-mode
  requirement).
- **WebGPU independent passing control:** all six raw kernels reproduce the
  exact same difference counts as Metal fast; all six WGSL exact kernels
  report 0 differences in both runs.

## Table 1: differences against the oracle (1,000,000 pairs, mixed corpus)

Differences count bitwise mismatches with any-NaN equal to any-NaN; signed
zeros distinguish. Parentheses show differences restricted to inputs and
expected result all finite normal.

| Operation | Software model raw | Software exact | Metal fast raw | Metal safe raw | Metal chip-native | Metal exact | WebGPU raw | WebGPU exact |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| add | 72822 | 0 | 72822 (0) | 72822 | same wrapper 0 | 0 | 72822 | 0 |
| mul | 20868 | 0 | 21053 (185) | 21053 | same wrapper 0 | 0 | 21053 | 0 |
| div | 764773 | 0 | 353026 (264196) | 88664 (0) | native_div 0 | 0 | 353026 | 0 |
| sqrt | 446421 | 0 | 217350 (144259) | 217350 | native_sqrt 0 | 0 | 217350 | 0 |
| fma | 49842 | 0 | 49860 (12) | 49860 | same wrapper 0 | 0 | 49860 | 0 |
| compare (`<`) | 31227 | 0 | 31227 (0) | 31227 | same wrapper 0 | 0 | 31227 | 0 |

Additional Metal checks: `raw_sqrt_precise` total 73091 (normal-scope 0);
safe `native_div` total 0; default `native_div` total 254857.

## Table 2: timing on normal data (31 paired trials, median ratios)

Single-pass 1,000,000-element kernels, raw default chip op vs candidate.
"Portable" is the portable exact helper; "native" uses Apple Metal safe
division / precise square root plus subnormal fallback. Ranges show the two
independent runs in the logs.

| Operation | Metal portable ratio | WebGPU portable ratio | Metal native ratio | Raw->exact time example (Metal run 1) |
| --- | ---: | ---: | ---: | --- |
| add | 1.024, 1.018 | 1.007, 1.016 | (same wrapper) | 68.1 -> 69.8 us |
| mul | 1.021, 1.021 | 1.024, 1.014 | (same wrapper) | 83.8 -> 85.5 us |
| div | 2.468, 2.479 | 2.790, 2.492 | 1.029, 1.082 | 84.1 -> 207.6 us (portable), 54.8 -> 56.3 us (native pair) |
| sqrt | 5.298, 5.303 | 4.733, 3.296 | 1.024, 1.022 | 62.0 -> 328.3 us (portable), 62.1 -> 63.6 us (native pair) |
| fma | 1.022, 1.015 | 1.021, 1.004 | (same wrapper) | 111.6 -> 114.1 us |
| compare (`<`) | 0.994, 1.043 | 1.013, 1.010 | (same wrapper) | 85.9 -> 85.4 us |

## Table 3: timing on mixed stress corpus (single pass, median ratios)

Subnormal/special lanes take the exact fallback and make cost depend on the
data distribution.

| Operation | Metal portable ratio (2 runs) | WebGPU portable ratio (2 runs) | Metal native ratio (2 runs) |
| --- | ---: | ---: | ---: |
| add | 1.870, 1.351 | 1.941, 1.932 | same wrapper |
| mul | 2.240, 2.033 | 2.192, 2.265 | same wrapper |
| div | 1.835, 2.469 | 2.783, 2.887 | 2.252, 2.252 |
| sqrt | 3.969, 5.280 | 3.969, 4.689 | 2.232, 2.217 |
| fma | 1.919, 2.732 | 2.604, 2.229 | same wrapper |
| compare (`<`) | 0.931, 1.017 | 1.009, 1.018 | same wrapper |

## Table 4: compute-bound loop ratios (isolates ALU price, normal values)

1,000,000 threads x `reps` dependent operations; same buffer traffic for raw
and candidate; ratios are stable across runs.

| Operation | Metal portable (2 runs) | WebGPU portable (2 runs) | Metal chip-native vs raw fast |
| --- | ---: | ---: | ---: |
| add | 2.500, 2.979 | 2.084, 2.084 | same wrapper |
| mul | 2.977, 3.465 | 2.077, 2.077 | same wrapper |
| div | 19.413, 18.923 | 9.055, 9.458 | 7.481, 7.487 (native vs raw fast); 1.479 (native vs safe raw) |
| sqrt | 29.812, 29.866 | 16.205, 16.197 | 3.095, 3.098 |
| fma | 2.777, 2.778 | 1.939, 1.939 | same wrapper |
| compare | not measured as loop | not measured as loop | single-pass only |

## Decision

**Apply the over-2-times fallback to unqualified portable exact mode, publish
the per-operation price, and keep the 1.3-times target in M01 open.**

- Portable exact division and square root exceed 2 times even on normal
  single-pass data (2.49 to 2.79 times for divide; 3.3 to 5.3 times for
  square root). On subnormal-heavy data add, mul, fma, divide and square root
  are over 2 times in at least one measurement; in compute-bound loops
  add/mul/fma are about 2 to 3.5 times, divide 9 to 19 times and square root
  16 to 30 times.
- Therefore, until the missing chip families are measured and cheaper
  corrections exist, keep exact mode for state that must match; use whole
  numbers where that state can be integer, and state a tolerance elsewhere
  (`@within(ulps)` in M01). Do not claim portable exact mode is cheap across
  chips.
- Apple Metal's chip-native path (safe `/`, `metal::precise::sqrt`, subnormal
  fallback) is 1.02 to 1.08 times on normal single-pass maps, which is under
  1.3 times on these six single-operation kernels, but it is 2.2 times on the
  subnormal-heavy corpus and its ALU price is over 2 times (7.5 times divide
  vs raw fast `/`, 3.1 times square root; 1.48 times divide vs safe `/`).
  M01 should keep a per-chip startup test and proof, use plain chip operations
  only where proven, and record the measured price per operation. The 1.3
  times target on the 30-kernel suite remains open.

## Later orders it changes

- **M01** (`The same answer on every GPU`): restrict exact-by-default claims
  to measured chips/operations; require per-chip startup proof; prefer native
  safe/precise paths where proven; keep exact mode for state that must match,
  whole numbers there and stated tolerances elsewhere until other chips are
  measured; publish this cost table; keep the 1.3-times target open. Also
  handle NaN payload equivalence and FTZ/subnormal boundary cases explicitly.
- **G06** (`Ship real native and browser GPU execution`): record the math
  mode and compiler/driver with each device; MSL needs safe math mode and
  precise sqrt for Apple's normal-value correctness, while WGSL/WebGPU has no
  safe/precise qualifier and needs the portable helpers (at its measured
  price). Startup tests must detect this per device.
- **M03** (`Train and run models in Slime`): cross-chip same-weight-by-hash
  claims depend on M01 exact mode. With portable exactness over 2 times for
  division/square root, training on GPU should use whole-number/quantised or
  stated-tolerance paths except for state that must match.
- **Q02 / V01** (`Prove cross-engine correctness`): cross-engine exactness
  comparisons must include subnormals, signed zero, NaN payload policy and
  the FTZ min-normal boundary; do not infer GPU correctness from CPU or from
  one API.
- **A01 / A32**: A01 correctness is demonstrated for this experiment (zero
  differences for all portable exact kernels on the corpus); A32's six-chip
  bit-exactness at under 1.3 times remains open (only one chip family
  measured; portable div/sqrt over 2 times).

## External hardware gap (open)

E01 requires six kinds of graphics chip: **NVIDIA, AMD, Intel, Apple,
Qualcomm and ARM**. This run covered only **Apple** (physical Apple M1 Pro GPU,
via Metal and Chrome WebGPU) and a modeled software device. Missing physical
runs for **NVIDIA, AMD, Intel, Qualcomm and ARM** remain an external hardware
gap; software emulation, browser mocks and one Apple chip cannot substitute.
The E01 hardware check stays open until those chips are run with matched
corpus, driver, compiler, and the same verification/timing harness.

## What is still not true

- Only one physical GPU family (Apple) was measured; no NVIDIA, AMD, Intel,
  Qualcomm or ARM hardware.
- Timing was taken on a heavily loaded shared Mac (load average >90); absolute
  times drift and p95 includes contention spikes. Ratios are paired and two
  runs agree for loop and normal single-pass ratios within reported ranges,
  but this is not a quiet-machine qualification.
- Single-operation kernels are not M01's 30-kernel suite; the 1.3-times suite
  target is unproven.
- Not exhaustive over all f32 bit patterns or M01's billion pairs; 1,000,000
  stratified pairs plus self-test are used.
- NaN payloads are treated as equivalent rather than bit-identical; signed
  zero and subnormal bits are compared exactly.
- Software device timing was not used for chip cost; the software device is a
  method/model check only.
- SPIR-V/HLSL/Vulkan/D3D12 execution and other OS/driver versions are not
  tested.
- The independent second measurement is Chrome WebGPU on the same Apple M1
  Pro, not a second operator/agent or second chip; the independent reviewer
  still needs to reproduce the result.

## Reproduce

From the repository root:

```sh
experiments/v010/e01/build.sh
experiments/v010/e01/run_experiment.sh experiments/v010/e01/build/results
```

`run_experiment.sh` writes `oracle_selftest.txt`, `helpers_selftest.txt`,
`software_device.jsonl`, `metal_runner.csv`, `metal_runner.err`,
`webgpu.json`, `webgpu.err` under the output directory. A second Metal/WebGPU
run is made by calling `build/bin/runner build/data kernels.metal` and
`node webgpu_runner.mjs build/data build/results/webgpu_run2.json` from
`experiments/v010/e01/`. Generated data and binaries stay in `build/` and are
not committed. Raw result files for this report are copied under
`docs/v0.1.0/evidence/orders/E01/raw/`.

Source file SHA-256 at commit `654d9cd9b780773d20f5e527716a8be3befd64d8`:

```
ca5267bbbc43b5509b775d8aab08f447a838fbe1d9dcbeee8058ffe38ef95455  oracle.c
2556de0deff78a3dbf96a01b0e1447bf10c3b8b6858eb61c4b6f1f53f12597b0  corpus.c
e6714391689f2da984ff4cb83a968b4423195789b5bd143ffbcfc6c0a8169656  exact_helpers.h
024301c88e1affa2b102ee218e9b16977d9a8ea2e75eb665765760dd8e9f403f  software_device.c
ea9b2e8bcd0f328dcb36314278de6bc5679f0b607c43be3693329f6f1ac75d07  kernels.metal
71384c4a1e344ddc61844ddde95a62ffcd11ad0571d0a5012857ca8a7dccaca6  kernels.wgsl
770bd82a1e93ad03872a0a96279151d2b5117e26bdf35cfc0172760c2e9e2f90  runner.m
525adf4415d658a483facb2c02bf475974d8afa190064ad644118b7bdac97498  webgpu_page.js
e649e60898429c324a498f556350674e9d4520ccab9b033b4123c4f234d36fad  webgpu_runner.mjs
```
