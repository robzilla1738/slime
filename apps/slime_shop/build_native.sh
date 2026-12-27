#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
repo_root="$(cd "$here/../.." && pwd)"
slime_bin="${SLIME_BIN:-$repo_root/target/release/slime}"
out_dir="${1:-$repo_root/target/shop_native}"
mode="${2:-default}"

mkdir -p "$out_dir"
src="$here/server/main.slime"
extra_flags=()

case "$mode" in
  default)
    ;;
  record)
    extra_flags+=(--record-runtime)
    ;;
  fault-inject)
    extra_flags+=(--fault-inject)
    ;;
  tls)
    src="$here/server/main_tls.slime"
    ;;
  *)
    echo "usage: $0 [out_dir] [default|record|fault-inject|tls]" >&2
    exit 2
    ;;
esac

if [ "${#extra_flags[@]}" -gt 0 ]; then
  "$slime_bin" build "$src" --backend native --release "${extra_flags[@]}" -o "$out_dir"
else
  "$slime_bin" build "$src" --backend native --release -o "$out_dir"
fi
built_name="$(basename "$src" .slime)"
if [ "$built_name" != "slime_shop" ] && [ -f "$out_dir/$built_name" ]; then
  mv "$out_dir/$built_name" "$out_dir/slime_shop"
fi
