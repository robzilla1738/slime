#!/usr/bin/env bash
# Release-mode wall-clock timing & memory plateau gate, separated from functional CI.
# On Linux, records /proc/stat CPU steal before/after every step so KVM noise is
# reported explicitly as inconclusive instead of silently masked or misattributed.
#
# Usage:
#   tools/perf_gate.sh [--allow-noisy-host] [--with-w5]
set -euo pipefail

ALLOW_NOISY=0
WITH_W5=0
for arg in "$@"; do
  case "$arg" in
    --allow-noisy-host) ALLOW_NOISY=1 ;;
    --with-w5) WITH_W5=1 ;;
    -h|--help)
      sed -n '2,7p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      exit 2
      ;;
  esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$ROOT"

MAX_STEAL_PCT="${SLIME_MAX_STEAL_PCT:-5.0}"
PASS=0
FAIL=0
NOISY=0
RESULTS=()

# Read aggregate CPU counters (total, steal) from Linux /proc/stat.
read_cpu_stat() {
  if [[ -r /proc/stat ]]; then
    awk '/^cpu / {
      total = 0;
      for (i = 2; i <= NF; i++) total += $i;
      steal = (NF >= 9 ? $9 : 0);
      printf "%s %s\n", total, steal;
      exit;
    }' /proc/stat
  fi
}

steal_pct_between() {
  local before="$1" after="$2"
  if [[ -z "$before" || -z "$after" ]]; then
    echo "n/a"
    return
  fi
  awk -v b="$before" -v a="$after" 'BEGIN {
    split(b, B, " "); split(a, A, " ");
    dt = A[1] - B[1]; ds = A[2] - B[2];
    if (dt <= 0) { print "0.00"; exit; }
    printf "%.2f", (100.0 * ds) / dt;
  }'
}

is_noisy() {
  local steal="$1"
  [[ "$steal" != "n/a" ]] && awk -v s="$steal" -v m="$MAX_STEAL_PCT" 'BEGIN { exit !(s > m) }'
}

run_perf_step() {
  local label="$1"
  shift
  echo ""
  echo "==> $label"
  local b a steal rc=0
  b="$(read_cpu_stat || true)"
  if "$@"; then
    rc=0
  else
    rc=$?
  fi
  a="$(read_cpu_stat || true)"
  steal="$(steal_pct_between "$b" "$a")"
  if [[ "$rc" -eq 0 ]]; then
    if is_noisy "$steal"; then
      echo "    [warn] steal=${steal}% > ${MAX_STEAL_PCT}% (passed despite host noise)"
    else
      echo "    steal=${steal}%"
    fi
    PASS=$((PASS + 1))
    RESULTS+=("[PASS] $label (steal=${steal}%)")
  elif is_noisy "$steal"; then
    NOISY=$((NOISY + 1))
    RESULTS+=("[INCONCLUSIVE] $label (steal=${steal}% > ${MAX_STEAL_PCT}%)")
  else
    FAIL=$((FAIL + 1))
    RESULTS+=("[FAIL] $label (steal=${steal}%)")
  fi
}

export SLIME_ENFORCE_TIMING=1
export RUST_TEST_THREADS=1

run_perf_step "cranelift: diff_table_ops_extended_and_callback_hot_swap (release)" \
  cargo test --locked --release -p slime-cranelift --test differential \
  diff_table_ops_extended_and_callback_hot_swap -- --exact --nocapture

run_perf_step "cranelift: ticket11_dsp_48khz_deadlines_and_live_edit_latency_audit (release)" \
  cargo test --locked --release -p slime-cranelift --test dsp_and_live_audit \
  ticket11_dsp_48khz_deadlines_and_live_edit_latency_audit -- --exact --nocapture

run_perf_step "slime-db: semantic_queries_on_golden_particle_arena_and_landing_flight (release)" \
  cargo test --locked --release -p slime-db --test db_suite \
  semantic_queries_on_golden_particle_arena_and_landing_flight -- --exact --nocapture

run_perf_step "slime-lsp: full_lsp_session_over_stdio_framing_on_golden_examples (release)" \
  cargo test --locked --release -p slime-lsp --test lsp_e2e \
  full_lsp_session_over_stdio_framing_on_golden_examples -- --exact --nocapture

run_perf_step "slime-live: w07_1000_updates_under_concurrent_load_zero_loss_and_sub_5ms_pause (release)" \
  cargo test --locked --release -p slime-live --test w07_live_update \
  w07_1000_updates_under_concurrent_load_zero_loss_and_sub_5ms_pause -- --exact --nocapture

run_perf_step "order_service: memory-plateau.test.mjs" \
  bash -c '
    set -euo pipefail
    out="${W5_OUT:-target/w5/importer}"
    if [[ ! -f "$out/slime_importer.wasm" ]]; then
      mkdir -p "$out"
      work="$(mktemp -d "${TMPDIR:-/tmp}/slime-perf-w5.XXXXXX")"
      trap "rm -rf \"$work\"" EXIT
      mkdir -p "$work/apps/slime_importer" "$work/packages/order_policy"
      cp -R apps/slime_importer/{src,slime.toml} "$work/apps/slime_importer/"
      cp -R packages/order_policy/{src,slime.toml} "$work/packages/order_policy/"
      cargo build --locked --release -p slime-cli --bin slime
      ./target/release/slime build "$work/apps/slime_importer" --lib --target web --release --out "$out"
    fi
    IMPORTER_WASM="$out/slime_importer.wasm" node --test apps/order_service/test/memory-plateau.test.mjs
  '

if [[ "$WITH_W5" -eq 1 ]]; then
  run_perf_step "order_service: W5 40-run latency + endurance" \
    bash -c '
      set -euo pipefail
      out="${W5_OUT:-target/w5/importer}"
      if [[ ! -f "$out/rust_importer.wasm" ]]; then
        rustc --edition 2021 --target wasm32-unknown-unknown --crate-type cdylib \
          -C opt-level=3 -C panic=abort -C strip=symbols \
          bench/v03/rust/w5_service.rs -o "$out/rust_importer.wasm"
      fi
      raw="$(mktemp "${TMPDIR:-/tmp}/slime-w5-full.XXXXXX.jsonl")"
      trap "rm -f \"$raw\"" EXIT
      W5_OUT="$out" node bench/v03/w5_service.mjs > "$raw"
      report="$(node apps/order_service/test/trial-report.mjs "$raw")"
      printf "%s\n" "$report"
      python3 -c "import json, sys; r = json.loads(sys.argv[1]); assert r[\"eligibleRuns\"] == 40, r; assert r[\"latencyMisses\"] == 0, r" "$report"
      IMPORTER_WASM="$out/slime_importer.wasm" node apps/order_service/test/endurance.mjs
    '
fi

echo ""
echo "=== Slime Perf Gate Summary ($PASS passed, $FAIL failed, $NOISY noisy) ==="
for line in "${RESULTS[@]}"; do
  echo "  $line"
done

if [[ "$FAIL" -ne 0 ]]; then
  exit 1
fi
if [[ "$NOISY" -ne 0 && "$ALLOW_NOISY" -eq 0 ]]; then
  exit 1
fi
