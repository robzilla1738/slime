# Native customers through 10,000 edits

The question is whether a previously compiled C client can keep calling the right code after package edits, failed builds and interrupted installation. Each compiler sees the same four histories. Each history starts with a fresh baseline followed by 2,500 edits. All input timestamps stay fixed.

## What counts as a match

[The generator](../edits.mjs) supplies sources, assets, dependencies and the expected failing test names. [The native driver](../native-edits.mjs) preserves the original tests and adds Slime functions for their setup and final assertions. Two C exports return bit sets for present and failing cases. This projection is specific to these single-assertion fixtures. The C interface stays fixed even when a Slime dependency breaks.

For each valid revision the driver builds a fresh release library with a separate cache, compiles a fresh C client and runs it. It then links the **original** C object against the persistent library built with `--reuse`. Both executions must match the independent expected bit sets, including deletions, renames, failures and the empty suite. The header, archive, object and public receipt must match the clean files byte for byte. An extra unchanged build must hit and preserve those files. That extra build is excluded from the edit and recovery counts.

The driver compares full diagnostic arrays for invalid revisions and verifies that all four previous files survive. Five times per 25 edits it makes the destination read-only during installation. The first attempt must fail with a pending journal and leave the previous files intact. A retry must finish installation, clear the journal and pass the same clean comparison. The retry can save a second compilation. The first attempt already paid for one.

## Four compiler builds per host

| Build | Change | Reused after interrupted installation | Reused after source relocation |
| --- | --- | ---: | ---: |
| Control | Deterministic archive members | 0 | 0 |
| Journal | Save the reuse record at publication commit | 2,000 | 0 |
| LLVM | Also check complete LLVM output after a MIR change | 2,000 | 400 |
| Overlap | Resolve the archiver while hashing the compiler on Mac | 2,000 | 400 |

The first three builds on [Mac](mac.json) and [Linux](linux.json), and the fourth on [Mac](overlap/mac.json) and [Linux](overlap/linux.json), include compiler and driver hashes. The archive uses the filename component `current` for the third build. The fourth run lives in `overlap/` and uses the same gate. Each run covers 8,001 distinct input sets, 8,804 valid builds including four baselines, and 1,200 rejected edits. The valid builds expose 6,800 failing cases across 5,600 revisions. These are planted failures. Missing any one fails the run.

The verifier compares the complete archive digest stream across all four builds on each host. Across hosts it compares outcomes, including source identities, test membership, failures and diagnostics. Machine code is architecture-specific. An unchanged archive on a miss means the build produced the same bytes as its last valid predecessor. That observation alone cannot establish equivalence before compiling. For example, different LLVM programs can optimize to identical machine code.

| Rebuilds yielding the previous archive | Control | Journal | LLVM | Overlap |
| --- | ---: | ---: | ---: | ---: |
| Apple ARM64 | 530 | 530 | 130 | 130 |
| Linux x86-64 | 670 | 607 | 207 | 207 |

The remaining cases include changes to trait implementations and specializations on both hosts. Linux also produced identical archives on some callback edits. These counts compare each successful decision with the previous valid revision. A retry that reuses a different, newly prepared archive is absent from this table.

These parallel runs measure correctness and avoided work. They give no uncontended latency estimate. The [W7 application run](../../w7/README.md#interrupted-consumer-builds) separately covers real C++ API changes and interrupted final links.

## Reproduce

Run the archived comparison from the repository root with Node 22.13 or newer.

```fish
node bench/v06/selection/native-campaign/verify.mjs
node bench/v06/selection/native-campaign/controls.mjs
```

The [negative controls](controls.mjs) first accept the two untouched inputs, then require rejection of 13 changes. These include a missing failure, a stale executable and a diagnostic digest replaced on every visit to the same revision. The release check pins the outcome stream from the deterministic archive control independently of host agreement.

For a new current compiler run, use an ordinary user who cannot write through read-only directory permissions. The driver requires Clang, a C11 compiler and an archiver. It retains temporary outputs. Run the four seeds in order or in separate workers.

```fish
set out (mktemp -d)
for seed in 0 100 200 300
    node bench/v06/selection/native-edits.mjs target/release/slime 2500 $seed > $out/$seed.jsonl
    or break
end
node bench/v06/selection/native-report.mjs $out/{0,100,200,300}.jsonl
```

[The report](../native-report.mjs) regenerates the edits and checks decisions, repeated observations and footer counts. Its historical modes `--before-recovery` and `--before-ir` describe the two earlier binaries. The archived verifier applies the matching mode to each set of compressed logs.

Additional records cover [Mac reuse](mac-reuse.json), [Linux reuse](linux-reuse.json), [Mac publication](mac-publish.json), [Linux publication](linux-publish.json) and focused CLI suites on [Mac](mac-tests.txt) and [Linux](linux-tests.txt). The verifier also checks the executable, concurrent target and target switch reports against their driver and compiler identities.


## Studio writers

```fish
python3 -B bench/v06/selection/studio-writers.py target/release/slime
```

[The Studio runner](../studio-writers.py) copies the complete core into seven separate package trees. Each gets a different particle swirl coefficient and an exported revision probe. All seven clean builds must have distinct LLVM, WGSL, HLSL, Metal and SPIR-V outputs within each format. The native, web and audio worklet builds emit 10, 12 and 13 public files respectively.

The archiver pauses with a partial private archive and the writer lock held. The web or worklet build must finish preparing its own files without changing the public tree. Two trials finish the archive first. In the third, the native driver dies and its child writes through the old file descriptor after the browser build publishes. The test checks the exact final file set against fresh builds after each race and after the late write.

Both [Mac](mac-studio-writers.json) and [Linux](linux-studio-writers.json) preserved the correct C and Wasm revisions, including the prior native revision when the driver died. Web repeats hit. Overwritten shared shaders and LLVM forced native misses before exact repeats hit. The two browser revisions each matched clean DSP and scene state and 229,376 audio samples through generated bindings. Worklet checks here cover bytes and the Wasm revision. [Processor playback](../README.md#wasm-backend-reuse) is tested separately.

The final writer owns common filenames. A directory containing outputs of several targets is unsuitable as a distribution bundle. Use separate output trees to retain complete products simultaneously. These checks cover publication order and recovery under the lock. They do not promise atomic multi-file snapshots to readers ignoring the lock.


## Paired CLI timings

The [Apple M5 Max run](mac-latency.json) measured a small generic function with an embedded asset. Each of 30 trials exercised three modes in the same working directory with separate outputs and caches. Each of the six mode orders ran five times. The four stages were a first build, an inserted source comment, an exact repeat and a one-byte asset change with timestamps held fixed. All modes had to agree on the header, LLVM, object, archive and receipt at every stage. The asset change had to change the archive.

Median process time in milliseconds includes starting the CLI and waiting for it to exit. Source writes, output comparisons and consumer linking are outside this interval. In this first comparison, current means the LLVM build before overlapping the tool checks. Fresh uses that compiler without reuse. Journal and current use `--reuse`. The final column takes the median of within-trial differences, so it can differ from subtracting column medians.

| Stage | Fresh | Journal | Current | Current minus journal, paired |
| --- | ---: | ---: | ---: | ---: |
| First build | 104.39 | 123.33 | 123.75 | −0.05 |
| Source moved | 103.17 | 125.21 | 63.27 | −61.78 |
| Unchanged repeat | 102.95 | 30.37 | 29.45 | −1.05 |
| Asset changed | 103.75 | 123.17 | 123.88 | −1.01 |

Source moves improved in all 30 pairs. First builds and changed assets still cost about 20 ms more with reuse enabled than fresh builds on this fixture. Keep reuse opt-in. These observations cover one machine and one library. They give no tail estimate or application-wide speed claim.

```fish
set suite bench/v06/selection/native-campaign
python3 -B $suite/latency.py --report $suite/mac-latency.json
# To collect a new comparison, supply the journal and current binaries in that order.
python3 -B $suite/latency.py target/w7-recovery/recovery/release/slime target/w7-recovery/ir/release/slime 5 > target/paired.json
python3 -B $suite/latency.py --report target/paired.json
```

The historical executable paths above are local build outputs. The archived measurements include both digests. A workspace release build from the same source embeds different Cranelift build paths. Its separate Mac run passed 44 reuse checks, eight journal states and the 24 W7 executable comparisons. Keep that build distinct from the measured binary.


## Overlapping tool verification

On macOS the driver starts a scoped worker to fingerprint the archiver, including Apple's selected developer tool when the path is a dispatcher. The calling thread hashes the compiler, environment and Clang. Both checks must finish before lookup. Failure to start the worker or verify either input disables reuse for that invocation. Other hosts perform both checks serially. The archiver contributes a separate digest to the native key. Prior records require a fresh build.

The [direct comparison](overlap/archiver.json) ran the two LLVM-aware compilers on the same four stages, alternating first position for 30 pairs on the M5 Max. All 240 builds had to agree with their paired control on five files and the expected reuse decision. Wall times in milliseconds include CLI startup. A negative paired change means less waiting.

| Stage | Serial median | Overlap median | Median paired change | Faster pairs |
| --- | ---: | ---: | ---: | ---: |
| First build | 122.93 | 114.96 | −7.41 | 30/30 |
| Source moved | 62.48 | 55.47 | −6.91 | 30/30 |
| Unchanged repeat | 29.67 | 23.01 | −6.60 | 30/30 |
| Asset changed | 123.34 | 115.31 | −7.60 | 29/30 |

The [separate three-mode run](overlap/latency.json) includes the ordinary fresh command. With the latest compiler a first build still took 113.99 ms with reuse versus 102.57 ms fresh. An asset change took 115.67 ms versus 103.08 ms. The extra checks are still a cost on misses. These measurements describe one small C library on one machine. They do not measure total CPU use, peak memory, or end-to-end application latency.

```fish
set suite bench/v06/selection/native-campaign
python3 -B $suite/archiver.py --report $suite/overlap/archiver.json
python3 -B $suite/latency.py --report $suite/overlap/latency.json
# New paired run with a saved serial compiler and the workspace release build.
python3 -B $suite/archiver.py target/w7-recovery/ir/release/slime target/release/slime > target/paired-ar.json
```

The full rerun includes interrupted C++ applications on [Mac](overlap/mac-recovery.jsonl) and [Linux](overlap/linux-recovery.jsonl). The verifier compares their executable digests and verdicts to the original uninterrupted references. It also checks all six focused reports for each fourth build against its predecessor, allowing only the compiler identity to change.

## Changing public layouts

The [layout driver](../layout-edits.mjs) keeps the original edit schedule and adds a public record passed by mutable pointer. Every main-source edit rotates between two 8-byte layouts with reversed field order and a 12-byte layout with an extra field. Dependency and asset edits leave the public record alone. The original reflected type still changes independently. The [fixed-interface campaign](../native-edits.mjs) continues to test every original assertion.

For each valid build, [C](../layout-customer.mjs) compiles against the generated header. [Rust](../rust-customer.rs) declares its own record, checks sizes, offsets and alignment at compile time and links without importing the header. The clean side compiles each client afresh. The persistent side uses the reported header digest to select among previously compiled callers, checks their object hashes, and links against the current archive. Neither caller may use a layout that disagrees with the edited source. Both report the computed price, number of fields in the private record, a weighted sum of the public fields and the embedded zone byte. An early trial only read the zone in Slime tests, which a release library can omit. Reading it through the public API now makes an asset edit observable by every caller.

The [first smoke run](mac-layout-smoke.jsonl.gz) and the [repeat after Rust publication changes](mac-rust-layout-smoke.jsonl.gz) matched on every row after the compiler identity. Each included 25 edits plus startup, 23 valid builds, 16 changes to the installed layout, three matching diagnostic revisions and five interrupted installations. Each valid revision checked four client executions and an unchanged repeat. The [fixed-interface check](mac-rust-native-smoke.jsonl.gz) also passed on the later compiler. These recordings are from macOS ARM64. The fresh and retained clients use the same local system linker.

The [full Mac result](mac-layout.json) on the first compiler covers all 10,000 edits across [seed 0](mac-layout-0.jsonl.gz), [100](mac-layout-100.jsonl.gz), [200](mac-layout-200.jsonl.gz) and [300](mac-layout-300.jsonl.gz). There were 6,400 changes to the installed layout. Across 8,804 linked revisions including four baselines, all 35,216 client executions agreed. Diagnostics matched for 1,200 rejected edits. All 2,000 interrupted publications recovered. The validator counted 8,404 distinct inputs and 2,406 distinct archives. Replaying the compressed files reproduced the report byte for byte. The [later build](../../conformance/mac-alias.json) repeated the 25-edit check and rejected all seven corruptions. Linux and a full run on a single release candidate remain open.

The [validator](../layout-report.mjs) regenerates the fixture and derives the four results from edit kind and seed. [Negative controls](../check-layout-report.mjs) reject a stale field offset, a stale asset in all four observations, a repeated header across two layouts, an incorrect cache hit, a missing interruption, a changed error and a duplicated client object.

```fish
set suite bench/v06/selection
node $suite/native-campaign/verify-layout.mjs
node $suite/check-layout-report.mjs
node $suite/check-layout-report.mjs $suite/native-campaign/mac-rust-layout-smoke.jsonl.gz
node $suite/layout-edits.mjs target/release/slime 25 > target/layout.jsonl
node $suite/layout-report.mjs --smoke target/layout.jsonl
```

For full qualification, the manual CI workflow runs four independent histories with 2,500 edits each, starting at seeds 0, 100, 200 and 300. The report requires all four logs in that order. Do not infer a full pass from the shorter regression.

## Cargo publication and recovery

The [Rust recovery driver](../rust-publication.py) checks every installation boundary on first publication and replacement, including the nested source directory. It forces the compiler tool to fail on recovery so a successful recompilation cannot conceal a bad journal. The [Mac result](mac-rust-publication.json) also covers malformed journals, protected user files, upgrades from generated crates without the new ownership markers and refusal to overwrite a Rust library with a same-name C library. The [native publication checks](mac-rust-native-publication.json) and [existing cache checks](mac-rust-native-reuse.json) ran against the same compiler.

The [Cargo test](../../../../crates/slime-cli/tests/rust_reuse.rs) checks API changes and behavior-only updates through a safe consumer, including a return to the last good source after a rejected edit. It keeps open file handles to check that unchanged files keep their original identities and timestamps. Damage to the installed archive, wrapper or receipt must be repaired even when the byte length stays the same. The [paired benchmark](../rust-build.py) builds the demo crate and runs the same consumer after every revision. See [the development report](../../../../docs/v0.6-report.md#native-libraries-for-c-and-rust) for timings.
