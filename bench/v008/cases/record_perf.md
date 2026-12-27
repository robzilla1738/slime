# Native recording overhead

Build the same source twice from one checkout using the same compiler. Use a fresh output directory per run. Run from the repository root on a quiet machine.

```sh
slime build apps/order_service/slime_native/src/main.slime --backend native --release -o target/perf-w5
slime build apps/order_service/slime_native/src/main.slime --backend native --release --record-runtime -o target/perf-w5-record
python3 -B bench/v008/cases/record_perf.py --service w5 --default target/perf-w5/main --record target/perf-w5-record/main --out target/perf-w5-results
python3 -B bench/v008/cases/record_perf_test.py
```

Use `apps/slime_shop/server/main.slime` for `--service shop` and point to the two corresponding native executables. Add `--smoke` for one four-client pair. Smoke reports always have `passed: null`.

Each service runs five independent pairs per concurrency (1, 4, 16, 32), alternating arm order. Every arm uses a new process, database and the same number of closed-loop requests. The recording arm captures everything from startup to graceful shutdown with no sampling or filtering. The 16 MiB recorder budget makes this a bounded request-count test. It cannot establish sustained 30-second throughput or replace the separate v007 time-based benchmarks.

* Shop seeds ten purchases, warms up with 100 retries, then times 1,000 round-robin retries, opening a new socket per request. Smoke uses 32 warmup and 100 timed retries.
* W5 imports new sequential request IDs with one new one-cent order each over persistent HTTP connections. It warms up with 32 imports and times 100. The client checks exact durable outcomes, hashes and the permutation of running totals across concurrent requests.

Client latency includes the complete HTTP response. Throughput includes draining all timed requests. Shutdown and archive flushing are timed separately. Archive checks include the header, frame checksums and numbering, and one-to-one request and response matching against all client exchanges including setup. Each arm saves the client exchanges in `observed.jsonl`. Any incomplete capture, changed receipt, bad database or server failure aborts the run. The HTTP check and durable-state checks do not establish causal attribution of individual effects to requests in group commits. That remains a separate replay requirement.

Inspect `report.json` for recorded/default ratios and per-arm metrics, plus each run's `metrics.json` for raw nanoseconds. The report takes the median paired ratio with a percentile 95% interval over every bootstrap resample of five pairs. At each concurrency the lower throughput bound must reach 0.90 (0.97 stretch) and the upper p99 latency bound must stay at or below 1.00. A failure to establish the budget returns a nonzero status. Small samples make p99 noisy. Retain the report and captures with the source revision and compiler identity.

## Reading the DB audit

The HTTP audit requires observed connection opens and closes, a matching
socket generation for each reply and consistent heap and HTTP copy counters.
The counters cover all work in the process during the exchange, including
overlapping windows. Summing them can double-count work.

The scope audit checks frame order. Startup and shutdown use `native`. A single active request must own its DB events and have a transaction outcome before its reply. After requests overlap, shared DB events must have an empty request ID and `request_scope="overlap"` until the last response in that interval. Guessing the last arrival or switching to the last remaining request invalidates the run.

Each archive reports DB event and outcome counts by scope. A correctly declared overlap is allowed in the overhead comparison and leaves `effect_attribution_verified` false. That flag describes serial scope checks only. It does not establish causality for shared work.

For W5, `batches.json` maps transaction handles to application request IDs from newly durable rows in successive commit snapshots. The audit follows the single writer from each transaction handle open
through close. Each transaction requires one prestate per table matching
the preceding commit or the initial empty service with a zero balance.
Each intent must have a committed outcome. The independent SQLite check
also compares running totals to request insertion order. The audit checks every snapshot against client receipts, CSV hashes, one-cent orders, the running ledger, and the sequence of totals. This proves membership in committed batches independently of HTTP timing or DB scope. It does not assign shared reads or CPU costs to an individual client.

## Locating Shop stalls

Add `--shop-phases` to the Shop command for a non-qualifying diagnostic. It runs five alternating pairs at four clients and writes `passed: null`. Each arm's `phases_ns.json` aligns with `observed.jsonl` in request-index order. The first ten entries are purchases, the next 100 are warmup retries and the final 1,000 correspond to `samples_ns`. Each entry separates TCP connection creation, socket option setup, sending, reading the complete response and socket close. The outer latency also includes formatting and receipt checks. The phase summaries cover only the measured retries. Connection creation includes any address lookup and client scheduling while blocked, so a large value alone cannot establish a kernel or server cause.

## Both services in one run

Use a clean checkout, a new ignored directory under target and an idle host.
The runner builds the release compiler and all four binaries before timing.
It finishes both services even when a budget is missed. Keep the raw data.

```sh
python3 -B bench/v008/cases/record_matrix_test.py
python3 -B bench/v008/cases/record_matrix.py run target/cost-008
python3 -B bench/v008/cases/record_matrix.py verify target/cost-008
```

Exit 0 requires all eight cells. Exit 1 means a verified budget miss. Exit 2
indicates missing, inconsistent or unusable evidence. Read `matrix.json`
for both confidence intervals per load and the individual arm logs and
reports for raw observations. Verification recomputes both service reports,
compares the original command exits and checks the same local revision,
host software and compiler. Preserve the unrounded bounds. The local
identity checks cannot attest physical hardware or establish independent
operator review. Keep timing separate from parallel qualification jobs.
