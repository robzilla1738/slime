# Extracted preview checks on two development hosts

On December 26, 2026 the Mac ARM64 and Linux x86-64 builds used the same [996 input file digests](source.sha256). The compiler reported 0.5.0. Each build produced a stripped archive with a 15 MiB limit, verified its checksums and ran the extracted CLI outside the checkout with a temporary home and cache. The test drivers used repository fixtures and host tools, including LLVM 23.1.8, Rust 1.100.1, Node, Chrome and a C++ compiler. Chrome used its own temporary profile. This run did not exercise the separate offline kit or package-manager installers.

| Observation | [Mac](mac.log.txt) | [Linux](linux.log.txt) |
|---|---:|---:|
| Archive bytes | 9,288,040 | 10,943,972 |
| Particle Wasm bytes | 338 | 338 |
| Chrome audio blocks / commands | 38 / 5 | 38 / 5 |
| Maximum measured audio error | 0.00000377 | 0.00000377 |
| W7 linked Lens consumers | 3 | 3 |
| Mixed-edition checks / mapped warnings | 10 / 12 | 10 / 12 |
| [Additional warning checks](../edition-warnings.mjs) on the build binary | [17](mac-warnings.json) | [17](linux-warnings.json) |
| F100 incremental edits | [42 of 42](mac-repairs.jsonl.gz) | [42 of 42](linux-repairs.jsonl.gz) |
| Total time for 42 saves, excluding startup | 510.26 ms | 501.56 ms |
| Replay repairs / rejected alternatives | [55 / 110](mac/) | [55 / 110](linux/) |

Both installed compilers passed the two-test workflow. A comment preserved two predicted verdicts. Changing the helper invalidated its dependent test and exposed one failure. Observation mode still executed both. The W7 run covered Lens with 1,000 added lines and rejected the stale native consumer at the private fault. It does not measure the W7 10k latency gate.

A direct return of 999 after an underflow produced `no_longer_traps` without an expectation and `still_broken` under the frozen rule. A guarded subtraction passed. Changing both the implementation and the helper computing the expected value failed the original assertion. The price field serialized as 1.25 on VM, JIT and native. Both hosts built the CLAP plugin and ran the C host checks. The additional official Mac validator reported 35 passes, nine skips and zero failures. These runs do not cover physical audio, DAWs, GPU execution or endurance.

The larger F100 and replay campaigns used the pre-strip compiler identified by each log's `build_sha256`. Each watcher matched fresh checks on 23 distinct source states and all 570 ordered diagnostics. Each replay campaign matched the historical reference across seven domains. Times represent a mixed migration on shared machines. They do not establish the comment and leaf edit deadlines.

## Recheck

From the repository root, verify the recorded results with Python 3.11+ and Node 24+. The first command checks both logs, reconstructs the expected F100 diagnostics, compares all replay rows with reviewed captures and matches compiler identities across runs. It checks the recorded source manifest digest. It does not rebuild the historical binaries.

```fish
python3 -B bench/v06/conformance/verify_preview.py
bash tools/dist/package_toolchain.sh --verify-preview
node bench/v06/conformance/edition-warnings.mjs target/release/slime
node bench/v06/watch-repairs.mjs target/release/slime 1000 3
python3 -B bench/v06/replay/qualify.py target/release/slime
```

A later change to constant lookup for edition warnings and a change to toolchain path priority postdate this snapshot. Keep the historical identities separate from subsequent builds.

## Version reset on macOS

The [0.0.6 package log](mac-0.0.6.log.txt) records a separate ARM64 preview. Its archive measured 9,311,611 bytes. The extracted compiler passed the compute, test selection, edition, replay, W7 and audio checks. The CLAP validator skipped nine cases. The Linux results above belong to the older build. The separate [Lens SDK checks](../../w8/) cover the updated runtime and lockfile on both hosts.

### Saving through the editor

Run `node bench/v06/editor-save.mjs target/release/slime 1000 6` from the repository root. This starts the editor HTTP service and a separate offline CLI watcher on the same temporary F100 workspace. Each timed edit includes both the save response and the decoded diagnostics. Each run compares the watcher against fresh checks and exercises stale-save rejection. The driver records one idle interval after an identical save and checks the generation count across all six rounds.

| Observation | [0.5.0 control](mac-editor-control.jsonl.gz) | [0.0.6 candidate](mac-editor-candidate.jsonl.gz) |
|---|---:|---:|
| Polls on the six edits following identical saves | 6 | 0 |
| Changed saves confirmed by a notification | 18/24 | 24/24 |
| Comment p50 / p95, ms | 32.80 / 38.67 | 35.62 / 43.68 |
| Private edit p50 / p95, ms | 38.23 / 319.19 | 50.57 / 108.84 |

Both runs verified 25 generations including startup. The candidate matches the package log's pre-strip compiler hash. Its watcher reattaches when the file is replaced, even if the replacement has identical bytes. A separate regression checks that an in-place edit to the new file wakes the watcher.

The control ran first. With 12 samples per category, p95 is the maximum. Both medians and comment p95 rose. Private edit p95 improved, but both categories missed their deadlines. These small runs test the wakeup fix. They cannot establish an overall speedup or substitute for the existing in-place workload, full editor integration or two-host qualification.

### Consecutive replacements

The editor keeps one descriptor for its last published file, revalidates the path and access, and rereads the contents at offset zero. Saving still stages, flushes and atomically replaces the file, including identical saves. The [save tests](../../../../apps/slime_editor/save.test.mjs) cover same-length changes to a published file and changes to the bytes or permissions of the staging inode.

An identical save followed immediately by a changed save exposed a second subscription race. The watcher could subscribe to the first replacement and read the second. The subsequent repair then waited for polling. The [watcher](../../../../crates/slime-cli/src/source_watch.rs) now renews the subscription after settling, before checking the candidate bytes. Its bounded descriptor cache also renews replaced entries and verifies their identity after reads.

Run `node bench/v06/editor-save.mjs target/release/slime 1000 20`. These Mac ARM64 runs each checked 100 saves, 20 identical writes and one stale conflict. Each observed all 80 changed saves incrementally. The repeat adds wakeup and incremental totals to the driver summary.

| F100 observation | [Race](mac-editor-race.jsonl.gz) | [Renewal](mac-editor-renewal.jsonl.gz) | [Repeat](mac-editor-repeat.jsonl.gz) |
|---|---:|---:|---:|
| Notifications / polls | 61 / 19 | 80 / 0 | 80 / 0 |
| Comment p95, ms | 53.25 | 184.41 | 51.37 |
| Private edit p95, ms | 308.33 | 210.85 | 99.77 |

All 19 polls followed the first private edit of a round. Both candidate runs used the same frozen compiler. Machine load varied considerably. The evidence supports the subscription fix. Neither latency target passed. These runs predate a refactor of the final stability check and the combined compiler qualification.
