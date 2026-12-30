# E07 evidence — Can ten thousand futures run in one go?

**Status:** experiment complete; submitted for independent review. This is an
experiment, not the W03 feature. It changes W03 and W04 planning; it does not
make any later order's target passed.

## Decision

**Yes on a plain CPU, with one condition: group copies that take the same
path.** Packing 1,000 copies of the `std/physics2d.slime` world four worlds per
ARM64 NEON lane matches 1,000 lone scalar runs bit for bit (0 mismatched
worlds, 0 mismatched fields across 1,000 copies × 8 bodies × 240 ticks, both
packed layouts).

Measured speedup over running the 1,000 lone runs one after another on the same
CPU (paired alternating CPU-time trials, 60 pairs, 5 warmup pairs):

| Layout (same 1,000 copies) | Scalar median | Packed median | Paired speedup median | Mean (bootstrap 95% CI) |
| --- | ---: | ---: | ---: | ---: |
| `sorted` (neighbouring `gravity_x` share a lane group) | 17.209 ms | 6.220 ms | **2.766×** | 2.646× (2.563–2.725) |
| `interleaved` (four distant paths share every lane group) | 18.117 ms | 8.889 ms | **1.989×** | 2.016× (1.955–2.078) |
| Pure-scalar baseline (no compiler SLP), `sorted` | 20.441 ms | 6.519 ms | 2.998× | 3.011× (2.858–3.167) |
| Pure-scalar baseline (no compiler SLP), `interleaved` | 20.399 ms | 8.798 ms | 2.158× | 2.242× (2.158–2.328) |

The main scalar build is `-O2 -ffp-contract=off` with Clang SLP-vectorizing the
`(x, y)` pair inside one body to 2-wide NEON; the supplementary no-vector
scalar build disables auto-vectorization. Four-wide cross-world SIMD therefore
gives about 2.8× over a normally compiled lone run, and about 3.0× over a pure
scalar lone run.

The grouping fallback is demonstrated by the two layouts of the **same**
1,000 copies: mixing distant paths within each 4-lane group drops speedup from
2.77× to 1.99× (the packed kernel does 295,120 active pair-vector checks
instead of 137,978 for the same 487,478 active lanes). Grouping similar paths
recovers the faster rate. The experiment does not implement a dynamic
regrouping algorithm or its cost; that belongs to W03.

## What was built

All writes are under `experiments/v010/e07/`:

- `world.h` — `std/physics2d.slime` `Body2D` fields, 8 bodies in `[-8, 8]²`,
  `dt = 1/60`, damping `0.995`, gravity `(gravity_x, -9.8)`, 240 ticks, 1,000
  copies. Base bodies are generated with the xorshift64 generator from
  `std/sim.slime`; each copy changes `gravity_x` linearly from `-3.0` to
  `+3.0` (the one-field-per-fork shape from W03). Two static bodies
  (`inv_mass == 0`) exercise the skip branches.
- `scalar.c` — one world at a time, exact `std/physics2d` arithmetic order:
  `integrate_bodies`, all 28 unordered pairs in insertion order
  (`resolve_circle_pair`), then `bounce_bounds`.
- `packed.c` — four worlds per 128-bit NEON register, lane-wise predicates,
  `vbslq_f32` bitwise selects, any-lane early skips for integrate/pair/impulse,
  and the same IEEE-754 binary32 operation sequence. `-DE07_MUTANT_FMA`
  replaces `pos + vel * dt` with `vfmaq_f32` as the failing control.
  `-DE07_STATS` prints active-lane histograms.
- `main.c`, `build.sh`, `check_asm.sh`, `run_experiment.sh`, `README.md` — build
  and reproducibility harness.

## Build and machine identity

- Code revision measured: `bf1c3211e817c79216d6d8499f731cb250f47bd0` (includes
  the initial experiment commit `c5143ccb`). The results directory records
  `git_head=bf1c3211e817c79216d6d8499f731cb250f47bd0` and the SHA-256 of every
  source/script in `results/machine.txt`.
- Machine: Apple M1 Pro, 10 logical CPUs, 4× f32 NEON lanes per register,
  Darwin 27.3.0 arm64, shared host (other agents were compiling during some
  runs, so timings use `CLOCK_PROCESS_CPUTIME_ID` paired alternating trials).
- Compiler: Homebrew clang 23.1.8 (LLVM 23), recorded by `build.sh`.
- Flags: `-std=c11 -O2 -Wall -Wextra -Werror -ffp-contract=off -fno-fast-math`;
  no-vector baseline adds `-fno-vectorize -fno-slp-vectorize`.
- Memory/artifacts: `sizeof(World) = 228` bytes, 1,000 worlds = 228,000 bytes,
  four heap buffers ≈ 912 KB; peak RSS `2441216` bytes (2.4 MB), max footprint
  `2064720` bytes; `e07_bench` binary 34,264 bytes; 1,043 lines of experiment
  source/scripts/README.
- Raw outputs are committed under
  `docs/v0.1.0/evidence/orders/E07/results/` (small CSV/text files; no large
  logs exist outside Git).

## Commands and results

Run from the repository root with LLVM/Clang 23 on `PATH` and the SSD target
environment sourced; exact commands recorded in `results/`:

```sh
experiments/v010/e07/build.sh
experiments/v010/e07/check_asm.sh
experiments/v010/e07/run_experiment.sh docs/v0.1.0/evidence/orders/E07/results
```

Expected:

- `build.sh` builds `e07_bench`, `e07_bench_mutant`, `e07_stats`,
  `e07_bench_novec`.
- `check_asm.sh` passes: normal packed object has `fadd.4s`, `fmul.4s`,
  `fdiv.4s`, `fsqrt.4s` and no `fmla/fmls`; mutant object has `fmla`; scalar
  object has no FMA.
- `--verify-only` on both layouts reports `matched_worlds=1000/1000`,
  `mismatch_worlds=0`, `mismatch_fields=0`.
- `--mutant-expect-fail` reports mismatches (exit 0 only when a mismatch is
  detected).
- 60 alternating paired trials per layout produce the speedups above.

Observed (files in `results/`):

- `verify_sorted.txt`: `matched_worlds=1000/1000 mismatch_worlds=0
  mismatch_fields=0`; `scalar_state_fnv64=0x75a194d85f6c34f0`.
- `verify_interleaved.txt`: `matched_worlds=1000/1000 mismatch_worlds=0
  mismatch_fields=0`; `scalar_state_fnv64=0xde9dc50fca7fae9c` (same worlds,
  permuted order).
- `mutant.txt` / `mutant.stderr.txt`: failing control detected —
  `mismatch_worlds=994`, `mismatch_fields=10879`, first mismatch world 0,
  body 1, field `px`, scalar bits `0xbf551676` vs packed bits `0xbf551678`.
- `stats_sorted.txt`: 1,680,000 pair-vector checks; 137,978 active vectors
  with 487,478 active lanes; active-lane histogram 1/2/3/4 =
  11,954 / 9,930 / 8,712 / 107,382; impulse vectors 95,781, 290,463 lanes
  (histogram 16,935 / 14,453 / 12,950 / 51,443); bounce bound lanes
  783 / 49,542 / 546,902 / 0.
- `stats_interleaved.txt`: same 487,478 active pair lanes and 290,463 impulse
  lanes, but spread over 295,120 active pair vectors and 216,071 impulse
  vectors; active-lane histogram 155,139 / 98,292 / 31,001 / 10,688. The
  bounce statistics are identical because bounce masks currently execute for
  every dynamic body/tick with no any-lane skip; layout grouping cannot help
  that loop without adding a skip.
- `bench_*.csv`: raw 60-row alternating paired samples; summaries computed
  above (median, mean, bootstrap 95% mean interval, min/max); all trials
  rechecked bit-exact output.

## Controls

- **Passing control:** scalar rerun equals the first scalar run bit for bit
  (determinism); normal packed output equals scalar output for all 1,000 copies
  in both layouts, including every trial of every benchmark.
- **Failing control:** `e07_bench_mutant` with `pos += vel * dt` contracted to
  `vfmaq_f32` must fail the bit-exact comparison; it did, with 994/1,000 worlds
  differing. `check_asm.sh` also confirms the mutant contains `fmla` and the
  normal packed/scalar objects do not.

## Order impact

- **W03 (`forks`):** use lane-wise bitwise masks and identical operation order
  (no fast-math/FMA) for exact packed copies; use any-lane skips; group or
  repack copies by path when lanes mix divergent paths (measured 2.77× vs
  1.99×). CPU 4-lane SIMD reaches only ~2.8× here, so the A37 10,000-copy
  ≥100× GPU requirement still needs a GPU path and mid-range graphics hardware.
  Add any-lane skips for bounce bounds too (current prototype has none).
- **W04 / snapshot layout:** packing wants copy-major SoA fields; snapshot
  representation and fork materialization should expose columnar fields
  without per-lane gather/scatter cost. This experiment's gather/scatter is
  included in packed time, so the speedup already pays that cost.
- **A37:** the "1,000 of 1,000 forked worlds match the same world run alone"
  clause is supported for this world model on macOS ARM64 NEON. The
  "10,000 copies on a mid-range graphics card at least 100× faster than one
  after another on the CPU" clause remains open (needs GPU hardware).
- **A01:** no unresolved mismatch exists in this experiment; project-wide A01
  remains owned by the repair orders.

## What is still not true / open

- Not implemented in Slime source or the Slime compiler; no `crates/slime-forks`
  or `std/forks.slime`, no Slime `vec4`/SIMD lowering test, no Slime-compiled
  binary comparison. This is a standalone C11 + NEON feasibility experiment
  modeled on `std/physics2d.slime` and `std/sim.slime`; an experiment never
  counts as the feature.
- Only macOS ARM64 NEON (4-wide f32) was built and measured. x86-64
  SSE/AVX2/AVX-512, Linux, Wasm SIMD and GPU were not run.
- No GPU run, no 10,000/100,000 copies, no 100× claim, no energy/tail
  measurement. Those remain with W03 and the hardware owner list.
- Grouping is tested by reordering the same 1,000 copies (`sorted` vs
  `interleaved`), not by an online regrouping algorithm with its own overhead.
- Host was shared with other concurrent agent builds; measurements are paired
  `CLOCK_PROCESS_CPUTIME_ID` samples from one machine, not wall-clock primary
  timing or p99 latency.
- Scalar baseline is compiled C matching the Slime arithmetic order; Clang
  SLP-vectorizes the `(x,y)` pair to 2-wide NEON. A separately built pure
  scalar baseline is reported to make the SIMD gain explicit; neither is a
  packaged Slime binary.
- No Rust/Cargo workspace tests or `tools/ci.sh` were run because this change
  adds only files under `experiments/v010/e07/` and evidence; the experiment
  has its own controls and all passed.
