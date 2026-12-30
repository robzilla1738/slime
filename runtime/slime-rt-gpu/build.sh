#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")" && pwd)"
OUT="${1:-$ROOT/../../target/slime-rt-gpu}"
mkdir -p "$OUT"

OS="$(uname -s)"
if [[ "$OS" == "Darwin" ]] && command -v xcrun >/dev/null 2>&1; then
  CC_ARR=(xcrun clang)
elif [[ -n "${CC:-}" ]]; then
  CC_ARR=("$CC")
elif command -v clang >/dev/null 2>&1; then
  CC_ARR=(clang)
else
  CC_ARR=(cc)
fi

if [[ "$OS" == "Darwin" ]]; then
  "${CC_ARR[@]}" -fobjc-arc -O2 -Wall -Wextra -Werror \
    "$ROOT/slime_gpu_metal.m" \
    -framework Foundation -framework Metal -framework QuartzCore \
    -o "$OUT/slime_gpu_metal"
  echo "built $OUT/slime_gpu_metal"
fi

if [[ -f /usr/include/vulkan/vulkan.h ]]; then
  "${CC_ARR[@]}" -std=c11 -O2 -Wall -Wextra -Werror "$ROOT/slime_gpu_vulkan.c" -lvulkan -lm -o "$OUT/slime_gpu_vulkan"
  echo "built $OUT/slime_gpu_vulkan (with Vulkan SDK)"
else
  "${CC_ARR[@]}" -std=c11 -O2 -Wall -Wextra -Werror -DSLIME_GPU_NO_VULKAN "$ROOT/slime_gpu_vulkan.c" -o "$OUT/slime_gpu_vulkan"
  echo "built $OUT/slime_gpu_vulkan (explicit unsupported stub; no Vulkan headers)"
fi

"${CC_ARR[@]}" -std=c11 -O2 -Wall -Wextra -Werror "$ROOT/slime_gpu_d3d12.c" -o "$OUT/slime_gpu_d3d12"
echo "built $OUT/slime_gpu_d3d12"
