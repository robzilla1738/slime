#!/usr/bin/env bash
# Reproduce every E08 check, control and measurement.
# Usage: experiments/v010/e08/run_experiment.sh RESULTS_DIR
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../../.." && pwd)"
if [ "$#" -ne 1 ]; then
    echo "usage: $0 RESULTS_DIR" >&2
    exit 2
fi
results="$1"
mkdir -p "$results"
build="$here/build"

"$here/build.sh" "$build" | tee "$results/build.txt"
if ! command -v sha256sum >/dev/null 2>&1; then
    sha256sum() { shasum -a 256 "$@"; }
fi
cpu_only=0
if [ "$(uname -s)" != "Darwin" ] || [ "${E08_CPU_ONLY:-0}" = "1" ]; then
    cpu_only=1
fi

head_commit="$(git -C "$root" rev-parse HEAD)"
status_text="$(git -C "$root" status --porcelain)"
binary_sha="$(sha256sum "$build/e08_bench" | awk '{print $1}')"
build_id="${head_commit}-${binary_sha:0:12}"
host="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
{
    echo "git_head=$head_commit"
    echo "git_status_porcelain:"
    printf '%s\n' "$status_text"
    echo "build_id=$build_id"
    echo "binary_sha256=$binary_sha"
    echo "mutant_binary_sha256=$(sha256sum "$build/e08_bench_mutant" | awk '{print $1}')"
    echo "platform=$(uname -srm)"
    echo "os=$(sw_vers -productVersion 2>/dev/null || (. /etc/os-release 2>/dev/null && echo "$PRETTY_NAME") || echo unknown)"
    echo "cpu=$(sysctl -n machdep.cpu.brand_string 2>/dev/null || grep -m1 'model name' /proc/cpuinfo 2>/dev/null | cut -d: -f2- | sed 's/^ //' || echo unknown)"
    echo "ncpu=$(sysctl -n hw.ncpu 2>/dev/null || nproc 2>/dev/null || echo unknown)"
    echo "perf_physical=$(sysctl -n hw.perflevel0.physicalcpu 2>/dev/null || echo unknown)"
    echo "eff_physical=$(sysctl -n hw.perflevel1.physicalcpu 2>/dev/null || echo unknown)"
    echo "mem_bytes=$(sysctl -n hw.memsize 2>/dev/null || awk '/MemTotal/{print $2*1024}' /proc/meminfo 2>/dev/null || echo unknown)"
    echo "cpu_only=$cpu_only"
    if command -v system_profiler >/dev/null 2>&1; then
        system_profiler SPDisplaysDataType 2>/dev/null | grep -E "Chipset Model|Total Number of Cores|Metal Support" | sed 's/^[[:space:]]*/gpu_/'
    fi
    echo "compiler=$(${CC:-$(command -v clang || command -v cc)} --version | head -1)"
    echo "python=$(python3 --version)"
    echo "source_sha256:"
    (cd "$here" && sha256sum gen_kernels.py harness.m harness_cpu.c build.sh check_asm.py score.py protocol.json run_experiment.sh)
    echo "generated_sha256:"
    (cd "$build" && sha256sum kernels.h kernels.c kernels.metal kernel_meta.json scalar.o simd.o simd_mutant.o harness.o)
} >"$results/machine.txt"

# Passing control: bit-exact scalar/SIMD/cores[/GPU] agreement, determinism.
if [ "$cpu_only" -eq 1 ]; then
    "$build/e08_bench" --verify --backends scalar,simd,cores | tee "$results/verify.txt"
else
    "$build/e08_bench" --verify --metal "$build/kernels.metal" | tee "$results/verify.txt"
fi

# Independent Python oracle at small sizes.
for n in 16 64 256; do
    "$build/e08_bench" --dump "$n" "$results/oracle_dump_$n.txt"
    python3 "$here/gen_kernels.py" --oracle-check "$results/oracle_dump_$n.txt" "$n"
done | tee "$results/oracle.txt"
rm -f "$results/oracle_dump_"*.txt

# Failing control: mutant SIMD kernel must be detected.
set +e
"$build/e08_bench_mutant" --verify --kernels 0 --sizes 64 --backends scalar,simd \
    --metal "$build/kernels.metal" >"$results/mutant.txt" 2>&1
mutant_rc=$?
set -e
echo "mutant_exit_code=$mutant_rc" >>"$results/mutant.txt"
if [ "$mutant_rc" -eq 0 ] || ! grep -q "MISMATCH backend=simd kernel=0(add)" "$results/mutant.txt"; then
    echo "failing control was not detected (exit $mutant_rc)" >&2
    exit 1
fi

# Compiler-level SIMD check.
python3 "$here/check_asm.py" "$build/scalar.o" "$build/simd.o" "$results/asm_vector.csv" | tee "$results/asm_check.txt"

# Setup timing for burst analysis.
if [ "$cpu_only" -eq 1 ]; then
    "$build/e08_bench" --setup-json "$results/setup.json" --backends scalar,simd,cores \
        --build-id "$build_id" --host "$host"
    "$build/e08_bench" --bench "$results/bench_raw.csv" --backends scalar,simd,cores \
        --trials 31 --warmup 3 --seed 0xE08 --build-id "$build_id" --host "$host" \
        2>"$results/bench_progress.txt"
else
    "$build/e08_bench" --setup-json "$results/setup.json" --metal "$build/kernels.metal" \
        --build-id "$build_id" --host "$host"

    # Full benchmark: 30 kernels x 10 sizes x 4 backends x 31 paired randomized trials.
    "$build/e08_bench" --bench "$results/bench_raw.csv" --metal "$build/kernels.metal" \
        --trials 31 --warmup 3 --seed 0xE08 --build-id "$build_id" --host "$host" \
        2>"$results/bench_progress.txt"
fi
sha256sum "$results/bench_raw.csv" >"$results/bench_raw.sha256"

if [ "$cpu_only" -eq 0 ]; then
    python3 "$here/score.py" --raw "$results/bench_raw.csv" --setup "$results/setup.json" \
        --meta "$build/kernel_meta.json" --protocol "$here/protocol.json" --outdir "$results" \
        >"$results/score_stdout.txt"
else
    echo "cpu-only run: skipping GPU placement scorer" >"$results/score_stdout.txt"
fi

# Keep the large raw trial table compressed; hash and delete the plain copy.
gzip -9 -c "$results/bench_raw.csv" >"$results/bench_raw.csv.gz"
sha256sum "$results/bench_raw.csv.gz" >"$results/bench_raw.csv.gz.sha256"
rm -f "$results/bench_raw.csv"

echo "wrote results to $results"
