#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"

SITE_DIR="${1:-site}"
ENGINE_DIR="$SITE_DIR/engine"
DEMOS_DIR="$SITE_DIR/demos"
mkdir -p "$ENGINE_DIR" "$DEMOS_DIR"

if [ "$(cd "$SITE_DIR" && pwd)" != "$(pwd)/site" ]; then
  cp site/index.html site/style.css site/playground.mjs site/engine.mjs site/examples.mjs site/demo_runners.mjs "$SITE_DIR/"
fi

echo "==> Building crates/slime-wasm (wasm32-unknown-unknown, release)"
cargo build --manifest-path crates/slime-wasm/Cargo.toml --release --target wasm32-unknown-unknown
cp crates/slime-wasm/target/wasm32-unknown-unknown/release/slime_wasm.wasm "$ENGINE_DIR/slime_wasm.wasm"

if [ -n "${SLIME:-}" ]; then
  COMPILER="$SLIME"
elif [ -x ./target/release/slime ]; then
  COMPILER=./target/release/slime
elif [ -x ./target/debug/slime ]; then
  COMPILER=./target/debug/slime
else
  echo "==> Building slime-cli (debug)"
  cargo build -p slime-cli
  COMPILER=./target/debug/slime
fi
echo "==> Using compiler: $COMPILER"

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

echo "==> Building live WASM demos"
"$COMPILER" build apps/slime_asteroids/main.slime --release --target web --out "$TMP/asteroids"
cp "$TMP/asteroids/main.wasm" "$DEMOS_DIR/asteroids.wasm"

"$COMPILER" build apps/slime_synth/main.slime --release --target web --out "$TMP/synth"
cp "$TMP/synth/main.wasm" "$DEMOS_DIR/synth.wasm"

"$COMPILER" build apps/slime_physics_widget/lib.slime --lib --release --target web --out "$TMP/physics"
cp "$TMP/physics/lib.wasm" "$DEMOS_DIR/physics.wasm"

mkdir -p "$TMP/order_policy"
cp -R packages/order_policy/{src,slime.toml} "$TMP/order_policy/"
"$COMPILER" build "$TMP/order_policy" --lib --release --target web --out "$TMP/order_policy_out"
cp "$TMP/order_policy_out/order_policy.wasm" "$DEMOS_DIR/order_policy.wasm"

echo "==> Building Apex Vela (3D WebGPU racing game)"
mkdir -p "$TMP/apex_vela" "$TMP/apex_vela_src"
cp -R apps/apex_vela/. "$TMP/apex_vela_src/"
"$COMPILER" build "$TMP/apex_vela_src/game" --lib --target web --release --host-allocator --out "$TMP/apex_vela"
node -e '
const fs = require("node:fs");
const path = require("node:path");
const tmp = process.argv[1];
const out = process.argv[2];
const read = (p) => fs.readFileSync(p, "utf8");
const wasm = fs.readFileSync(path.join(tmp, "apex_vela.wasm"));
const shaders = read(path.join(tmp, "apex_vela.wgsl"));
const manifest = JSON.parse(read(path.join(tmp, "apex_vela.manifest.json")));
const page = read("apps/apex_vela/web/page.html")
  .replace("/*HOST*/", () => read("apps/apex_vela/web/resources.js") + "\n" + read("apps/apex_vela/web/host.js"))
  .replace("/*MANIFEST*/", () => JSON.stringify(manifest).replaceAll("<", "\\u003c"))
  .replace("/*WGSL*/", () => shaders)
  .replace("/*WASM*/", () => wasm.toString("base64"));
fs.writeFileSync(path.join(out, "apex_vela.html"), page);
' "$TMP/apex_vela" "$DEMOS_DIR"

echo "==> Building Slime Grand Prix (five cities, one page, no script of its own)"
"$COMPILER" build apps/slime_gp/game --lib --target web --release --bundle-html --out "$TMP/slime_gp"
cp "$TMP/slime_gp/slime_gp.html" "$DEMOS_DIR/slime_gp.html"

echo "==> Building Slime Studio (WebGPU + AudioWorklet flagship cartridge)"
SLIME="$COMPILER" OUT_DIR="$TMP/studio_dist" STAGE_DIR="$TMP/studio_stage" bash apps/slime_studio/web/build_web.sh
cp "$TMP/studio_dist/slime_studio.html" "$DEMOS_DIR/studio.html"

echo "==> Building Lens (zero-esbuild ESM bundle for HTTP & GitHub Pages)"
mkdir -p "$DEMOS_DIR/lens"
"$COMPILER" build packages/lens_core/src/lib.slime --lib --target web --release --out "$DEMOS_DIR/lens"
"$COMPILER" build apps/lens/web/chart.slime --lib --target web --release --emit-shaders --out "$DEMOS_DIR/lens"
cp apps/lens/web/scan.mjs apps/lens/web/chart.mjs "$DEMOS_DIR/lens/"
node -e '
const fs = require("node:fs");
const path = require("node:path");
const out = process.argv[1];
const worker = fs.readFileSync("apps/lens/web/worker.mjs", "utf8")
  .replace("\"lens-core\"", "\"./lib.mjs\"");
fs.writeFileSync(path.join(out, "worker.mjs"), worker);
const assets = {
  wgsl: fs.readFileSync(path.join(out, "chart.wgsl"), "utf8"),
  wasm: fs.readFileSync(path.join(out, "lib.wasm")).toString("base64"),
  sample: fs.readFileSync("packages/lens_core/fixtures/sample.jsonl").toString("base64"),
};
const app = fs.readFileSync("apps/lens/web/app.mjs", "utf8")
  .replace(
    "const url = URL.createObjectURL(new Blob([assets.worker], {type:\"text/javascript\"}));",
    "const url = \"./worker.mjs\";"
  )
  .replace(
    "worker = new Worker(url);",
    "worker = new Worker(url, {type:\"module\"});"
  );
const html = fs.readFileSync("apps/lens/web/index.html", "utf8")
  .replace("worker-src blob:;", "worker-src '\''self'\'' blob:;")
  .replace("/*APP*/", () => "const assets=" + JSON.stringify(assets).replaceAll("<", "\\u003c") + ";\n" + fs.readFileSync("apps/lens/web/chart.mjs", "utf8") + "\n" + app);
fs.writeFileSync(path.join(out, "index.html"), html);
' "$DEMOS_DIR/lens"

echo "==> Writing $DEMOS_DIR/manifest.json with exact raw and gzip-9 byte counts"
node -e '
const fs = require("node:fs");
const zlib = require("node:zlib");
const path = require("node:path");
const siteDir = process.argv[1];
const entries = [
  { id: "slime_wasm", label: "Slime Compiler + VM + Naga Engine", path: "engine/slime_wasm.wasm" },
  { id: "order_policy", label: "Order Policy Library", path: "demos/order_policy.wasm" },
  { id: "physics", label: "Physics Gravity Widget", path: "demos/physics.wasm" },
  { id: "synth", label: "PolySynth DSP Kernel", path: "demos/synth.wasm" },
  { id: "asteroids", label: "Slime Asteroids", path: "demos/asteroids.wasm" },
  { id: "lens_core", label: "Lens Log Core", path: "demos/lens/lib.wasm" },
  { id: "lens_chart", label: "Lens Chart Shader", path: "demos/lens/chart.wasm" },
];
const manifest = entries.map((item) => {
  const bytes = fs.readFileSync(path.join(siteDir, item.path));
  return {
    ...item,
    raw_bytes: bytes.byteLength,
    gzip_bytes: zlib.gzipSync(bytes, { level: 9 }).byteLength,
  };
});
const apexBytes = fs.readFileSync(path.join(siteDir, "demos/apex_vela.html"));
manifest.push({
  id: "apex_vela",
  label: "Apex Vela 3D Racer (single-file HTML)",
  path: "demos/apex_vela.html",
  raw_bytes: apexBytes.byteLength,
  gzip_bytes: zlib.gzipSync(apexBytes, { level: 9 }).byteLength,
  is_html: true,
});
const gpBytes = fs.readFileSync(path.join(siteDir, "demos/slime_gp.html"));
manifest.push({
  id: "slime_gp",
  label: "Slime Grand Prix (single-file HTML)",
  path: "demos/slime_gp.html",
  raw_bytes: gpBytes.byteLength,
  gzip_bytes: zlib.gzipSync(gpBytes, { level: 9 }).byteLength,
  is_html: true,
});
const studioBytes = fs.readFileSync(path.join(siteDir, "demos/studio.html"));
manifest.push({
  id: "slime_studio",
  label: "Slime Studio Cartridge (single-file HTML)",
  path: "demos/studio.html",
  raw_bytes: studioBytes.byteLength,
  gzip_bytes: zlib.gzipSync(studioBytes, { level: 9 }).byteLength,
  is_html: true,
});
fs.writeFileSync(path.join(siteDir, "demos/manifest.json"), JSON.stringify(manifest, null, 2) + "\n");
for (const m of manifest) {
  console.log(`  ${m.id.padEnd(14)} ${String(m.raw_bytes).padStart(9)} B raw  ${String(m.gzip_bytes).padStart(9)} B gz-9`);
}
' "$SITE_DIR"

echo "==> Running Node smoke test against $ENGINE_DIR/slime_wasm.wasm"
node crates/slime-wasm/tests/node_smoke.mjs "$ENGINE_DIR/slime_wasm.wasm"
