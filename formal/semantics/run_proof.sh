#!/usr/bin/env bash
# Reproduce the H03 proof suite.
#
#   SLIME=/path/to/built/slime OUT=/path/to/report-dir bash formal/semantics/run_proof.sh
#
# Optional env:
#   H03_COUNT (default 1000000)          generated interpreter/oracle programs
#   H03_WORKERS (default 4)              parallel generator workers
#   H03_BACKEND_CASES (default 1000)     generated programs in backend batches
#   H03_BATCH_SIZE (default 1000)        programs per backend module
#   H03_TRAP_PER_KIND (default 2)        trap programs per trap kind per backend
#   H03_REJECT_SAMPLES (default 150)     generated rejected programs via Slime check
#   H03_LEAN_GENERATED (default 1000)    generated programs run in Lean evaluator
#   H03_REJECT_CORE (default 10000)      generated reject programs via Core checker
#   H03_UNIQUE_COUNT (default 1000000)   rendered-AST uniqueness audit
#   H03_BULK_BACKEND (default vm)        bulk backend for non-trap programs; empty skips
#   H03_BULK_SEED_END (default 1100000)  seeds scanned for bulk backend value programs
#   H03_BULK_WORKERS (default 6)         parallel batch workers for bulk backend
#   H03_SKIP_LEAN (0/1, default 0)       set 1 only to run without a Lean toolchain
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
: "${SLIME:?set SLIME to a built slime binary}"
: "${OUT:=$(mktemp -d)}"
mkdir -p "$OUT"
cd "$ROOT"

COUNT="${H03_COUNT:-1000000}"
WORKERS="${H03_WORKERS:-4}"
BACKEND_CASES="${H03_BACKEND_CASES:-1000}"
BATCH_SIZE="${H03_BATCH_SIZE:-1000}"
TRAP_PER_KIND="${H03_TRAP_PER_KIND:-2}"
REJECT_SAMPLES="${H03_REJECT_SAMPLES:-150}"
LEAN_GENERATED="${H03_LEAN_GENERATED:-1000}"
REJECT_CORE="${H03_REJECT_CORE:-10000}"
UNIQUE_COUNT="${H03_UNIQUE_COUNT:-1000000}"
BULK_BACKEND="${H03_BULK_BACKEND-vm}"
BULK_SEED_END="${H03_BULK_SEED_END:-1100000}"
BULK_WORKERS="${H03_BULK_WORKERS:-6}"
SKIP_LEAN="${H03_SKIP_LEAN:-0}"

python3 "$HERE/runner.py" controls --json-out "$OUT/controls.json"
python3 "$HERE/runner.py" uniqueness --count "$UNIQUE_COUNT" --workers "$WORKERS" \
  --json-out "$OUT/uniqueness.json"
python3 "$HERE/runner.py" hand --slime "$SLIME" --out "$OUT/hand" --json-out "$OUT/hand.json"
python3 "$HERE/runner.py" generated --out "$OUT/interp" --count "$COUNT" --workers "$WORKERS" --json-out "$OUT/interp.json"
python3 "$HERE/runner.py" generated --mode reject --out "$OUT/reject" --count "$REJECT_CORE" --workers "$WORKERS" --json-out "$OUT/reject.json"
python3 "$HERE/runner.py" generated --slime "$SLIME" --out "$OUT/backends" --count 0 \
  --backend-cases "$BACKEND_CASES" --batch-size "$BATCH_SIZE" \
  --trap-per-kind "$TRAP_PER_KIND" --reject-slime-samples "$REJECT_SAMPLES" \
  --json-out "$OUT/backends.json"
if [ -n "$BULK_BACKEND" ]; then
  python3 "$HERE/runner.py" bulk-backend --slime "$SLIME" --backend "$BULK_BACKEND" \
    --seed-start 0 --seed-end "$BULK_SEED_END" --batch-size "$BATCH_SIZE" \
    --workers "$BULK_WORKERS" --out "$OUT/bulk" --json-out "$OUT/bulk.json"
fi
if [ "$SKIP_LEAN" = "0" ]; then
  python3 "$HERE/lean_bridge.py" verify --include-hand --generated "$LEAN_GENERATED" \
    --work-dir "$OUT/lean_work" --json-out "$OUT/lean.json"
fi
python3 "$HERE/h04_bridge.py" --json-out "$OUT/features.json"
echo "H03 proof outputs: $OUT"
