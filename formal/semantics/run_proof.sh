#!/usr/bin/env bash
# Reproduce the H03 proof suite.
#
#   SLIME=/path/to/built/slime OUT=/path/to/report-dir bash formal/semantics/run_proof.sh
#
# Optional env:
#   H03_COUNT (default 1100000)          generated interpreter/oracle programs
#   H03_WORKERS (default 4)              parallel generator workers
#   H03_BACKEND_CASES (default 1000)     generated programs in backend batches
#   H03_BATCH_SIZE (default 1000)        programs per backend module
#   H03_TRAP_PER_KIND (default 2)        trap programs per trap kind per backend
#   H03_REJECT_SAMPLES (default 10000)   generated rejected programs via Slime check
#   H03_LEAN_GENERATED (default 1000)    generated programs run in Lean evaluator
#   H03_REJECT_CORE (default 10000)      generated reject programs via Core checker
#   H03_UNIQUE_COUNT (default 1100000)   rendered-AST uniqueness audit
#   H03_BULK_BACKEND (default all)       all four engines, one engine, or empty for a partial run
#   H03_BULK_SEED_END (default 1100000)  seeds scanned for bulk backend value programs
#   H03_BULK_WORKERS (default 4)         parallel batch workers for bulk backend
#   H04_ROOT (default repo)              checkout containing conformance/table.toml
#   H03_FUZZ (default sibling of SLIME)  compiled H07 generator
#   H03_SKIP_LEAN (0/1, default 0)       set 1 only to run without a Lean toolchain
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
: "${SLIME:?set SLIME to a built slime binary}"
: "${OUT:=$(mktemp -d)}"
mkdir -p "$OUT"
cd "$ROOT"

COUNT="${H03_COUNT:-1100000}"
WORKERS="${H03_WORKERS:-4}"
BACKEND_CASES="${H03_BACKEND_CASES:-1000}"
BATCH_SIZE="${H03_BATCH_SIZE:-1000}"
TRAP_PER_KIND="${H03_TRAP_PER_KIND:-2}"
REJECT_SAMPLES="${H03_REJECT_SAMPLES:-10000}"
LEAN_GENERATED="${H03_LEAN_GENERATED:-1000}"
REJECT_CORE="${H03_REJECT_CORE:-10000}"
UNIQUE_COUNT="${H03_UNIQUE_COUNT:-1100000}"
BULK_BACKEND="${H03_BULK_BACKEND-all}"
BULK_SEED_END="${H03_BULK_SEED_END:-1100000}"
BULK_WORKERS="${H03_BULK_WORKERS:-4}"
SKIP_LEAN="${H03_SKIP_LEAN:-0}"
H04_ROOT="${H04_ROOT:-$ROOT}"
H03_FUZZ="${H03_FUZZ:-$(dirname "$SLIME")/slime-fuzz}"
if [[ ! -x "$H03_FUZZ" ]]; then
  echo "Set H03_FUZZ to the H07 slime-fuzz executable." >&2
  exit 1
fi

python3 -B -m unittest discover -s "$HERE/tests" -p 'test_*.py'
python3 "$HERE/h04_bridge.py" --strict --table "$H04_ROOT/conformance/table.toml" \
  --root "$H04_ROOT" --json-out "$OUT/features.json" >"$OUT/features.log"
for suite in features library; do
  args=(--root "$H04_ROOT" --slime "$SLIME" --out "$OUT/h04-$suite")
  if [[ "$SKIP_LEAN" == 0 ]]; then args+=(--lean); fi
  if [[ "$suite" == library ]]; then args+=(--strict); fi
  python3 "$HERE/h04_$suite.py" "${args[@]}"
done
"$H03_FUZZ" check --slime "$SLIME" --dir "$OUT/h07-check" --seed 20261229 --count 16
"$H03_FUZZ" generate --seed 20261229 --count 16 --out "$OUT/h07-positive"
python3 "$HERE/h07_bridge.py" --dir "$OUT/h07-positive" --out "$OUT/h07-core" --slime "$SLIME"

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
if [[ "$BULK_BACKEND" == all ]]; then
  export HERE SLIME OUT BULK_SEED_END BATCH_SIZE
  mkdir -p "$OUT/blocks"
  for ((start=0; start<BULK_SEED_END; start+=10000)); do
    for engine in vm jit native wasm; do
      printf '%s %d\n' "$engine" "$start"
    done
  done | xargs -n 2 -P "$BULK_WORKERS" bash -c '
    set -eu
    end=$(($2 + 10000))
    if (( end > BULK_SEED_END )); then end=$BULK_SEED_END; fi
    size=$BATCH_SIZE
    if [[ "$1" == wasm ]] && (( size > 500 )); then size=500; fi
    dest="$OUT/blocks/$1-$2"
    python3 "$HERE/runner.py" bulk-backend --exact --slime "$SLIME" --backend "$1" \
      --seed-start "$2" --seed-end "$end" --batch-size "$size" --workers 1 \
      --out "$dest" --json-out "$dest.json" >"$dest.log" || exit 255
  ' checkpoint
  python3 "$HERE/campaign.py" --blocks "$OUT/blocks" --interpreter "$OUT/interp.json" \
    --unique "$OUT/uniqueness.json" --slime "$SLIME" --json-out "$OUT/campaign.json"
elif [ -n "$BULK_BACKEND" ]; then
  python3 "$HERE/runner.py" bulk-backend --exact --slime "$SLIME" --backend "$BULK_BACKEND" \
    --seed-start 0 --seed-end "$BULK_SEED_END" --batch-size "$BATCH_SIZE" \
    --workers "$BULK_WORKERS" --out "$OUT/bulk" --json-out "$OUT/bulk.json"
fi
if [ "$SKIP_LEAN" = "0" ]; then
  python3 "$HERE/lean_bridge.py" verify --include-hand --generated "$LEAN_GENERATED" \
    --work-dir "$OUT/lean_work" --json-out "$OUT/lean.json"
fi
if [[ "$SKIP_LEAN" != 0 || "$BULK_BACKEND" != all ]]; then
  echo "Partial run. Full qualification requires Lean and all four engines." >&2
fi
echo "H03 proof outputs: $OUT"
