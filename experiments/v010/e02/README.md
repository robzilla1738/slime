# E02 experiment: multicore replay from sync order alone

This directory holds the experiment for E02. It instruments the native Slime
order service (`apps/order_service/slime_native/src/main.slime`) in a scratch
build of the runtime and tests whether logging only channel, lock and wake
order is enough to replay the service exactly.

**Decision: NO.** Details, raw counts, mismatch explanations, build hashes and
the affected later orders are in
[`docs/v0.1.0/evidence/orders/E02/README.md`](../../../docs/v0.1.0/evidence/orders/E02/README.md).

## Layout

- `instrument/e02_instrument.c` — experiment-only recorder/replay gate
  included into a scratch copy of `runtime/slime-rt-tasks/slime_tasks.c`.
- `instrument/patch_runtime.py` — applies verified anchor replacements to the
  compiler-staged runtime file only; tracked runtime files never change.
- `instrument/clang_wrapper.py` + `build.py` — build unmodified and
  instrumented release binaries with `SLIME_E02_WORKERS=4` support.
- `run.py` — fixed scenarios, raw HTTP client, output/database capture, record
  and gated replay driver, plain repetition sweeps.
- `controls.py` — verifies the byte-identical-log/different-output fixture and
  a perturbed-log negative control.
- `fixtures/` — two identical sync logs and the two different outputs from the
  conflict scenario.
- `reproduce.sh` — full reproduction recipe.

## What is logged

Channel calls (owned/non-owned send, receive state, blocking receive/send,
close), lock acquire/release/poll (the service uses no `Lock<T>`, so zero lock
events occur) and task/channel wake events. The record format is five integers
per line: `seq kind task resource extra`. No payload bytes, HTTP/JSON bodies,
SQL values or clock values are written to the replay log. The replay gate
consumes only the gate-event subset (kinds 1–19) and refuses a mismatching
task/kind/resource pair with exit code 87. Wake events (20 task wake, 21
channel wake-fd signal) are observed and compared in the replay trace, not
gated.

## Commands

Run from the repository root with `SLIME` pointing at the release compiler
built from the committed revision and the SSD target environment loaded when
applicable:

```sh
python3 experiments/v010/e02/build.py --out target/e02
python3 experiments/v010/e02/reproduce.sh
```

The full final artifacts (recorded reference logs/results, 1,000 concurrent
replays, 200 serial replays, 100 conflict/deadline replays, plain sweeps) are
written under `target/e02/final/` and are ignored by Git. Their raw JSONL
hashes and summary numbers are recorded in the evidence file.

Quick controls:

```sh
python3 experiments/v010/e02/controls.py verify-pair
python3 experiments/v010/e02/controls.py perturb \
  --binary target/e02/instrumented/main \
  --reference-log target/e02/final/serial-record/reference.log \
  --scenario serial --out target/e02/final/perturb-control
```
