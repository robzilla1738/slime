# Stable filtering with a bounded free queue

On an Apple M5 Max, Slime took less filter time than both Rust and Blood on all 17 handle-preserving W2 inputs. The [previous build](../adaptive/README.md) trailed Blood on all three 1% inputs. Blood's scalar implementation still won 13 of 17 inputs. Scalar arrays have fewer obligations because removed handles need no invalidation. These are public development inputs on one host.

## What changed

For a table with reusable handles, discarding a row can return its slot to a circular queue. Checking for wrap after every insertion puts the next store address behind a conditional update. [The native loop](../../../../../crates/slime-llvm/src/retain_compact.rs) now limits each predictable batch to the smaller of 2,048 rows, remaining rows and contiguous queue space. A row contributes zero or one slot, so the next write fits even if every row retires. At the end, a tail exactly at capacity becomes zero before the next batch or return. With fewer than 32 physical cells left, the existing loop that checks wrap on each row avoids repeatedly sampling tiny batches when most rows stay alive.

This uses the existing optimized ARM64 path for eligible copyable rows. The callback still determines each result in the compaction loop. Surviving handles, slot generations, exhausted slots, FIFO order and all five updated field bit patterns are checked independently. The implementation allocates no extra buffer.

## Measurements

Each input has 50,000 rows. The filter and combined columns compare this build to the previous adaptive compiler in the same process. They report the median ratio across 30 seeds and six alternating-order pairs per seed, using raw monotonic time. The four competitor columns use the frozen three-way driver's geometric mean ratios for filtering. Lower values favor Slime. See the [manifest](manifest.json), [confidence intervals](summary.json), [18,360 trials](trials.jsonl.gz) and [paired times](raw.jsonl.gz).

| Input | Filter | Combined | Rust scalar | Blood scalar | Rust handles | Blood handles |
|---|---:|---:|---:|---:|---:|---:|
| 0% all dead | 1.0001 | 1.0000 | 0.3263 | 0.6958 | 0.1552 | 0.2843 |
| 1% alternating | 0.6988 | 0.9726 | 1.0491 | 1.7757 | 0.4889 | 0.8212 |
| 1% clustered | 0.7790 | 0.9799 | 1.1110 | 1.8999 | 0.5191 | 0.8982 |
| 1% seeded random | 0.8031 | 0.9825 | 1.0545 | 1.8364 | 0.5312 | 0.9136 |
| 10% alternating | 0.8508 | 0.9882 | 0.8896 | 2.0330 | 0.5028 | 0.8942 |
| 10% clustered | 0.8593 | 0.9885 | 0.9116 | 1.7700 | 0.4843 | 0.7758 |
| 10% seeded random | 0.9825 | 1.0076 | 0.8548 | 1.3062 | 0.6151 | 0.9137 |
| 50% alternating | 1.0043 | 1.0003 | 0.6295 | 1.5691 | 0.5192 | 0.6396 |
| 50% clustered | 0.9883 | 0.9992 | 0.6218 | 1.4807 | 0.5217 | 0.7332 |
| 50% seeded random | 1.0000 | 0.9989 | 0.2721 | 0.3558 | 0.2623 | 0.3223 |
| 90% alternating | 1.0028 | 1.0009 | 0.4658 | 1.1086 | 0.4987 | 0.6278 |
| 90% clustered | 1.0019 | 1.0001 | 0.4639 | 1.0631 | 0.4734 | 0.6257 |
| 90% seeded random | 1.0019 | 1.0024 | 0.4761 | 0.9376 | 0.5066 | 0.7199 |
| 99% alternating | 0.9990 | 1.0010 | 0.4192 | 1.0094 | 0.4615 | 0.6477 |
| 99% clustered | 1.0000 | 1.0006 | 0.4176 | 1.0121 | 0.4599 | 0.6365 |
| 99% seeded random | 0.9990 | 1.0007 | 0.4096 | 1.0154 | 0.4541 | 0.6396 |
| 100% all alive | 1.0024 | 1.0008 | 0.2024 | 0.5983 | 0.2734 | 0.4786 |

The [fresh-process filter](predicate_and_compact.jsonl.gz) medians at 1% were 46 to 35.5 µs, 46 to 38.5 µs and 45.5 to 38 µs. [Combined](combined.jsonl.gz) medians fell from 478 to 464 µs, 478 to 469.5 µs and 483 to 470.5 µs. Median peak RSS matched for every input and phase, including 3,952 KiB filtering and 3,968 KiB combined at 1%. Native instructions stayed at 6,896 bytes and the object at 8,880 bytes. The Wasm artifact matched the previous build byte for byte at 11,402 bytes, 4,469 gzip.

Small slowdowns remain visible. Random 10% combined time rose 0.76% in-process. The largest median increase in the [30 short-period families](patterns.txt) was 1.37%. Fresh-process all-dead combined time rose 1.32% by median paired ratio. These runs do not establish equivalence or a universal speedup.

## Verification

[Checks and hashes](checks.txt) include the [independent probe](../../../retire/prefix.c) on the generated object and on address-instrumented LLVM with address and undefined behavior checks in the C caller. It covers 20,196 prefix cases, 2,048 mixed cases and 60 additional boundary cases. A deliberately incorrect wrap to one instead of zero passed the earlier prefix and mixed cases and failed the added boundary checks. The Mac workflow runs the probe on a release object.

Run from the repository root. The first command checks the trial digest and pairing and regenerates the table. The later commands repeat the competition and boundary checks. BUILD_ROOT in the manifest denotes the temporary output directory.

```fish
node bench/v06/retire/summarize.mjs bench/v06/m5-max/retire/queue
cargo build --locked --release -p slime-cli
set scratch (mktemp -d)
node bench/v03/run_3way.mjs --workloads w2 --full-strata --blocks 30 --warmup 2 --target-cpu apple-m1 --out-dir $scratch/out --blood-db-root $scratch/db
set build $scratch/out/build
cc -std=c11 -O2 -Wall -Wextra -Werror -ffp-contract=off -I$build bench/v06/retire/prefix.c $build/libw2_stable_filter.o -o $scratch/check
$scratch/check
```

For previous-compiler comparisons, use the object hashes in checks.txt with [paired.mjs](../../../retire/paired.mjs) and [interleave.mjs](../../../retire/interleave.mjs). Compile the interleave and pattern drivers with `-D_DARWIN_C_SOURCE -DRETIRE_CLOCK=CLOCK_MONOTONIC_RAW`.
