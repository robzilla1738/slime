# Linux x86-64 development checks

See the [checked conversion follow-up](checked-casts/) for the second three-way run and the same-host compiler comparison.

The [environment](host.txt) was a temporary Ubuntu 24.04 Boat sandbox with eight AMD EPYC vCPUs, 16 GB of memory, Rust 1.100.1 and LLVM/LLD 23.1.8. The runner received the compiler sources, runtime, embedded guide and selected fixtures. No credentials were required by the build. The sandbox's base Rust was too old for Cranelift, so this build used the same compiler version as the Mac. Local packages supplied the versioned `wasm-ld-23` and `ld.lld-23` launchers that Ubuntu Clang expects.

Run the following at the repository root, one workload at a time, with LLVM 23 and the versioned linker names available on PATH.

```fish
cargo build --release --locked -p slime-cli
set -l bin (realpath target/release/slime)
python3 -B bench/v06/replay/scalars.py $bin
python3 -B bench/v06/diff/run.py $bin
node bench/v06/test-plan.mjs $bin
node bench/v06/task-progress.mjs $bin
python3 -B bench/v06/diff/measure.py $bin
node bench/v06/check-watch.mjs $bin 1000 100
node bench/v06/watch.mjs $bin 1000 100 --trace
node bench/v06/layout/run.mjs $bin x86-64-v3
node bench/v06/w7/run.mjs $bin
node bench/v06/f100/run.mjs $bin
```

## Fresh processes and resident commands

| Measurement | Observations | Median | p95 | Maximum |
|---|---:|---:|---:|---:|
| [Shop comparison](shop.jsonl) | 100 | 95.94 ms | 114.97 ms | 130.72 ms |
| [Comment save through diagnostics](check.jsonl) | 101 | 10.13 ms | 15.35 ms | 17.47 ms |
| [Private edit through diagnostics](check.jsonl) | 100 | 9.52 ms | 10.56 ms | 23.21 ms |
| [Private edit through last verdict](watch.jsonl) | 100 | 53.28 ms | 61.39 ms | 95.89 ms |

Shop ran in fresh processes on the same three requests and matched the Mac on all input identities. The [ten replay tests](replay.jsonl) also matched their Mac source digests. Each editor stratum is a single alternating sequence on the pinned [F100 fixture](../f100/). These timings describe one host and do not quantify variation between machines or independent work sessions.

The initial diagnostic run took 1,797.76 ms. One signature break affected 25 callers and took 883.45 ms. The 18-file repair took 2,971.82 ms. One cold resident test startup took 1,949.83 ms. Each subsequent private edit executed one test and reused 999. The watcher also checked broader invalidation, including a same-length embedded asset edit. The 100 edits are a short latency run, separate from the earlier Mac soak.

## Memory measurement

The [first particle layout run](layout.jsonl) compared all 1,779,360 field words and timed 30 alternating pairs. The ratio of columns time to table time was 0.854. The Linux `getrusage` reading was 25,190,400 bytes for both medians. This counter can inherit a pre-exec high-water mark. Do not infer equal memory use. The follow-up records both this counter and the current image's `VmHWM` from `/proc/self/status` after the timed region. These are OS memory estimates, not exact allocation accounting.

In the [repeat](layout2.jsonl), all 1,779,360 words agreed again. The time ratio was 0.862. Median VmHWM fell from 5,373,952 bytes for the table to 3,801,088 for columns. The inherited measurement stayed at 25,403,392 for both. The [F100 run](f100.jsonl) verified all 17 revisions including 16 transitions.

## Three-way native comparison

The [manifest](three-way/manifest.json), [summary](three-way/summary.json) and [chronological observations](three-way/trials.jsonl.gz) cover one virtual machine, 30 balanced blocks and public inputs. The Git ID belongs to a temporary benchmark source snapshot on the VM. It cannot identify a Slime release. The manifest pins the development compiler by digest. This build predates the asset measurement command. Blood was 0.0.22. The CPU target was x86-64-v3.

With the three tools on PATH, supply a fresh working directory outside the repository as $b.

```fish
node bench/v03/run_3way.mjs --slime-bin (which slime) --blood-bin (which blood) --blood-db-root "$b/db" --target-cpu x86-64-v3 --blocks 30 --warmup 2 --out-dir "$b/out"
```

Each cell divides Slime time by comparator time. Lower is better. See the summary for confidence intervals, additional baselines and distributions.

| Operation | Rust | Blood |
|---|---:|---:|
| Combined particle work, 100k × 40, scalar SoA peers | 0.2964 | 1.3135 |
| Update alone, same inputs | 0.1277 | 0.9459 |
| Remove all 50k rows, scalar | 0.7315 | 2.0701 |
| Remove all 50k rows, handles | 0.2590 | 0.3270 |
| Remove alternating rows, scalar | 1.1326 | 2.7959 |
| Remove alternating rows, handles | 0.6435 | 0.7890 |
| Parse and decide, balanced orders | 1.0601 | 1.0226 |
| DSP, 128 frames | 1.0359 | 1.0447 |

The 95% Slime/Blood interval runs from 1.2548 to 1.3762 for combined particles and 0.8925 to 1.0040 for updates alone. Profile the work outside the update loop first. Removing handle maintenance would change semantics, so compare handle implementations separately. DSP intervals include parity against both peers. The particle Wasm binary measured 6,462 bytes raw and 2,275 gzip against Blood's 32,029 and 10,079. These kernel sizes exclude application hosts.

## December 26 integration

The [Linux build](sizes.json) matched the [Mac build](../showcase/apple-m5-max-sizes.json) across 19 files in seven applications. The separate release build of `order_policy.wasm` matched byte for byte at SHA-256 `60742d3effbe2c7bec11d5ace787986f7d0574549dd1402ee314885fca1b89af`. These checks cover application artifacts. The host compilers and extracted archives have different machine code.

On this Linux build the [isolated installation](../conformance/linux-verified-install.log.txt), [generated source campaign](../conformance/linux-integrated.log.txt), [replay cases](../replay/#integrated-reruns), [mixed edits](../selection/), strict Clippy and the embedded-input database test passed. The selected CLI suites ran 18 tests covering asset sizes and packaging, assertion helpers, task traps, behavior comparison and v0.2 end-to-end cases. These are development checks. The frozen comparison above used earlier executables.

## Full workspace after the portability fixes

The [Linux inventory](../conformance/linux-workspace.txt) includes 804 passing tests, ten ignored benchmark cases and no filters. The sandbox used the matching Clang 23 compiler runtime package for AddressSanitizer. Every original sanitizer flag remained enabled. The [report](../../../docs/v0.6-report.md#local-verification) describes the portability bugs and the two build profiles. The Linux VM was stopped after the logs were retrieved.
