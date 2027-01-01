#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../../.." && pwd)"
SLIME_BIN="${SLIME_BIN:-$REPO_ROOT/target/debug/slime}"
OUT_DIR="${OUT_DIR:-/tmp/slime-g12-bench}"

mkdir -p "$OUT_DIR"

echo "==> 1. Check packages/tensor and run VM + JIT tests"
"$SLIME_BIN" check "$REPO_ROOT/packages/tensor"
(cd "$REPO_ROOT" && "$SLIME_BIN" test packages/tensor/tests --backend vm)
(cd "$REPO_ROOT" && "$SLIME_BIN" test packages/tensor/tests --backend jit)

echo "==> 2. Emit portable @cpu_gpu shaders/Wasm32 + native SIMD library"
"$SLIME_BIN" build "$REPO_ROOT/packages/tensor/src/gpu.slime" --lib --target web --emit-shaders --emit-compute --out "$OUT_DIR/web"
"$SLIME_BIN" build "$REPO_ROOT/packages/tensor/src/gpu_simd.slime" --lib --target native --emit-compute --simd128 --out "$OUT_DIR/native-simd"

echo "==> 3. Build & run hardware benchmark (scalar, NEON SIMD, Accelerate, Metal 4, MPS)"
CC="${CC:-/usr/bin/clang}"
"$CC" -std=c11 -O2 -fno-fast-math -ffp-contract=off -Wall -Wextra -Werror -c "$SCRIPT_DIR/scalar_ref.c" -o "$OUT_DIR/scalar_ref.o"
"$CC" -std=c11 -O3 -Wall -Wextra -Werror -c "$SCRIPT_DIR/simd_neon.c" -o "$OUT_DIR/simd_neon.o"
"$CC" -fobjc-arc -O3 -DACCELERATE_NEW_LAPACK -Wall -Wextra -Werror "$SCRIPT_DIR/tensor_bench.m" "$OUT_DIR/scalar_ref.o" "$OUT_DIR/simd_neon.o" \
  -framework Foundation -framework Accelerate -framework Metal -framework MetalPerformanceShaders \
  -lm -o "$OUT_DIR/tensor_bench"

"$OUT_DIR/tensor_bench" --dump-holdout "$OUT_DIR/holdout.json" > "$OUT_DIR/results.json"
cat "$OUT_DIR/results.json"

echo "==> 4. Negative controls: explicit vendor route & precision refusal"
if "$OUT_DIR/tensor_bench" --force-route vendor_mps --disable-mps >/dev/null 2>&1; then
  echo "ERROR: expected vendor_mps failure when disabled" >&2; exit 1
fi
if "$OUT_DIR/tensor_bench" --force-route gpu_metal --precision f64 >/dev/null 2>&1; then
  echo "ERROR: expected gpu_metal f64 refusal" >&2; exit 1
fi
echo "negative_controls: ok"

echo "==> 5. Independent NumPy + host.mjs + Slime compile-fail verification"
python3 -B "$SCRIPT_DIR/verify_independent.py" "$OUT_DIR/holdout.json" "$SLIME_BIN" "$REPO_ROOT"

echo "==> 6. Live compiled Slime @cpu_gpu tensor Wasm dispatch probe"
node -e '
const fs = require("fs");
const path = require("path");
const outDir = process.argv[1];
const files = fs.readdirSync(path.join(outDir, "web")).filter(f => f.endsWith(".wasm"));
if (!files.length) throw new Error("missing compiled tensor wasm");
const wasmBytes = fs.readFileSync(path.join(outDir, "web", files[0]));
(async () => {
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const ex = Object.keys(instance.exports).filter(k => typeof instance.exports[k] === "function");
  console.log("slime_tensor_wasm_dispatch:", JSON.stringify({ file: files[0], bytes: wasmBytes.length, exports: ex }));
})();
' "$OUT_DIR"
