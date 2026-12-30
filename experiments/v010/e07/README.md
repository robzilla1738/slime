# E07 experiment: packed world copies with SIMD

Question: can many copies of one world run packed side by side (SIMD lanes) and
still match the same world run alone, bit for bit?

This is a feasibility experiment, not the W03 feature. It implements the
`std/physics2d.slime` world arithmetic in two small C kernels and compares them
on a plain CPU (ARM64 NEON, 4 x f32 lanes):

- `scalar.c`: one world at a time, ordinary `float` operations, no fast-math
  and `-ffp-contract=off`.
- `packed.c`: four worlds per NEON register, lane-wise predicates and bitwise
  selects (`vbslq_f32`), with an any-lane early skip for a pair/body when no
  lane is active. Same IEEE-754 operation order and no FMA contraction in the
  normal build; `-DE07_MUTANT_FMA` is the failing control that deliberately
  contracts `pos += vel * dt`.

The world follows `std/physics2d.slime`'s `integrate_bodies`,
`resolve_collisions` (all unordered pairs in insertion order) and
`bounce_bounds`, with 8 bodies in a `[-8, 8]^2` box, `dt = 1/60`, damping
`0.995`, gravity `(gravity_x, -9.8)`, 240 ticks and 1,000 copies. Both static
bodies (`inv_mass == 0`) exercise the skip branches. The base body snapshot is
built with the xorshift64 generator from `std/sim.slime`; each copy changes
`gravity_x` linearly from `-3.0` to `+3.0` (the "one field changed per fork"
shape from W03).

Two lane layouts test the grouping fallback:

- `sorted`: copies with neighbouring `gravity_x` share a 4-lane group.
- `interleaved`: the same 1,000 copies permuted so each 4-lane group mixes
  worlds from the four quarters of the `gravity_x` range (mixed paths).

`e07_stats` compiles the same kernel with `-DE07_STATS` and prints active-lane
histograms. `e07_bench_novec` replaces the scalar object with one compiled
`-fno-vectorize -fno-slp-vectorize` as a supplementary pure-scalar baseline;
the main scalar object is compiled normally with `-O2 -ffp-contract=off`, and
Clang uses 2-wide NEON for `(x, y)` pairs inside a single body.

## Build and run

```sh
experiments/v010/e07/build.sh
experiments/v010/e07/check_asm.sh
experiments/v010/e07/run_experiment.sh docs/v0.1.0/evidence/orders/E07/results
```

`build.sh` writes into `experiments/v010/e07/build/` (ignored by Git) and
requires Clang plus libc only. `check_asm.sh` checks that the normal packed
object has 4-lane NEON `fadd/fmul/fdiv/fsqrt`, has no `fmla/fmls`, while the
mutant object has `fmla`, and the scalar object has no FMA.

Controls:

- Passing: scalar rerun equals the first scalar run (determinism), and packed
  output equals scalar output bit for bit for all 1,000 worlds in both layouts.
- Failing (`e07_bench_mutant --mutant-expect-fail`): fused multiply-add in the
  packed kernel must produce mismatches.
- Timing: `e07_bench --csv` alternates scalar-first and packed-first paired
  trials and records `CLOCK_PROCESS_CPUTIME_ID` nanoseconds per all-1,000-copies
  run; the raw CSVs and verification logs are under the order's evidence path.
