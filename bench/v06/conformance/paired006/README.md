# Slime 0.0.6 on macOS ARM64 and Linux x64

The two machines built the same [1,075 staged inputs](source.sha256) offline with Rust 1.100.1 and LLVM 23.1.8. Both isolated previews passed the package checks. The compressed archives were 9,409,519 and 11,074,023 bytes respectively. Each preview log includes its compiler and installation hashes. Both ran the CLAP C host. Only macOS ran the separate CLAP validator, with 35 passes and nine skips. These are development snapshots. The W7 private-fault check uses 1,000 added lines.

## Editor measurements

Each combined run used 20 rounds of seven changes against the F100 fixture with generator parameter 1,000. Each host reused the session on all 280 updates, including 40 type errors. The driver checked diagnostics and a 504-symbol outline against fresh results. Both hosts passed 18 editor tests, 15 cold comparisons for atomic replacements and 17 edition checks.

| Host | Combined p95, run 1 | Combined p95, run 2 | Saved comment p95 | Saved private change p95 |
| --- | ---: | ---: | ---: | ---: |
| macOS ARM64 | 50.28 ms | 89.90 ms | 283.53 ms | 314.54 ms |
| Linux x64 | 35.05 ms | 36.64 ms | 22.21 ms | 39.81 ms |

Save timing covers the slower of the editor response and the check event. Each host processed 80 changed saves via incremental notifications, 20 identical saves and one stale conflict. The Mac also had compiler and Studio work in progress. Repeat under controlled load before drawing speed conclusions.

## Multi-file changes

The original notification driver completed 42 edits on Linux. On macOS it expected a clean generation after rewriting callers and received an error during undo on the first run and repair on the second. The partial traces and extracted assertions remain in `mac/`. The driver stopped before recording either failing diagnostic. Separate file writes permit intermediate snapshots. These records alone cannot identify which files the watcher saw.

The second experiment applied the [seven protocol inputs](protocol.sha256) over the staged source and rebuilt each CLI. Its compiler hashes differ from the preview hashes. With `--stdin`, the client finishes writing the group before requesting a check and awaits the result before editing again. This requires cooperation from the writer. It provides no isolation against unrelated writers. Both hosts completed all 42 edits incrementally across 23 distinct revisions. Each matched 570 diagnostics against fresh checks. The automatic mode still has both recorded failures.

## Verification

Run from the repository root with Node 24 or newer.

```sh
node bench/v06/conformance/paired006/verify.mjs
```

The verifier checks both preview logs, rebuilds the expected editor revisions and cold hashes, recomputes quantiles, and validates repair sequences. A successful verification includes the two recorded failures. It does not rerun either compiler.

To repeat on fresh source with cached Cargo dependencies, use an empty output directory per host. The first script stops on the first failed assertion. On the Mac the preview was run separately after the failure using `bash tools/dist/package_toolchain.sh --verify-preview`.

```sh
bash bench/v06/conformance/paired006/run.sh target/paired-run
node bench/v06/watch-repairs.mjs target/release/slime 1000 3 --stdin > target/paired-stdin.jsonl
gzip -n -c target/paired-stdin.jsonl > target/paired-stdin.jsonl.gz
node bench/v06/f100/verify-repairs.mjs target/paired-stdin.jsonl.gz
```

## Mac automatic watcher follow-up

The [interrupted run](followup/interrupted.jsonl.gz) now has a [write journal and complete event](followup/mismatch.json). During the final 16-file repair, the delay between the sixth and seventh completed writes was 187 ms. The early event's ten E0309 spans match the ten remaining calls. This establishes a specific failure mechanism for this run. The two earlier failures lack that journal.

For recognized signature rewrites the checker now waits for progress in one direction. A partial repair contained inside one file is reported immediately after normal reconciliation. When a whole file switches, the checker allows 75 ms for another file to follow. After a second whole file advances the same migration, each verified step allows up to 250 ms for the next one. A completed migration needs no additional delay. Unrelated events cannot reset the deadline. A writer can still pause long enough to produce a valid partial result. Use `--stdin` when a tool needs exactly one response per group.

The [new automatic trace](followup/auto.jsonl.gz) passed all 42 edits incrementally, with 23 revisions and 570 diagnostics checked against fresh processes. The Rust regression introduces a 185 ms stall and checks both repair and undo. The [interruption test](../../f100/watch-repairs-mismatch.test.mjs) deliberately waits for a real partial error before resuming writes and checks the retained event against the original.

Both builds below used the same editor, which preserves the inode on byte-identical saves after checking the supplied version. Each run includes 100 saves, 80 incremental notifications, 20 identical saves and one stale-write rejection. The [descriptor count](followup/descriptors.jsonl) comes from numbered open files under the fixture root reported by `lsof -nP -p PID -Fnf` after startup. The CLI builds also differ in how they group multi-file repairs.

| Trial order | Workspace descriptors | Comment p95 | Private change p95 |
| --- | ---: | ---: | ---: |
| [Direct vnode 1](followup/native-1.jsonl.gz) | 41 | 32.73 ms | 38.80 ms |
| [notify 1](followup/notify-1.jsonl.gz) | 81 | 48.70 ms | 39.02 ms |
| [notify 2](followup/notify-2.jsonl.gz) | 81 | 33.22 ms | 46.74 ms |
| [Direct vnode 2](followup/native-2.jsonl.gz) | 41 | 33.40 ms | 49.35 ms |

Both versions covered 41 distinct workspace paths. These runs support the descriptor reduction. Neither version met both latency gates. During earlier concurrent builds, one direct vnode trial reached 83.96 ms for private changes. CPU and filesystem load were uncontrolled. The original two-host measurements above remain separate.

The [low-limit regression](../watch-low-nofile.py) restricts only the child to 48 open descriptors, finds a source absent from its open files, and verifies a change to it through polling. It also checks a subscribed edit and compares the unmonitored file's type error against a fresh check.

## Cross-host automatic checks and callback tests

The later [macOS ARM64 run](followup/mac-current.jsonl.gz) and [Linux x64 run](followup/linux-auto.jsonl.gz) each verified 42 incremental edits, 570 diagnostic instances and 23 distinct revisions without stdin. The [Linux save run](followup/linux-save.jsonl.gz) measured 12.75 ms p95 for comments and 24.28 ms for private changes. It used 80 notifications with zero polling wakeups for changed saves. These development builds include the same watcher changes but were taken at different points in the native callback work. Do not use their elapsed times for a compiler speed comparison.

The [Mac](followup/mac-checks.txt) and [Linux](followup/linux-checks.txt) logs list the same 81 distinct passing tests. We ran the lowering suites after the final array callback changes. The Linux CLI tests ran before the final array conversion change. The two editor suites passed all 19 tests on each host. Repeat on one frozen release candidate before qualification.

```sh
cargo test --locked -p slime-cli --bin slime --test watch_repair --test watch_stdin
cargo test --locked -p slime-lower --test slice_views --test t11_t12_t13_t14_t20_t21_parity --test task_borrow_failure
node --test bench/v06/f100/watch-repairs-mismatch.test.mjs
```

The native tests require Clang. To repeat the macOS descriptor test, run `python3 -B bench/v06/conformance/watch-low-nofile.py target/release/slime`.
