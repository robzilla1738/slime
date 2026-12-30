#!/bin/sh
# Build and run all E01 checks: oracle/helper self-tests, software device,
# direct Metal runner, and the independent Chrome WebGPU runner.
# Usage: ./run_experiment.sh [output-dir]
set -eu
cd "$(dirname "$0")"
./build.sh
out=${1:-build/results}
mkdir -p "$out"
./build/bin/oracle_selftest > "$out/oracle_selftest.txt" 2>&1
./build/bin/helpers_selftest > "$out/helpers_selftest.txt" 2>&1
./build/bin/software_device --json > "$out/software_device.jsonl" 2>&1
./build/bin/runner build/data kernels.metal > "$out/metal_runner.csv" 2> "$out/metal_runner.err"
node webgpu_runner.mjs build/data "$out/webgpu.json" > /dev/null 2> "$out/webgpu.err"
echo "E01 results in $out"
