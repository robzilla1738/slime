# Native recording overhead

Build the same source twice from one checkout using the same compiler. Use a fresh output directory per run. Run from the repository root on a quiet machine.

```sh
slime build apps/order_service/slime_native/src/main.slime --backend native --release -o target/perf-w5
slime build apps/order_service/slime_native/src/main.slime --backend native --release --record-runtime -o target/perf-w5-record
python3 -B bench/v008/cases/record_perf.py --service w5 --default target/perf-w5/main --record target/perf-w5-record/main --out target/perf-w5-results
python3 -B bench/v008/cases/record_perf_test.py
```

Use `apps/slime_shop/server/main.slime` for `--service shop` and point to the two corresponding native executables. Add `--smoke` for one four-client pair. Smoke reports always have `passed: null`.

Each service runs **30 independent pairs** per concurrency (1, 4, 16, 32) by default, alternating arm order (use `--pairs 5` for the legacy five-pair protocol or `--pairs 15` for the prior fifteen-pair protocol). Every arm uses a new process, database and the same number of closed-loop requests. By default the runner drives both services with the compiled C11 load client (`record_load_client.c`, `--client python` selects the Python fallback) so GIL and socket scheduling overhead do not inflate tail latency variance. The recording arm captures everything from startup to graceful shutdown with no sampling or filtering. At `9,723.2 B/order` (measured on `dd99826/growth.json`), the 16 MiB default recorder budget holds up to ~1,725 unbatched W5 orders, so with SLMP v2 delta snapshots on Linux W5 runs 1,000 timed orders at `c=1`, 1,500 at `c=4` (`~12 MiB < 16 MiB`), and 2,000 at `c=16/32` (batched commits share transaction frames, staying under 16 MiB), and Shop runs 2,000 timed retries at `c=1/32` (`~8.2 MiB < 16 MiB`) and 1,000 at `c=4/16` (`~4.2 MiB < 16 MiB`), keeping Linux `TIME_WAIT` churn bounded across back-to-back control matrices. This remains a bounded request-count test and cannot replace the separate v007 time-based benchmarks.

* Shop seeds ten purchases, warms up with 100 retries, then times 2,000 round-robin retries at `c=1/32` or 1,000 at `c=4/16`, opening a new socket per request. Smoke uses 32 warmup and 100 timed retries.
* W5 imports new sequential request IDs with one new one-cent order each over persistent HTTP connections. It warms up with 128 imports (4 per client at `c=32`) and times 1,000 at `c=1`, 1,500 at `c=4` (`~12 MiB < 16 MiB`), or 2,000 at `c=16/32` (`~11.5 MB < 16 MiB`). Only smoke runs time 100 imports with 32 warmup. The client checks exact durable outcomes, hashes and the permutation of running totals across concurrent requests.

Client latency includes the complete HTTP response. Throughput includes draining all timed requests. Shutdown and archive flushing are timed separately. Archive checks include the header, frame checksums and numbering, and one-to-one request and response matching against all client exchanges including setup. Each arm saves the client exchanges in `observed.jsonl`. Any incomplete capture, changed receipt, bad database or server failure aborts the run. The HTTP check and durable-state checks do not establish causal attribution of individual effects to requests in group commits. That remains a separate replay requirement.

Inspect `report.json` for recorded/default ratios and per-arm metrics, plus each run's `metrics.json` for raw nanoseconds. At `n=30` pairs, the primary interval (`method: "hodges_lehmann_1s95"`) is the exact nonparametric one-sided 95% Hodges-Lehmann confidence bound (Wilcoxon signed-rank Walsh indices `151` and `313` over `465` averages; prior `n=15` uses indices `30` and `89` over `120`) on `log(record / default)`. Every `n>5` summary also reports the paired one-sided 95% Student's t interval (`paired_t`) and the historical first-five-pair exhaustive percentile bootstrap (`legacy_n5`, 3,125 resamples) verbatim alongside. At each concurrency the lower throughput bound must reach 0.90 (0.97 stretch). The original upper p99 ratio limit is 1.00. A separate result uses 1.10 and requires [calibration](#calibrating-the-latency-margin) before it can qualify a matrix. Standalone service reports always use 1.00 for their exit status. Retain the reports and captures with the source revision and compiler identity.

Historical calibration runs (`3f28d51`, `dd99826`) proved the legacy five-pair bootstrap collapses to `[min, max]` (`P(median == x_(1)) = 181/3125 = 5.79% > 2.5%`) and rejects 20/20 identical-program null matrices at both 1.00 (mathematically impossible across 8 cells: `≤ (0.5^5)^8 = 9.1e-13`) and 1.10 (requires `σ ≤ 0.030`, observed `σ = 0.052–0.819`). With `n=15` pairs and exact Hodges-Lehmann bounds, Monte Carlo validation shows `1.000` null pass at `σ ≤ 0.06` (`0.965` under heavy-tailed 10% 3× outlier spikes vs `0.862` for Student's t), `0.941–1.000` pass at 3–5% real overhead (`σ = 0.04`), and `0.000` pass (20/20 rejections) at both 10% and 20% slowdowns. Sub-millisecond delay controls use a `nanosleep` + 150 µs monotonic spin tail only at `c=1` (avoiding Linux `nanosleep` slack inflation on `shop-c1`); multi-client (`c>1`) delay controls use `clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, ...)` on Linux (`nanosleep` elsewhere) so 16–32 client threads never busy-spin-starve low-vCPU hosts.

## Reading the DB audit

The HTTP audit requires observed connection opens and closes, a matching
socket generation for each reply and consistent heap and HTTP copy counters.
The counters cover all work in the process during the exchange, including
overlapping windows. Summing them can double-count work.

The scope audit checks frame order. Startup and shutdown use `native`. A single active request must own its DB events and have a transaction outcome before its reply. After requests overlap, shared DB events must have an empty request ID and `request_scope="overlap"` until the last response in that interval. Guessing the last arrival or switching to the last remaining request invalidates the run.

Each archive reports DB event and outcome counts by scope. A correctly declared overlap is allowed in the overhead comparison and leaves `effect_attribution_verified` false. That flag describes serial scope checks only. It does not establish causality for shared work.

For W5, `batches.json` maps transaction handles to application request IDs from newly durable rows in successive commit snapshots. When the recorder stores changed rows, the auditor reconstructs each snapshot from its connection and table baseline. It checks old values on removal, rejects duplicate insertions and advances the baseline on commit. Rollback discards pending changes. The audit follows the single writer from each transaction handle open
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

## Calibrating the latency margin

An unchanged program can fail a limit of 1.00 when a noisy sample places
the upper bound above equality. The runner reports both limits and only
uses 1.10 after passing controls on the same default executables and host.
Throughput must still clear 0.90 in every cell. No samples are discarded.

Use either of the following workflows from the repository root. For a
new matrix with calibration in one invocation, run

```sh
python3 -B bench/v008/cases/record_matrix.py run target/cost-calibrated --calibrate
python3 -B bench/v008/cases/record_matrix.py verify target/cost-calibrated
```

To add calibration once to an existing verified matrix, including one
that returned exit 1, keep the original compiler and four binaries and run

```sh
python3 -B bench/v008/cases/record_matrix.py calibrate target/cost-008
python3 -B bench/v008/cases/record_matrix.py verify target/cost-008
```

The original `matrix.json` preserves the 1.00 verdict. `calibrated.json`
reports both `p99_100` and `p99_110`, the applied `p99_limit`, and the
effective `passed` for each cell and the whole matrix. Verification checks
both files and rebuilds the control results from the raw observations.
An incomplete or inconsistent campaign invalidates the evidence.

The campaign runs **19,208 separate processes** sequentially at the default `n=30` protocol (`9,608` at `n=15`, `3,208` under legacy `--pairs 5`). Allow time
for 40 complete eight-cell matrices plus eight independent pilot arms
and retain every database and timing log. Each cell uses the same 30
alternating pairs, warmup and timed requests per arm (W5 128 warmup, 1,000 timed at `c=1`, 1,500 at `c=4`, and 2,000 at `c=16/32`; Shop 100 warmup, 2,000 timed at `c=1/32` and 1,000 at `c=4/16`) as the recording
comparison. Both sides use the same unrecorded binary. Each repetition
runs one null matrix and one delay matrix, reversing their order on even
repetitions, interleaving W5 and Shop at each client count (`(w5,1), (shop,1), ...`). On Linux, before spawning a Shop arm (outside all timed windows), the runner checks `/proc/sys/net/ipv4/tcp_max_tw_buckets` and `/proc/net/sockstat` `tw` and waits in `0.5s` increments (capped at `70s`) whenever `tw >= 0.65 * max_tw` until `tw < 0.50 * max_tw`.

* The null matrix has no injected delay. At least **19 of 20 complete
  matrices** must pass all eight cells under the proposed limit.
* The delay matrix must fail in **all 20 repetitions**. Before either
  campaign starts, the pilot fixes one delay per service and client count
  equal to 20% of its mean request latency rounded up to a nanosecond.
  Each timed candidate request holds its client slot for that additional
  duration after receiving the response. The timer includes this delay.
  Warmup and the reference arm never receive it. Scheduling and changes in
  concurrency can affect the observed ratio. Inspect `delays_ns` in each
  delayed arm and `mean_actual_delay_ns` in the cell to see actual costs.

If either control misses, each cell retains the 1.00 limit and the calibrated
matrix fails even when all eight strict cells pass. Without controls, a strict
pass counts as incomplete in the local qualification report. Review `controls/controls.json` for the
control counts, per-cell bounds and both limits. To investigate a pair of
default builds independently, use the standalone commands below. Standalone
results cannot qualify a recording matrix.

```sh
python3 -B bench/v008/cases/record_perf_controls.py run target/control-008 --w5 target/perf-w5/main --shop target/perf-shop/main
python3 -B bench/v008/cases/record_perf_controls.py verify target/control-008 --w5 target/perf-w5/main --shop target/perf-shop/main
```

The standalone commands return 0 for successful 1.10 calibration, 1 for
a verified miss and 2 for invalid evidence.

A failed client request stops the arm without a retry. The runner identifies
the service, arm, zero-based worker slot and request index within the phase.
For example, `phase=measured index=0 operation=read` refers to reading the
first timed response. A Shop seed has no worker slot. A barrier timeout has
no request index. Retain the service log and stderr for investigation.
These failures invalidate the comparison even when other arms finished.
