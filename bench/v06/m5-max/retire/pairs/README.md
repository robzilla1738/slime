# Two rows per predictable ARM64 filtering step

For the 50,000-row W2 stable filter on an Apple M5 Max, the new code used **6,704 bytes of native instructions**, down from 6,896. The 1% survival inputs took 2.6%, 4.0% and 7.5% less filter time in paired runs. The full workload saved 0.2%, 0.3% and 0.6% on those inputs. The much smaller overall change reflects time spent outside filtering.

The [prior compiler](../queue/README.md) asked LLVM to unroll by two. LLVM also generated a separate body for a possible leftover row. The [new loop](../../../../../crates/slime-llvm/src/retain_compact.rs) first limits a batch by remaining input, 2,048 rows and contiguous free queue space. It rounds **down** to even and processes two rows sequentially. The second row receives all four updated cursor values from the first. A final singleton takes the existing wrap-aware path. This ensures forward progress and keeps both invocations inside the batch. The irregular path still handles noisy input. The change applies only to eligible O3 native ARM64 filters. Both callbacks still run, including mutations and generation checks.

## Comparison

The first two columns report median ratios of new time to previous time over [3,060 interleaved pairs](raw.jsonl.gz). Each of 17 inputs has 30 seeds, each repeated six times in alternating order. Combined includes setup, filtering, checksum and destruction. The four right columns report Slime filter time divided by competitor time in a separate [18,360-observation run](trials.jsonl.gz). Values below one favor the new compiler.

| Input | Filter | Combined | Rust scalar | Blood scalar | Rust handles | Blood handles |
|---|---:|---:|---:|---:|---:|---:|
| 0% all dead | 1.0000 | 1.0000 | 0.3169 | 0.7308 | 0.1547 | 0.2822 |
| 1% alternating | 0.9742 | 0.9981 | 1.0260 | 1.7848 | 0.4835 | 0.8200 |
| 1% clustered | 0.9602 | 0.9972 | 1.0750 | 1.8589 | 0.5052 | 0.8601 |
| 1% seeded random | 0.9249 | 0.9942 | 0.9815 | 1.7495 | 0.5118 | 0.8847 |
| 10% alternating | 0.9970 | 1.0001 | 0.8796 | 2.0088 | 0.4961 | 0.8722 |
| 10% clustered | 0.9374 | 0.9954 | 0.8510 | 1.5752 | 0.4579 | 0.7366 |
| 10% seeded random | 0.9739 | 0.9907 | 0.8392 | 1.2761 | 0.6090 | 0.9124 |
| 50% alternating | 1.0005 | 0.9999 | 0.6183 | 1.5493 | 0.5232 | 0.6318 |
| 50% clustered | 0.9988 | 1.0000 | 0.6094 | 1.4465 | 0.5084 | 0.7138 |
| 50% seeded random | 0.9963 | 0.9993 | 0.2705 | 0.3513 | 0.2608 | 0.3212 |
| 90% alternating | 0.9981 | 1.0000 | 0.4653 | 1.0866 | 0.4930 | 0.6213 |
| 90% clustered | 0.9981 | 0.9998 | 0.4620 | 1.0466 | 0.4763 | 0.6250 |
| 90% seeded random | 0.9912 | 0.9989 | 0.4677 | 0.9272 | 0.5016 | 0.7119 |
| 99% alternating | 0.9990 | 1.0006 | 0.4186 | 0.9988 | 0.4632 | 0.6339 |
| 99% clustered | 0.9990 | 1.0004 | 0.4188 | 1.0102 | 0.4606 | 0.6305 |
| 99% seeded random | 0.9990 | 1.0000 | 0.4117 | 1.0115 | 0.4508 | 0.6355 |
| 100% all alive | 0.9975 | 1.0000 | 0.2007 | 0.6014 | 0.2747 | 0.5152 |

The [frozen three-way driver](../../../../v03/run_3way.mjs) used seed 424242, all six launch orders, two warm-up blocks and 30 timed blocks. Slime was faster on all 17 handle-preserving inputs against both Rust and Blood. Against plain arrays the counts were 15 against Rust and five against Blood. Plain arrays avoid slot lifetime and reverse mapping work. See the [confidence intervals](summary.json) and [compiler identities](manifest.json). Each figure describes this public workload on one machine. There is no overall language ranking here.

## Costs and checks

- The largest increase in the interleaved combined column was 0.06% on 99% alternating. In separate fresh processes the worst median filter ratio was 1.0161 on random half-survival. The worst combined ratio was 1.0131 on 90% random. The slowest median among [30 additional repeating patterns](patterns.txt) was 1.0105. Small differences can include timing noise.
- [Fresh filter](predicate_and_compact.jsonl.gz) and [fresh combined](combined.jsonl.gz) measurements had identical median process peak RSS by input. The W2 size-optimized object matched the previous compiler exactly. Wasm matched byte for byte at 11,402 raw and 4,469 gzip bytes.
- The [C probe](../../../retire/prefix.c) checked 20,196 prefix cases, 2,048 mixed cases, 60 queue edges and 1,792 paired-row cases. The extra cases vary every four-bit survival mask, physical queue space, generation exhaustion and odd/even lengths. Each compares survivor order, five field bit patterns, slot generations, flags, reverse mappings and the FIFO. The checks ran against both release objects, the optimized debug outputs, the size build and instrumented LLVM. Three deliberately broken builds reread the first row, overwrote the first survivor or rounded a batch up. All three failed. [Validation log and hashes](checks.txt).
- The [separate columns benchmark](columns.txt) compares a handle-free Slime program with Rust. Checksums matched. Its two-stage combined ratio was **0.9019**, missing the 0.9000 target. The filter-only ratio was 0.3136. The benchmark exits successfully for checksum parity even when it misses the timing target. The [subsequent columns build](../columns/README.md) cleared it on this host.

## Reproduce

Use the repository root. The first command verifies the saved measurements, reconstructs the expected outputs and recomputes paired statistics before printing the table. The later commands require the native toolchains in the manifest and a compatible Apple host.

```fish
node bench/v06/retire/summarize.mjs bench/v06/m5-max/retire/pairs
cargo build --locked --release -p slime-cli
set scratch (mktemp -d)
node bench/v03/run_3way.mjs --workloads w2 --full-strata --blocks 30 --warmup 2 --target-cpu apple-m1 --out-dir $scratch/out --blood-db-root $scratch/db
set build $scratch/out/build
cc -std=c11 -O2 -Wall -Wextra -Werror -ffp-contract=off -I$build bench/v06/retire/prefix.c $build/libw2_stable_filter.o -o $scratch/check
$scratch/check
cargo test --locked -p slime-lower --test ticket04_differential_fuzz mixed_compaction_crosses_block_boundaries
cargo test --locked -p slime-lower --test columns w2_columns_bench_emit_and_run -- --ignored --nocapture
```

The [prior comparison instructions](../queue/README.md#measurements) describe the paired drivers. The first object in checks.txt is the previous bounded-queue implementation. BUILD_ROOT in the manifest denotes the temporary output directory.
