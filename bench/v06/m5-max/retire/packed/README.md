# ARM64 column filtering with packed predicates

On one M5 Max, Slime used 10.67% less total time than Rust and 3.15% less than Blood in W2 with handle-free columns. The filter alone used 71.64% and 41.52% less time, respectively. Initialization and checksumming account for most of the total. These are public development inputs, with no claim of language-wide superiority.

## What changed

The [compiler](../../../../../crates/slime-llvm/src/columns.rs) evaluates the original callback once per row and writes its mutations back. A 64-byte stack buffer holds the decisions. Weighted byte lanes and three levels of pairwise addition form eight mask bytes. Unwritten lanes in a short final chunk are frozen before the sums and excluded by the length mask. The optimization is restricted to little-endian ARM64 native O3 builds of columns without drop work.

Isolated survivors and irregular masks use ordered set-bit enumeration. For runs, adding the lowest set bit carries through the run. Intersecting that sum with the old mask removes the complete run without changing later positions. Contiguous copies use memmove. When every adjacent decision differs in a full chunk of eligible fields, each column loads four rows before storing the two survivors. A 63-row tail could have identical bits to the even phase. The length guard is essential.

The native C library fallback trap now follows the functions it serves. This removed 15 alignment instructions here. A C caller still got exit code 2 for division by zero, and a host override returned exit code 42.

| W2 resource | Before | After |
|---|---:|---:|
| Speed object, bytes | 3,376 | 3,256 |
| Speed instruction section, bytes | 2,124 | 2,080 |
| Filter stack frame, bytes | 288 | 240 |
| Size instruction section, bytes | 1,800 | 1,740 |
| Web speed module, bytes | 4,919 | 4,919 |
| Web size module, bytes | 4,152 | 4,152 |
| Compiler executable, bytes | 26,183,920 | 26,194,096 |

The speed section saved 44 bytes overall. Excluding the 60-byte alignment saving, the remaining instructions grew by 16 bytes. Frame sizes come from the stack adjustment in the filter prologue, not process peak memory. [Portability checks](portability.txt) include byte-identical Web outputs and the unchanged size-profile instruction payload.

The [fresh-process check](../../../retire/column-memory.py) links the same C caller against each object six times, alternating link order. Each binary runs all 17 inputs in each of six fresh processes. Across [36 launches per object](memory.json) the median peak resident set was 2,965,504 bytes for both. Maxima were 4,014,080 before and 2,965,504 after. One preliminary pair of links showed a 16,384-byte increase and a second pair tied. The measurements do not establish a process memory saving.

## Compared with the prior compiler

The [paired results](paired.md) use 30 seeds per input and six alternating orders per seed. All 17 filter point estimates decreased. The 10% alternating filter interval includes equality. Across the seven equally weighted survival percentages the after/before filter ratio was 0.9181 [0.9135, 0.9226]. The combined ratio was 0.9952 [0.9939, 0.9966]. At 90% alternating survival, combined time rose 0.13% [−0.30%, +0.56%].

## Compared with Rust and Blood

[Before](base-build.json) and [after](packed-build.json) used the same compiler flags, Rust 1.100.1, Blood 0.0.22 and identical comparator libraries. The two build manifests describe the prerequisite three-way builds. Their temporary paths are abbreviated. The handle-free comparison uses [a separate C driver](../../../retire/columns.c) and its own saved measurements. Each of 510 inputs has 50,000 rows. Before timing, the driver checks all five survivor words in order, totaling 63,741,490 words per implementation. Every timed call checks the expected result. Lower ratios mean less elapsed time.

| Input | Filter vs Rust | Filter vs Blood | Combined vs Rust | Combined vs Blood |
| --- | ---: | ---: | ---: | ---: |
| 0% all dead | 0.3866 | 0.7832 | 0.9444 | 0.9972 |
| 1% alternating | 0.4035 | 0.5856 | 0.9437 | 0.9901 |
| 1% clustered | 0.3982 | 0.5823 | 0.9462 | 0.9879 |
| 1% seeded random | 0.3755 | 0.5985 | 0.9362 | 0.9832 |
| 10% alternating | 0.3810 | 0.8031 | 0.9339 | 0.9955 |
| 10% clustered | 0.3861 | 0.6733 | 0.9345 | 0.9878 |
| 10% seeded random | 0.3392 | 0.3974 | 0.9078 | 0.9283 |
| 50% alternating | 0.3176 | 0.7974 | 0.8976 | 0.9882 |
| 50% clustered | 0.2996 | 0.7070 | 0.8971 | 0.9846 |
| 50% seeded random | 0.1444 | 0.1801 | 0.7581 | 0.7960 |
| 90% alternating | 0.3891 | 0.9397 | 0.8884 | 0.9959 |
| 90% clustered | 0.2561 | 0.5937 | 0.8650 | 0.9656 |
| 90% seeded random | 0.3525 | 0.6676 | 0.8660 | 0.9480 |
| 99% alternating | 0.2490 | 0.6002 | 0.8659 | 0.9722 |
| 99% clustered | 0.2477 | 0.6029 | 0.8607 | 0.9691 |
| 99% seeded random | 0.2697 | 0.6656 | 0.8633 | 0.9720 |
| 100% all alive | 0.1321 | 0.4054 | 0.8624 | 0.9680 |
| Two-stage mean | 0.2836 | 0.5848 | 0.8933 | 0.9685 |

The combined ratios against Blood at 50% and 90% alternating survival were previously 1.0062 and 1.0041. They are now 0.9882 [0.9857, 0.9909] and 0.9959 [0.9936, 0.9983]. The all-dead combined interval includes equality. Intervals resample seeds 10,000 times. They describe each comparison individually and do not adjust for testing many inputs. Repeat on independent hardware. The [original two-language benchmark](challenge.txt) measured 0.8871 combined with a 0.9000 limit.

## Reproduce

From the repository root, run the following with a recent Node.js. The [paired verifier](../../../retire/column-pairs.mjs) also accepts the original driver and two dynamic library paths, in order, to check their identities.

```fish
node bench/v06/retire/packed-report.mjs
set data bench/v06/m5-max/retire/packed
node bench/v06/retire/columns.mjs --verify $data/base.json.gz
node bench/v06/retire/columns.mjs --verify $data/packed.json.gz
node bench/v06/retire/column-pairs.mjs $data/packed.jsonl.gz
```

Use the [fresh benchmark commands](../columns/README.md) with an ARM64 Mac. The [mask checks](mask-checks.txt) include 143,617 cases against the shipped object and instrumented IR. Bypassing the tail guard triggered an out-of-bounds read under AddressSanitizer. Swapping parity failed the row comparison. The [mixed regression](../../../retire/README.md) recorded [11,388 cases](mixed.json), 34,164 filter passes, 36,468,956 handle checks and 18,702,463 dense row comparisons.
