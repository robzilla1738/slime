# E08 evidence — Can a program pick its fastest chip by itself?

**Status:** experiment complete; submitted for independent review. This is a
feasibility experiment, not the G08 feature, and it does not make any later
order pass.

## Decision

**No for the pre-registered simple rule on the measured host and conditions.**
A per-backend nonnegative linear cost model fit on 17 training kernels × 6
training sizes does **not** reliably pick the fastest backend on 13 unseen
kernels × 4 unseen sizes (52 cells). Against the fastest legal backend per
cell it has geometric-mean regret **1.245×**, only **65.4%** of cells within
10%, and a worst cell **3.52×** slower. Against the best fixed geometric-mean
choice (`simd`) its geometric mean is **1.114×** worse (69.2% of cells within
10%, worst 3.52×). Its total elapsed time (149.0 ms over the 52 cells) is
lower than always-`simd` (267.3 ms) because it captures large multicore wins,
but is **1.029×** the minimum-total fixed choice `cores` (144.8 ms). It fails
the G08 raised bar (within 10% in 95% of cases, never >1.5× worse).

The fallback (a short trial run at start using one sample per backend) is not
a rescue: on the same cells it picks the fastest backend in only **57.7%** of
cases, has **1.268×** geometric-mean regret and a **5.92×** worst case, and
its trial/setup cost misses A11 short-burst bounds badly (cold 1-call aggregate
ratio 12.87× vs prepared scalar, bootstrap 95% upper 81.26×). Even the
optimistic median-selection trial variant has cold 1-call aggregate ratio
12.41×.

The no is not only a noise artifact: recomputing cells from the minimum trial
statistic (least-contended execution; measured medians are ~2× the minimum)
still fails the bar — pre-registered rule geometric regret **1.047×**, 84.6%
within 10%, worst **1.76×**. Post-hoc simple threshold rules trained only on
the training split also fail (median: 76.9% within 10%, worst 2.97×; minimum:
82.7% within 10%, worst 1.76×). On this host `simd` is the best fixed choice
by geometric mean (40/52 median cells win, 26/52 minimum cells); `cores` wins
only large compute-heavy or large-size cells (5/52 median, 19/52 minimum);
`scalar` wins a few tiny cells (4/52 median, 5/52 minimum); the integrated
`gpu` wins only 3/52 median cells (all 8,388,608-element stencils; 2/52
minimum).

So a simple static rule is not sufficient across all four paths on this host;
the fallback is also insufficient for short bursts unless trial/setup cost is
amortized or avoided. G08 needs calibrated histories with size buckets and
hysteresis (as its brief says), not a single linear extrapolation from smaller
sizes, and must price small-call overheads and setup separately.

## What was built

All experiment writes are under `experiments/v010/e08/`:

- `gen_kernels.py` — 30 kernels as exact-arithmetic ASTs on small
  integer-valued `f32` inputs (`+`, `-`, `*`, ternary selects; no rounding
  ambiguity). Categories: 7 simple maps, 4 compute-heavy chains (19–83 ops per
  element), 5 branchy maps, 5 1-D stencils, 4 2-D stencils, 5 strided gathers.
  Emits C, Metal Shading Language, metadata and an independent Python oracle.
- `harness.m` / `build.sh` — scalar object (`-O2 -fno-vectorize
  -fno-slp-vectorize -ffp-contract=off -fno-fast-math`), SIMD object (`-O3
  -fvectorize -fslp-vectorize`, same exact IEEE flags), mutant SIMD object,
  10-thread persistent pthread pool for `cores`, and Metal compute pipelines
  with safe math mode for `gpu`. GPU timing is a host-to-host call: upload both
  arrays into shared `MTLBuffer`s, encode/commit/wait, copy result back.
- `check_asm.py` — per-kernel vector instruction counts. The scalar object has
  zero vector FP instructions; the SIMD object has 373 vector FP instructions
  in **21 of 30 kernels**. The 9 stencil kernels were not auto-vectorized
  (`simd_vec_fp = 0`), so their "SIMD" path is scalar code in this experiment.
- `protocol.json` — fixed before measurement: stratified kernel split
  (17 train / 13 holdout), size split (6 train / 4 holdout), rule features/fit,
  scoring metrics, fallback and A11 burst definitions, bootstrap seed/resamples.
- `score.py` — pre-registered fit and held-out scoring; refuses missing cells,
  wrong trial counts, multiple build ids or unverified rows.
- `analyze_extra.py` — post-hoc supplementary analysis of saved raw trials
  (fallback regret, fixed-choice regrets, minimum-statistic sensitivity, host
  noise, exploratory threshold/size-majority rules trained only on train).
- `run_experiment.sh` — controls, setup timing, 30×10×4 benchmark (31 paired
  randomized-order trials per cell, 3 warmups, wall clock
  `CLOCK_MONOTONIC_RAW`), scoring and compression of the raw CSV.

## Build identity and machine

- Code revision measured: `e8ad4a5199444104dbb438b076c63d1f2884a703`
  (experiment code, protocol, README, scripts; clean tree except untracked
  evidence directory at run time). `results/machine.txt` records this commit,
  the exact commands, compiler, host and SHA-256 of every source/script used
  for the measurement and of every generated C/MSL/object file.
- Measurement build id: `e8ad4a5199444104dbb438b076c63d1f2884a703-178aabaddc22`;
  `build/e08_bench` SHA-256 `178aabaddc...f05a`; mutant binary SHA-256
  `bb2cc56707...b88d`.
- Host: Apple M1 Pro, 10 logical CPUs (8 performance + 2 efficiency), 16-core
  integrated Apple GPU, macOS 27.3 (Darwin 27.3.0 arm64), 32 GiB RAM, Metal 4.
  One host only. The machine was shared with other swarm agents and builds;
  a contemporaneous load-average check immediately after the run read
  `118.20 122.29 126.56` (see `results/host_load.txt`), and minimum/median
  sample ratios were 0.38–0.62 per backend (raw data in `bench_raw.csv.gz`).
  Absolute times are contended-host wall times, not quiet-machine rates.
- Toolchain: Homebrew clang 23.1.8 (LLVM 23), Python 3.14.6, macOS Metal
  runtime. Flags are in `build.sh` and recorded in `results/build.txt`.
- Note on post-run bookkeeping: `machine.txt` hashes the measurement-time
  `check_asm.py` (`a1d4514b...`) whose `simd_vectorized` column treated any
  vector register as vectorized; after the run that predicate was corrected to
  require `simd_vec_fp > 0`, changing the count from 30/30 to the actual 21/30
  without changing any measured object or timing. `analyze_extra.py`,
  `extra_analysis.*` and `host_load.txt` are post-run additions.

## Commands and results

Run from the repository root with Clang/LLVM 23 on `PATH` (the swarm SSD
environment was sourced; no personal paths are stored in the results):

```sh
experiments/v010/e08/run_experiment.sh docs/v0.1.0/evidence/orders/E08/results
```

The script runs `build.sh`, `--verify`, the Python oracle at sizes 16/64/256,
the mutant control, `check_asm.py`, setup timing, the full benchmark and
`score.py`. Elapsed wall time for the full script: **4m56s** on the shared
host. Peak RSS of a full `--verify` pass: 247,971,840 bytes (peak memory
footprint 241,517,240 bytes); binaries are 93,688 / 93,696 bytes; experiment
source/scripts/README total 2,409 lines; results directory 468 KiB (raw trial
table gzip 330 KiB). The 225 MB host/GPU working set is 4×8M host arrays plus
3×8M shared Metal buffers.

Expected and observed:

- `build.sh` builds both binaries.
- **Passing control:** `results/verify.txt` — `verify cells_checked=1200
  mismatches=0 kernels=30 sizes=10`: scalar rerun, SIMD, cores and GPU are
  bitwise identical to the scalar reference on every 30×10 cell.
- **Oracle:** `results/oracle.txt` — independent Python evaluation matches all
  30 kernels at n=16, 64 and 256 (`480 + 1920 + 7680` values, 0 mismatches).
- **Failing control:** `results/mutant.txt` — mutant SIMD kernel 0 changes one
  output element; `e08_bench_mutant --verify` reports `MISMATCH
  backend=simd kernel=0(add) size=64 index=0`, `mismatches=1`, exit code 1.
- **ASM check:** `results/asm_check.txt` — scalar vector FP instructions 0;
  SIMD vector FP instructions 373; 21/30 kernels vectorized (per-kernel table
  in `results/asm_vector.csv`; 9 stencils are scalar).
- **Raw benchmark:** `results/bench_raw.csv.gz` — 37,200 rows (30 kernels × 10
  sizes × 4 backends × 31 paired randomized trials); plaintext SHA-256
  `28fb6ea2671c5a5940517165218527027d2cda9d46888672a4b551fc94a424ad`, gzip
  SHA-256 `57683e4d06e25bd6af7201a5083378fe8114b1bbea24613312267351ba399d88`;
  every row is `verified=1`. Per-cell medians are in `cell_medians.csv`;
  summary in `summary.md` / `summary.json`; setup measurements in `setup.json`.

### Held-out scoring (pre-registered, primary)

`results/summary.md`; primary holdout = 13 unseen kernels × 4 unseen sizes
(64, 4096, 262144, 8388608) = 52 cells. Rule fit on 17 kernels × 6 sizes = 102
cells. Features: `[1, n/1e6, n*ops/1e8, n*loads/1e8, n*strided/1e8,
n*log2(n)/1e8]`; fitted weights are in `summary.json`.

| Subset | Cells | Winner acc | ≤1.10 | Geo ratio vs cell oracle | Max ratio | Total vs best-fixed-by-geomean total |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| train in-sample | 102 | 0.598 | 0.716 | 1.230 | 6.946 | 0.550 |
| **primary holdout (unseen kernel & size)** | **52** | **0.558** | **0.654** | **1.245** | **3.519** | **0.557** |
| unseen kernels, seen sizes | 78 | 0.628 | 0.756 | 1.161 | 6.740 | 1.282 |
| seen kernels, unseen sizes | 68 | 0.515 | 0.632 | 1.249 | 4.775 | 0.360 |
| unseen kernels, all sizes | 130 | 0.600 | 0.715 | 1.194 | 6.740 | 0.596 |

Fixed choices on the 52 primary cells (median, `results/extra_analysis.md`):

| Backend | Winner acc | ≤1.10 vs oracle | Geo ratio | Max ratio | Total ns |
| --- | ---: | ---: | ---: | ---: | ---: |
| scalar | 0.077 | 0.231 | 2.155 | 21.870 | 856,504,685 |
| simd | 0.769 | 0.808 | 1.118 | 5.923 | 267,253,767 |
| cores | 0.096 | 0.154 | 17.173 | 4651.3 | 144,832,847 |
| gpu | 0.058 | 0.058 | 53.663 | 26214.1 | 235,309,426 |

Pre-registered rule total = 148,989,891 ns: 0.557× `simd` total, 1.029× the
minimum-total fixed choice `cores`; its geometric-mean time is 1.114× worse
than `simd`'s geometric mean. Representative worst misses: `smooth`/262144
picks cores, 3.52×; `quadratic`/262144 picks cores, 3.20×; `heavy_sel24`/262144
picks cores, 3.00×; `cond_chain`/8388608 picks cores, 2.89×; `absdiff`/8388608
picks cores, 2.51×. The rule never selected scalar or (except one cell) GPU.

Oracle winners on the 52 cells by size (median): at 64 and 4096 `simd` wins
12/13 and 11/13; at 262144 `simd` 10, cores 2, scalar 1; at 8388608 `simd` 7,
cores 3, gpu 3 (the three GPU wins are `st1_weighted`, `st1_energy`,
`st2_diff`). On minimum statistics, cores wins 19/52 mainly by large
compute-heavy cells.

### Fallback short-trial-run scoring

`results/extra_analysis.md`: `trial1_sample` picks by first-trial sample per
backend; `trial1_median` is the optimistic variant selecting by median.

| Fallback | Winner acc | ≤1.10 | Geo ratio | Max ratio | Picks |
| --- | ---: | ---: | ---: | ---: | --- |
| trial1_sample vs median oracle | 0.577 | 0.635 | 1.268 | 5.923 | scalar 8, simd 31, cores 9, gpu 4 |
| trial1_median vs median oracle | 1.000 | 1.000 | 1.000 | 1.000 | simd 40, cores 5, scalar 4, gpu 3 |

### A11 burst ratios (primary holdout, cold/warm)

`results/summary.md`, 5,000-resample bootstrap upper 95% of aggregate ratio.
Short bursts (1, 8, 38) compare with prepared scalar; 1,000 calls compare with
the best legal fixed backend per cell; cold includes setup once (chosen path
for rule, all eligible paths for trial) and trial calls; warm excludes setup.
Selected rows:

| Mode | Burst | Temp | Aggregate ratio | Bootstrap upper 95% | Worst cell | ≤1.10 frac |
| --- | ---: | --- | ---: | ---: | ---: | ---: |
| rule | 1 | cold | 0.380 | 0.763 | 2.613 | 0.808 |
| rule | 1 | warm | 0.174 | 0.749 | 1.906 | 0.885 |
| rule | 38 | cold | 0.179 | 0.750 | 1.925 | 0.885 |
| rule | 1000 | cold | 1.278 | 1.487 | 3.520 | 0.654 |
| rule | 1000 | warm | 1.282 | 1.491 | 3.519 | 0.654 |
| trial1_sample | 1 | cold | 12.870 | 81.259 | 4,215,307 | 0.000 |
| trial1_sample | 1 | warm | 2.219 | 7.804 | 38,161 | 0.019 |
| trial1_median | 1 | cold | 12.406 | 77.838 | 4,204,674 | 0.000 |
| trial1_median | 1000 | cold | 1.086 | 1.164 | 13,402 | 0.231 |
| trial1_median | 1000 | warm | 1.012 | 1.017 | 31.87 | 0.615 |

The rule has no calibration, so its warm short-burst aggregate ratio is low
(0.174), but worst-cell/p95 cell ratios (1.91/1.52) and only 88.5% of cells
within 10% fail the per-cell A11 bound; at 1,000 calls the aggregate ratio
1.278 (upper 1.487) fails 1.10. Setup alone is large for this host: Metal
device 171.0 ms, library compile 0.89 ms, queue 2.56 ms, per-kernel pipeline
0.05–10.1 ms (kernels 0 and 1 compile cold ~9–10 ms), per-size 3-buffer
allocation 17–85 µs, thread-pool spawn 69 µs (`results/setup.json`).

### Minimum-statistic sensitivity and noise (post-hoc)

`results/extra_analysis.md`: minimum trial statistic per backend/cell.

| Analysis | Winner acc | ≤1.10 | Geo ratio | Max ratio |
| --- | ---: | ---: | ---: | ---: |
| pre-registered rule vs min oracle | 0.788 | 0.846 | 1.047 | 1.762 |
| post-hoc min refit vs min oracle | 0.731 | 0.788 | 1.115 | 4.849 |
| post-hoc min refit vs median oracle | 0.462 | 0.558 | 1.358 | 3.519 |

Minimum/median ratio across 300 cells (median, p10): scalar 0.62/0.25, simd
0.53/0.22, cores 0.38/0.20, gpu 0.60/0.32 — the shared host causes large
variance; the negative decision survives the least-contended statistic. The
best post-hoc threshold rule trained only on train (`cores if n >= 262144 and
ops >= 1 else simd` on minimum; `gpu if n >= 262144 and ops >= 20 else simd`
on median) reaches 82.7%/76.9% within 10% on holdout with worst cells 1.76× /
2.97× — still failing the bar.

## Order impact

- **G08 (direct, unblocked by E08):** do not use a single global linear cost
  model or one-shot trial calibration for short bursts. Keep calibrated
  histories with size buckets/versioned keys and hysteresis; price setup
  separately (Metal setup here is 171 ms device + compile before any useful
  call); treat GPU only as an eligible path when transfer/resident strategy
  and size make it competitive; preserve A11's prepared-scalar comparator for
  bursts of 1, 8 and 38 calls, since even the worst static-rule cells exceed
  1.10. Measure resident-GPU (keep data on device) separately; this
  experiment's GPU path is host-to-host.
- **G10 (through G08):** its explain output must separate measurement noise,
  setup/compilation, transfer and compute; the rule should report predicted
  vs observed costs and rejected alternatives (our weight table and per-cell
  medians provide an initial trace).
- **W03 (through G08/E07):** packing/device selection cannot assume a linear
  size rule; multicore wins large compute-heavy kernels on this host while
  SIMD wins most memory-bound kernels, so selection needs workload-shape
  features and calibration rather than size alone.
- **A11 (and G08 placement planning):** short-burst auto routing needs zero or
  amortized calibration; trial-run fallback fails; cold GPU/cores setup must be
  excluded from short-burst eligibility or amortized.
- **SIMD lowering / compiler work referenced by G10/W03:** compiler
  auto-vectorization left 9/30 stencil kernels scalar; explicit SIMD lowering
  is needed before claiming SIMD coverage for stencils.

## External hardware gaps and open items

- **Only one machine measured.** The brief asks for 30 kernels at 10 sizes on
  two machines; this run covers one Apple M1 Pro macOS ARM64 host. A second
  host (especially Linux x86-64 and Windows) and a discrete or non-Apple GPU
  (Vulkan/D3D12/WebGPU) were not run. The harness's GPU path is macOS/Metal
  only; CPU objects are portable C11.
- **Open check `hardware: one machine with a real GPU`.** This host's
  integrated 16-core Apple GPU is physical Metal hardware and was measured,
  but the two-machine requirement and a second GPU class remain unmet; the
  coordinator/owner decides whether this single integrated-GPU run closes the
  check or whether another machine must run the experiment.
- **GPU measurement scope.** Host-to-host shared-memory copies only; no
  discrete PCIe transfers, physical unplug/device loss, driver variation,
  energy, thermals, or resident-on-GPU keep-data-between-calls mode (G08's
  raised bar) were measured. A resident GPU path could win more cells than the
  3/52 seen here.
- **Shared host / noise.** Load average ~118–126 during/around the run from
  other swarm builds; medians are contended wall times (min/median 0.38–0.62).
  A quiet-machine rerun would give lower absolute numbers; the negative
  conclusion also holds on minimum statistics, but exact ratios would move.
- **Not Slime code.** No Slime compiler lowering, runtime or packaged Slime
  binary was measured; this is standalone C11/Metal modeled on the compute
  path. No `cargo test`, clippy or `tools/ci.sh` was run because the change
  adds only files under `experiments/v010/e08/` and the order evidence.
- **Stencil SIMD gap.** 9 stencil kernels were not auto-vectorized; their
  "simd" measurements reflect scalar code. An explicit NEON implementation
  could change which path wins for those kernels.

## Raw evidence files

All under `docs/v0.1.0/evidence/orders/E08/results/`:
`machine.txt`, `build.txt`, `verify.txt`, `oracle.txt`, `mutant.txt`,
`asm_check.txt`, `asm_vector.csv`, `setup.json`, `bench_raw.csv.gz`
(+ `.sha256`), `bench_progress.txt`, `cell_medians.csv`, `summary.md`,
`summary.json`, `score_stdout.txt`, `extra_analysis.md`,
`extra_analysis.json`, `host_load.txt`.

## Wave 1C Addendum (Portable CPU-Only E08 Harness)

Added `experiments/v010/e08/harness_cpu.c` (pure C11 + POSIX pthreads, zero Foundation/Metal dependency) and updated `experiments/v010/e08/build.sh` and `experiments/v010/e08/run_experiment.sh` to auto-detect GCC/Clang vectorization flags, build the portable CPU-only harness on non-macOS hosts (or `E08_CPU_ONLY=1`), and preserve the macOS Metal harness intact on Darwin.

Verified (Homebrew Clang 23.1.8):
- Portable CPU-only (`E08_CPU_ONLY=1`): `verify cells_checked=900 mismatches=0 kernels=30 sizes=10`; mutant detected (`MISMATCH backend=simd kernel=0(add) size=64 index=0`, non-zero exit).
- macOS Metal (`./build.sh`): `verify cells_checked=16 mismatches=0 kernels=2 sizes=2` (`E08_METAL_OK`).
- Still open: second physical GPU host (discrete/non-Apple) and Linux execution of `run_experiment.sh`.
