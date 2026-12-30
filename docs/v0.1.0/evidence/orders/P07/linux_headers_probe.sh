#!/usr/bin/env bash
set -euo pipefail

# Reproducible Linux probe across all 6 unmodified P07 C headers:
# sqlite3.h, zlib.h, libpng (png.h), SDL3/SDL.h (pinned release-3.2.8), openssl/ssl.h, stdio.h.
SLIME_BIN="${SLIME_BIN:-./target/release/slime}"
OUT_ROOT="${OUT_ROOT:-/tmp/p07_linux_headers}"
SDL3_DIR="${SDL3_DIR:-/tmp/sdl3_src}"
SDL3_SHA="f6864924f76e1a0b4abaefc76ae2ed22b1a8916e"

if [ ! -x "$SLIME_BIN" ]; then
  echo "missing SLIME_BIN=$SLIME_BIN" >&2
  exit 1
fi

if [ ! -f "$SDL3_DIR/include/SDL3/SDL.h" ]; then
  git clone --depth 1 --branch release-3.2.8 --filter=blob:none --sparse \
    https://github.com/libsdl-org/SDL.git "$SDL3_DIR"
  (cd "$SDL3_DIR" && git sparse-checkout set include)
fi
ACTUAL_SDL_SHA="$(git -C "$SDL3_DIR" rev-parse HEAD)"
if [ "$ACTUAL_SDL_SHA" != "$SDL3_SHA" ]; then
  echo "SDL3 SHA mismatch: expected $SDL3_SHA, got $ACTUAL_SDL_SHA" >&2
  exit 1
fi

rm -rf "$OUT_ROOT"
mkdir -p "$OUT_ROOT"

run_one() {
  local name="$1"
  local hdr="$2"
  shift 2
  local pkg="$OUT_ROOT/$name"
  "$SLIME_BIN" bind "$hdr" --name "${name}_sys" --out "$pkg" "$@" > "$OUT_ROOT/${name}.log" 2>&1
  python3 -c '
import json, pathlib, sys
name, pkg = sys.argv[1], pathlib.Path(sys.argv[2])
lib = (pkg / "src/lib.slime").read_text(encoding="utf-8") if (pkg / "src/lib.slime").exists() else ""
audit_p = pkg / "audit.json"
if audit_p.exists():
    d = json.loads(audit_p.read_text(encoding="utf-8"))
    p = d["trusted_packages"][0]
    syms = len(p["symbols"])
    lin = len(p["linear_handles"])
    skip = len(p["skipped_symbols"])
    print(f"HDR_OK {name}: funcs={syms} linear={lin} skipped={skip}")
else:
    print(f"HDR_OK {name}: lib_bytes={len(lib)}")
' "$name" "$pkg"
  cat "$OUT_ROOT/${name}.log" | tail -n 3
}

run_one sqlite3 /usr/include/sqlite3.h --lib sqlite3
run_one zlib /usr/include/zlib.h --lib z
run_one libpng /usr/include/png.h --lib png
run_one sdl3 "$SDL3_DIR/include/SDL3/SDL.h" --umbrella --lib SDL3
run_one openssl /usr/include/openssl/ssl.h --umbrella --lib ssl
run_one stdio /usr/include/stdio.h --umbrella
