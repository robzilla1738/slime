# Checking paired recording evidence offline

Run this from the repository root, substituting the original benchmark directory, log and native binaries. Save the benchmark's stdout when measuring. The verifier also accepts a combined stdout and stderr log with the budget failure message on its last line.

```sh
python3 -B bench/v008/cases/record_perf_verify.py target/capture-perf/w5-cost --default target/capture-perf/keep-base/slime_order --record target/capture-perf/keep-order/slime_order --log target/capture-perf/w5-cost.log
python3 -B bench/v008/cases/record_perf_verify.py target/capture-perf/shop-cost --default target/capture-perf/keep-shop-default/slime_shop --record target/capture-perf/keep-shop-record/slime_shop --log target/capture-perf/shop-cost.log
python3 -B bench/v008/cases/record_perf_verify.py target/capture-perf/cache-cost --default target/capture-perf/cache-base/slime_order --record target/capture-perf/cache-order/slime_order --log target/capture-perf/cache-cost.log
python3 -B bench/v008/cases/record_perf_verify_test.py
```

A zero exit status confirms the full evidence set agrees internally. Read `within_budget` separately. A faithfully reported performance failure is valid evidence. Smoke and phase diagnostics cannot qualify.

The verifier reads the original binary bytes without executing them. It checks both hashes against the plan, validates all 40 arms, recomputes throughput and p99 from raw timings, checks client requests and receipts against disposable copies of each database, and audits recorded frames, DB scopes and W5 commit batches. It rebuilds the paired bootstrap bounds and verdict, compares them with the original log and report, and prints the report SHA-256 for external retention.

This checks consistency. It cannot prove the machine was idle, establish the original source revision, or detect coordinated replacements of every input. The original reports do not bind individual raw samples to an external digest. Retain the input files and report digest independently.
