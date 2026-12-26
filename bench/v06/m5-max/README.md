# Native development runs on Apple M5 Max

These are development measurements from a modified checkout on macOS ARM64. The existing W2/W3/W4/W10 driver used `apple-m1` for all three builds. The exact binary hashes, compiler options, trial orders and version banners are recorded. Blood 0.0.22 is the project's pinned comparison toolchain. The Rust version was 1.100.1. Each release-mode development Slime compiler still reports 0.5.0. The archive replaces local output directories with `BUILD_ROOT`. Trial logs are gzip compressed without changing their contents.

| Run | Scope | Manifest | Summary | Raw observations |
|---|---|---|---|---|
| Particle sweep | Seven sizes, four groups per size | [Flags](particle/manifest.json) | [Ratios](particle/summary.json) | [15,120 rows](particle/trials.jsonl.gz) |
| Multi-workload | Default strata, before the table retirement patch | [Flags](three-way/manifest.json) | [Ratios](three-way/summary.json) | [9,180 rows](three-way/trials.jsonl.gz) |
| Retirement | W2 after the patch | [Flags](retire/manifest.json) | [Ratios](retire/summary.json) | [3,240 rows](retire/trials.jsonl.gz) |
| ARM64 retirement | [W2 after vector reset and unsigned addressing](retire/neon/README.md) | [Flags](retire/neon/manifest.json) | [Ratios](retire/neon/summary.json) | [3,240 rows](retire/neon/trials.jsonl.gz) |
| ARM64 prefix scan | [W2 with batched float predicates](retire/prefix/README.md) | [Flags](retire/prefix/manifest.json) | [Ratios](retire/prefix/summary.json) | [3,240 rows](retire/prefix/trials.jsonl.gz) |
| ARM64 adaptive compaction | [All W2 inputs](retire/adaptive/README.md) | [Flags](retire/adaptive/manifest.json) | [Ratios](retire/adaptive/summary.json) | [18,360 rows](retire/adaptive/trials.jsonl.gz) |

Run with the given versions on PATH, using a fresh scratch directory for each run. The three-way driver prepares disposable Blood databases inside that directory. For the original runs, `$subject` was the executable identified by each manifest. The current source may produce different results.

```fish
set scratch (mktemp -d)
node bench/v03/run_3way.mjs --slime-bin $subject --blood-db-root $scratch/db --out-dir $scratch/out --target-cpu apple-m1 --blocks 30 --warmup 2
```

Append `--workloads w3 --full-strata` to reproduce the particle sweep. Use `--workloads w2` to isolate filtering. W1 and W6 run Blood verification in this driver. They do not supply three-way timing rows. Wasm measurements cover the compiled module alone. The Rust timing arms are specific scalar, array-of-struct or identity-preserving implementations. The public inputs, co-running builds, single host and incomplete workload coverage preclude language-wide rankings.

## Storage experiments

- [Removal](../retire/paired.mjs) takes the old and new `out/build/harness_3way_w2` executables. It checks both results against the independent oracle, randomizes order within a pair and covers 17 distributions. [Recorded observations](retire/paired.jsonl) contain time in ns and peak RSS in KiB, with the earlier build first in each pair. The separate [inventory case](../retire/check.c) checks exact reusable slot order and generation exhaustion. It failed on the original executable.
- [Particle layouts](../layout/run.mjs) takes a Slime CLI path and target CPU. It derives a second implementation from W3 with the same arithmetic and an explicit handle-free storage choice. Run `node bench/v06/layout/run.mjs target/release/slime apple-m1`. Both builds use the generated headers and destructor. The driver checks all five component words after construction, update and reset, then times 30 alternating-order pairs of the combined operation. RSS is in bytes. [Initial layout](columns-initial.jsonl) and [split vector lanes](columns-split.jsonl) each contain their own comparison to the original table. This is a separate experiment. Never substitute it for W3 or use it to infer the cost of preserving identities.
