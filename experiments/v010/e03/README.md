# E03 recording-cost experiment

Question: recording keeps 81–92% of full speed today. Can it keep 98%?

This experiment measures the cost of one event in a lock-free per-core ring
buffer, multiplies it by the events in one order-service request, and checks
the model against a prototype of the same ring writer running on the order
service's event trace. It is an experiment, not the production recorder.

## Files

- `per_event_bench.c` — standalone microbenchmark of the exact
  `prototype/ring.h` event writer (32-byte header, Release publish every 64
  events, optional payload copy) in a 4 MiB per-core ring.
- `prototype/ring.h` — shared ring writer used by the live prototype and the
  replay benchmark.
- `prototype/proto_record.c` — minimal recorder linked into the native order
  service through the compiler's emitted LLVM IR. Modes: `bytes` (header +
  payload/detail copy), `events` (header only), `noop` (hooks only).
- `prototype/replay_bench.c` — replays the live prototype's exact event trace
  through the same ring writer in alternating control/events/bytes trials and
  measures one fixed-size event in the same process.
- `build_prototype.py` — builds the prototype from the compiler's
  `--emit-llvm --record-runtime` output and repository runtime sources without
  modifying any file outside this directory.
- `run.py` — builds the default, recording and prototype order services, runs
  the microbenchmark, captures a real SLMRUN02 recording for event volume,
  runs the replay benchmark, and runs 30 alternating default/prototype pairs
  at each load.
- `verify.py` — independent verifier: recomputes the model from raw
  microbenchmark numbers and event volume, recomputes the measured prototype
  cost from raw replay trials, requires the model within 10%, and checks the
  recorded decision.
- `controls.py` — passing control (raw results verify) and failing control
  (scaling measured prototype cost by 1.25 is rejected).
- `results/` — committed raw JSON numbers and `decision.json`.

## Run

From the repository root with LLVM 23 on `PATH`, `SLIME_ENFORCE_TIMING=0`,
and an ignored work directory outside Git:

```sh
cargo build --locked --release -p slime-cli
python3 experiments/v010/e03/run.py all \
  --slime "$PWD/target/release/slime" \
  --work "$WORK" \
  --pairs 30 --cells 1:32:300,4:64:500
python3 experiments/v010/e03/verify.py
python3 experiments/v010/e03/controls.py
```

`run.py` also accepts `bench`, `build`, `capture` and `runs` separately.
The live order-service runs use the C11 closed-loop load client from
`bench/v008/cases/record_load_client.c` and verify every W5 receipt and the
SQLite database with `record_perf.check_w5`.

## Result

See `results/decision.json` and
`docs/v0.1.0/evidence/orders/E03/README.md` for the measured numbers,
decision, fallback and remaining risks.
