# Resident edits across 18 packages

Development measurements on the [F100 freight fixture](../README.md), 26 December 2026. A save starts the clock before writing the source and stops it after decoding the complete JSON event. Startup is separate. These are warm p95 milliseconds from an Apple M5 Max and an eight-vCPU AMD EPYC Linux VM. Each was a shared development host. A repeated edit and a randomized sequence answer different questions.

| Operation | Mac | Linux |
|---|---:|---:|
| Frozen private test trace, 100 saves | [46.54](mac-watch-final.jsonl.gz) | [31.22](linux-watch.jsonl.gz) |
| Grow and shrink integer literals, 102 saves to tests | [48.91](mac-qualified.jsonl.gz) | [35.81](linux-width.jsonl.gz) |
| Same changes to diagnostics | [72.09](mac-qualified.jsonl.gz) | [14.17](linux-width.jsonl.gz) |
| Different sequences of 108 saves to tests | [58.58](mac-sequence.jsonl.gz) | [36.82](linux-sequence.jsonl.gz) |
| Frozen comment trace, 101 saves to diagnostics | [62.52](mac-check-final.jsonl.gz) | [11.08](linux-check.jsonl.gz) |
| Frozen private trace, 100 saves to diagnostics | [66.28](mac-check-final.jsonl.gz) | [11.39](linux-check.jsonl.gz) |

The original frozen test trace reached a maximum of 96.25 ms on the Mac and 231.09 ms on Linux. Both passed the subsequent signature, schema, trait, asset, shared fault, repair and new-file checks. The 25-caller signature break took **335 ms on the Mac and 1,221 ms on Linux**, one observation per host. The 18-file repairs took 624 ms and 2,618 ms. The 150 ms signature gate remains open.

## What changed

The [watcher](../../../../crates/slime-cli/src/test_watch.rs) independently lowers the previous and new scalar bodies. It requires exact agreement between the old isolated function and the linked one, unchanged parameter and local layouts, intact integer base and suffix, and a verified replacement. When the file changes length, it relocates later function spans, scopes, locals, instructions, globals, assertion messages and embedded-asset keys. An ambiguous relocation abandons the patch. Diagnostics may start from one reported path. Before publication the watcher still checks the full source set, manifest and asset bytes. Tests retain full preflight checks.

The package digest streams sorted inputs through SHA-256. A watched package can borrow source bytes only when their digest matches the revision. The package test pins the original manifest and filename framing, byte order, Unicode, CRLF and empty-file behavior. A nested-package test compares the resident result with fresh disk hashes, rejects stale source text and detects an added source. The Mac builds produced identical lockfiles for the same sample package.

The [older Mac compiler](mac-old.jsonl.gz) recompiled for all 24 variable-width edits. Its test p95 was 865.46 ms and diagnostics p95 was 599.67 ms. The [first candidate run](mac-final.jsonl.gz) measured 46.18 ms for tests and 45.44 ms for diagnostics over 102 saves. The repeat in the table adds separate write and reconciliation timestamps. These runs used different sample counts and were not paired. The earlier binary and the new binary are identified in their JSONL headers.

Mac diagnostic timing varied. In the table's private trace, the write alone took 53.13 ms at p95. A separate [baseline](mac-check-before.jsonl.gz) and [candidate](mac-check-after.jsonl.gz) run measured 54.64 and 45.52 ms end to end. The candidate's write p95 was 34.79 ms, and completion after the write took 11.14 ms p95. Each percentile was calculated independently. The write stays in every headline number. Neither Mac run clears the private or comment target.

## Correctness and reproduction

[Variable widths](../../watch-width.mjs) cycles six revisions in two functions. Each revision has an isolated reference for both commands. Each save executed one test and reused 999 passes. A separate UTF-8 and CRLF fixture compares nine fresh revisions, including failures with custom messages, edits spanning two functions and integer suffix changes.

The [planner follow-up](../../../../docs/v0.6-report.md#where-time-goes-after-a-save) includes four more Mac runs with the same seed, including a missed latency target and per-phase measurements.

[Seeded sequences](../../watch-sequence.mjs) change a randomly chosen route and leg per carrier, interleave faults and repairs, and restore the original source at the end of every round. Each run touched all 18 carriers and 52 distinct routes. Up to 13 tests failed simultaneously on the Mac and 15 on Linux. Across 108 saves the Mac executed 706 tests and reused 107,294 passes. Linux executed 796 and reused 107,204. The driver checks the exact failing names, execution counts and restoration of the original revision. After timing it runs a new process for each state with reuse disabled. It compares a digest over all ordered names, verdicts and error strings. **109,000 verdicts matched on each host**, including startup. Different seeds exercise different work, so these two times are unsuitable for ranking hosts.

Run from the repository root with Node 24.2 or later. Use 29339 for the Linux sequence and 6719 for the Mac sequence. The optional reference switch on the width driver allows an older compiler to recompile each edit while still checking the output against fresh results.

```fish
cargo build --locked --release -p slime-cli
set bin target/release/slime
node bench/v06/watch.mjs $bin 1000 100 --trace
node bench/v06/check-watch.mjs $bin 1000 100
node bench/v06/watch-width.mjs $bin 1000 17
node bench/v06/watch-sequence.mjs $bin 1000 6719 3
```

- Mac CLI SHA-256 was `ae54c2b413334c82fa887fda87be16e9815e31ebbab367e5d43cda8a3ff7fc3c`.
- Linux CLI SHA-256 was `3766695afad2e9474bead6f99879235a6c07e8c8ec7dfefddeda975cf97459a3`.

The two seeded runs do not establish coverage of arbitrary edits or long-term memory growth. The Linux and Mac compiler versions still report 0.5.0.

## Generic callback regression

The [Mac sequence](mac-callbacks.jsonl.gz) on compiler `d84a1e4843ed9447252635d1123b427c520cea74219ef14ee76c8fb8b74a390e` matched 109,000 fresh outcomes. Watch p95 was 59.12 ms during concurrent native builds. The [signature run](mac-signature-callbacks.jsonl.gz) on the same binary also checked imports with three aliases and 28 missing-argument diagnostics. Five repetitions and a busy host limit timing comparisons.

```fish
node bench/v06/f100/width/compare-sequence.mjs bench/v06/f100/width/mac-callbacks.jsonl.gz
```
