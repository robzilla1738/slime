# F100 · freight rates

See the [Mac and Linux resident runs](width/README.md) for variable-width edits, independent sequences and the latest results on the frozen trace.

Run from the repository root with Node 24.2+ and the candidate CLI. The driver copies the binary once so a rebuild during the trace cannot change the subject. Each invocation leaves its generated fixture and isolated caches in the scratch directory named in the first JSON line.

```fish
node bench/v06/f100/run.mjs target/v06-local/release/slime --dev
node bench/v06/f100/run.mjs target/v06-local/release/slime --dev --plan
node bench/v06/f100/run.mjs target/v06-local/release/slime
```

The default runs the full fixture with explicit `--reuse`. Add `--plan` to audit predicted hits while running every test. Require exit status zero and a final `verified` record. Save stdout as JSON Lines for evidence. A fast run means the subject was allowed to reuse verdicts. It can take longer than the clean reference.

## What runs

| Fixture | Packages | Route lines | Total Slime lines | Function bodies | Tests |
|---|---:|---:|---:|---:|---:|
| Development | 20 | 4,000 | 4,092 | 368 | 40 |
| Full | 20 | 100,000 | 101,090 | 9,046 | 1,000 |

All fixture Slime is generated. Counts exclude blanks, comments, assets and manifests. The customer imports 18 carriers, each importing the same tariff package. Each test calls a unique public quote function and all eight of its private legs. Each leg computes freight, handling, priority, tax, insurance and a stop charge. All 100,000 route lines contribute to these tested quotes. The other bodies comprise one function per tariff band, settlement, a private surcharge, a generic charge function, a concrete trait implementation, customs and the external sample. Every tenth route includes the charge, a reflected declaration and the first byte of an embedded zone asset.

[The frozen trace](trace.mjs) runs a baseline, a repeated invocation and 15 source or asset transitions. A comment leaves behavior unchanged. A private leg fault affects exactly one test. A required argument breaks 25 callers across 18 packages. After repair the trace changes a tariff band, the reflected schema, the trait body, one byte of the same-size asset and finally a shared private surcharge. Each fault has a recovery revision. The worst case changes every route. The generator, edits and content digest of every revision are pinned in [pins.json](pins.json). Review `node bench/v06/f100/pin.mjs` output separately for any future workload revision. Keep the historical pins and results together.

## Independent checks

- Each revision runs in a fresh CLI process against the edited project. A second project, created from the exact same frozen input in a new directory with a new cache, runs the entire suite. The driver checks full execution counts, test identities, outcomes and source-located errors. The broken signature must produce 25 unique diagnostics at the expected calls.
- An integer model in JavaScript derives failed route IDs and a four-route invoice from tariff data. The Slime expectations remain fixed throughout the trace. Two separate `slime run` processes invoke the customer sample for each compilable revision. The sample covers every fault class. The harness has no import from the compiler or selector.
- Negative controls replay a stale pre-edit consumer result, omit a failing test, mislabel a failure as a cached pass and run a project with missing tariff source. The same acceptance checks must reject all four. Native stale-binary checks remain part of W7.
- `fastMs` and `coldMs` use an external monotonic clock from immediately before CLI launch through complete process output. Fixture generation, writes and the separately timed sample calls are excluded. Cold means a new project and empty Slime cache on the same host. Per-test timings use the reference CLI's clock. A leaf taking 2 ms or more records `leafUnder2Ms: false`. Inspect the observed value before qualifying a runner.

This is a Slime VM correctness trace. A single observation per revision cannot establish latency percentiles across edits, watch latency, cross-host parity, compiler memory stability or the roadmap's 10,000-transition gate. The reported per-test p95 describes the distribution within a single full suite.

## First local run

[Apple M5 Max results](apple-m5-max.jsonl) record the full trace with explicit reuse. The release-mode development CLI reported version 0.5.0. The recorded digest identifies the exact executable. Only the machine-local scratch path has been omitted.

All 16 compilable observations agreed with 16,000 reference test outcomes, including 1,326 intentionally failing assertions. The other observation matched 25 compiler diagnostics. All four negative controls were rejected. The reference leaf took 1.185–1.678 ms.

| Revision | Executed | Reused | Intentional failures | Subject ms | Isolated full ms |
|---|---:|---:|---:|---:|---:|
| Unchanged | 100 | 900 | 0 | 852.692 | 1,645.523 |
| Comment | 100 | 900 | 0 | 991.637 | 1,802.458 |
| Private leg fault | 101 | 899 | 1 | 935.289 | 1,431.442 |
| Tariff band fault | 122 | 878 | 25 | 998.577 | 2,359.358 |
| Shared private fault | 1,000 | 0 | 1,000 | 1,975.806 | 1,778.258 |

The 100 customs tests ran conservatively after every edit. A stronger eligibility decision for this group and the cost of rechecking the full graph are separate optimization opportunities. The broad change cost more with verdict tracking enabled.

## Shared VM image and resident runner

[Fresh processes](apple-m5-max-vm-image.jsonl) and [watch mode](apple-m5-max-watch.jsonl) used the same local executable, SHA-256 `faef0efbf68b7db2493974ce98a2baa254a99e6e7bfd7cc650e12d770331c25e`. Both ran during a workspace test run. Treat the timings as development measurements. The fresh process log omits the local scratch path.

```fish
node bench/v06/f100/run.mjs target/v06-local/release/slime
node bench/v06/watch.mjs target/v06-local/release/slime 1000 100 --trace
```

The first driver checked all 16,000 reference outcomes, 25 errors and four negative controls again. The VM indexes literals once per batch. Test instances retain separate globals, handles, counters, memory and capability providers. Read-only slices and simple value records can now qualify for reuse. This includes the customs tests.

| Revision | Executed | Reused | Intentional failures | Subject ms | Isolated full ms |
|---|---:|---:|---:|---:|---:|
| Unchanged | 0 | 1,000 | 0 | 616.978 | 561.868 |
| Comment | 0 | 1,000 | 0 | 808.583 | 644.312 |
| Private leg fault | 1 | 999 | 1 | 675.549 | 714.128 |
| Tariff band fault | 25 | 975 | 25 | 589.501 | 597.063 |
| Reflected schema | 100 | 900 | 100 | 615.497 | 582.543 |
| Trait body | 100 | 900 | 100 | 617.283 | 588.758 |
| Same-length asset | 100 | 900 | 100 | 628.230 | 628.446 |
| Shared private fault | 1,000 | 0 | 1,000 | 624.470 | 592.266 |

Fresh processes still compile everything. With inexpensive tests, even a perfect hit rate can cost more than a full run. Each row above is one observation.

The second driver times writes through receipt and decoding of all 1,000 test results. It checks each of the two alternating source states against an independently compiled reference. Initial startup took 656.5 ms. The following 100 edits took 76.1 ms median, 87.4 ms p95 and 377.1 ms maximum. All 50 bad edits failed at the expected source location, and every repair passed. Each edit executed exactly one test and reused 999. The additional untimed trace checks diagnostics, repairs, broader faults and a new source file. The repeated edit sequence is one workload on one Mac. It does not qualify the release or establish independent-sequence confidence intervals.

## Long-run memory and diagnostic checks

```fish
node bench/v06/watch.mjs target/release/slime 1000 10000 --trace
node bench/v06/check-watch.mjs target/release/slime 1000 100
```

The [10,000-edit log](apple-m5-max-watch-10000.jsonl.gz) comes from a development build before the bounded cache and shared diagnostics watcher. Each alternating edit returned 999 reused passes and one freshly executed test, matching all 1,000 independent verdicts. Measured externally, p50 was 77.53 ms, p95 97.90 ms and the worst save 727.91 ms. The tail of the log includes the wider edits. Timing excludes the samples taken with `ps` every 100 edits. All samples were on the repaired revision. Comparing the upper median over edits 100–1,000 with 9,100–10,000 gives 710,096 and 714,480 KiB RSS, or 0.62% growth. The largest sample was 714,480 KiB. This is a sampled steady-state bound. Brief peaks could be higher. The two-state test does not exercise retention of 10,000 distinct inputs.

A later Mac development compiler with SHA-256 `9860e744f76fff1da9204e6effc7ba6ced43ad526b704814835be8d52a389f7c` ran [100 alternating test edits plus the broader trace](apple-m5-max-watch-retest.jsonl). Measured p95 was 67.63 ms. On the [diagnostic trace](apple-m5-max-check-retest.jsonl), 101 comment saves and 100 private edits measured 37.27 ms and 34.26 ms p95. The 25-caller signature break took 332.23 ms. The 18-file repair took 576.21 ms. These last two values are single observations. The [earlier diagnostic run](apple-m5-max-check.jsonl) also missed the gates. All timings include the writes. Other compiler work was running on the host.
