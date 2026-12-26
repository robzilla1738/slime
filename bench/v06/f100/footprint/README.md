# Compiler memory across three projects

The compiler used less memory in all **104 paired comparisons** on an Apple M5 Max and an eight-vCPU AMD EPYC Linux VM. These are development measurements from December 26, 2026. They cover the compiler and watcher. They say nothing about memory consumed by a running Slime application.

## Results

Each cell gives the baseline and candidate medians in MiB. Percent changes use the original KiB readings. F100 is the [pinned 101,090-line fixture](../README.md). Shop includes its two local dependencies. Studio covers its core Slime package.

| Measurement | Pairs per host | Mac | Linux |
|---|---:|---:|---:|
| F100 peak during a fresh check | 6 | [641.9 → 383.7, −40.2%](mac-f100.jsonl) | [520.0 → 282.4, −45.7%](linux-f100.jsonl) |
| F100 watcher after first response | 6 | [542.2 → 357.1, −34.1%](mac-watch.jsonl) | [473.9 → 227.7, −51.9%](linux-watch.jsonl) |
| Shop peak during a fresh check | 20 | [27.5 → 24.0, −12.6%](mac-shop.jsonl) | [22.2 → 18.3, −17.4%](linux-shop.jsonl) |
| Studio peak during a fresh check | 20 | [20.9 → 18.5, −11.7%](mac-studio.jsonl) | [19.8 → 16.8, −15.2%](linux-studio.jsonl) |

The [fresh process driver](../../check-footprint.py) invokes the native `/usr/bin/time` for each compiler invocation. It validates the package name, package count and successful check. The [watch driver](../../watch-footprint.mjs) samples `ps` after receiving a successful JSON response for the same revision each time. This measures resident pages, including allocator retention. It does not establish peak watcher memory or growth over thousands of edits.

The first pilot used Python to launch Slime directly and collect `wait4`. On Linux the smaller projects repeatedly reported the Python process's footprint, about 50 MiB. The native time tool avoids that measurement floor. All peak measurements in the table use the corrected driver on both systems.

### Elapsed time

Wall times include process startup and the measurement tool for fresh checks. Each pair alternates launch order relative to the preceding pair. File caches are warm. Times are medians in milliseconds on shared hosts.

| Check | Mac | Linux |
|---|---:|---:|
| F100 | 641.8 → 566.4 | 3,525.1 → 3,303.6 |
| F100 watcher startup | 583.6 → 516.4 | 1,109.8 → 957.7 |
| Shop | 32.8 → 31.8 | 30.9 → 28.5 |
| Studio | 24.2 → 23.3 | 23.3 → 22.6 |

A concurrent Rust build affected the Linux F100 checks. The candidate lost two of six timing pairs, including one 49% slowdown. A [second six-pair Linux run](linux-quiet.jsonl) after Cargo finished measured 1,162.7 → 1,087.4 ms, with lower time in five pairs and 45.7% lower median peak memory. Timing on small projects varied as well. Only ten of twenty Studio pairs on Mac were faster. Keep the memory and timing claims separate.

## What changed

- Package compilation releases the linked syntax tree and import scopes as soon as lowering finishes. Type inference and code generation still receive the complete resolved representation.
- The parser starts nonempty argument, parameter and path lists at one slot. They still grow as needed.
- Type annotations on local bindings, explicit closure return types and compile-time reflection targets are now stored out of line. The resolved shader workgroup declaration also stores its type out of line. A simple literal or arithmetic expression no longer needs room for the largest of these type records.

On this 64-bit Mac, parsed expressions shrank from 200 to 128 bytes and resolved expressions from 344 to 112 bytes. Parsed statements went from 456 to 304 bytes and resolved statements from 752 to 280 bytes. The [layout and incremental tests](../../../../crates/slime-hir/tests/incremental.rs) put upper bounds on node sizes, compare relocated annotations with fresh lowering at both target widths and check that workgroup declarations still require full shader validation.

### Compatibility and cost

Slime source syntax is unchanged. Rust tools constructing syntax or HIR nodes directly must wrap the affected types with `Box::new` and can use `.as_deref()` on optional annotations. Explicit annotations incur a separate allocation. The release CLI grew by 4,640 bytes on Mac and 75,984 bytes on Linux. All 19 shipped files across the seven showcase clients and two services matched the [previous reference](../signature/mac-sizes.json), including hashes and portable gzip counts. Both [Mac](mac-sizes.json) and [Linux](linux-sizes.json) reports include the compiler hash and file size.

## Reproduce

Use a saved pre-change CLI and a newly built release CLI on the same host. The checked-in [report script](report.py) validates pairing, sample counts, revision identities and compiler hashes against the original manifests and prints the medians. It rejects an interrupted run.

```fish
cargo build --locked --release -p slime-cli
set old target/foot06/base
set new target/release/slime
node bench/v06/watch-footprint.mjs $old $new
for workload in f100 shop studio
    python3 bench/v06/check-footprint.py $old $new $workload
end
python3 bench/v06/f100/footprint/report.py
node tools/build_showcase.mjs
python3 -B bench/v06/showcase/compare.py bench/v06/f100/signature/mac-sizes.json target/showcase/sizes.json
```

## Behavioral checks

The [Mac workspace inventory](mac-tests.txt) records 820 passes, nine ignored benchmarks and one filtered Linux X11 case. A negative C layout check previously let Clang print into an adjacent test result. The revised test captures stderr and requires the deliberate static assertion error. All seven cost report tests passed again and their names matched the original Cargo stream. Workspace Clippy passed with warnings denied. The functional suite followed Mac CI with wall-clock assertions disabled. The [separate release performance gate](mac-perf.txt) enabled timing and passed all five checks, covering hot swap, 48 kHz audio, incremental queries, LSP and service memory. Its log uses a relative checkout path.

The [Linux test inventory](linux-tests.txt) contains 492 passes across syntax, HIR, checking, lowering, packages, database and CLI, ten ignored benchmarks and no filters. It includes the X11 dual-target test. [Native consumer checks](../../selection/README.md#relinked-shop-and-importer-customers) exercised the same two compiler binaries as the size manifests.

On the Mac the [100-edit test trace](mac-tests.jsonl.gz) reached the final verdict in 64.31 ms p95 with 96.17 ms worst case. Each private edit executed one test and reused 999. The [diagnostic trace](mac-diagnostics.jsonl.gz) measured 52.62 ms p95 for comments and 49.17 ms for private edits. Both still exceed their deadlines. The signature break took 33.75 ms and the 18-file repair took 623.59 ms, one observation each. Timings include saving the files.

### Ten thousand edits on Mac

The [full VM test session](mac-long.jsonl.gz) alternated the same private fault and its repair, using the original pinned project. Every save executed one test, reused 999 and compared all 1,000 names, pass states and errors with the independent fresh results for that revision. All ten million comparisons matched. The subsequent twelve broader edits and file-addition check passed too.

| Observation | Result |
|---|---:|
| Save through last decoded verdict, median | 42.87 ms |
| p95 | 71.32 ms |
| Worst | 493.11 ms |
| Saves above 100 ms | 224 of 10,000 |
| Saves above 250 ms | 14 of 10,000 |
| Highest sampled resident memory | 375,312 KiB |
| Early and late window medians | 375,312 and 324,352 KiB |

The last window used 13.6% less resident memory. The watcher stayed below the 2 GiB sampled limit and the 10% growth threshold. The [driver](../../watch.mjs) sampled at startup and every 100 saves after the response. It cannot detect transient peaks between samples. The Mac was also running the functional workspace suite. The previous [long session](../README.md#long-run-memory-and-diagnostic-checks) sampled a maximum of 714,480 KiB. The two long sessions were separate runs with different background load.

```fish
node bench/v06/watch.mjs target/release/slime 1000 10000 --trace
```

## Parallel checks over 10,000 edits

On the M5 Max, each save on the 101,090-line freight project changes one private fare and alternates between two revisions. The watcher executes one test and reuses 999. The driver compares every test name, verdict and error string against previously recorded fresh executions of both revisions. It then checks 12 broader changes against fresh processes, including 25 missing arguments and a shared edit affecting all 1,000 tests. Adding a new source must force a full check.

| Mac run | Median ms | p95 ms | Maximum ms | Over 250 ms | Peak sampled RSS KiB |
|---|---:|---:|---:|---:|---:|
| [Earlier representation](mac-long.jsonl.gz) | 42.87 | 71.32 | 493.11 | 14 | 375,312 |
| [Concurrent native builds and GPU work](mac-alias-long.jsonl.gz) | 37.28 | 104.51 | 1,326.97 | 18 | 377,280 |
| [Corrected compiler after other jobs finished](mac-alias-final-long.jsonl.gz) | 29.69 | 32.13 | 47.54 | 0 | 352,896 |

The busy run used `85adf4071823994984374b448d70bebd66ce923d762afce45cf9e925177158ce`. The [100-save check](mac-alias-final-short.jsonl.gz) and final full run used `53aacc3d8d4264b8b8cc001940d4703cc53c2ed843418a75265c133686e002f6` after the Shop fix. Both full runs matched ten million verdicts. The busy run missed 100 ms at p95. Different workloads were active on the machine, and the compiler changed. These observations cannot isolate which factor changed the timing.

The timer includes the file write and decoding the complete response. In the final full run, p95 was 0.42 ms for writing, 10.11 ms for settling and preflight, 4.08 ms for patching, 13.67 ms for test execution and 2.91 ms for final reconciliation. These quantiles are measured separately. All saves woke the watcher via notifications. Sampling after each hundredth edit showed 352,688 KiB in the early window and 307,648 KiB in the late window. Sampling can miss transient peaks.

```fish
node bench/v06/f100/footprint/verify-long.mjs
node bench/v06/watch.mjs target/release/slime 1000 10000 --trace > target/long-watch.jsonl
```

The archive verifier recomputes the timing distribution, per-edit counters and memory windows. The complete verdict comparison happens in the live driver. The two alternating edits are a retention test. Use the [mixed sequence](../width/README.md) to exercise more paths.
