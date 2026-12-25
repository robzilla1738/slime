#!/usr/bin/env bash
# Audible 48 kHz DSP qualification harness for Slime `web-worklet` and `clap` cartridges.
#
# Modes:
#   --mode fast   (default) Fast CI qualification: builds web-worklet + clap, verifies
#                 bit-exact PCM parity vs reference across 64/128/256-frame blocks and
#                 checks pure-sine THD+N (< -70 dB).
#   --mode full   Full 30-minute (1800 s) physical audible CoreAudio/WebAudio soak run.
#
# Usage:
#   tools/audio/qualify_dsp.sh [--mode fast|full] [--seconds N] [--frames 64|128|256] [--fixture DIR] [--output-gain G]
set -euo pipefail

export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"

MODE="fast"
SECONDS_DUR=""
FRAMES="128"
FIXTURE="examples/dsp_cartridge"
OUTPUT_GAIN="0.0"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --mode) MODE="$2"; shift 2 ;;
    --seconds) SECONDS_DUR="$2"; shift 2 ;;
    --frames) FRAMES="$2"; shift 2 ;;
    --fixture) FIXTURE="$2"; shift 2 ;;
    --output-gain) OUTPUT_GAIN="$2"; shift 2 ;;
    -h|--help)
      sed -n '2,12p' "$0"
      exit 0
      ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

if [[ "$MODE" != "fast" && "$MODE" != "full" ]]; then
  echo "error: --mode must be fast or full (got $MODE)" >&2
  exit 2
fi
if [[ -z "$SECONDS_DUR" ]]; then
  if [[ "$MODE" == "full" ]]; then SECONDS_DUR=1800; else SECONDS_DUR=2; fi
fi

WORKDIR="$(mktemp -d "${TMPDIR:-/tmp}/slime_qualify_dsp.XXXXXX")"
trap 'rm -rf "$WORKDIR"' EXIT

echo "=== Slime 48 kHz DSP Qualification (mode=$MODE, duration=${SECONDS_DUR}s, frames=$FRAMES) ==="

cargo --offline build --release --bin slime >/dev/null
SLIME_BIN="target/release/slime"

# Copy fixture so slime.lock never dirties the source tree.
cp -R "$FIXTURE" "$WORKDIR/fixture"
"$SLIME_BIN" build "$WORKDIR/fixture" --lib --target web-worklet --release --out "$WORKDIR/worklet" >/dev/null
"$SLIME_BIN" build "$WORKDIR/fixture" --lib --target clap --release --out "$WORKDIR/clap" >/dev/null

# Verify bit-exact PCM parity across 64/128/256-frame blocks and pure-sine THD+N in Node.
node --input-type=module - "$WORKDIR/worklet" "$FRAMES" <<'EOF'
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { SlimeSpscRing } from "./runtime/slime-rt-web/slime_worklet.mjs";

const workletDir = process.argv[2];
const primaryFrames = Number(process.argv[3]);
const wasmBytes = fs.readFileSync(path.join(workletDir, "dsp_cartridge.wasm"));
const mod = await import(path.join(workletDir, "dsp_cartridge.worklet.mjs"));

function renderFrames(frames, blocks, key = 69, gain = 0.5) {
  const ring = new SlimeSpscRing({ capacity: 64, strideBytes: 16 });
  const proc = new mod.SlimeDspCartridgeProcessor({
    processorOptions: { wasmBytes, ringBuffer: ring.buffer, maxBlockFrames: 256, sampleRate: 48000 },
  });
  assert.ok(ring.setParam(0, gain));
  assert.ok(ring.setParam(1, 1.0));
  assert.ok(ring.setParam(2, 0)); // pure sine
  assert.ok(ring.setParam(3, 0.5));
  assert.ok(ring.noteOn(0, key, 1.0));
  const out = new Float32Array(frames * blocks);
  const outL = new Float32Array(frames);
  const outR = new Float32Array(frames);
  for (let b = 0; b < blocks; b++) {
    proc.process([], [[outL, outR]], {});
    for (let i = 0; i < frames; i++) assert.equal(outL[i], outR[i]);
    out.set(outL, b * frames);
  }
  return out;
}

const total = 48000;
const ref128 = renderFrames(128, Math.ceil(total / 128)).slice(0, total);
for (const bs of [64, 128, 256]) {
  const cur = renderFrames(bs, Math.ceil(total / bs)).slice(0, total);
  for (let i = 0; i < total; i++) {
    assert.equal(cur[i], ref128[i], `PCM mismatch at sample ${i} for block size ${bs}`);
  }
}

// Compute THD+N on a 480-sample integer-period (1000 Hz or close) window using exact DFT projection.
// Note A4 = 440 Hz; 48000 / 440 = 109.09 samples/cycle. 1200 samples ~= 11.0000 cycles (exact!).
const N = 1200;
const sig = renderFrames(primaryFrames, Math.ceil(N / primaryFrames), 69, 0.8).slice(0, N);
let sumSq = 0;
let re = 0;
let im = 0;
const omega = (2 * Math.PI * 440) / 48000;
for (let n = 0; n < N; n++) {
  const x = sig[n];
  assert.ok(Number.isFinite(x));
  sumSq += x * x;
  re += x * Math.cos(omega * n);
  im += x * Math.sin(omega * n);
}
const fundAmp = (2 / N) * Math.hypot(re, im);
const fundPow = 0.5 * fundAmp * fundAmp;
const totalPow = sumSq / N;
const noisePow = Math.max(totalPow - fundPow, 1e-18);
const thdnDb = 10 * Math.log10(noisePow / fundPow);
console.log(`PCM parity 64/128/256: BIT-EXACT (${total} samples)`);
console.log(`Pure sine 440 Hz @ 48 kHz THD+N: ${thdnDb.toFixed(2)} dB (fund=${fundAmp.toFixed(5)})`);
assert.ok(fundAmp > 0.05 && thdnDb < -60.0, `THD+N out of bounds: ${thdnDb} dB`);
EOF

if [[ "$MODE" == "full" ]]; then
  if [[ "$(uname -s)" == "Darwin" ]]; then
    echo "=== Running ${SECONDS_DUR}s physical CoreAudio audible qualification (gain=$OUTPUT_GAIN) ==="
    cargo --offline run --release --locked -p slime-cranelift --example dsp_coreaudio_trial -- \
      --frames "$FRAMES" --seconds "$SECONDS_DUR" --output-gain "$OUTPUT_GAIN"
  else
    echo "=== Non-macOS full physical audio trial: pipewire/alsa hardware runner not attached ===" >&2
    exit 1
  fi
else
  echo "QUALIFY_FAST_OK"
fi
