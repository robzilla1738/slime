# Adaptive stable filtering on ARM64

For small copyable rows, Slime can now choose between skipping unnecessary stores and avoiding hard-to-predict branches. The [compiler](../../../../../crates/slime-llvm/src/retain_compact.rs) makes this choice after the first hole, only for supported nontrapping float predicates, rows up to 32 bytes and native ARM64 speed builds. Ownership cleanup stays on the scalar path.

At the start of each 2,048-row block with at least 256 rows left, a [classifier](../../../../../crates/slime-llvm/src/retain_pattern.ir) previews 32 decisions. Nine or more transitions favor conditional selects unless the first 16 decisions recur at an offset of 2 through 16. O3 asks LLVM to unroll the predictable loop by two. Each loop uses the actual callback output for every row. A misleading sample can cost time but cannot decide which rows survive.

The write cursor trails the read cursor. The select loop can write a rejected row into that private hole without extending the visible table. Similarly, a live input guarantees space at the free queue tail. Only a reusable, rejected slot advances the queue. Neither loop allocates a temporary collection.

## Results

All 17 W2 inputs use 50,000 rows on one M5 Max. Each cell is a time ratio. Smaller is faster for Slime. The first two columns compare this build with the [previous compiler](../prefix/README.md) using [raw monotonic time](raw.jsonl.gz). Each median covers 30 paired seeds with six runs per seed, balanced by order. The last four columns compare filter time with Rust and Blood using the frozen three-way driver's geometric means. Scalar competitors have different handle obligations. Use the handle columns for identity-preserving comparisons.

| Input | Filter | Combined | Rust scalar | Blood scalar | Rust handles | Blood handles |
|---|---:|---:|---:|---:|---:|---:|
| 0% all dead | 1.0000 | 1.0000 | 0.3252 | 0.7329 | 0.1552 | 0.2844 |
| 1% alternating | 0.9988 | 0.9999 | 1.2646 | 2.2143 | 0.6114 | 1.0316 |
| 1% clustered | 1.0012 | 0.9997 | 1.3006 | 2.2397 | 0.6165 | 1.0291 |
| 1% seeded random | 0.9929 | 0.9994 | 1.2025 | 2.1234 | 0.6131 | 1.0598 |
| 10% alternating | 0.9987 | 1.0000 | 0.9925 | 2.2773 | 0.5653 | 1.0071 |
| 10% clustered | 1.0026 | 1.0001 | 1.0448 | 2.0012 | 0.5415 | 0.8782 |
| 10% seeded random | 0.9560 | 0.9745 | 0.8834 | 1.3317 | 0.6327 | 0.9446 |
| 50% alternating | 1.0000 | 0.9995 | 0.6306 | 1.5831 | 0.5145 | 0.6411 |
| 50% clustered | 0.9933 | 0.9990 | 0.6242 | 1.5008 | 0.5135 | 0.7233 |
| 50% seeded random | 0.3177 | 0.8298 | 0.2715 | 0.3521 | 0.2617 | 0.3211 |
| 90% alternating | 1.0010 | 1.0001 | 0.4653 | 1.1088 | 0.4895 | 0.6200 |
| 90% clustered | 1.0019 | 0.9998 | 0.4590 | 1.0518 | 0.4747 | 0.6274 |
| 90% seeded random | 0.9653 | 0.9800 | 0.4717 | 0.9420 | 0.5043 | 0.7245 |
| 99% alternating | 1.0010 | 0.9996 | 0.4185 | 1.0134 | 0.4633 | 0.6519 |
| 99% clustered | 1.0010 | 0.9994 | 0.4210 | 1.0226 | 0.4543 | 0.6369 |
| 99% seeded random | 0.9990 | 0.9994 | 0.4114 | 1.0149 | 0.4555 | 0.6427 |
| 100% all alive | 1.0000 | 0.9987 | 0.1998 | 0.5950 | 0.2710 | 0.4777 |

Random half-survival fell from 181.5 to 57.2 µs for filtering and 733.0 to 607.4 µs combined. Fresh processes also improved, from 187 to 64 µs and 851.5 to 727.5 µs. Median peak process RSS matched at 3,840 KiB filtering and 3,856 KiB combined. Native W2 instructions grew from 5,872 to 6,896 bytes, and the object grew from 7,680 to 8,880 bytes. Wasm stayed byte-identical at 11,402 bytes, 4,469 gzip.

Alternating and clustered half-survival were close to flat in-process. Fresh processes measured 43 to 44 µs for both, with paired ratios of 1.011 and 1.023. On the 30 short-period families the largest median ratio was 1.005. These small differences do not establish equivalence. Blood still leads with handles when only 1% survive and with scalar arrays on predictable half-survival.

Always using selects slowed alternating survivors in early experiments. Checking only two lags also missed a repeating three-row pattern. The final implementation checks all lags from 2 to 16. A scalar loop with no unroll hint measured 1.030 on clustered half-survival. Unrolling by two recovered that time in the high-resolution run. Four rows added another 320 bytes of native text in the prototype and gave little extra benefit on that input.

## Reproduction

The [manifest](manifest.json) records the toolchain, flags and SHA-256 of the uncompressed [18,360 trials](trials.jsonl.gz). BUILD_ROOT replaces the scratch path. The [summary](summary.json) includes confidence intervals. These public development inputs and a single machine cannot establish a language-wide ranking.

The fresh-process [filter](predicate_and_compact.jsonl.gz) and [combined](combined.jsonl.gz) runs use 30 pairs per input. A second [same-process run](interleave.jsonl.gz) uses the standard timer. The [pattern sweep](patterns.txt) records family, period, block, previous ns and candidate ns. The [C driver](../../../retire/patterns.c) compares all survivor field bits before reporting a pair.

[Checks and hashes](checks.txt) include 20,196 prefix cases plus 2,048 mixed cases from the [independent probe](../../../retire/prefix.c). These cover misleading samples, block boundaries, reverse slot maps, queue wrap, exhausted generations and repeated filters. The sanitizer pass instruments generated LLVM and C for address errors and C for undefined behavior. Deliberately clearing the live flag passed the older cases and failed the new ones. [Differential tests](../../../../../crates/slime-lower/tests/ticket04_differential_fuzz.rs) also compare VM, Cranelift, LLVM O0/O3 and Wasm.

Run from the checkout root. The first command regenerates the table from the archive. The remaining commands run the three-way comparison and independent probe.

```fish
node bench/v06/retire/summarize.mjs bench/v06/m5-max/retire/adaptive
set scratch (mktemp -d)
cargo build --locked --release -p slime-cli
node bench/v03/run_3way.mjs --workloads w2 --full-strata --blocks 30 --warmup 2 --target-cpu apple-m1 --out-dir $scratch/out --blood-db-root $scratch/db
set build $scratch/out/build
clang -std=c11 -O2 -Wall -Wextra -Werror -ffp-contract=off -I$build bench/v06/retire/prefix.c $build/libw2_stable_filter.o -o $scratch/check
$scratch/check
cargo test --locked -p slime-llvm --lib --test differential -p slime-lower --test ticket04_differential_fuzz --test aggregate_drop --test columns
```

To repeat paired comparisons, use the previous object identified in checks.txt and the current build with [paired.mjs](../../../retire/paired.mjs) and [interleave.mjs](../../../retire/interleave.mjs). Compile interleave.c and patterns.c with `-D_DARWIN_C_SOURCE -DRETIRE_CLOCK=CLOCK_MONOTONIC_RAW` for the higher-resolution run.
