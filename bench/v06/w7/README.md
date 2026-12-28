# W7 on the v0.6 candidate

All six [public W7 cases](../../v03/w7/README.md) reproduced the API break, repaired behavior, private fault and exact revert in the development build and a clean release build. The [local run](apple-m5-max.jsonl) recorded **one sequence per case** on an Apple M5 Max. The 10k passing reverts took 1,213 ms for Importer and 1,157 ms for Lens. The [roadmap](../../../docs/v0.6-roadmap.md#latency-and-resource-budgets) calls for a warm p95 at or below 2,000 ms on two hosts. That gate remains open.

## Reproduce

Use the repository root, Node 22.13 or later, the Slime native build prerequisites, C++17 and SQLite development headers. Use an absolute compiler path or a path relative to the current directory.

```fish
node bench/v03/w7/public.mjs verify
node bench/v06/w7/run.mjs target/release/slime > target/w7.jsonl
node bench/v06/w7/report.mjs target/w7.jsonl
```

An optional positive integer after the compiler path repeats the full six-case sequence. Each repetition creates fresh inputs, cache directories and outputs. The driver prints its temporary directory to stderr and retains native artifacts and public release receipts there. Require a successful exit and a final summary. The report validates the stage order, source identities, monotonic intervals, paired outcomes and completeness before printing per-case medians. It suppresses p95 below 100 independent sequences per case.

## What the clock includes

The [driver](run.mjs) uses the existing public pin and prepared edit buffers. It copies the supplied compiler once, checks its digest again at the end and never changes the public workloads. Every development build starts a new CLI process and runs `slime build --lib --target native --dev --offline` into a new directory. It recompiles and links the pinned C++ host with the original C++17 flags, including `-O3` for Importer and `-O2` for Lens. The compiler reported `-O3` for both Slime development libraries. See [the timed commands](build.mjs).

- The monotonic clock starts immediately after the prepared edit writes the source. The baseline has no edit and starts before creating the output directory. A separate check precedes that first build. Cold here means a new source and cache directory with normal OS file caches.
- The API break ends at the expected diagnostic. Scripted repair runs from that same dependency write through the consumer source repair, new link and verified native result. It includes diagnosis. The repair-only interval starts after the consumer edit.
- The fault interval ends only after the C++ customer exposes the exact planted fault. The passing private revert ends at the correct native result. These are separate observations. Neither replaces scripted repair.
- New VM test processes, stale-executable controls, post-build source and artifact hashing, and isolated reference builds are outside these native timings. Each row records its revision digest and monotonic verdict time. The full scripted repair interval spans both writes.

## Local observations

The executable reported `slime 0.5.0`. Its SHA-256 was `80b5813697efd0e3e3d76bbb8a6c53e2deba153b9a7f5b09775947d1546e8593`. The raw environment row pins the compiler, workload, generators and measurement code. Each added-line stratum counts deterministic private Slime function lines. The public source totals also include the C++ sources and headers. Some added functions are unreachable.

| Project | Added lines | Baseline dependency / total | After API edit dependency / total |
| --- | ---: | ---: | ---: |
| Importer | 1,000 | 1,385 / 2,699 | 1,387 / 2,701 |
| Importer | 10,000 | 10,385 / 11,699 | 10,387 / 11,701 |
| Importer | 50,000 | 50,385 / 51,699 | 50,387 / 51,701 |
| Lens | 1,000 | 3,187 / 3,742 | 3,201 / 3,756 |
| Lens | 10,000 | 12,187 / 12,742 | 12,201 / 12,756 |
| Lens | 50,000 | 52,187 / 52,742 | 52,201 / 52,756 |

All durations below are milliseconds, rounded individually.

| Case | Cold check | Baseline build and probe | Break | Repair only | Scripted repair | Private fault | Passing revert |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Importer 1k | 18 | 1,304 | 16 | 1,264 | 1,280 | 1,248 | 1,316 |
| Importer 10k | 44 | 1,240 | 54 | 1,281 | 1,335 | 1,357 | 1,213 |
| Importer 50k | 148 | 1,297 | 284 | 1,117 | 1,402 | 1,381 | 1,204 |
| Lens 1k | 24 | 964 | 758 | 1,026 | 1,785 | 931 | 962 |
| Lens 10k | 54 | 969 | 858 | 1,077 | 1,935 | 1,158 | 1,157 |
| Lens 50k | 154 | 1,093 | 1,020 | 1,068 | 2,088 | 1,262 | 1,178 |

For the 10k passing reverts, Slime compilation took 384 ms for Importer and 546 ms for Lens. The C++ compile and link took 727 ms and 517 ms respectively. The remaining time includes startup of the newly linked executable and the external probes. The 500 ms moonshot needs attention to both parts of the build.

The largest measured child maximum RSS was 274,219,008 bytes for Slime and 143,261,696 bytes for C++. These are separate process high-water marks from the system time utility. Raw rows include output-directory file bytes including usage reports, executable bytes and test-plan cache file bytes. Each test-plan cache held just 32 bytes throughout this run.

## Independent checks and gaps

The [oracles](verify.mjs) invoke the original programs. The stale Importer rejects `1,+5`. The repaired Importer returns a five-cent insert with zero policy delta. The private mutation changes that delta to one cent. Lens excludes a row exactly at the repaired upper bound. A second single-row query forces the private component hash into the visible digest. The independent FNV calculation expects `12706675174777654052` in the good build and `3975378887846660707` under the mutation.

Every stage receives a separate, freshly materialized reference directory. The [public release builder](../../v03/w7/build.mjs) checks optimized build receipts for the four linkable stages. The API break uses direct compilation because the public builder rejects broken inputs. Both paths must return E0203 at the same source location for Importer or a missing `lens_matches_filter` diagnostic at the same C++ location for Lens. All 48 linked consumers and all 12 intended break diagnostics agreed with the expected observations.

Across the linkable stages the driver compares full VM test IDs, results and failure locations. The development path runs `--plan` in observation mode. The clean reference runs without selection. Both executed all 96 tests with the same six intended failures. All 96 planner decisions reported `unclassified`. **No selective reuse or dependency explanation was demonstrated.** The harness also rejects stale baseline and repaired executables, a missing order-policy dependency, a failing test mislabeled reusable and an omitted failing test.

This is a public development run with the same compiler in two profiles. Independent reviewer-hidden consumers, a second physical host, an isolated timing campaign, service restart, object reuse, comparative Rust and Blood measurements and confidence intervals remain open. The measurements do not establish a p95 or comparative speed claim.

## Selective execution follow-up

`node bench/v06/w7/reuse.mjs target/release/slime` runs the pinned revisions with a later development compiler. It adds unchanged and repeat-failure controls. Each selected run has a second, fresh, full VM run. The earlier C++ measurements above remain separate. The Importer break fails Slime compilation with E0203. Lens breaks the C++ consumer while the Slime library still passes its four tests.

The [follow-up](apple-m5-max-reuse.jsonl) matched 156 verdicts and all three Importer compilation errors. Each row combines the three sizes.

| Revision | Compared | Reused | Failed and executed |
|---|---:|---:|---:|
| Baseline | 24 | 0 | 0 |
| Unchanged | 24 | 21 | 0 |
| Broken C++ API, Lens library only | 12 | 0 | 0 |
| Repair | 24 | 12 | 0 |
| Private fault | 24 | 3 | 6 |
| Repeat fault | 24 | 15 | 6 |
| Revert | 24 | 3 | 0 |

The new analysis follows value layouts through local arrays, tuples, records, enum payloads and references. One Lens test per size uses collection storage and always runs. A single private edit still invalidates many tests. The counts measure selection accuracy and scope. They do not establish a wall-time gain.

### Local table follow-up

The [next run](apple-m5-max-tables.jsonl) tracks table construction, row layouts and callback callees. All 24 unchanged passes were reusable. Of 24 tests per stage, 15 were reused after repair, 3 on the private edit, 18 on the repeated failure and 3 on revert. All 12 failing executions ran again. Each of the 156 verdicts matched its independent full execution. The harness now requires every unchanged case to reuse. The private edits affect widely called functions, so this result does not predict similar reuse on a real change.

## Reusing a C++ consumer object

Run both modes with a fixed compiler and environment. Keep the independent release builds in each run.

```fish
node bench/v06/w7/run.mjs target/release/slime 1 > full.jsonl
node bench/v06/w7/run.mjs target/release/slime 1 --host-objects > objects.jsonl
node bench/v06/w7/report.mjs objects.jsonl
```

The experiment preprocesses the C++ source at each revision. It fingerprints the exact preprocessed bytes, flags and source path. Only the last successfully compiled object for this consumer can be reused, after verifying its digest. Each successful development build links against the fresh Slime library. The cache lasts one process and assumes a fixed C++ toolchain. This measures potential savings for a build system with that contract.

10k-line measurements in ms, one sequence per mode. Each pair shows the original build followed by object reuse.

| Host | Consumer | Cold | Revert private edit |
|---|---|---:|---:|
| [Mac](apple-m5-max-objects.jsonl) | Importer | 1,240 → 1,104 | 1,213 → 620 |
| Mac | Lens | 969 → 1,023 | 1,157 → 790 |
| [Linux](../linux-x64/objects.jsonl) | Importer | 2,335 → 3,244 | 2,483 → 744 |
| Linux | Lens | 1,809 → 2,213 | 1,895 → 1,592 |

Cold builds regressed in three cases. Preprocessing still runs on every edit. Repeat across independent sessions before enabling automatic reuse. Original runs are [here for Mac](apple-m5-max.jsonl) and [here for Linux](../linux-x64/w7.jsonl).

## Static library publication checkpoint

The [Mac](mac-publication.jsonl) and [Linux](linux-publication.jsonl) runs used the same compilers as the [publication tests](../selection/README.md#interrupted-native-library-builds), before the CPU probe change. Both reports validated six sequences each. The source digests and customer verdicts agreed across hosts in all 30 development stages and their 30 independent counterparts. The two intentional API breaks per size were diagnosed in each profile. The 24 runnable stages per profile reached the expected C++ result.

One 10k private revert per host, in milliseconds. The total includes more than the two compiler subprocesses.

| Host | Customer | Slime | C++ build and link | Total |
|---|---|---:|---:|---:|
| Mac | Importer | 449 | 941 | 1,461 |
| Mac | Lens | 571 | 595 | 1,282 |
| Linux | Importer | 558 | 1,801 | 2,366 |
| Linux | Lens | 1,195 | 759 | 1,974 |

These runs overlapped other tests. The first Mac baseline took 18.56 seconds, including 15.82 seconds in C++. Keep that observation in the log. These samples establish functionality only. Linux Importer exceeded two seconds on the 10k revert and neither host has enough trials to qualify p95.

## Persistent C++ client builds

Importer and Lens can reuse a verified C++ object across separate invocations. The normal build stays the default. Run these from the repository root in fish with a compiler that emits [native receipts](../selection/README.md#interrupted-native-library-builds).

```fish
env SLIME=target/release/slime SLIME_HOST_OBJECTS=1 bash tools/build_importer.sh --test
env SLIME=target/release/slime SLIME_HOST_OBJECTS=1 bash tools/build_lens_native.sh --cli-only
bash tools/test_lens_native.sh
```

Repeat the first two commands to see the reuse decisions. [The driver](../../../tools/native_host.py) supports these two C++17 clients and the Importer worker test on macOS and Linux with Python 3.9+ and a GCC or Clang driver. The GTK desktop build keeps its original path.

1. Acquire the output writer lock. Copy the generated header and static library into a private directory, checking the receipt, lengths and digests.
2. Preprocess the actual translation unit every time. Hash those bytes, the source path, environment, flags, driver script, compiler plan and executable contents of the driver and discovered tools. An unrelated environment change can cost a miss. Keep a single entry per client in `.slime-native/clients`. Verify the input key and object together before reuse.
3. On a miss, compile the exact preprocessed bytes. In object-only mode, always link privately against the current archive with the original optimization flags and libraries. Replace the cache record only after successful linking. Replace the public executable last. A failed command leaves the previous executable available. Check the exit status before running it.

This assumes a trusted local cache, stable toolchain installation during a command and the repository's client sources. Compiler wrappers with hidden dependencies and changes to dynamically loaded tools outside the recorded plan are outside the tested contract. With only `SLIME_HOST_OBJECTS=1`, every invocation still builds its Slime library, preprocesses and links. A killed driver can leave a private temporary directory. The executable and library have separate publication boundaries.

### Verify the client build

```fish
python3 -B bench/v06/w7/host-check.py target/release/slime
node bench/v06/w7/run.mjs target/release/slime > target/direct.jsonl
node bench/v06/w7/run.mjs target/release/slime --persistent-host > target/persistent.jsonl
node bench/v06/w7/compare-host.mjs target/direct.jsonl target/persistent.jsonl
```

Each mode checks the original six sequences against independent release builds. Each persistent sequence starts empty and gives each revision a separate output directory. Only that sequence's object slot is shared. The comparison requires identical executable SHA-256 and length, inputs, optimization level, diagnostics, VM test decisions and customer verdicts on the same host. It ignores the hash of the earlier process-local experiment in `host.mjs`, which neither mode calls. The first Mac implementation dropped the optimization flag at link time. The comparison rejected its 32-byte increase in Importer. The linker now receives the original flags.

### Two-host results

The [Mac direct](mac-direct.jsonl) and [Mac persistent](mac-persistent.jsonl) runs matched all 24 executable digests. So did [Linux direct](linux-direct.jsonl) and [Linux persistent](linux-persistent.jsonl). Each host rejected six API breaks, reused 15 objects and linked every runnable revision. All 60 development and reference stages agreed across hosts on the applicable inputs, verdicts, errors and test decisions. Binary equality is checked within each host only.

The [Mac](mac-host-check.json) and [Linux](linux-host-check.json) interruption tests also exercised a same-size edit with the original timestamp, driver replacement at the same path, corrupt and truncated objects, corrupt library and header, and loss of an export. A paused linker wrote a partial executable. After killing its driver and publishing a new build, the test released the old linker. The new executable remained intact.

Milliseconds for one 10k sequence per mode. Each cell shows direct → persistent. The host column includes verification, preprocessing, compilation when required and linking.

| Host | Client | Cold baseline | Private edit | Revert | Host portion of revert |
|---|---|---:|---:|---:|---:|
| Mac | Importer | 981 → 1,855 | 1,027 → 959 | 967 → 1,017 | 621 → 532 |
| Mac | Lens | 1,002 → 1,454 | 946 → 1,103 | 955 → 1,090 | 440 → 465 |
| Linux | Importer | 1,877 → 2,269 | 1,778 → 647 | 2,063 → 792 | 1,668 → 288 |
| Linux | Lens | 1,862 → 1,741 | 1,498 → 1,159 | 1,522 → 1,137 | 655 → 217 |

Three cold builds and both Mac reverts took longer. The two modes ran separately under varying system load. The Mac 1k Importer baseline took 7.33 seconds with persistent builds. The Mac 10k reverts spent 406 ms and 337 ms in preprocessing and key construction alone. This is enough evidence to keep the feature opt-in. Profile that work and repeat in balanced order before deciding on defaults. The two-host p95 gate remains open.

## Overlapping host checks

The driver now computes the C++ compiler identity while the preprocessor expands the client sources. The plan uses stdin and does not depend on the expanded translation unit. The cache key still includes the complete expansion and the contents of the compiler tools. No lookup or link starts until both checks succeed.

[The interruption test](host-check.py) makes each subprocess wait for the other to start on a warm hit. Then it forces each one to fail separately and requires the same exit status, unchanged object slot and unchanged executable. A serial implementation times out at this barrier. The regular CI jobs run this test.

### Reproduce the paired experiment

The [paired runner](paired.mjs) measures the original public 10k Importer and Lens cases. It runs all six permutations of direct compilation (`d`), the previous persistent driver (`p`) and concurrent checks (`c`). Each mode gets its own source tree, initial check, empty cache and five-stage sequence per trial. Each stage rebuilds the library and links a fresh executable when the inputs are valid. Timing begins immediately after the prepared source write and ends after observing the native result. The baseline starts before building. Timing excludes the additional VM checks and file digests. Source verification, executable hashes, application-specific verdicts and API break diagnostics must agree. The runner also checks the direct mode against the fresh VM suite. Retain the regular six-case release-oracle campaign for qualification.

From the repository root with the compiler used for these logs, reconstruct the prior driver into a separate file. The patch targets the concurrent driver recorded in the logs. For a different compiler, omit the optional direct log or supply a new direct run from that compiler and host.

```fish
patch -o target/serial-host.py tools/native_host.py < bench/v06/w7/serial-host.patch
node bench/v06/w7/paired.mjs target/release/slime target/serial-host.py > target/paired.jsonl
node bench/v06/w7/paired-report.mjs target/paired.jsonl bench/v06/w7/mac-direct.jsonl
```

Use `linux-direct.jsonl` in place of `mac-direct.jsonl` on the Linux measurement host. The report requires all six orders, both clients, the full edit sequences, correct reuse decisions and identical executable digests. When given a direct log it also compares each outcome and digest with the earlier full run. All times are milliseconds. Paired differences are calculated before taking the median.

### Paired results

The [Mac](mac-paired.jsonl) and [Linux](linux-paired.jsonl) logs include six trials per client, per mode, on the 10k cases. Across both hosts each mode had 96 runnable revisions and 24 expected API breaks. The reports matched all three modes to the earlier direct runs on the same machine. Each runnable revision had identical executable bytes. The barrier and forced failure tests passed on [Mac](mac-overlap.json) and [Linux](linux-overlap.json).

Median elapsed time in ms, written as direct / previous persistent / concurrent persistent. A repair here starts at the consumer write, excluding diagnosis.

| Host | Client | Cold baseline | Repair | Private fault | Private revert |
|---|---|---:|---:|---:|---:|
| Mac | Importer | 1,119 / 1,238 / 1,227 | 1,138 / 794 / 728 | 1,186 / 821 / 764 | 1,187 / 832 / 753 |
| Mac | Lens | 1,146 / 1,224 / 1,230 | 1,093 / 1,158 / 1,113 | 1,121 / 944 / 893 | 1,093 / 935 / 879 |
| Linux | Importer | 1,225 / 1,299 / 1,287 | 1,196 / 377 / 368 | 1,203 / 376 / 338 | 1,221 / 395 / 362 |
| Linux | Lens | 941 / 988 / 981 | 889 / 1,018 / 1,015 | 953 / 644 / 635 | 892 / 644 / 633 |

For private edits and reverts, concurrent checks beat direct builds in 48 of 48 observations and the previous persistent mode in 40 of 48. Within-pair median host time savings against the previous mode for reverts were 63 ms for Mac Importer, 59 ms for Mac Lens, 20 ms for Linux Importer and 17 ms for Linux Lens. On cold builds the direct path won all four median comparisons. The Lens repair changes the C++ source and requires compilation. Reuse remains opt-in.

Trial 4 (zero-based) on the Mac had a slow Importer revert in every mode. Direct took 12,174 ms, previous persistent 5,611 ms and concurrent persistent 5,301 ms. The latter included 2,141 ms for Slime and 3,045 ms for the host, with 2,553 ms in preparation. Workloads overlapped unrelated activity and the cause of that delay is unresolved. Keep the outlier. Six trials cannot establish p95.

## Unchanged native libraries

Run `node bench/v06/w7/noop.mjs target/release/slime` from the repository root. The [driver](noop.mjs) creates an ordinary control executable for each public case. It measures a first opt-in build and six pairs of fresh and reused library builds in alternating orders with locked offline dependencies. The command requests the LLVM file and package interfaces in addition to the header, object, archive and receipt. A hit must preserve every output digest and modification time. The fresh directory must match the file list, CPU report, object size and contents of all outputs except archive metadata and its receipt. The driver then compiles and links a new C++ client from the reused library and checks its behavior and executable digest against the control.

Median elapsed milliseconds for the Slime command only. Each cell shows a full backend build → a verified hit. The first opt-in miss and all raw pairs are in the logs. This measures repeated builds of unchanged inputs. The final C++ link runs outside these timings.

| Client | Added lines | [Mac](mac-noop.jsonl) | [Linux](linux-noop.jsonl) |
|---|---:|---:|---:|
| Importer | 1,000 | 316.6 → 60.2 | 257.1 → 26.1 |
| Importer | 10,000 | 343.5 → 81.3 | 269.9 → 63.8 |
| Importer | 50,000 | 710.3 → 250.2 | 443.3 → 288.5 |
| Lens | 1,000 | 660.1 → 93.6 | 468.8 → 37.7 |
| Lens | 10,000 | 548.7 → 93.4 | 761.2 → 117.8 |
| Lens | 50,000 | 637.5 → 229.0 | 1,020.3 → 425.9 |

All 72 pairs favored the hit. Each of the 12 linked executables also matched the baseline digest in the earlier direct run for that machine. Other tests ran concurrently. Six pairs per case are insufficient for a tail latency claim. The [cache contract](../selection/README.md#native-library-reuse) requires a stable local toolchain.

## Unchanged native applications

Run each build twice from the repository root with a release compiler. These switches leave the test commands enabled.

```fish
env SLIME=target/release/slime SLIME_NATIVE_REUSE=1 SLIME_HOST_LINKS=1 bash tools/build_importer.sh --test
env SLIME=target/release/slime SLIME_NATIVE_REUSE=1 SLIME_HOST_LINKS=1 bash tools/build_lens_native.sh --cli-only
bash tools/test_lens_native.sh
```

`SLIME_HOST_LINKS=1` enables object checks and [link verification](../../../tools/native_link.py) for the two CLIs and the Importer worker test. The GTK application keeps its existing build. The separate [Slime library switch](../selection/README.md#native-library-reuse) avoids backend work. The historical paired comparison above runs with link reuse disabled. Its patch reconstructs the serial driver.

A hit requires a verified object, the same archive, a matching driver plan and tools, unchanged search directories and library resolution, and an intact executable with its original mode. The driver still preprocesses C++ and requests compiler and linker plans. On a miss it links privately. Apple ld reports input and failed lookup paths through dependency info. For GNU BFD the driver checks the verbose search log against the dependency file. A newly available higher-priority candidate invalidates the result. A damaged record forces a real link. Unrecognized plans or incomplete dependency traces produce `bypass`. Errors from a real link still fail the build. The record is published before the executable so an interrupted publication with different executable bytes cannot yield a hit.

Use a trusted local cache and fixed SDK and tool installation. Tested on Apple Clang 21 with Apple ld and GCC 13 with GNU BFD supporting `--dependency-file`. Leave the switch off for other toolchains, wrappers with hidden inputs or mutable SDKs. Change `SLIME_TOOLCHAIN_ID` or use a new output directory after an implicit toolchain change. Keep inputs stable during a command.

### Reproduce the checks

```fish
python3 -B bench/v06/w7/link-check.py target/release/slime
python3 -B bench/v06/w7/host-check.py target/release/slime --reuse-link
node bench/v06/w7/application.mjs target/release/slime > target/application.jsonl
```

The [search and corruption checks](link-check.py) counted 12 actual links over 16 builds on [Mac](mac-link-check.json) and [Linux](linux-link-check.json). The [interruption test](host-check.py) stops the driver while a real link has a partial output. After recovery the old linker finishes late. The new executable and record must survive and the next build must hit on [Mac](mac-link-interruption.json) and [Linux](linux-link-interruption.json).

The [application runner](application.mjs) builds each valid revision directly, through the persistent path, then again without an edit. It compares executable SHA-256 and native behavior, checks unchanged modification time on the repeat, and requires a real link after each successful edit. Each API break must fail and preserve the executable. Both hosts matched all 24 earlier direct executable hashes for their platform. They agreed on behavior and all six expected breaks.

Median elapsed milliseconds from build start through the native probe, fresh → unchanged repeat. Each cell pools four valid revisions from one sequence. Direct runs first and includes the resource measurement wrapper. Repeats include both build commands and the probe. These are observations under load, without order balancing or tail estimates. They do not measure the speed of a changed build or isolate the benefit of skipping only the linker.

| Host and client | 1k | 10k | 50k |
|---|---:|---:|---:|
| [Mac](mac-application.jsonl) Importer | 1168 → 375 | 1179 → 411 | 1381 → 511 |
| Mac Lens | 1173 → 377 | 1221 → 431 | 1513 → 697 |
| [Linux](linux-application.jsonl) Importer | 2148 → 201 | 1957 → 286 | 2347 → 659 |
| Linux Lens | 1578 → 212 | 1348 → 253 | 1468 → 496 |

## Interrupted consumer builds

[Importer and Lens on Mac](mac-recovery.jsonl) and [the same clients on Linux](linux-recovery.jsonl) exercise both sides of the final executable replacement. Run as an ordinary user. Keep the same C++ toolchain for both runs.

```fish
node bench/v06/w7/application.mjs target/release/slime > target/reference.jsonl
node bench/v06/w7/application.mjs target/release/slime --interrupt > target/interrupted.jsonl
node bench/v06/w7/recovery-report.mjs target/reference.jsonl target/interrupted.jsonl
```

The interrupted run pins both source timestamps. At the private fault and its revert, it blocks library installation after the journal commits. A link attempt must reject the pending library and preserve the preceding executable. After library recovery the [test injector](interrupt-link.py) kills the Python driver immediately after a real file replacement. The private fault stops after the link record is installed and requires a new link. The revert stops after the executable is installed and requires a verified hit.

On each host the [report](recovery-report.mjs) matched all 24 executable hashes and probes to the uninterrupted reference across 1k, 10k and 50k cases. Six API breaks preserved the previous executable. All 12 interrupted sequences recovered, split evenly between relinks and hits. All 24 unchanged repeats passed. These runs include deliberate failures and retries. Keep them separate from latency estimates and from the [10,000-edit C fixture](../selection/native-campaign/README.md).

### Conflict during library recovery

Run these focused checks as an ordinary user. They use temporary projects and require a filesystem that enforces directory write permissions.

```fish
python3 -B bench/v06/w7/link-check.py target/debug/slime --publication
python3 -B bench/v06/selection/rust-publication.py target/debug/slime
```

The C++ check edits the public header while a replacement library is pending. Recovery must preserve the edit, and the host must refuse to relink while the preceding executable still runs. Restoring the header lets the build finish, reuse the client object, and link the new behavior. The Rust check also covers interruptions between individual file installations, conflicting destination edits and malformed journals.

New library journals record fingerprints of the preceding files, including permissions on Unix. Recovery checks them before replacing pending destinations. If an edit conflicts, restore the preceding file and its permissions or build in another output directory. Older journals retain their original recovery checks. These tests cover process interruption with cooperating readers. Direct readers that ignore the publication lock and pending journal can still see a partial installation.
