#!/usr/bin/env node
/**
 * Zero-dependency WebGPU/WASM bundler for Slime apps.
 *
 * Packages a freestanding `.wasm` binary + optional `.wgsl` shader + `manifest.json`
 * + `slime_host.mjs` + `slime_app.mjs` into either:
 *   - a single self-contained playable `.html` showcase (`--single-file`, `--bundle-html`, or `--out path.html`), or
 *   - a clean static directory bundle (`--out path/to/dir`).
 *
 * Reports exact raw & gzipped byte/KB breakdown and strictly enforces budgets.
 */

import { mkdir, readFile, writeFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";

const __dirname = dirname(fileURLToPath(import.meta.url));
const HOST_PATH = resolve(__dirname, "../runtime/slime-rt-web/slime_host.mjs");
const APP_PATH = resolve(__dirname, "../runtime/slime-rt-web/slime_app.mjs");

function printHelp() {
  console.log(`Usage: bundle_web.mjs --wasm <file.wasm> --out <dir|file.html> [options]

Options:
  --wasm <path>            Compiled freestanding Slime .wasm (required)
  --wgsl <path>            Naga-emitted WGSL shader file (optional)
  --manifest <path>        BindingManifest JSON file (optional)
  --out <path>             Output directory or .html file path
  --bundle-html <path>     Alias for single-file HTML output path
  --title <text>           HTML page title (default: "Slime App")
  --single-file            Emit single self-contained .html (auto when output ends in .html)
  --budget-kb <num>        Fail (exit 1) if total raw bundle exceeds <num> KiB
  --gzip-budget-kb <num>   Fail (exit 1) if total gzipped bundle exceeds <num> KiB
  --json                   Emit JSON report
  -h, --help               Show this help
`);
}

function parseBudget(raw, flag) {
  if (raw.trim() === "") throw new Error(`Invalid ${flag}: empty value`);
  const n = Number(raw);
  if (!Number.isFinite(n) || n < 0) {
    throw new Error(`Invalid ${flag}: "${raw}" (expected finite number >= 0)`);
  }
  return n;
}

function parseCli(argv) {
  const opts = {
    wasm: null, wgsl: null, manifest: null, out: null, title: "Slime App",
    singleFile: false, budgetKb: null, gzipBudgetKb: null, json: false,
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) throw new Error(`Missing value for ${a}`);
      return argv[++i];
    };
    switch (a) {
      case "-h":
      case "--help":
        printHelp();
        process.exit(0);
        break;
      case "--wasm": opts.wasm = next(); break;
      case "--wgsl": opts.wgsl = next(); break;
      case "--manifest": opts.manifest = next(); break;
      case "--out": opts.out = next(); break;
      case "--bundle-html": opts.out = next(); opts.singleFile = true; break;
      case "--title": opts.title = next(); break;
      case "--single-file": opts.singleFile = true; break;
      case "--budget-kb": opts.budgetKb = parseBudget(next(), "--budget-kb"); break;
      case "--gzip-budget-kb": opts.gzipBudgetKb = parseBudget(next(), "--gzip-budget-kb"); break;
      case "--json": opts.json = true; break;
      default: throw new Error(`Unknown option: ${a}`);
    }
  }
  if (!opts.wasm) throw new Error("Missing --wasm <path>");
  if (!opts.out) throw new Error("Missing --out <dir|file.html> (or --bundle-html <file.html>)");
  if (opts.out.endsWith(".html") || opts.out.endsWith(".htm")) opts.singleFile = true;
  return opts;
}

function escapeHtml(s) {
  return s.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;").replaceAll('"', "&quot;");
}

function safeJsonEmbed(val) {
  return JSON.stringify(val).replaceAll("<", "\\u003c").replaceAll(">", "\\u003e");
}

function measure(bytesOrStr) {
  const raw = typeof bytesOrStr === "string" ? Buffer.from(bytesOrStr, "utf8") : bytesOrStr;
  return { raw_bytes: raw.byteLength, gzip_bytes: gzipSync(raw, { level: 9 }).byteLength };
}

function buildInlineRuntime(hostSrc, appSrc) {
  const cleanHost = hostSrc.replaceAll(/^export /gm, "");
  const cleanApp = appSrc
    .replace(/^import\s+\{[^}]*\}\s+from\s+"\.\/slime_host\.mjs";\s*/m, "")
    .replaceAll(/^export /gm, "");
  return `${cleanHost}\n\n${cleanApp}`;
}

const SHELL_CSS = `
*{box-sizing:border-box}
html,body{margin:0;height:100%;background:radial-gradient(circle at 50% 45%,#151b26 0%,#0b0e14 75%);color:#e2e8f0;font:12px/1.35 ui-monospace,SFMono-Regular,Menlo,monospace;overflow:hidden}
canvas{display:block;width:100vw;height:100vh;outline:none}
canvas:focus-visible{box-shadow:inset 0 0 0 2px rgba(74,222,128,.55)}
.hud{position:fixed;top:12px;left:12px;display:flex;flex-wrap:wrap;gap:6px;align-items:center;pointer-events:none}
.pill{padding:4px 9px;border-radius:999px;background:rgba(11,14,20,.78);border:1px solid rgba(148,163,184,.2);backdrop-filter:blur(8px);white-space:nowrap}
.pill b{color:#f8fafc;font-weight:600}
.badge-webgpu{color:#4ade80;border-color:rgba(74,222,128,.4)}
.badge-canvas2d{color:#fbbf24;border-color:rgba(251,191,36,.4)}
.focus-dot{display:inline-block;width:7px;height:7px;border-radius:50%;background:#475569;margin-right:5px;vertical-align:middle}
.focus-dot.on{background:#4ade80;box-shadow:0 0 8px #4ade80}
.dock{position:fixed;left:50%;bottom:14px;transform:translateX(-50%);display:flex;align-items:center;gap:8px;padding:7px 12px;border-radius:12px;background:rgba(11,14,20,.84);border:1px solid rgba(148,163,184,.22);backdrop-filter:blur(10px);box-shadow:0 10px 30px rgba(0,0,0,.45);max-width:calc(100vw - 24px)}
.dock button{background:#1e293b;color:#f1f5f9;border:1px solid rgba(148,163,184,.25);border-radius:7px;padding:5px 10px;font:inherit;cursor:pointer;transition:background .12s}
.dock button:hover{background:#334155}
.dock button:active{transform:translateY(1px)}
.dock input[type=range]{width:180px;accent-color:#4ade80;cursor:pointer}
.tick-lbl{min-width:86px;text-align:right;color:#94a3b8}
`;

const SHELL_BODY = `
<canvas id="slime-canvas" width="960" height="540" tabindex="0" aria-label="Slime viewport"></canvas>
<div class="hud" id="slime-hud">
  <span class="pill" id="b-backend">booting</span>
  <span class="pill">FPS <b id="b-fps">--</b></span>
  <span class="pill">p99 <b id="b-p99">--</b> ms</span>
  <span class="pill">upload <b id="b-up">--</b> KiB/f</span>
  <span class="pill">wasm <b id="b-sz">--</b></span>
  <span class="pill"><span class="focus-dot" id="b-dot"></span><span id="b-focus">click to focus</span></span>
</div>
<div class="dock" id="slime-dock">
  <button id="btn-play" type="button">Pause</button>
  <button id="btn-step" type="button">Step</button>
  <button id="btn-reset" type="button">Reset</button>
  <input id="scrub" type="range" min="0" max="0" value="0" aria-label="Frame scrubber" />
  <span class="tick-lbl" id="b-tick">t=0 / 0</span>
</div>
`;

const SHELL_BOOT_JS = `
const $ = (id) => document.getElementById(id);
const canvas = $("slime-canvas"), bBackend = $("b-backend"), bFps = $("b-fps");
const bP99 = $("b-p99"), bUp = $("b-up"), bSz = $("b-sz"), bDot = $("b-dot"), bFocus = $("b-focus");
const btnPlay = $("btn-play"), btnStep = $("btn-step"), btnReset = $("btn-reset"), scrub = $("scrub"), bTick = $("b-tick");
let scrubbing = false, wasmSizeText = "--";
const syncDock = (app) => {
  btnPlay.textContent = app.paused ? "Play" : "Pause";
  scrub.max = String(Math.max(0, app.tape.length));
  if (!scrubbing) scrub.value = String(Math.min(app.tick, app.tape.length));
  scrub.disabled = !app.canSeek;
  bTick.textContent = \`t=\${app.tick} / \${app.tape.length}\`;
};
const app = await createSlimeApp({
  wasm: SLIME_WASM_BYTES,
  wgsl: SLIME_WGSL,
  manifest: SLIME_MANIFEST,
  canvas,
  onTelemetry(t) {
    if (t.frames === 1 || t.frames % 5 === 0 || app.paused) {
      bFps.textContent = t.fps ? t.fps.toFixed(0) : "--";
      bP99.textContent = t.p99Ms.toFixed(2);
      bUp.textContent = (t.lastUploadBytes / 1024).toFixed(1);
      syncDock(app);
    }
  },
});
const sz = await app.host.measure(9);
wasmSizeText = \`\${sz.rawKb.toFixed(2)}/\${(sz.gzipKb ?? 0).toFixed(2)} KiB\`;
bSz.textContent = wasmSizeText;
bBackend.textContent = app.backend === "webgpu" ? "WebGPU" : app.backend === "canvas2d" ? "Canvas2D" : app.backend;
bBackend.classList.add(app.backend === "webgpu" ? "badge-webgpu" : "badge-canvas2d");
btnPlay.onclick = () => { app.togglePlay(); syncDock(app); };
btnStep.onclick = () => { app.stepOnce(); syncDock(app); };
btnReset.onclick = () => { app.reset(); app.render(); syncDock(app); };
const endScrub = () => { if (scrubbing) { scrubbing = false; syncDock(app); } };
scrub.addEventListener("pointerdown", () => { scrubbing = true; app.pause(); });
window.addEventListener("pointerup", endScrub);
window.addEventListener("pointercancel", endScrub);
scrub.addEventListener("input", () => { app.pause(); app.seek(Number(scrub.value)); syncDock(app); });
const setFocusUi = (on) => { bDot.classList.toggle("on", on); bFocus.textContent = on ? "input active" : "click to focus"; };
canvas.addEventListener("focus", () => setFocusUi(true));
canvas.addEventListener("blur", () => setFocusUi(false));
canvas.addEventListener("pointerdown", () => canvas.focus());
canvas.addEventListener("keydown", (e) => { if (e.code === "Space" && e.target === canvas) { e.preventDefault(); app.togglePlay(); syncDock(app); } });
globalThis.__SLIME_APP__ = app;
syncDock(app);
app.start();
`;

function buildSingleFileHtml({ title, wasmBase64, wgsl, manifest, hostSrc, appSrc }) {
  const runtimeJs = buildInlineRuntime(hostSrc, appSrc);
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>${escapeHtml(title)}</title>
<style>${SHELL_CSS}</style>
</head>
<body>${SHELL_BODY}
<script type="module">
${runtimeJs}

const SLIME_WASM_B64 = ${safeJsonEmbed(wasmBase64)};
const SLIME_WGSL = ${safeJsonEmbed(wgsl)};
const SLIME_MANIFEST = ${safeJsonEmbed(manifest)};
const _bin = atob(SLIME_WASM_B64);
const SLIME_WASM_BYTES = new Uint8Array(_bin.length);
for (let i = 0; i < _bin.length; i++) SLIME_WASM_BYTES[i] = _bin.charCodeAt(i);
${SHELL_BOOT_JS}
</script>
</body>
</html>
`;
}

function buildDirIndexHtml({ title, hasWgsl, hasManifest }) {
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>${escapeHtml(title)}</title>
<style>${SHELL_CSS}</style>
</head>
<body>${SHELL_BODY}
<script type="module">
import { createSlimeApp } from "./slime_app.mjs";
const SLIME_WASM_BYTES = new Uint8Array(await (await fetch("./app.wasm")).arrayBuffer());
const SLIME_WGSL = ${hasWgsl ? 'await (await fetch("./shader.wgsl")).text()' : "null"};
const SLIME_MANIFEST = ${hasManifest ? 'await (await fetch("./manifest.json")).json()' : "null"};
${SHELL_BOOT_JS}
</script>
</body>
</html>
`;
}

async function main() {
  const opts = parseCli(process.argv.slice(2));
  const wasmBytes = await readFile(opts.wasm);
  const wgsl = opts.wgsl ? await readFile(opts.wgsl, "utf8") : null;
  const manifestRaw = opts.manifest ? await readFile(opts.manifest, "utf8") : null;
  const manifest = manifestRaw ? JSON.parse(manifestRaw) : null;
  const hostSrc = await readFile(HOST_PATH, "utf8");
  const appSrc = await readFile(APP_PATH, "utf8");

  const assets = {
    wasm: measure(wasmBytes),
    host_js: measure(hostSrc),
    app_js: measure(appSrc),
  };
  if (wgsl !== null) assets.wgsl = measure(wgsl);
  if (manifestRaw !== null) assets.manifest = measure(manifestRaw);

  let totalRawBytes = 0;
  let totalGzipBytes = 0;

  if (opts.singleFile) {
    const html = buildSingleFileHtml({
      title: opts.title, wasmBase64: wasmBytes.toString("base64"), wgsl, manifest, hostSrc, appSrc,
    });
    await mkdir(dirname(resolve(opts.out)), { recursive: true });
    await writeFile(opts.out, html, "utf8");
    const htmlSize = measure(html);
    assets.html = htmlSize;
    totalRawBytes = htmlSize.raw_bytes;
    totalGzipBytes = htmlSize.gzip_bytes;
  } else {
    const outDir = resolve(opts.out);
    await mkdir(outDir, { recursive: true });
    await writeFile(join(outDir, "app.wasm"), wasmBytes);
    await writeFile(join(outDir, "slime_host.mjs"), hostSrc, "utf8");
    await writeFile(join(outDir, "slime_app.mjs"), appSrc, "utf8");
    if (wgsl !== null) await writeFile(join(outDir, "shader.wgsl"), wgsl, "utf8");
    if (manifestRaw !== null) await writeFile(join(outDir, "manifest.json"), manifestRaw, "utf8");
    const indexHtml = buildDirIndexHtml({ title: opts.title, hasWgsl: wgsl !== null, hasManifest: manifestRaw !== null });
    await writeFile(join(outDir, "index.html"), indexHtml, "utf8");
    assets.index_html = measure(indexHtml);
    for (const m of Object.values(assets)) {
      totalRawBytes += m.raw_bytes;
      totalGzipBytes += m.gzip_bytes;
    }
  }

  const totalRawKb = totalRawBytes / 1024;
  const totalGzipKb = totalGzipBytes / 1024;
  const errors = [];
  if (opts.budgetKb !== null && totalRawKb > opts.budgetKb) {
    errors.push(`raw bundle ${totalRawKb.toFixed(2)} KiB exceeds budget ${opts.budgetKb} KiB`);
  }
  if (opts.gzipBudgetKb !== null && totalGzipKb > opts.gzipBudgetKb) {
    errors.push(`gzip bundle ${totalGzipKb.toFixed(2)} KiB exceeds budget ${opts.gzipBudgetKb} KiB`);
  }

  const report = {
    mode: opts.singleFile ? "single-file" : "directory",
    out: opts.out,
    assets,
    total: {
      raw_bytes: totalRawBytes, gzip_bytes: totalGzipBytes,
      raw_kb: Number(totalRawKb.toFixed(3)), gzip_kb: Number(totalGzipKb.toFixed(3)),
    },
    ...(errors.length > 0 ? { errors } : {}),
  };

  if (opts.json) {
    console.log(JSON.stringify(report, null, 2));
  } else {
    console.log(`bundle (${report.mode}): ${opts.out}`);
    for (const [k, v] of Object.entries(assets)) {
      console.log(`  ${k.padEnd(10)} ${(v.raw_bytes / 1024).toFixed(2).padStart(7)} KiB raw | ${(v.gzip_bytes / 1024).toFixed(2).padStart(7)} KiB gzip`);
    }
    console.log(`  ${"TOTAL".padEnd(10)} ${totalRawKb.toFixed(2).padStart(7)} KiB raw | ${totalGzipKb.toFixed(2).padStart(7)} KiB gzip`);
    for (const e of errors) console.error(`ERROR: ${e}`);
  }
  if (errors.length > 0) process.exit(1);
}

main().catch((err) => {
  console.error(`ERROR: ${err?.message ?? err}`);
  process.exit(1);
});
