#!/usr/bin/env bash
# Q02 focused campaign driver for one immutable compiler binary.
# Usage: bash bench/v008/conformance/q02_campaign.sh SLIME_BIN OUT_DIR [--full]
# Each stage writes its own log and exit code; the script never stops early so
# every failure is recorded. Exit status is nonzero if any stage failed.
set -u
slime="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
out="$2"
mode="${3:-}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
cd "$root" || exit 2
summary="$out/summary.tsv"
printf 'stage\texit\tseconds\tlog\n' >"$summary"
failed=0

stage() {
  local name="$1"
  shift
  local log="$out/$name.log"
  local start end rc
  start=$(date +%s)
  "$@" >"$log" 2>&1
  rc=$?
  end=$(date +%s)
  printf '%s\t%s\t%s\t%s\n' "$name" "$rc" "$((end - start))" "$name.log" >>"$summary"
  printf '%-32s exit=%s %ss\n' "$name" "$rc" "$((end - start))"
  [ "$rc" -eq 0 ] || failed=1
}

shasum -a 256 "$slime" | tee "$out/compiler.sha256"

if [ "$mode" = "--full" ]; then
  stage conformance_full node bench/v008/conformance/run.mjs "$slime" "$out/conformance-full"
  stage conformance_full_audit python3 -B bench/v008/conformance/audit.py "$out/conformance-full"
  stage mixed_full node bench/v008/conformance/mixed.mjs "$slime" "$out/mixed-full"
  stage mixed_full_audit python3 -B bench/v008/conformance/mixed_audit.py "$out/mixed-full"
  stage channels_full python3 -B bench/v008/conformance/channels.py --slime "$slime" --out "$out/channels-full"
  stage channels_full_audit python3 -B bench/v008/conformance/channels_audit.py --slime "$slime" --out "$out/channels-full" --self-test
  stage boundary_full python3 -B bench/v008/conformance/boundary.py "$slime" "$out/boundary-full"
  stage boundary_full_verify python3 -B bench/v008/conformance/boundary.py "$slime" "$out/boundary-full" --verify
  stage q02_matrix_full node bench/v008/conformance/q02_matrix.mjs "$slime" "$out/q02-matrix-full" --seed 537264130 --cases 64
else
  stage conformance_smoke node bench/v008/conformance/run.mjs "$slime" "$out/conformance-smoke" --smoke
  stage conformance_smoke_audit python3 -B bench/v008/conformance/audit.py "$out/conformance-smoke" --smoke
  stage mixed_smoke node bench/v008/conformance/mixed.mjs "$slime" "$out/mixed-smoke" --smoke
  stage mixed_smoke_audit python3 -B bench/v008/conformance/mixed_audit.py "$out/mixed-smoke" --smoke
  stage channels_smoke python3 -B bench/v008/conformance/channels.py --slime "$slime" --out "$out/channels-smoke" --smoke
  stage channels_smoke_audit python3 -B bench/v008/conformance/channels_audit.py --slime "$slime" --out "$out/channels-smoke" --self-test --smoke
  stage boundary_selftest python3 -B bench/v008/conformance/boundary_test.py
  stage boundary_smoke python3 -B bench/v008/conformance/boundary.py "$slime" "$out/boundary-smoke" --smoke
  stage q02_matrix_smoke node bench/v008/conformance/q02_matrix.mjs "$slime" "$out/q02-matrix-smoke" --seed 537264130 --cases 4
fi
stage semantics node bench/v008/semantics/run.mjs "$slime" "$out/semantics"
stage float_oracle python3 -B bench/v008/conformance/float_oracle.py "$slime" "$out/float"
stage float_audit python3 -B bench/v008/conformance/float_audit.py "$slime" "$out/float"
stage text node bench/v008/conformance/text.mjs "$slime" "$out/text"
stage text_audit python3 -B bench/v008/conformance/text_audit.py "$out/text"
stage v007_cross_backend node bench/v06/conformance/v007-cross-backend.mjs "$slime" 4
stage slime_gpu_tests cargo test --locked --offline -p slime-gpu --no-fail-fast
if [ "$mode" = "--full" ]; then
  stage runtime_sanitizers python3 -B runtime/contracts/run_sanitizers.py --sanitizers address,thread,undefined --json-out "$out/runtime-sanitizers.json"
  if [ "$(uname -s)" = "Linux" ] && [ -r /proc/self/maps ]; then
    stage jit_asan bash tools/check_jit_asan.sh
  fi
else
  stage runtime_sanitizers python3 -B runtime/contracts/run_sanitizers.py --sanitizers address,undefined --json-out "$out/runtime-sanitizers.json"
fi

echo "summary: $summary"
exit "$failed"
