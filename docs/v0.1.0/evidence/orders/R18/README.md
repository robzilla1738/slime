# R18 verification and open limits

## Performance CI trigger review

An independent review at `7df93a8a` found that the ten-pair Linux job
ran for only four changed paths. Other compiler and runtime edits could
change the measured binaries without starting the comparison. The workflow
now runs on every pull request to and direct push on
`v0.1.0/integration`. The workflow passes `actionlint`.

```sh
actionlint .github/workflows/r18-performance.yml
```

## Linux ten-pair result and host-independent code generation

The [hosted ten-pair run at `7df93a8a`](https://github.com/robzilla1738/slime/actions/runs/52555948740)
used alternating audit and candidate builds on the same Ubuntu runner with
networking disabled during each trial. All ten candidate scaling ratios were
below 5 (median 4.400), and every per-sample 15%/25% guard passed. The
candidate also beat the same-host audit timing medians. Its frozen strict
verdict still failed three limits:

| Metric | Frozen | Candidate | Strict cap |
| --- | ---: | ---: | ---: |
| Dispatch check median | 15.34 ms | 17.175 ms | 15.647 ms |
| Shop check median | 21.01 ms | 26.6 ms | 21.4302 ms |
| Shop executable | 411,168 B | 416,200 B | 415,279.68 B |

The Shop size was sensitive to the host's available CPU count because the
automatic LLVM partition count used that count as its ceiling. On a local
four-CPU x86 Linux container, the same candidate compiler produced a
415,928-byte Shop binary with the default four units and a 414,584-byte
binary with eight explicit units. The source change fixes the automatic
partition ceiling at eight while limiting simultaneous object workers to
available CPUs. This makes partitioning repeatable across build hosts and
keeps small hosts bounded. The local size comparison is diagnostic; the
hosted fixed-source result follows.

The [ten-pair run on fixed compiler source `9b9a1b81`](https://github.com/robzilla1738/slime/actions/runs/52567035583)
completed both pinned compiler builds and all 20 alternating trials. Its
source SHA is `9b9a1b814ab4c9d182a21d68160911aea67a7d61`. The full
[sample record](results/hosted-9b9a1b81.json) includes every trial and
both verdicts; its SHA-256 is
`a3633d2e84b5078427ffd5fba04baaa62f5a975c226856412378ecb61ee79b70`.
The hosted log SHA-256 is
`96252fa9f57411c7e0cc010d2c0d773cb6c7ce2f78536a0faf2bd68e25079aa8`.

| Fixed-source measure | Observed | Result |
| --- | ---: | --- |
| Ownership scaling | 10/10 pass, median 4.458× | Under 5× |
| Per-sample 15%/25% guard | 10/10 pass | Green |
| Compiler binary | 34,673,472 B | Under frozen cap |
| Shop cache | 55,198 B | Under frozen cap |
| Shop executable | 414,872 B | Under 415,279.68 B cap |
| Dispatch check median | 16.67 ms | **Misses** 15.6468 ms cap |
| Shop check median | 25.205 ms | **Misses** 21.4302 ms cap |

The same-host audit check medians were 18.625 ms for Dispatch and 37.28 ms
for Shop. The candidate beat both; the paired-release verdict was empty.
The frozen strict verdict retained exactly the two check-latency misses.
They remain open without changing the 2% limit. The frozen baseline JSON
was introduced at `8684357a` alongside different Shop and Dispatch source
blobs from the current benchmark inputs (68 added/220 removed Shop lines
and 7 added/28 removed Dispatch lines through `cdc18ee3`). The older
pinned compiler also rejects the current Shop input with `E0409`, so the
frozen numbers cannot be reproduced against today's Shop source with
that compiler. This establishes a provenance mismatch; it does not
establish when or where the frozen timings were collected.

```sh
gh run view 52555948740 --log
gh run view 52567035583 --log > target/r18-hosted-9b9a1b81.log
shasum -a 256 target/r18-hosted-9b9a1b81.log \
  docs/v0.1.0/evidence/orders/R18/results/hosted-9b9a1b81.json
git diff --numstat 8684357a..cdc18ee3 -- \
  apps/slime_shop/server/main.slime apps/dispatch/server/dispatch.slime
git show 8684357a:apps/slime_shop/server/main.slime | shasum -a 256
git show 8684357a:apps/dispatch/server/dispatch.slime | shasum -a 256
shasum -a 256 apps/slime_shop/server/main.slime apps/dispatch/server/dispatch.slime
cargo test --offline --locked -p slime-cli --test issue6 \
  codegen_units_auto_and_explicit_work_without_llvm_split -- --exact
actionlint .github/workflows/r18-performance.yml
```

## Integration after R15 and R10

At `5c2a3153`, R18 merged the accepted R15 integration commit
`265c114e` and R10 integration commit `e6aa28da`. The shared LLVM
driver resolution keeps the source HTTP library lookup and R15's
packaged SDK guard. On that exact merge, nine guard/integrity unit tests,
the repeated-data control, six large-project cases, nineteen editor
identity cases, one single-file diagnostic case, and three highlighting
cases passed. Strict workspace Clippy across all targets passed; its
local log SHA-256 is
`cf38489f6f6ee519067558b4a40db1e6860a4d1ac6996402040cd8b9840bf91d`.

```sh
python3 -B tools/tests/test_r18.py
cargo test --offline --locked -p slime-cli --bin slime repeated_object_data
cargo test --offline --locked -p slime-cli --test large_projects
cargo test --offline --locked -p slime-db --test r18_check_once --test r18_highlight --test editor_identity
cargo clippy --offline --locked --workspace --all-targets -- -D warnings
```

The hosted Linux qualification for this merged source is recorded above.
The frozen size and timing guards remain in force.

The independent review then found a false red at an exact paired timing
boundary. Ten alternating audit samples at 16.24/16.26 ms have a 16.25 ms
median; candidate samples at 16.55/16.60 ms have a 16.575 ms median, exactly
the inclusive 2% limit. Binary float averaging produced
`16.575000000000003` and failed. The trial samples are recorded to two
decimal places, so the paired comparison now takes the median in decimal
arithmetic before converting the result for the existing guard. The
reviewer's new controls show the boundary passing, the next half-hundredth
failing, and the frozen reference still failing independently when it should.

```sh
python3 -B tools/tests/test_r18_paired_boundary.py
python3 -B tools/tests/test_r18.py
```

The original guard accepted missing Shop data and rejected exactly 113,022 bytes on a 98,280 byte baseline due to binary rounding. The control in a8f804c5 failed 22 assertions and lacked an everyday checker. On 3b4a952b all four tests pass, including the exact boundary and its one-byte negative control.

The everyday gate validates the archived audit, R02 inventory, frozen manifest, runner, and source files before and after execution. It checks exact stdout and exit status for every previously passing ID on VM, JIT and native. A skipped repair round yields null. Programs 01 through 16 are reconstructions. Original owner-authored programs remain unavailable.

The repeated-data test failed at 6f27fae5. On 54b18b25 it passed, as did all six large-project cases including the corrupted slot and single-package edit controls. The cache ledger counts a shared slot once under its group of dependencies.

Run these from the repository root.

```sh
python3 -B tools/tests/test_r18.py
cargo test --locked -p slime-cli --bin slime repeated_object_data
cargo test --locked -p slime-cli --test large_projects
cargo build --locked --release -p slime-cli
python3 -B tools/ci_everyday.py --slime target/release/slime
python3 -B tools/ci_everyday.py --slime target/release/slime --skip-fix
```

The Linux comparison uses the pinned qualification container and ten alternating pairs against 8a355dd6. Strict workspace Clippy passed including all targets with R06 and R09 on
the repaired driver at 5f85132c. The [release comparison](release.md)
records the stricter limits, repeated scaling checks and isolated Linux
size trials. The [X11 control](ladder.md) exercises the original live
window benchmark. Qualification still requires the combined measurements
and full gate.

## Cold builds and the first ten alternating Linux pairs

[Run 52528273920](https://github.com/robzilla1738/slime/actions/runs/52528273920)
compared 8a355dd6 with e68965e6. Its downloaded log SHA-256 was
`091c873972b56d87be5a893ada3e45bf4bf58fc06b7add602a12fc422a62d920`.
All ten samples per build gave the same byte counts. The original Shop
cache occupied 114,232 bytes, up 16.23% from 98,280. Its four units
contained 114,104 bytes of objects. The repaired cache used 46,123 bytes
for 114,040 bytes of objects. All four Linux units shared application,
runtime and std.http code. The ledger charges shared bytes once and
does not assign an entire unit to each symbol.

| Linux metric | Audited | Candidate |
| --- | ---: | ---: |
| Compiler bytes | 43,216,408 | 43,559,520 |
| Shop executable bytes | 456,272 | 460,376 |
| Dispatch executable bytes | 431,688 | 431,696 |
| Order service executable bytes | 759,752 | 751,568 |
| Shop check, median ms | 48.07 | 48.42 |
| Dispatch cold build, median ms | 1,615.20 | 1,655.21 |
| Ownership trials within 5× | 10/10 | 10/10 |

The overall run **failed**. Nine Shop checks exceeded the timing guard.
The first Dispatch build took 4,638.47 and 4,576.43 ms respectively.
Both included building the toolchain's Rust HTTP static library with LTO.
The normal CI prepares this before the performance comparison when it
builds Dispatch. Pair 6 also missed at 1,748.84 ms. The archived 5.27×
ownership miss remains an observed failure. A single noisy trial cannot
establish a cause. The initial workflow recorded pass counts only.
5df6b4ba prints each existing sample's ratio without changing the test.

## Focused Mac checks

M5 Max arm64, macOS 27.3.1, Rust/Cargo 1.100.1, LLVM/Clang/LLD 23.1.8,
Python 3.15.3 and Node 24.24.0. No timing qualification on the shared host.

The 54b18b25 release CLI SHA-256 was
`db386451777e1e843d19e4ddb1a67db570207e03e386571b375d3606e668bde9`.
The frozen exam retained 30/40 first answers and 31/40 after measuring
repairs. Skipping the repair round returned null. The Shop executable was
390,200 bytes, its cache 43,813 bytes. Seven guard tests passed after
7f60da92 rejected missing native units, metadata alone and zero-byte
caches on multi-unit targets. Hello legitimately has no cache.

| Failure | Repair | Observed test |
| --- | --- | --- |
| Editor keyword list exhausted a debug worker's stack at 06ef4b51 | 89a55e59 uses explicit pending boolean branches | Identifier and edit agree with a clean check. Mixed division control passes. |
| Nested reflection exhausted the same stack at e8dcba5c and intermittently after 9e177f6e | b2ad6a87 extracts aggregate and control-flow lowering from the recursive dispatcher | Twelve fresh serde databases plus an edited copy passed. No change to stack size. |
| Input.pressed, held and released lacked a type for shorthand keys | 90b1f917 resolves declared app keys only in the first Input argument | All builtin examples passed in 360.30 s. Bad keys still fail. Unavailable entry points retain E0315. |
| The independent review found unit operands for three different keys | d1fecdbb uses the same key lookup to emit their codes | Verified MIR contains 14, 3 and 6 respectively for KeyZ, Tab and Left. |

```sh
cargo test --locked -p slime-check --test r18_input_context --test t01_frontend -p slime-app --test t21_phase_a
cargo test --locked -p slime-cli --test builtins_table_verify
cargo test --locked -p slime-db --test r18_highlight -p slime-lower --test r18_short_circuit --test r18_input_lowering --test r18_alder
cargo test --locked -p slime-db --test r13_repo_attack -- --nocapture
cargo clippy --locked -p slime-lower -p slime-check --all-targets --no-deps -- -D warnings
```

| Local record | SHA-256 |
| --- | --- |
| Exam, measured | dbd6714ef633d553e6d5dcfa4d1db36acc5582245b15ef3b6e243dc092958031 |
| Exam, skipped | 388ffee74129cae3081e05150fb2ad00cd6a43890ed5f5406298859979f75701 |
| Mac metrics | f996da00ee496c21bd06446fbab5511d16b84e8cc134374f965cc6a816d6c025 |
| Boolean regression | 73c27829c11e7b6a18a61edc97fb91524cfa8ce4a3f7fd944aa3b768fe24efc3 |
| Repeated serde failure | 80eaedc86e8cbc1721e5b939b284afb52c891ca8b321a7b9d19bf0a690dd2839 |
| Repeated serde pass and lowering controls | 53654968b8475a2abea3162aa85be770aed2d66447faabc239601d2e4e6bd41d |
| Builtin examples | 17c871bf6301cdd7d7775f0dc2971b399496042f0ad4546c54808d9b48064397 |
| Erased operands | 752a1e0883aee5f14aff927832669f3419d8f3fe92bbdf58bd1b16722d88e185 |
| Repaired operands | a6f2a234ea15861a82f033e68f16d74fa976334ff02d9dac51b4445635e95846 |

## Single-file cost and diagnostics

For a single file `slime check` used the editor update pipeline and immediately
discarded all of its state. At a953d259 the command still uses the editor's
parser, HIR, checker, development MIR, GPU checks, verification, ordered
diagnostics, fix suggestions and import checks. It avoids incremental
fingerprints, navigation on clean files and future specialization tracking.
The editor and watch paths still build the full index.

```sh
cargo test --locked -p slime-db --test r18_check_once --test r18_highlight --test editor_identity
cargo clippy --locked -p slime-db --all-targets --no-deps -- -D warnings
cargo build --release --locked -p slime-cli --bin slime
target/release/slime check apps/slime_shop/server/main.slime
```

The 19 editor identity tests including 10,000 mixed edits, 18 paired
comparisons and three debug worker tests passed. The Shop entry checked
without warnings or errors. The locally built release CLI SHA-256 was
`25cc01e63c0861f3f70ce5a885053932cbdd9b93c942122b8e356f09d8ecfb13`.
The [independent review](review/single-file.md) adds 60 comparisons of
complete diagnostics including spans and suggestions.

| Local record | SHA-256 |
| --- | --- |
| Diagnostics and edits | 4c37e387786b7db7c3c148d9caa9e9301e19901effcd832c213d0b8c18de5e0d |
| Strict database lint | 78f1047068262dbfef1eca0213209bd7c7533486f512d31349b55a0ba484ec68 |

The full debug repository run at b2ad6a87 passed all 100,000 edits across
1,161 files, seed `0x123456789abcdef0`, with the default worker stack. It
took 391.13 s including comparisons with a clean database after each edit.
The local log SHA-256 was
`fa1adf77298980aca62f0dde1d09d57bbc69b9304eeba433c439a1ae7629dba6`.

## Combined local checks

At 524f751f on macOS arm64, strict workspace Clippy passed. The database
controls passed 10,000 mixed edits and 100,000 repository edits across 1,161
source files. Six large native project tests passed with one release code
generation unit. The frozen everyday gate retained 30 of 40 on the first run
and 31 after one repair. The original owner-authored set remains unavailable.
The local log SHA-256 values were
`dd8dbb775147cdf088462d21a7fef2061d63026dbdf4a96bb618245b826042a6`
and `e51f4e1a72d5904dfd66e2e0f36e0fd2daef3155e0e62e3263771631efe8a60b`.

At merged rehearsal 6037e7cf7245e718db3f3fa475b31b86fd53c780, the
macOS R15 SDK packed to 8,396,399 bytes and passed offline package examples,
Dispatch, rollback and second-project vendoring. The fixed-source Linux
size and timing result, including two open frozen limits, is recorded above.

## Candidate 8 and preliminary measurements for named imports

[Candidate 8 at 8cecbca3](https://github.com/robzilla1738/slime/actions/runs/52987505981/job/164061569188)
failed one frozen limit. Across ten alternating pairs on the Ubuntu 24.04
x86-64 runner, Shop check time had a median of 23.775 ms, 13.2% above the
21.01 ms reference. The allowed increase is 2%. The median of the paired
reference builds was 37.67 ms. All paired checks passed. The runner used
an AMD EPYC 9V45, Rust 1.100.1 and Clang 23.1.8.

```sh
gh run view 52987505981 --repo robzilla1738/slime --job 164061569188 --log |
  grep -E 'candidate shop check_ms|paired timing reference|frozen reference verdict|paired reference verdict'
```

[The named import change at 62852fc7](https://github.com/robzilla1738/slime/commit/62852fc716e4e25a36250ec5f35ecf75e86a4e58)
indexes bundled function body spans at build time. The resolver checks each
proposed omission against all methods and intrinsic helpers. It parses the
complete module when the proof fails, a diagnostic appears, or the importer
requests a glob. Package imports also return to the complete module when
a second distinct root appears. Original source bytes and spans remain
available for diagnostics.

The table shows **preliminary component measurements** on a shared Apple
M5 Max running macOS 27.3.1 and Rust 1.100.1. Each value is the median of
12 alternating pairs of fresh parses followed by declaration pruning in
the same release test process.

| Named imports | Full parse and prune | Indexed parse and prune |
|---|---:|---:|
| Shop `std.http` | 3,495,583 ns | 1,141,229 ns |
| Dispatch `std.utf8` | 1,236,708 ns | 348,833 ns |

At 10d4a6df the new test failed to compile because the indexed resolver was
absent. At 62852fc7 all 55 focused tests passed and focused Clippy passed
with warnings denied. Tests compare selected syntax and original source
spans with full parsing and exercise overloaded methods, private and public
globs, multi-module imports, malformed input followed by repair, feature
selection and target changes.

Run these commands from the 62852fc7 worktree.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked --offline -p slime-hir -p slime-pkg --test modules --test r18_import_bodies --test std_pruning --test std_prune_review_adversarial --test r18_check_skips_interfaces --test r18_std_second_root --test d06_multi_target_and_features --no-fail-fast
cargo clippy --locked --offline -p slime-hir -p slime-pkg --test r18_import_bodies --test r18_std_second_root --no-deps -- -D warnings
cargo test --release --locked --offline -p slime-hir --test r18_import_bodies -- --test-threads=1 --nocapture
```

The hosted end-to-end comparison remains open. The local trial excludes
process launch and other compiler stages. The original workloads, release
profile and limits still apply.

## Hosted end-to-end results after named import pruning

The [Candidate 9 run](https://github.com/robzilla1738/slime/actions/runs/52990782268/job/164072585681)
tested `1e5fb730cfd88acf96289f1d13180010ce933bad` against
`8a355dd6a4b15ddf00e624c189879a71a59dd175`. The workflow alternates
the first compiler in ten pairs with networking disabled during the
measurements. Compare times within one host. The size and cache columns
use the largest observed byte count, while timings use medians.

### Candidate 9 failed on Hello build time

Shop checked in 20.68 ms against the frozen 21.01 ms reference and the
paired 43.08 ms reference. All frozen release comparisons passed. Hello
built in 110.165 ms against the paired 107.26 ms (+2.7%, above 2%).
Pair index 5 also took 275.62 ms against the 138.39 ms reference, breaking
the separate per-run 15% guard. All ten ownership checks passed, with a
median ratio of 4.397 and maximum of 4.493 for 4× the input.

| Workload | Paired check (ms) | Candidate check (ms) | Paired build (ms) | Candidate build (ms) | Cache (B) | Binary (B) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Hello | 1.625 | 1.63 | 107.26 | 110.165 | 0 | 4,600 |
| Dispatch | 21.565 | 14.215 | 1,512.95 | 1,005.405 | 35,789 | 122,696 |
| Shop | 43.08 | 20.68 | 1,659.365 | 1,109.445 | 56,927 | 153,240 |
| Order service | 43.15 | 42.115 | 4,352.005 | 3,905.84 | 139,452 | 350,672 |

The compiler was 38,936,416 B against the frozen 40,722,312 B reference.
The [single-unit repair](https://github.com/robzilla1738/slime/pull/395)
defers compiler hashing and toolchain resolution until a native build
actually partitions the IR. The new test failed at `acfcea62` and passed
at `c12f71d1`. An independent test at `7d8d1bc0` checked a split build,
warm hits, an edit followed by a single-unit build, selective reuse and a
second warm repeat. The combined cache and package checks passed at
`0650ce9a`.

```sh
cargo test --locked --offline --no-fail-fast -p slime-cli \
  --test b02_reuse_soundness --test c7_review_units_lazy \
  --test b04_test_cache --test b04_compile_identity \
  --test c7_review_package_planning -- --test-threads=1
```


### Candidate 10 passed paired checks and missed two frozen targets

The [Candidate 10 run](https://github.com/robzilla1738/slime/actions/runs/52995161633/job/164087371755)
tested `64e8f34b7e6faf6ec5c0c06581b2a7fdfec4dad1` against the same
reference on an AMD EPYC 7763. Candidate 9 ran on an EPYC 9V74. All ten
pair comparisons passed, as did the paired aggregate and ten ownership
checks (median ratio 4.391381, maximum 4.471416). The compiler was
38,970,864 B.

| Workload | Paired check (ms) | Candidate check (ms) | Paired build (ms) | Candidate build (ms) | Cache (B) | Binary (B) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Hello | 1.975 | 1.985 | 122.05 | 110.98 | 0 | 4,600 |
| Dispatch | 27.3 | 18.29 | 2,000.54 | 1,348.17 | 35,789 | 122,696 |
| Shop | 52.815 | 26.125 | 2,190.56 | 1,493.605 | 56,927 | 153,240 |
| Order service | 53.715 | 52.71 | 5,846.25 | 5,215.175 | 139,452 | 350,672 |

The frozen Dispatch check was 15.34 ms (+19.2%) and Shop was 21.01 ms
(+24.3%). Both exceed the 2% allowance, so the workflow failed and R18
remains open. Both comparisons must pass on the same candidate.

The first two commands inspect the logs. The last starts a new measurement on the candidate branch.

```sh
gh run view 52990782268 --job 164072585681 --log
gh run view 52995161633 --job 164087371755 --log
gh workflow run r18-performance.yml --ref v0.1.0/candidate/10-check
```

## Linux comparison on Candidates 11 and 12

Both runs used Ubuntu x86-64 with four virtual CPUs, rustc 1.100.1,
Clang 23.1.8 and audit revision `8a355dd6a4b15ddf00e624c189879a71a59dd175`.
Each run alternated ten pairs with networking disabled. Both candidates
passed the ten individual checks and the paired comparison. They had
different host CPUs, so the difference between the two runs cannot be
attributed to a particular change.

| Result | [Candidate 11](https://github.com/robzilla1738/slime/actions/runs/53002657418/job/164112482252) | [Candidate 12](https://github.com/robzilla1738/slime/actions/runs/53004488812/job/164118717997) |
| --- | --- | --- |
| Revision | `8f0476a7015e894fef905fe89edb8263892976a0` | `9d9f13c78c0343b0dd1c409eeffdc1e24f88958f` |
| AMD EPYC model | 7763 | 9V74 |
| Ownership passes | 10/10 | 10/10 |
| Ownership ratio, median / peak | 4.370703 / 4.434096 | 4.4264105 / 4.522922 |
| Frozen comparison | Failed Dispatch (+19.0%) and Shop (+22.5%) | Passed every metric |
| Compiler bytes | 38,998,696 | 38,998,792 |
| Compiler SHA-256 | `0fa17a090c9a4ff3d9ca233a5c9d2219ee7f39f43b12fe07bfd8c0a7286a7a55` | `a4f5ad58d5eea57d3c22f72b7a6c1c5240d962f4bcffb669b2838bf002e27838` |
| Raw job log SHA-256 | `8a75e377d83d0c6de1860c91456dd8eec04b01c02b25f44a652d1a8cc1080be1` | `bf834bfbffc19903733bf3e978f1f782dbb0773ff12cc365e6c3f6c14a97a013` |

Times are medians in milliseconds. Each pair of times lists the audit and
candidate on that host, in that order. Maximum candidate sizes were the
same in both jobs.

| Workload | Check 11 | Build 11 | Check 12 | Build 12 | Cache (B) | Binary (B) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Hello | 2.085 / 2.055 | 132.715 / 120.785 | 1.600 / 1.605 | 102.115 / 93.680 | 0 | 4,600 |
| Dispatch | 28.905 / 18.255 | 2,085.680 / 1,386.780 | 21.220 / 12.965 | 1,492.895 / 978.145 | 35,789 | 122,696 |
| Shop | 56.270 / 25.740 | 2,279.010 / 1,543.100 | 41.995 / 18.265 | 1,631.450 / 1,086.220 | 56,927 | 153,240 |
| Order service | 56.330 / 53.685 | 6,082.750 / 5,500.715 | 42.255 / 39.035 | 4,260.890 / 3,798.140 | 139,452 | 350,672 |

The audit reproduced Shop cache growth from 98,280 to 113,208 bytes
(+15.2%, limit 15%). Both candidates used 56,927 bytes. The frozen
Dispatch and Shop check references remain 15.34 and 21.01 ms. The
release comparison still permits 2% time and 1% size growth. Candidate 12
passed this workflow. Independent review and complete qualification of
the revision proposed for integration are still required.

Inspect both runs and reproduce the hashes while the logs are available.

```sh
gh run view 53002657418 --job 164112482252 --log
gh run view 53004488812 --job 164118717997 --log
gh api repos/robzilla1738/slime/actions/jobs/164112482252/logs --allow-escape-sequences | shasum -a 256
gh api repos/robzilla1738/slime/actions/jobs/164118717997/logs --allow-escape-sequences | shasum -a 256
```

## Candidates 13 and 14 on Linux

[Candidate 14](https://github.com/robzilla1738/slime/actions/runs/53010905431/job/164140207574)
passed the frozen and paired limits.
[Candidate 13](https://github.com/robzilla1738/slime/actions/runs/53007167812/job/164127657045)
passed the paired limits and missed two frozen checks. The CPU models
differed between hosts. Use each run's paired results to compare with
the audit and retain both frozen verdicts. Both jobs used rustc 1.100.1
and Ubuntu Clang 23.1.8.

| Metric | Candidate 13 | Candidate 14 |
| --- | --- | --- |
| Commit | `a076a1efc54cbc8beffeb595359ca6f4b95d16f1` | `cb9873aea6c90ad4df6caf8625637e6858e5e5f0` |
| Intel Xeon | Platinum 8370C | 6975P-C |
| Per-trial checks | 10/10 | 10/10 |
| Ownership ratio, median / peak | 4.2909525 / 4.474645 | 4.469777 / 4.509272 |
| Compiler bytes | 39,005,104 | 38,996,592 |
| Compiler SHA-256 | `664a3145c82527f76a425c82cd99bf862d59ba2b0e275135890eebe2aa6005c3` | `53e853e00f4c72b777d7e1db146b67df07a37682382f757887ca9763bc4f2105` |
| Job log SHA-256 | `17dd2da6cc2357e2c2e7f69ebff2ffcef03badbf015f8c5baeabdbb85de59a35` | `c571a6fd4f101a387c5309157cef3d8500ac331e74e0f8839284adb76fb2cbb4` |

Each timing cell shows the audit and candidate medians in milliseconds,
in that order. Both candidates produced the same maximum workload sizes.

| Workload | Check 13 | Build 13 | Check 14 | Build 14 | Cache (B) | Binary (B) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Hello | 1.810 / 1.690 | 117.165 / 104.735 | 1.315 / 1.330 | 90.975 / 83.370 | 0 | 4,600 |
| Dispatch | 26.840 / 16.225 | 1,861.855 / 1,233.470 | 19.360 / 11.370 | 1,391.080 / 905.350 | 35,789 | 122,696 |
| Shop | 53.300 / 22.810 | 2,035.135 / 1,377.305 | 39.675 / 15.720 | 1,507.010 / 1,004.665 | 56,927 | 153,240 |
| Order service | 54.070 / 49.320 | 5,588.975 / 5,053.940 | 38.940 / 34.735 | 4,083.460 / 3,650.555 | 139,452 | 350,672 |

The frozen misses were Dispatch (+5.8%) and Shop (+8.6%) against 15.34 ms
and 21.01 ms. The release guard still limits time growth to 2% and size
growth to 1%. Repeat qualification on the revision proposed for promotion.

Reproduce the measurements and hashes while GitHub retains these jobs.

```sh
python3 - <<'PY'
import hashlib, json, re, statistics, subprocess
for job in [164127657045, 164140207574]:
    raw = subprocess.check_output(["gh", "api", f"repos/robzilla1738/slime/actions/jobs/{job}/logs", "--allow-escape-sequences"])
    log = raw.decode("utf-8-sig", "replace")
    print(job, hashlib.sha256(raw).hexdigest())
    rows = re.findall(r"\dZ (\d) candidate (\{[^\n]+\})", log)
    assert sorted(n for n, _ in rows) == list("0123456789")
    ratios = [json.loads(data)["ratio"] for _, data in rows]
    assert len(re.findall(r"\dZ candidate \d \[\]", log)) == 10
    print("ownership", statistics.median(ratios), max(ratios))
    for line in log.splitlines():
        if re.search(r"\dZ (?:release limits|paired timing reference|(?:paired|frozen) reference verdict|[a-f0-9]{64}  target/release/slime)", line):
            print(line)
PY
```
