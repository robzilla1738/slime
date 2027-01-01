# E01 evidence: Can a GPU match the CPU bit for bit at a fair price?

- **Order:** E01, stage 1, base `v0.1.0/next`, branch
  `v0.1.0/work/E01-can-a-gpu-match-the-cpu-bit-for-bit-at-a`
- **Measured code revision:** `654d9cd9b780773d20f5e527716a8be3befd64d8`
  (`Add E01 GPU exact-arithmetic experiment`). This evidence file and the raw
  logs below are added in the immediately following evidence commit.
- **Experiment code and method:** `experiments/v010/e01/` (see its `README.md`
  for the registered conditions, method, full tables, decision and file
  hashes).
- **Result:** **The portable exact correction is over 2 times the raw cost for
  divide and square root on normal data (2.47 to 2.79 times divide, 3.3 to
  5.3 times square root) and over 2 times for several operations on
  subnormal-heavy data; compute-bound loops are 9 to 30 times for divide and
  square root.** Apply the over-2-times fallback to unqualified portable exact
  mode: keep exact mode for state that must match, use whole numbers there and
  stated tolerance elsewhere, publish the per-operation price, and keep M01's
  1.3-times target open. Apple Metal's chip-native safe `/` and precise
  `sqrt` plus subnormal fallback are 1.02 to 1.08 times on normal single-pass
  maps, but still 2.2 times on the subnormal-heavy corpus and over 2 times in
  compute-bound ALU loops. Only the Apple chip family was measured; five of
  the six required GPU chip families remain open external hardware.

## Machine, tools and build

- Apple M1 Pro host (16-core Apple GPU, macOS 27.3 build 26C60, Darwin 27.3.0
  arm64). Physical device reported by Metal: `Apple M1 Pro`. Chrome 159.0.8154.113
  WebGPU adapter: `vendor=apple`, `architecture=metal-3`, not a fallback.
- Apple clang 21.0.0 (clang-2100.4.1.1), Swift 6.4.2, Node 25.6.1, Python
  3.14.6, Rust 1.99.1.
- Build flags: `-O2 -ffp-contract=off -fno-fast-math` for C/Objective-C; MSL
  compiled at runtime with Metal `newLibraryWithSource:` in both default
  (fast) and `#pragma METAL fp math_mode(safe)` modes; WGSL compiled by
  Chrome 159.
- Corpus: deterministic 1,000,000 `(a,b,c)` bit triples, seed
  `0xE01E01C0FFEE`, nine strata (normal, wide exponent, tiny/subnormal,
  large, cancellation/alignment, rounding ties, special values, subnormal
  results, tiny pairs). `corpus.bin` SHA-256
  `57b5529f82725472bab5e3c52a5b1358c37280cb8d90c04b36b74d3e0b3a5ffb`;
  `expected.bin` SHA-256
  `bfb5ae5290a7915ccb68073a06a5de3a2f89620308db727bf7d9f821c9a1d9bb`.
- Expected results come from a pure-integer IEEE binary32 oracle
  (`oracle.c`), cross-checked against arm64 hardware on 1,500,000 random and
  structured inputs plus 80x80 edge pairs and FMA cancellation triples with
  0 failures.
- Host contention: the shared Mac had load averages about 97 to 126 during
  runs. Absolute single-pass timings drift and p95 samples include scheduling
  spikes; paired medians from two independent runs and stable loop ratios are
  reported, and the raw per-trial samples are in the logs. This is not a
  quiet-machine qualification.

## Exact commands

From the repository root (swarm environment sourced):

```sh
python3 docs/v0.1.0/swarm.py verify
cd experiments/v010/e01
./run_experiment.sh build/results
./build/bin/runner build/data kernels.metal > build/results/metal_runner_run2.csv 2> build/results/metal_runner_run2.err
node webgpu_runner.mjs build/data build/results/webgpu_run2.json
```

Expected result: oracle and helper self-tests have 0 failures; raw controls
have nonzero differences; every exact/table result has 0 differences; WebGPU
reproduces Metal difference counts; timing ratios make the decision clear.

Observed:

- Oracle self-test: `N=1500000 edges=80`, failures add/mul/div/sqrt/fma/lt
  all 0.
- Helper self-test against the 1,000,000-pair corpus: all 0 failures.
- `swarm.py verify`: `Valid plan with 177 work orders, 45 gates and 28
  inherited tickets.` (no plan files changed).

## Before and after tables

### Differences against the oracle, 1,000,000 mixed pairs

NaN-to-NaN is treated as equal; signed zeros are distinguished; parentheses
show differences restricted to finite normal inputs and expected normal result.

| Operation | Software model raw | Software exact | Metal fast raw | Metal safe raw | Metal chip-native | Metal exact | Chrome WGSL raw | Chrome exact |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| add | 72822 | 0 | 72822 (0) | 72822 | wrapper 0 | 0 | 72822 | 0 |
| mul | 20868 | 0 | 21053 (185) | 21053 | wrapper 0 | 0 | 21053 | 0 |
| div | 764773 | 0 | 353026 (264196) | 88664 (0) | native safe 0 | 0 | 353026 | 0 |
| sqrt | 446421 | 0 | 217350 (144259) | 217350 | native precise 0 | 0 | 217350 | 0 |
| fma | 49842 | 0 | 49860 (12) | 49860 | wrapper 0 | 0 | 49860 | 0 |
| compare (`<`) | 31227 | 0 | 31227 (0) | 31227 | wrapper 0 | 0 | 31227 | 0 |

Additional Metal controls: `raw_sqrt_precise` 73091 total, 0 normal-scope;
safe `native_div` 0 total; default-fast `native_div` 254857 differences
(normal-scope 254691), proving safe math mode is required for `/`.

Software-model controls: split FMA raw 206514, integer exact 0;
reassociation `(a+b)+c` vs `a+(b+c)` 241640 differences in 1,000,000 triples.
Metal `raw_sum_left` vs `raw_sum_right` showed 0 differences; GPU left vs host
left showed 67111 differences caused by FTZ on subnormal inputs/outputs, not
observed compiler reassociation.

### Cost (paired median ratios, 31 trials; two runs shown)

Single-pass 1,000,000-element map kernels on normal data:

| Operation | Metal portable | WebGPU portable | Metal chip-native |
| --- | ---: | ---: | ---: |
| add | 1.024, 1.018 | 1.007, 1.016 | same wrapper |
| mul | 1.021, 1.021 | 1.024, 1.014 | same wrapper |
| div | 2.468, 2.479 | 2.790, 2.492 | 1.029, 1.082 |
| sqrt | 5.298, 5.303 | 4.733, 3.296 | 1.024, 1.022 |
| fma | 1.022, 1.015 | 1.021, 1.004 | same wrapper |
| compare | 0.994, 1.043 | 1.013, 1.010 | same wrapper |

Subnormal-heavy mixed corpus single-pass ratios (two runs): Metal portable
add 1.870/1.351, mul 2.240/2.033, div 1.835/2.469, sqrt 3.969/5.280, fma
1.919/2.732, compare 0.931/1.017; WebGPU portable add 1.941/1.932, mul
2.192/2.265, div 2.783/2.887, sqrt 3.969/4.689, fma 2.604/2.229, compare
1.009/1.018; Metal native div 2.252/2.252, sqrt 2.232/2.217.

Compute-bound loops (1,000,000 threads x reps; reps 256 except sqrt 64),
normal values: Metal portable add 2.500/2.979, mul 2.977/3.465, div
19.413/18.923, sqrt 29.812/29.866, fma 2.777/2.778; WebGPU portable add
2.084/2.084, mul 2.077/2.077, div 9.055/9.458, sqrt 16.205/16.197, fma
1.939/1.939. Metal native div 7.481/7.487 vs raw fast `/` (1.479 vs safe
`/`), native sqrt 3.095/3.098 vs raw fast sqrt.

## Failing and passing controls

- **Failing raw control:** every raw kernel has thousands to hundreds of
  thousands of bit differences on the mixed corpus (table above); default
  `/` and `sqrt` also fail on normal inputs; `native_div` compiled without
  safe math fails 254857 times.
- **Passing exact control:** all six portable exact helpers and both Apple
  native helpers have 0 differences against the integer oracle in every run
  and in both Metal and WebGPU; software-model exact helpers also all 0.
- **Second independent measurement:** headless Chrome 159 WebGPU on the same
  physical Apple M1 Pro (WGSL implementation written separately from the MSL
  one) reproduces the exact raw difference counts and all exact zeros, with
  independent timestamp-query timing; two runs are in the raw logs.
- **Software device first:** portable helpers produce 0 differences under
  modeled FTZ/DAZ, +-2 ULP division/square root and split-FMA/reassociation
  controls, before hardware execution.

## Costs in time, size and memory

- Source added under `experiments/v010/e01/`: 17 files, about 3.9k lines;
  generated corpus/expected data 36,000,000 bytes (ignored in `build/`);
  committed raw evidence logs 136 KB (below).
- No measured memory result applies to this experiment; buffers are 3 input
  arrays (12 MB) plus output (4 MB) and normal timing arrays (12 MB) in
  shared memory, allocated once per process.
- Time cost is the per-operation and loop price tables above; raw per-trial
  samples are in the logs.

## Raw result logs (committed; hashes are SHA-256)

- `docs/v0.1.0/evidence/orders/E01/raw/oracle_selftest.txt`
  `d4cdf28f03c0702c5cbe2fd04a6e8e92aaee57c78b6c1d5ca06b40133214020b`
- `docs/v0.1.0/evidence/orders/E01/raw/helpers_selftest.txt`
  `c1eede33c8de531673fdcde3c5b6dfc383b5597e75859f7aaf396c5296de1a50`
- `docs/v0.1.0/evidence/orders/E01/raw/software_device.jsonl`
  `06e7fff0e9f65d9f72dc26a30f00c177f5ca4c2c2eb1e5b8da17c185612598f0`
- `docs/v0.1.0/evidence/orders/E01/raw/metal_runner.csv`
  `fbb47a081a474f383822140f0bb99fe80f78588c87c0950fefb89d90d8832739`
- `docs/v0.1.0/evidence/orders/E01/raw/metal_runner_run2.csv`
  `4207398f5b074640e3b45a44df2b9e7467e13583c0b59a842556d5db2f1314f8`
- `docs/v0.1.0/evidence/orders/E01/raw/webgpu.json`
  `f32faf69f87f7ff95cffb7c5951b0f919c9c151f44352ed28d73c8aa663eb4aa`
- `docs/v0.1.0/evidence/orders/E01/raw/webgpu_run2.json`
  `f8246316eb0e533f3db06e5caacd28228b3560f76e460f252e88f13001e109c6`

Empty `.err` files are also present (0-byte SHA-256
`e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`).

## What remains not true / open external checks

- **Hardware (open):** six kinds of graphics chip are required: **NVIDIA,
  AMD, Intel, Apple, Qualcomm and ARM**. Only **Apple** (Apple M1 Pro) was
  measured, through Metal and Chrome WebGPU, plus a software model. NVIDIA,
  AMD, Intel, Qualcomm and ARM physical hardware runs remain open; no
  software device or single Apple chip can substitute for them.
- **Reproduction (open):** an independent reviewer must rerun the proof from
  a clean checkout and reproduce the table; no second reviewer/agent has yet
  reproduced it.
- **M01 targets:** 30-kernel 1.3-times suite is not run; the target stays
  open. Full exhaustive f32 / billion-pair proof and SPIR-V/HLSL/Vulkan/D3D12
  execution are not covered here.
- **Measurement quality:** shared-host load was high; absolute times and p95
  tails are noisy. Quiet-machine, controlled-thermal, 30-block-style
  qualification remains to do for any performance claim.
- **Correctness scope:** NaN payloads are treated as equivalent (not bit
  identical); all other bits including signed zero and subnormals are exact.
- **A01 / A32:** A01 is supported for this corpus/experiment (zero exact
  differences); A32 remains open (one chip family, portable divide/sqrt over
  2 times, 1.3-times target not met on 30 kernels).

## Wave 1C Addendum (Portable Non-Metal E01 Runner)

Updated `experiments/v010/e01/build.sh`, `experiments/v010/e01/run_experiment.sh`, and `experiments/v010/e01/webgpu_runner.mjs` to auto-detect `CC` (`clang`/`cc`) and Chrome/Chromium across macOS/Linux/Windows (with Linux `--no-sandbox --use-gl=angle --use-angle=swiftshader-webgl` flags), skip macOS Metal `runner.m` cleanly on non-Darwin or `E01_NO_METAL=1`, and preserve exact macOS Metal execution when built on Darwin.

Verified (`E01_NO_METAL=1 ./build.sh` + selftests):
- `oracle_selftest N=1500000 edges=80`: `failures add=0 mul=0 div=0 sqrt=0 fma=0 lt=0`.
- `helpers_selftest`: `helper failures add=0 mul=0 div=0 sqrt=0 fma=0 lt=0`.
- `software_device --json`: `exact=0` across all 6 ops (`add/mul/div/sqrt/fma/lt`) and `split_fma_control exact_integer=0`.
- `node --check experiments/v010/e01/webgpu_runner.mjs`: `NODE_CHECK_OK`.
- Still open: physical NVIDIA/AMD/Intel/Qualcomm/ARM GPUs and Linux headless Chrome WebGPU execution.
