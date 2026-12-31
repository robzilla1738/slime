#!/usr/bin/env bash
# A smoke run must not write a full campaign verdict.
set -euo pipefail
cd "$(dirname "$0")/../.."
mode=${1:-smoke}
case "$mode" in
  full)  extra=(); comparisons=1000; cancel_groups=34 ;;
  smoke) extra=(--smoke); comparisons=12; cancel_groups=1 ;;
  *) echo 'usage: bash bench/v008/qualify.sh [smoke|full]' >&2; exit 2 ;;
esac
parallel=${SLIME_QUALIFY_PARALLEL:-0}
case "$parallel" in
  0) ;;
  1) [[ "$mode" == full ]] || { echo 'Parallel qualification requires full mode' >&2; exit 2; } ;;
  *) echo 'SLIME_QUALIFY_PARALLEL must be 0 or 1' >&2; exit 2 ;;
esac
mixed_jobs=${SLIME_MIXED_JOBS-3}
candidate_jobs=${SLIME_CANDIDATE_JOBS-2}
for jobs in "$mixed_jobs" "$candidate_jobs"; do
  case "$jobs" in
    [1-9]|10) ;;
    *) echo 'SLIME_MIXED_JOBS and SLIME_CANDIDATE_JOBS must be 1 through 10' >&2; exit 2 ;;
  esac
done
slime="$PWD/target/release/slime"
cargo build --release --locked -p slime-cli
export SLIME_BIN="$slime"
out="$(mktemp -d "$PWD/target/qualification-$mode.XXXXXX")"
echo "Evidence directory $out"
python3 -B bench/v008/verify/receipt.py start "$mode" "$slime" "$out"
python3 -B bench/v008/editor/context_test.py "$slime"
python3 -B bench/v008/editor/context_history.py "$slime" ${extra[@]+"${extra[@]}"} | tee "$out/context-history.log"
"$slime" build apps/slime_editor/highlight.slime --release --lib --target web --out target/slime_editor
python3 -B bench/v008/editor/distinct.py "$slime" "$out/distinct.jsonl" ${extra[@]+"${extra[@]}"} >"$out/distinct.json"
python3 -B tools/dist/check-version.py "$slime"
python3 -B tools/dist/test_pack_archive.py
python3 -B tools/dist/test_compare_toolchains.py
python3 -B bench/v008/upgrade/test_install.py
python3 -B bench/v008/verify/test_report.py
python3 -B bench/v008/verify/test_receipt.py
python3 -B bench/v008/verify/test_local.py
python3 -B bench/v008/verify/test_controls.py
python3 -B bench/v008/agents/test_trial.py
python3 -B bench/v008/ci/test_audit.py
python3 -B bench/v008/cases/test_w5_peers.py
python3 -B bench/v008/cases/test_w5_tuples.py
python3 -B bench/v008/cases/record_perf_test.py
python3 -B bench/v008/cases/record_growth_test.py
python3 -B bench/v008/cases/record_matrix_test.py
python3 -B bench/v008/cases/record_perf_verify_test.py
python3 -B bench/v008/verify/test_w5.py
python3 -B bench/v008/verify/test_w5_imports.py
python3 -B apps/order_service/slime_native/test_verify_startup.py
node --test apps/order_service/slime_native/http_client.test.mjs
bash bench/v008/cases/tls.sh "$out/tls-interop" | tee "$out/tls.log"
node tools/validate_editor.mjs
conformance() {
  node bench/v008/conformance/run.mjs "$slime" "$out/conformance" ${extra[@]+"${extra[@]}"}
  python3 -B bench/v008/conformance/audit.py "$out/conformance" ${extra[@]+"${extra[@]}"}
  if [[ "$mode" == smoke ]]; then
    python3 -B bench/v008/conformance/test_conformance_audit.py "$out/conformance"
  fi
  node bench/v008/conformance/text.mjs "$slime" "$out/text"
  python3 -B bench/v008/conformance/text_audit.py "$out/text"
  python3 -B bench/v008/conformance/float_oracle.py "$slime" "$out/float"
  python3 -B bench/v008/conformance/float_audit.py "$slime" "$out/float"
  python3 -B bench/v008/conformance/boundary_test.py
  python3 -B bench/v008/conformance/boundary.py "$slime" "$out/boundary" ${extra[@]+"${extra[@]}"}
  python3 -B bench/v008/conformance/boundary.py "$slime" "$out/boundary" --verify ${extra[@]+"${extra[@]}"}
  node bench/v008/conformance/mixed.mjs "$slime" "$out/mixed-values" ${extra[@]+"${extra[@]}"}
  python3 -B bench/v008/conformance/mixed_audit.py "$out/mixed-values" ${extra[@]+"${extra[@]}"}
  python3 -B bench/v008/conformance/channels.py --slime "$slime" --out "$out/channels" ${extra[@]+"${extra[@]}"}
  python3 -B bench/v008/conformance/channels_audit.py --slime "$slime" --out "$out/channels" \
    --self-test ${extra[@]+"${extra[@]}"}
}

mixed_edits() {
  python3 -B bench/v008/selection/campaign.py "$slime" "$out/mixed" --jobs "$mixed_jobs"
}

services() {
  node bench/v008/semantics/run.mjs "$slime" "$out/semantics"
  node bench/v008/editor/parity.mjs "$slime" "$comparisons" | tee "$out/editor.log"
  node bench/v008/selection/run.mjs "$slime" "$comparisons" 8401 >"$out/selection.jsonl"
  if [[ "$parallel" == 0 ]]; then conformance; fi
  bash apps/dispatch/server/build.sh
  python3 -B apps/dispatch/server/verify.py | tee "$out/server.log"
  bash apps/dispatch/compute/build.sh
  node apps/dispatch/bundle.mjs
  node --test --test-reporter=tap apps/dispatch/web/runner.test.cjs | tee "$out/dispatch-runner.log"
  node apps/dispatch/compute/verify.mjs | tee "$out/compute.log"
  python3 -B apps/dispatch/replay/reproduce.py --slime "$slime" --report "$out/incident.json"
  python3 -B bench/v008/cases/purchases/run.py --slime "$slime" --out "$out/purchases"
  python3 -B bench/v008/cases/purchases/reduce.py --slime "$slime" --out "$out/reduction"
  python3 -B bench/v008/cases/purchases/redaction.py --slime "$slime" --out "$out/redaction"
  python3 -B bench/v008/cases/record_policy.py --slime "$slime" --out "$out/record-policy"
  if [[ $(uname -s) == Linux ]]; then
    python3 -B bench/v008/cases/record_tables.py --slime "$slime" --out "$out/record-tables"
  fi
  python3 -B bench/v008/cases/purchases/cancellation.py --slime "$slime" --out "$out/purchases-cancel"
  python3 -B bench/v008/cases/purchases/cancel_precedence.py --slime "$slime" \
    --capture "$out/purchases-cancel/commit/register.slimerun" --out "$out/cancel-precedence"
  python3 -B bench/v008/cases/purchases/cancel_rotation.py --slime "$slime" \
    --groups "$cancel_groups" --jobs "$candidate_jobs" --out "$out/cancel-edits"
  python3 -B bench/v008/cases/purchases/test_cancel_edits.py --slime "$slime" --out "$out/cancel-edits"
  python3 -B bench/v008/cases/purchases/contention.py --slime "$slime" --out "$out/contention"
  if [[ "$mode" == full ]]; then
    python3 -B bench/v007/agent_bench/run.py --cli "$slime" --mode self-test --out "$out/decoys.json"
    SLIME="$slime" SLIME_ORDER_FAULT_INJECT=1 bash apps/order_service/slime_native/build.sh "$out/order"
    SLIME="$slime" SLIME_ORDER_RECORD=1 SLIME_ORDER_FAULT_INJECT=1 \
      bash apps/order_service/slime_native/build.sh "$out/order-record"
    python3 -B bench/v008/cases/pipeline.py "$slime" "$out/order-record/slime_order" "$out/pipeline"
    SLIME_ORDER_BIN="$out/order/slime_order" node --test --test-reporter=tap \
      apps/order_service/slime_native/verify_connections.mjs | tee "$out/order/connections.log"
    SLIME_ORDER_BIN="$out/order/slime_order" node --test --test-reporter=tap \
      apps/order_service/slime_native/verify_writes.mjs | tee "$out/order/writes.log"
    bash apps/slime_shop/build_native.sh "$out/shop-http" default
    cp target/dispatch/dispatch "$out/dispatch-server"
    python3 -B bench/v008/cases/close.py "$out/shop-http/slime_shop" "$out/dispatch-server" "$out/close"
    python3 -B apps/slime_shop/tests/checkout_reuse.py "$out/shop-http/slime_shop" | tee "$out/shop-http/writes.log"
    bash apps/slime_shop/build_native.sh "$out/shop-tls" tls
    python3 -B apps/slime_shop/tests/checkout_reuse.py "$out/shop-tls/slime_shop" --tls | tee "$out/shop-tls/writes.log"
    python3 -B apps/slime_shop/tests/startup.py "$out/shop-http/slime_shop" "$out/shop-tls/slime_shop" \
      | tee "$out/shop-startup.log"
    TMPDIR="$out/order" SLIME_GRANT_NET=loopback SLIME_GRANT_DB="$out/order/" \
      SLIME_GRANT_FS_ROOT="$out/order" node bench/v007/w5/harness.mjs --mode full \
      --server-cmd "\"$out/order/slime_order\" --db {db} --port {port} --fault {fault}" \
      | tee "$out/order/protocol.log"
    python3 -B bench/v008/cases/heap.py --slime "$slime" --out "$out/heap.json"
    python3 -B bench/v008/cases/shop_heap.py --slime "$slime" --out "$out/shop-heap.json"
    python3 -B bench/v008/cases/shop_schedule.py --slime "$slime" --out "$out/shop-schedule.json"
    python3 -B bench/v008/cases/startup.py --slime "$slime" | tee "$out/startup.log"
    python3 -B apps/order_service/slime_native/verify_startup.py --slime "$slime" --out "$out/w5-handoff"
    python3 -B bench/v008/cases/interrupted.py --slime "$slime" --out "$out/interrupted.json" | tee "$out/interrupted.log"
    python3 -B bench/v008/cases/history.py --slime "$slime" --out "$out/history.json"
    python3 -B bench/v008/packages/verify.py "$slime" | tee "$out/packages.jsonl"
    python3 -B bench/v008/peers/dispatch.py --slime "$slime" --out "$out/peer"
    if [[ "$parallel" == 0 ]]; then mixed_edits; fi
    # Correctness trials only. Neither observation setting applies to the load test.
    local SLIME_LAUNCH_EVIDENCE="$out/launch-failures" SLIME_TRACE_STARTUP=1
    export SLIME_LAUNCH_EVIDENCE SLIME_TRACE_STARTUP
    for service in shop w5 dispatch; do
      python3 -B "bench/v008/cases/$service.py" --slime "$slime"
      python3 -B bench/v008/cases/campaign.py "$service" --slime "$slime" --jobs "$candidate_jobs" --out "$out/$service.json"
    done
    python3 -B bench/v008/cases/audit.py --slime "$slime" "$out"/{shop,w5,dispatch}.json
  fi
}

if [[ "$parallel" == 1 ]]; then
  # Independent correctness workloads use the same frozen compiler, with
  # disjoint output directories. Never benchmark speed or energy in this mode.
  conformance >"$out/conformance.log" 2>&1 &
  conformance_pid=$!
  mixed_edits >"$out/mixed.log" 2>&1 &
  mixed_pid=$!
  services >"$out/services.log" 2>&1 &
  services_pid=$!
  failed=0
  for job in "$conformance_pid:conformance" "$mixed_pid:mixed" "$services_pid:services"; do
    if ! wait "${job%%:*}"; then
      failed=1
      echo "Qualification failed in ${job#*:}. See $out/${job#*:}.log" >&2
      tail -n 15 "$out/${job#*:}.log" >&2
    fi
  done
  if [[ "$failed" != 0 ]]; then exit 1; fi
else
  services
fi
# Audit scalar output, adapter growth and copy volume on the frozen point set.
# The CPU profile makes no latency claim. Never include traced calls in timings.
python3 -B apps/dispatch/compute/measure.py dispatch_cpu "$out/dispatch-cpu"
# Run only after the CPU-heavy campaigns have joined. Keep diagnostic
# binaries and nonstandard workload settings out of the release receipt.
if [[ "$mode" == full ]]; then
  load_rc=0
  SLIME_ORDER_BIN="$out/order/slime_order" EXTRAS_JSON="$out/order/load.json" \
    node apps/order_service/slime_native/verify_extras.mjs 2>&1 | tee "$out/order/load.log" || load_rc=$?
  # Reopen the SQLite snapshots even when the client saw a transport failure.
  # A balanced ledger never excuses a failed workload or a missing observation.
  python3 -B bench/v008/verify/w5_imports.py "$out/order/load.json.imports" "$out/order/slime_order" \
    2>&1 | tee "$out/order/load.audit.log"
  if [[ "$load_rc" != 0 ]]; then exit "$load_rc"; fi
fi
python3 -B bench/v008/verify/receipt.py finish "$mode" "$slime" "$out"
echo "Slime 0.0.8 $mode compiler and service checks passed"
