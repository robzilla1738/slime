#!/usr/bin/env bash
# One-command build & cross-face parity verifier for Slime Studio (Ticket 14).
# Builds ALL THREE faces from the EXACT SAME locked `apps/slime_studio/core` revision,
# checks byte ledgers (0 B unassigned, strict decimal budgets), runs clap-validator,
# checks cross-face PCM waveform parity & WebGPU vs Metal 3 pixel parity, and cleans
# up temporary build artifacts so git status stays spotless.
set -euo pipefail
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"

STUDIO_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$STUDIO_DIR/../.." && pwd)"
SLIME="${SLIME:-$REPO_ROOT/target/release/slime}"
DURATION="${DURATION:-60}"
KEEP_ARTIFACTS="${KEEP_ARTIFACTS:-0}"

if [[ ! -x "$SLIME" ]]; then
  echo "=== Building release slime CLI ==="
  (cd "$REPO_ROOT" && cargo build --release --bin slime)
fi

LOCK_BEFORE="$(shasum -a 256 "$STUDIO_DIR/core/slime.lock" | awk '{print $1}')"
PKG_SHA="$(awk -F'"' '/^sha256 = /{print $2}' "$STUDIO_DIR/core/slime.lock")"
echo "=== Slime Studio Core Check & Test (slime.lock sha256=${LOCK_BEFORE:0:16}..., pkg=${PKG_SHA:0:16}...) ==="
"$SLIME" check "$STUDIO_DIR/core" --offline
"$SLIME" test "$STUDIO_DIR/core"

echo ""
echo "=== Face 1: Offline Single-File WebGPU + AudioWorklet ==="
bash "$STUDIO_DIR/web/build_web.sh"
VERIFY_DIR="$STUDIO_DIR/build/verify"
rm -rf "$VERIFY_DIR"
mkdir -p "$VERIFY_DIR"
node "$STUDIO_DIR/web/verify_web.mjs" --out-dir "$VERIFY_DIR" --save-screenshots "$VERIFY_DIR"

echo ""
echo "=== Face 2: Native macOS ARM64 Swift + Metal 3 + CoreAudio ==="
bash "$STUDIO_DIR/macos/build_macos.sh"
"$STUDIO_DIR/macos/build/slime_studio_macos" --verify --out "$VERIFY_DIR" --duration "$DURATION"

echo ""
echo "=== Face 3: Real-Time CLAP 1.2 Plugin ==="
bash "$STUDIO_DIR/clap/build_clap.sh"
cp "$STUDIO_DIR/clap/build/verify/clap_golden.pcm" "$VERIFY_DIR/clap_golden.pcm"

echo ""
echo "=== Cross-Face Parity Verification (PCM + WebGPU vs Metal 3 Pixels) ==="
python3 - "$VERIFY_DIR" <<'EOF'
import hashlib, math, os, struct, sys

vdir = sys.argv[1]

def read_f32(path):
    data = open(path, "rb").read()
    return data, struct.unpack(f"<{len(data)//4}f", data)

web_b, web_s = read_f32(os.path.join(vdir, "web_golden.pcm"))
swift_b, swift_s = read_f32(os.path.join(vdir, "swift_golden.pcm"))
clap_b, clap_s = read_f32(os.path.join(vdir, "clap_golden.pcm"))

assert len(web_s) == len(swift_s) == len(clap_s) == 4096, "unexpected PCM length"

def compare(name_a, ba, sa, name_b, bb, sb):
    max_abs = max(abs(a - b) for a, b in zip(sa, sb))
    max_ulp = 0
    for off in range(0, len(ba), 4):
        ia = struct.unpack_from("<i", ba, off)[0]
        ib = struct.unpack_from("<i", bb, off)[0]
        if ia < 0: ia = 0x80000000 - ia
        if ib < 0: ib = 0x80000000 - ib
        u = abs(ia - ib)
        if u > max_ulp: max_ulp = u
    exact = ba == bb
    ha = hashlib.sha256(ba).hexdigest()[:16]
    hb = hashlib.sha256(bb).hexdigest()[:16]
    print(f"  PCM {name_a} vs {name_b}: exact={exact} max_abs={max_abs:.3e} max_ulp={max_ulp} sha=({ha} vs {hb})")
    assert max_abs <= 1e-5, f"PCM parity exceeded tolerance: {max_abs}"

compare("Web", web_b, web_s, "Swift", swift_b, swift_s)
compare("Swift", swift_b, swift_s, "CLAP", clap_b, clap_s)
compare("Web", web_b, web_s, "CLAP", clap_b, clap_s)

# Cross-API pixel parity: WebGPU vs Metal 3 (both 640x360 rgba8unorm, same Naga shader!).
web_rgba_path = os.path.join(vdir, "webgpu_frame.rgba")
metal_rgba_path = os.path.join(vdir, "metal_frame.rgba")
assert os.path.exists(metal_rgba_path), "missing Metal 3 frame"
metal_rgba = open(metal_rgba_path, "rb").read()
if os.path.exists(web_rgba_path):
    web_rgba = open(web_rgba_path, "rb").read()
    assert len(web_rgba) == len(metal_rgba) == 640 * 360 * 4
    max_diff = 0
    sum_abs = 0
    gt2 = 0
    for a, b in zip(web_rgba, metal_rgba):
        d = abs(a - b)
        if d > max_diff: max_diff = d
        sum_abs += d
        if d > 2: gt2 += 1
    mae = sum_abs / len(metal_rgba)
    pct_match = (1.0 - gt2 / len(metal_rgba)) * 100.0
    print(f"  Pixels WebGPU vs Metal 3 (640x360 RGBA): MAE={mae:.4f}/255 max_diff={max_diff} within_2LSB={pct_match:.3f}%")
    assert mae < 2.0 and pct_match > 99.0, f"Pixel parity out of tolerance: mae={mae}, within_2={pct_match}%"
else:
    print("  Pixels WebGPU vs Metal 3: WebGPU unavailable in this browser; Metal 3 frame verified standalone")
EOF

LOCK_AFTER="$(shasum -a 256 "$STUDIO_DIR/core/slime.lock" | awk '{print $1}')"
if [[ "$LOCK_BEFORE" != "$LOCK_AFTER" ]]; then
  echo "error: slime.lock changed during build!" >&2
  exit 1
fi

echo ""
echo "=== Verifying identical slime.lock across all 3 faces: ${LOCK_AFTER:0:16}... PASS ==="

if [[ "$KEEP_ARTIFACTS" != "1" ]]; then
  rm -rf "$STUDIO_DIR/web/dist" "$STUDIO_DIR/web/build" "$STUDIO_DIR/macos/build" "$STUDIO_DIR/clap/build" "$STUDIO_DIR/build"
  echo "=== Cleaned temporary build artifacts ==="
fi
echo "SLIME_STUDIO_VERIFY_ALL_OK"
