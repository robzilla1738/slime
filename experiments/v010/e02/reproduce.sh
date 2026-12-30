#!/usr/bin/env bash
# Reproduce the E02 experiment on a quiet 4-worker setup.
# Requires a release Slime compiler built from the recorded revision in $SLIME.
set -euo pipefail
cd "$(dirname "$0")/../../.."
SLIME="${SLIME:-$PWD/target/release/slime}"
OUT="${E02_OUT:-target/e02}"
BIN="$OUT/instrumented/main"
REPLAYS="${REPLAYS:-1000}"
export SLIME

python3 experiments/v010/e02/build.py --out "$OUT"

python3 experiments/v010/e02/run.py record --binary "$BIN" --scenario concurrent --out "$OUT/final/concurrent-record" --workers 4
python3 experiments/v010/e02/run.py replay --binary "$BIN" --scenario concurrent \
  --reference-log "$OUT/final/concurrent-record/reference.log" --replays "$REPLAYS" \
  --out "$OUT/final/concurrent-replays" --workers 4

python3 experiments/v010/e02/run.py record --binary "$BIN" --scenario serial --out "$OUT/final/serial-record" --workers 4
python3 experiments/v010/e02/run.py replay --binary "$BIN" --scenario serial \
  --reference-log "$OUT/final/serial-record/reference.log" --replays "${SERIAL_REPLAYS:-200}" \
  --out "$OUT/final/serial-replays" --workers 4

python3 experiments/v010/e02/run.py record --binary "$BIN" --scenario conflict --out "$OUT/final/conflict-record" --workers 4
python3 experiments/v010/e02/run.py replay --binary "$BIN" --scenario conflict \
  --reference-log "$OUT/final/conflict-record/reference.log" --replays "${CONFLICT_REPLAYS:-100}" \
  --out "$OUT/final/conflict-replays" --workers 4

python3 experiments/v010/e02/run.py record --binary "$BIN" --scenario deadline_cancel --timeout-ms 40 \
  --out "$OUT/final/deadline-record" --workers 4
python3 experiments/v010/e02/run.py replay --binary "$BIN" --scenario deadline_cancel --timeout-ms 40 \
  --reference-log "$OUT/final/deadline-record/reference.log" --replays "${DEADLINE_REPLAYS:-100}" \
  --out "$OUT/final/deadline-replays" --workers 4

python3 experiments/v010/e02/run.py plain --binary "$BIN" --scenario serial --count 100 \
  --out "$OUT/final/serial-plain" --workers 4 --log-dir "$OUT/final/serial-plain/logs"
python3 experiments/v010/e02/run.py plain --binary "$BIN" --scenario concurrent --count 100 \
  --out "$OUT/final/concurrent-plain" --workers 4 --log-dir "$OUT/final/concurrent-plain/logs"
python3 experiments/v010/e02/run.py plain --binary "$BIN" --scenario conflict --count 100 \
  --out "$OUT/final/conflict-plain" --workers 4 --log-dir "$OUT/final/conflict-plain/logs" --keep-logs
python3 experiments/v010/e02/run.py plain --binary "$BIN" --scenario deadline_cancel --count 100 --timeout-ms 40 \
  --out "$OUT/final/deadline-plain" --workers 4 --log-dir "$OUT/final/deadline-plain/logs"

python3 experiments/v010/e02/controls.py verify-pair
python3 experiments/v010/e02/controls.py perturb --binary "$BIN" \
  --reference-log "$OUT/final/serial-record/reference.log" --scenario serial \
  --out "$OUT/final/perturb-control"
