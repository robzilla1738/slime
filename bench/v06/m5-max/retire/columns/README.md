# W2 stable filtering without handles on Apple M5 Max

Slime used **0.8934× Rust’s time and 0.9697× Blood’s time** for setup, filtering, checksum and release together. Filtering alone took 0.2973× and 0.6686× respectively. The [prior build](before.json.gz) measured 0.9009× and 0.9758× combined, 0.3283× and 0.6872× for filtering. Both runs used identical Rust and Blood libraries. These are warm measurements of one workload on [one Mac](manifest.json) targeting apple-m1. They establish neither peak memory use nor a general language ranking.

The original [two-language benchmark](checks.txt) independently went from [0.9019](../pairs/columns.txt) to **0.8953** combined against an unchanged target of ≤0.9000. Filtering went from 0.3136 to 0.2964. That test checks the checksum and prints the timing ratio. A passing test alone cannot establish the timing target.

## Reading the results

The first two ratios divide current by prior Slime time in [3,060 interleaved pairs](paired.jsonl.gz). The remaining ratios divide current Slime time by each competitor’s time in a [separate run](after.json.gz). Lower is better for Slime. Each cell is a geometric mean over 30 seeds, with six orders per seed. The headline averages patterns within each survival percentage and gives the seven percentages equal weight.

| Input | Filter | Combined | Filter vs Rust | Filter vs Blood | Combined vs Rust | Combined vs Blood |
|---|---:|---:|---:|---:|---:|---:|
| 0% all dead | 1.0094 | 1.0011 | 0.4084 | 0.9963 | 0.9410 | 0.9958 |
| 1% alternating | 1.0049 | 1.0013 | 0.4001 | 0.7943 | 0.9413 | 0.9936 |
| 1% clustered | 0.9874 | 1.0017 | 0.3875 | 0.7989 | 0.9363 | 0.9878 |
| 1% seeded random | 0.9947 | 0.9954 | 0.3683 | 0.7393 | 0.9279 | 0.9837 |
| 10% alternating | 0.8695 | 0.9984 | 0.3705 | 0.8395 | 0.9311 | 0.9913 |
| 10% clustered | 0.9759 | 0.9966 | 0.3862 | 0.8233 | 0.9353 | 0.9882 |
| 10% seeded random | 0.7712 | 0.9838 | 0.3576 | 0.4283 | 0.9148 | 0.9339 |
| 50% alternating | 0.7842 | 0.9798 | 0.4294 | 1.0846 | 0.9114 | 1.0050 |
| 50% clustered | 0.9400 | 0.9960 | 0.3082 | 0.7586 | 0.8961 | 0.9833 |
| 50% seeded random | 0.8799 | 0.9952 | 0.1597 | 0.2006 | 0.7572 | 0.7964 |
| 90% alternating | 0.8643 | 0.9878 | 0.4138 | 1.0023 | 0.8924 | 1.0007 |
| 90% clustered | 0.9452 | 0.9957 | 0.2624 | 0.6157 | 0.8678 | 0.9696 |
| 90% seeded random | 0.5788 | 0.9582 | 0.3734 | 0.7037 | 0.8707 | 0.9530 |
| 99% alternating | 0.9634 | 0.9971 | 0.2594 | 0.6314 | 0.8613 | 0.9674 |
| 99% clustered | 0.9659 | 0.9980 | 0.2587 | 0.6254 | 0.8677 | 0.9713 |
| 99% seeded random | 0.9621 | 0.9997 | 0.2757 | 0.6900 | 0.8633 | 0.9708 |
| 100% all alive | 1.0029 | 1.0038 | 0.1400 | 0.4298 | 0.8628 | 0.9676 |

The largest filter saving was 42.12% at 90% random survival. Combined time fell 4.18% there. The largest combined increase was 0.38% with every row alive. Its nominal 95% paired interval was 0.9998–1.0080. All-dead filtering rose 0.94% (0.9941–1.0258). Keep these cases in future runs.

Blood led on both alternating inputs at 50% and 90% survival. The 50% result was the clearer loss. For each phase, intervals favored Slime on 14 inputs against Blood and all 17 against Rust. One favored Blood and two included equality. Intervals bootstrap whole seeds with 10,000 draws and do not adjust for multiple comparisons.

## What ran

The [compiler](../../../../../crates/slime-llvm/src/columns.rs) evaluates every callback in order. For eligible ARM64 speed builds, it scans irregular masks by locating and clearing the lowest set bit. Each selected row moves to its own position or earlier. Contiguous runs still use overlap-safe copies. Native instructions for this object fell from 2,176 to 2,124 bytes. The [checks](checks.txt) include 143,617 [mask cases](../../../retire/column-masks.c), sanitizer coverage and identical Wasm speed, Wasm size and native size outputs.

The [driver](../../../retire/columns.mjs) uses the [prior seed schedule](../pairs/README.md) for 510 inputs of 50,000 rows. Before timing each input, the [C harness](../../../retire/columns.c) compares all five survivor words against Rust in order, covering 63,741,490 words per implementation. Each measured call must match the independent JavaScript checksum. Six permutations of three languages in two phases yield 18,360 timed calls per build in one process using CLOCK_MONOTONIC_RAW.

Slime uses three buffers for two vector fields and one scalar. Rust uses owned vectors. Blood borrows five C arrays for filtering and owns its native particle columns for the combined measurement. Filter timing excludes setup, snapshot and destruction. The separate [table trials](trials.jsonl.gz) and [summary](summary.json) measure Slime maintaining handles. Slime led both handle-preserving implementations on all 17 filter inputs. Against plain arrays while retaining handles, Slime led Rust on 15 and Blood on four.

## Reproduce

From the repository root with a recent Node supporting Map.groupBy, verify the archive and regenerate the table. The [report](../../../retire/column-report.mjs) also prints paired intervals to stderr and checks the order of the [paired trials](../../../retire/interleave.mjs) against the prior run.

```fish
node bench/v06/retire/column-report.mjs
node bench/v06/retire/columns.mjs --verify bench/v06/m5-max/retire/columns/after.json.gz
```

For a new local comparison on Apple Silicon with the three toolchains available, use a fresh output directory. The historical compiler is required only to repeat the before/after experiment.

```fish
set scratch (mktemp -d)
cargo build --locked --release -p slime-cli
node bench/v03/run_3way.mjs --workloads w2 --full-strata --blocks 30 --warmup 2 --target-cpu apple-m1 --out-dir $scratch/out --blood-db-root $scratch/db
node bench/v06/retire/columns.mjs --run $scratch/out/build target/release/slime > $scratch/results.json.gz
node bench/v06/retire/columns.mjs --verify $scratch/results.json.gz
target/release/slime build bench/v03/slime/w2_columns_filter.slime --lib --release --target c --target-cpu apple-m1 --out $scratch/columns
cc -std=c11 -O2 -Wall -Wextra -Werror -ffp-contract=off -I$scratch/columns bench/v06/retire/column-masks.c $scratch/columns/libw2_columns_filter.o -o $scratch/check
$scratch/check
cargo test --locked -p slime-lower --test columns w2_columns_bench_emit_and_run -- --ignored --nocapture
```
