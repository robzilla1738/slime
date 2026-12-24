#!/usr/bin/env bash
# Unified Slime CI / verification ratchet script.
# Runs:
#   1. Host toolchain smoke verification (tools/check_env.sh --verify)
#   2. Root Rust workspace tests + strict clippy (-D warnings)
#   3. Any standalone [workspace] crates under crates/*/Cargo.toml
#   4. runtime/slime-rt-web/ tests (self_test.mjs + test_app_bundle.mjs)
#   5. runtime/slime-rt-c/ tests (clang, gcc, C++17 header, freestanding, ASan+UBSan)
#   6. runtime/slime-rt-native/ tests (clang, gcc, ASan+UBSan, PNG/WAV/PPM artifact check)

set -u

RUNTIME_ONLY=0
for arg in "$@"; do
  case "$arg" in
    --runtime-only) RUNTIME_ONLY=1 ;;
    -h|--help)
      sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'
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
cd "$ROOT" || exit 1

PASS=0
FAIL=0
RESULTS=()

run_step() {
  local label="$1"
  shift
  echo ""
  echo "==> $label"
  if "$@"; then
    PASS=$((PASS + 1))
    RESULTS+=("[PASS] $label")
  else
    FAIL=$((FAIL + 1))
    RESULTS+=("[FAIL] $label")
  fi
}

run_c_suite() {
  local tmp rc=0
  tmp="$(mktemp -d "${TMPDIR:-/tmp}/slime-ci-c.XXXXXX")" || return 1

  if ! (
    clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic \
      runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/test_slime_rt.c -o "$tmp/t_clang" && "$tmp/t_clang" || exit 1
    gcc -std=c11 -O2 -Wall -Wextra -Werror -pedantic \
      runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/test_slime_rt.c -o "$tmp/t_gcc" && "$tmp/t_gcc" || exit 1
    clang++ -std=c++17 -Wall -Wextra -Werror -fsyntax-only -Iruntime/slime-rt-c -x c++ - << 'EOF' || exit 1
#include "slime_rt.h"
static_assert(sizeof(SlimeId) == 8, "id");
static_assert(sizeof(SlimeMat4) == 64, "mat4");
int main() { return SLIME_TRAP_OK; }
EOF
    clang -std=c11 -Os -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding \
      -c runtime/slime-rt-c/slime_rt.c -o "$tmp/slime_rt_free.o" || exit 1
    local undef
    undef="$(nm -u "$tmp/slime_rt_free.o")"
    if [ -n "$undef" ]; then
      echo "ERROR: freestanding slime_rt.o has undefined symbols: $undef" >&2
      exit 1
    fi
    clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=address,undefined -fno-omit-frame-pointer \
      runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/test_slime_rt.c -o "$tmp/t_asan" && "$tmp/t_asan" || exit 1
  ); then
    rc=1
  fi

  rm -rf "$tmp"
  return "$rc"
}

run_native_suite() {
  local tmp rc=0
  tmp="$(mktemp -d "${TMPDIR:-/tmp}/slime-ci-native.XXXXXX")" || return 1

  if ! (
    clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic \
      runtime/slime-rt-c/slime_rt.c runtime/slime-rt-native/slime_native_host.c runtime/slime-rt-native/test_native_host.c \
      -o "$tmp/n_clang" && "$tmp/n_clang" "$tmp" || exit 1
    gcc -std=c11 -O2 -Wall -Wextra -Werror -pedantic \
      runtime/slime-rt-c/slime_rt.c runtime/slime-rt-native/slime_native_host.c runtime/slime-rt-native/test_native_host.c \
      -o "$tmp/n_gcc" && "$tmp/n_gcc" || exit 1
    clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=address,undefined -fno-omit-frame-pointer \
      runtime/slime-rt-c/slime_rt.c runtime/slime-rt-native/slime_native_host.c runtime/slime-rt-native/test_native_host.c \
      -o "$tmp/n_asan" && "$tmp/n_asan" || exit 1
    clang++ -std=c++17 -Wall -Wextra -Werror -fsyntax-only -Iruntime/slime-rt-native -x c++ - << 'EOF' || exit 1
#include "slime_native_host.h"
int main() { return SLIME_TRAP_OK; }
EOF

    python3 - "$tmp" << 'EOF' || exit 1
import os, struct, sys, wave, zlib

d = sys.argv[1]
ppm_path = os.path.join(d, "scene.ppm")
png_path = os.path.join(d, "scene.png")
wav_path = os.path.join(d, "synth.wav")

# Verify binary P6 PPM.
ppm = open(ppm_path, "rb").read()
assert ppm.startswith(b"P6\n160 120\n255\n"), "bad PPM header"
assert len(ppm) == len(b"P6\n160 120\n255\n") + 160 * 120 * 3, "bad PPM size"

# Verify PNG signature, CRCs, IHDR, zlib IDAT stream, and decompressed scanline length.
png = open(png_path, "rb").read()
assert png[:8] == b"\x89PNG\r\n\x1a\n", "bad PNG signature"
pos = 8
idat = bytearray()
saw_ihdr = saw_iend = False
while pos < len(png):
    length = struct.unpack(">I", png[pos:pos+4])[0]
    ctype = png[pos+4:pos+8]
    data = png[pos+8:pos+8+length]
    crc = struct.unpack(">I", png[pos+8+length:pos+12+length])[0]
    assert (zlib.crc32(ctype + data) & 0xFFFFFFFF) == crc, f"CRC mismatch in {ctype!r}"
    if ctype == b"IHDR":
        w, h, bd, ct = struct.unpack(">IIBB", data[:10])
        assert (w, h, bd, ct) == (160, 120, 8, 6), f"bad IHDR {(w,h,bd,ct)}"
        saw_ihdr = True
    elif ctype == b"IDAT":
        idat.extend(data)
    elif ctype == b"IEND":
        saw_iend = True
    pos += 12 + length
assert saw_ihdr and saw_iend, "missing IHDR or IEND"
raw = zlib.decompress(bytes(idat))
assert len(raw) == (1 + 160 * 4) * 120, f"bad raw PNG len {len(raw)}"

# Verify RIFF/WAVE 48 kHz 16-bit stereo PCM.
with wave.open(wav_path, "rb") as wf:
    assert wf.getnchannels() == 2
    assert wf.getsampwidth() == 2
    assert wf.getframerate() == 48000
    assert wf.getnframes() == 4800
print("Artifacts verified: scene.ppm, scene.png (valid CRC+zlib RGBA), synth.wav (48kHz stereo PCM16).")
EOF
  ); then
    rc=1
  fi

  rm -rf "$tmp"
  return "$rc"
}

run_step "toolchain: tools/check_env.sh --verify" ./tools/check_env.sh --verify

if [ "$RUNTIME_ONLY" -eq 0 ]; then
  if [ -f Cargo.toml ]; then
    run_step "rust workspace: cargo test --workspace" cargo test --workspace
    run_step "rust workspace: cargo clippy --workspace --all-targets -- -D warnings" \
      cargo clippy --workspace --all-targets -- -D warnings
  fi

  # Detect and verify any standalone [workspace] crates not yet joined into root Cargo.toml.
  for manifest in crates/*/Cargo.toml; do
    [ -f "$manifest" ] || continue
    if grep -q '^\[workspace\]' "$manifest"; then
      crate_dir="$(dirname "$manifest")"
      run_step "standalone ($crate_dir): cargo test" cargo test --manifest-path "$manifest"
      run_step "standalone ($crate_dir): cargo clippy -D warnings" \
        cargo clippy --manifest-path "$manifest" --all-targets -- -D warnings
    fi
  done
fi

run_step "runtime-web: self_test.mjs" node runtime/slime-rt-web/self_test.mjs
run_step "runtime-web: test_app_bundle.mjs" node runtime/slime-rt-web/test_app_bundle.mjs
run_step "runtime-c: clang/gcc/C++17/freestanding/ASan+UBSan" run_c_suite
run_step "runtime-native: clang/gcc/ASan+UBSan/PPM+PNG+WAV" run_native_suite
run_step "runtime-native-x11: tools/measure_native_ladder.sh" ./tools/measure_native_ladder.sh
run_step "importer: 32-config bounded failures" node apps/slime_importer/clients/test_bounded_failures.mjs
run_step "editor: tools/validate_editor.mjs" node tools/validate_editor.mjs

echo ""
echo "=== Slime CI Summary ($PASS passed, $FAIL failed) ==="
for line in "${RESULTS[@]}"; do
  echo "  $line"
done

[ "$FAIL" -eq 0 ]
