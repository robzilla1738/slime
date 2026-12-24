#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
out="${LENS_OUT:-target/lens-native}"
python3 apps/lens/native/test_cli.py "$out/lens"
sample=apps/lens/native/embed.c
"${CC:-cc}" -std=c11 -O2 -Wall -Wextra -Werror -I"$out" "$sample" "$out/liblens_core.a" -o "$out/embed-c"
"${CXX:-c++}" -std=c++17 -O2 -Wall -Wextra -Werror -I"$out" -x c++ "$sample" -x none "$out/liblens_core.a" -o "$out/embed-cxx"
"$out/embed-c"
"$out/embed-cxx"
if [[ "${1:-}" == --desktop ]]; then
  xvfb-run -a -s "-noreset -screen 0 1280x980x24" python3 apps/lens/native/test_desktop.py "$out/lens-x11"
fi
