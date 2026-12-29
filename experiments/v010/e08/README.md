# E08 experiment: can a simple rule pick the fastest backend?

Question: can a simple rule choose between scalar, SIMD, all cores and the GPU?
This is a feasibility experiment, not the G08 feature. It measures 30 kernels at
10 sizes on the available host, fits a simple rule on training kernels and
sizes, and scores it on kernels and sizes it has not seen. A clear no with
evidence would also answer the order.

Decision, raw results, exact revision and remaining gaps are written in
`docs/v0.1.0/evidence/orders/E08/README.md`; the raw trial table and summaries
are under `docs/v0.1.0/evidence/orders/E08/results/`.

## What is built

All files are under `experiments/v010/e08/`:

- `gen_kernels.py` — the 30-kernel suite as a tiny exact-arithmetic AST. Every
  input is an integer in `[-8, 8]` and every expression uses only `+`, `-`, `*`
  and ternary selects, so all intermediates are exact binary32 values and the
  four backends can be compared bit for bit. Kernels cover simple maps,
  compute-heavy chains (19–83 ops per element), branches, 1-D and 2-D stencils,
  and strided gather patterns. The same script emits C, Metal Shading Language,
  metadata and an independent Python oracle.
- `build.sh` — compiles the generated kernel source twice: a pure-scalar object
  (`-O2 -fno-vectorize -fno-slp-vectorize -ffp-contract=off -fno-fast-math`) and
  a SIMD object (`-O3 -fvectorize -fslp-vectorize`, same IEEE flags). It also
  builds a mutant SIMD object (`-DE08_MUTANT`, one output element changed) and
  two harness links.
- `harness.m` — execution and timing harness for scalar, SIMD, all-core and
  Metal GPU paths:
  - **scalar**: one thread, non-vectorized object.
  - **simd**: one thread, vectorized object (4× f32 NEON; `check_asm.py`
    records per-kernel vector instruction counts). In this build the compiler
    vectorized 21 of 30 kernels; the 9 stencil kernels stayed scalar code with
    zero vector FP instructions (see `results/asm_vector.csv`).
  - **cores**: persistent 10-thread pool (main + 9 workers, matching
    `_SC_NPROCESSORS_ONLN` on the host) calling the SIMD-compiled kernel on
    disjoint output chunks. Kernel dispatch uses pthread mutex/condvar wakeups.
  - **gpu**: Metal compute pipeline per kernel, compiled from `kernels.metal`
    with `mathMode = safe` and precise floating-point functions. A timed GPU
    call copies both host arrays into shared `MTLBuffer`s, encodes/dispatches,
    waits for the command buffer, and copies the output back. This is a
    host-to-host call on Apple Silicon unified memory, not a discrete-GPU
    transfer measurement.
- `check_asm.py` — checks the scalar object has no vector FP instructions and
  records vector instruction counts per SIMD kernel.
- `score.py` — pre-registered rule fit and held-out scoring, fallback trial
  analysis, and A11 burst ratios.
- `analyze_extra.py` — post-hoc analysis of the saved raw trials (fallback
  selection regret, fixed-choice regrets, minimum-statistic sensitivity, host
  noise, exploratory rules trained only on the training split).
- `protocol.json` — fixed before the full run: split, features, fit method,
  scoring and burst definitions.
- `run_experiment.sh` — builds, runs passing/failing controls, setup timing,
  the 30×10×4 benchmark (31 paired randomized-order trials per cell), scoring
  and compression of the raw table.

## Pre-registered split and rule

- Kernels: 30 total, stratified fixed split into **17 train** and **13
  holdout** kernels (see `protocol.json`).
- Sizes: `16, 64, 256, 1024, 4096, 16384, 65536, 262144, 1048576, 8388608`
  elements; **6 train** sizes and **4 holdout** sizes
  (`64, 4096, 262144, 8388608`).
- Primary holdout: 13 unseen kernels × 4 unseen sizes = 52 cells. Secondary
  views report seen kernels at unseen sizes, unseen kernels at seen sizes and
  unseen kernels at all sizes.
- Simple rule: a per-backend nonnegative linear cost model with features
  `[1, n, n*ops, n*loads, n*strided, n*log2(n)]` (scaled), fit by nonnegative
  least squares on the 17×6 training cells using median call time. Selection
  is the argmin predicted time with tie order scalar, simd, cores, gpu. No
  calibration calls at run time.
- Fallback: a short trial run at start. Primary `trial1_sample` uses one call
  per eligible backend, picks the fastest first-trial sample, counts the
  winner's trial call as the first delivered call and sums all four trial
  calls into the burst cost. `trial1_median` is the optimistic variant using
  per-cell medians for both selection and trial cost.
- Comparators: per-cell median oracle; each fixed backend; best fixed backend
  by geometric mean on the holdout cells. A11 burst ratios use prepared scalar
  for bursts of 1, 8 and 38 calls and the best legal fixed backend per cell at
  1,000 calls, cold (setup once + calibration) and warm (no setup) separately.

## Correctness and controls

Run from the repository root with LLVM/Clang 23 and Metal on `PATH` (the order
worktree's `env-ssd.sh` environment was used; any Clang 23 + macOS ARM64 host):

```sh
experiments/v010/e08/build.sh
experiments/v010/e08/run_experiment.sh docs/v0.1.0/evidence/orders/E08/results
```

Controls in `run_experiment.sh`:

- **Passing:** `e08_bench --verify` requires bitwise equality of scalar rerun,
  SIMD, all-core and GPU outputs against the scalar reference on all 30×10
  cells; the independent Python oracle checks all 30 kernels at sizes 16, 64
  and 256.
- **Failing:** `e08_bench_mutant --verify` compiles the SIMD object with one
  output element changed in kernel 0 and must report a mismatch and exit
  nonzero.
- **Scoring controls:** the oracle rule has zero regret; each always-fixed
  backend is reported; `score.py` refuses missing trials, wrong trial counts,
  multiple build ids or unverified rows.

## Limits and external gaps

- One host was measured (Apple Silicon macOS ARM64 with its integrated Metal
  GPU). The second machine required by the brief — especially a second
  architecture or a discrete GPU — is an external hardware gap recorded in
  the order evidence. The harness is macOS/Metal-only for the GPU path.
- GPU timing covers host-to-host shared-memory calls; discrete-GPU PCIe
  transfer cost, device energy, thermal behavior and driver variation are not
  measured.
- The host is shared with other agents and builds; timings use
  `CLOCK_MONOTONIC_RAW` wall clock with paired randomized backend order and
  medians over 31 trials. Raw samples include slow observations.
- This is a standalone C/Metal feasibility experiment, not Slime language
  lowering or the G08 selector. It does not implement calibration histories,
  hysteresis, drift probing, versioned keys or replayable route records.
- For the GPU path, pipeline compilation and Metal setup are measured
  separately and included only in cold burst projections; warm call timings
  exclude setup.
