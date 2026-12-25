#!/usr/bin/env bash
set -euo pipefail
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
STUDIO_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$STUDIO_DIR/../.." && pwd)"
SLIME="${SLIME:-$REPO_ROOT/target/release/slime}"
OUT="$SCRIPT_DIR/dist"
STAGE="$SCRIPT_DIR/build"

if [[ ! -x "$SLIME" ]]; then
  echo "error: slime binary not found at $SLIME (run cargo build --release --bin slime)" >&2
  exit 1
fi

rm -rf "$OUT" "$STAGE"
mkdir -p "$OUT" "$STAGE/web" "$STAGE/worklet"
cp -R "$STUDIO_DIR/core" "$STAGE/core"

echo "=== [Web] Building Slime Studio core (web + web-worklet + simd128) ==="
# Stage a copy because slime.lock binds a single target ("native" vs "web") — see E0221 dogfood note.
"$SLIME" build "$STAGE/core" --lib --target web --release --offline --simd128 --out "$STAGE/web"
"$SLIME" build "$STAGE/core" --lib --target web-worklet --release --offline --simd128 --locked --emit-shaders --out "$STAGE/worklet"
EXPECTED_SHA="$(awk -F'"' '/^sha256 = /{print $2}' "$STUDIO_DIR/core/slime.lock")"
ACTUAL_SHA="$(awk -F'"' '/^sha256 = /{print $2}' "$STAGE/core/slime.lock")"
if [[ "$EXPECTED_SHA" != "$ACTUAL_SHA" ]]; then
  echo "error: web build package sha256 ($ACTUAL_SHA) != committed slime.lock ($EXPECTED_SHA)" >&2
  exit 1
fi
echo "  package sha256 verified against core/slime.lock: $ACTUAL_SHA"

echo "=== [Web] Verifying 0 B unassigned byte ledger ==="
"$SLIME" size "$STAGE/web/slime_studio_core.wasm" --why --source "$STUDIO_DIR/core/src/main.slime" --target web --json > "$STAGE/web_why.json"
"$SLIME" size "$STAGE/worklet/slime_studio_core.wasm" --why --source "$STUDIO_DIR/core/src/main.slime" --target web --json > "$STAGE/worklet_why.json"

node --input-type=module - "$STAGE" "$SCRIPT_DIR" "$OUT" <<'EOF'
import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";

const [stageDir, scriptDir, outDir] = process.argv.slice(2);

for (const name of ["web_why.json", "worklet_why.json"]) {
  const report = JSON.parse(fs.readFileSync(path.join(stageDir, name), "utf8"));
  const unassigned = report.categories?.unassigned ?? report.unassigned_bytes ?? -1;
  if (unassigned !== 0) {
    throw new Error(`${name}: expected 0 B unassigned, got ${unassigned}`);
  }
  console.log(`  ledger ${name}: total=${report.total_bytes ?? report.total_raw_bytes} B, unassigned=${unassigned} B`);
}

const wasmBytes = fs.readFileSync(path.join(stageDir, "worklet", "slime_studio_core.wasm"));
const wgsl = fs.readFileSync(path.join(stageDir, "worklet", "slime_studio_core.wgsl"), "utf8");
const worklet = fs.readFileSync(path.join(stageDir, "worklet", "slime_studio_core.worklet.mjs"), "utf8");
const manifest = fs.readFileSync(path.join(stageDir, "worklet", "slime_studio_core.manifest.json"), "utf8");

const assets = {
  wasm: wasmBytes.toString("base64"),
  wgsl,
  worklet,
  manifest: JSON.parse(manifest),
};
const template = fs.readFileSync(path.join(scriptDir, "studio.html"), "utf8");
const appJs = fs.readFileSync(path.join(scriptDir, "app.mjs"), "utf8");
const payload = `const ASSETS=${JSON.stringify(assets).replaceAll("<", "\\u003c")};\n${appJs}`;
const html = template.replace("/*APP*/", () => payload);

const outFile = path.join(outDir, "slime_studio.html");
fs.writeFileSync(outFile, html);

const rawBytes = Buffer.byteLength(html);
const gzBytes = zlib.gzipSync(Buffer.from(html), { level: 9 }).byteLength;
console.log(`=== [Web] Single-file bundle: ${outFile} ===`);
console.log(`  raw:  ${rawBytes} B (budget < 500000 B)`);
console.log(`  gzip: ${gzBytes} B (budget < 180000 B)`);
console.log(`  wasm: ${wasmBytes.byteLength} B raw (shared worklet + studio)`);
if (rawBytes >= 500_000) throw new Error(`raw HTML exceeds 500,000 B budget: ${rawBytes}`);
if (gzBytes >= 180_000) throw new Error(`gzip HTML exceeds 180,000 B budget: ${gzBytes}`);
EOF
