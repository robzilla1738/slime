#!/usr/bin/env node
/**
 * Zero-dependency WebGPU/WASM bundler for Slime apps.
 *
 * Profiles:
 *   --dev      (default) Includes `slime_app.mjs` with HUD badges, Play/Pause/Step/Reset
 *              dock, and `.tape` frame scrubber.
 *   --release  Shipping profile: inlines the host, shared renderer and release app
 *              and a bare full-viewport `<canvas>` — ZERO tape recorder, ZERO scrub
 *              controls, ZERO dev HUD/telemetry, ZERO timeline UI.
 *
 * Supports `--descriptor <path.json>` (validated directly against the `.wasm` export
 * table at bundle time!), decimal byte accounting first (`--budget-bytes`, plus explicit
 * KiB flags `--budget-kib` / `--budget-kb` and `--gzip-budget-bytes` / `--gzip-budget-kb`).
 */

import { mkdir, readFile, writeFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";
import { validateDescriptorExports } from "../runtime/slime-rt-web/slime_renderer.mjs";

const __dirname = dirname(fileURLToPath(import.meta.url));
const HOST_PATH = resolve(__dirname, "../runtime/slime-rt-web/slime_host.mjs");
const RENDERER_PATH = resolve(__dirname, "../runtime/slime-rt-web/slime_renderer.mjs");
const DEV_APP_PATH = resolve(__dirname, "../runtime/slime-rt-web/slime_app.mjs");
const REL_APP_PATH = resolve(__dirname, "../runtime/slime-rt-web/slime_app_release.mjs");

function printHelp() {
  console.log(`Usage: bundle_web.mjs --wasm <file.wasm> --out <dir|file.html> [options]

Options:
  --wasm <path>               Compiled freestanding Slime .wasm (required)
  --wgsl <path>               Naga-emitted WGSL shader file (optional)
  --manifest <path>           BindingManifest JSON file (optional)
  --descriptor <path>         AppDescriptor JSON file (validated against .wasm exports)
  --out <path>                Output directory or .html file path
  --bundle-html <path>        Alias for single-file HTML output path
  --title <text>              HTML page title (default: "Slime App")
  --single-file               Emit single self-contained .html (auto when output ends in .html)
  --release                   Shipping profile (zero recorder/scrub/HUD/timeline)
  --dev                       Development profile (default; includes HUD & scrubber)
  --budget-bytes <N>          Fail (exit 1) if raw bundle exceeds N decimal bytes (e.g. 1000000)
  --gzip-budget-bytes <N>     Fail (exit 1) if gzipped bundle exceeds N decimal bytes
  --budget-kib, --budget-kb   Fail (exit 1) if raw bundle exceeds N KiB (1024-byte units)
  --gzip-budget-kib, -kb      Fail (exit 1) if gzipped bundle exceeds N KiB
  --json                      Emit machine-readable JSON ledger report
  -h, --help                  Show this help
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
    wasm: null, wgsl: null, manifest: null, descriptor: null, out: null, title: "Slime App",
    singleFile: false, release: false,
    budgetBytes: null, gzipBudgetBytes: null,
    budgetKib: null, gzipBudgetKib: null, json: false,
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) throw new Error(`Missing value for ${a}`);
      return argv[++i];
    };
    switch (a) {
      case "-h": case "--help": printHelp(); process.exit(0); break;
      case "--wasm": opts.wasm = next(); break;
      case "--wgsl": opts.wgsl = next(); break;
      case "--manifest": opts.manifest = next(); break;
      case "--descriptor": opts.descriptor = next(); break;
      case "--out": opts.out = next(); break;
      case "--bundle-html": opts.out = next(); opts.singleFile = true; break;
      case "--title": opts.title = next(); break;
      case "--single-file": opts.singleFile = true; break;
      case "--release": opts.release = true; break;
      case "--dev": opts.release = false; break;
      case "--budget-bytes": opts.budgetBytes = parseBudget(next(), "--budget-bytes"); break;
      case "--gzip-budget-bytes": opts.gzipBudgetBytes = parseBudget(next(), "--gzip-budget-bytes"); break;
      case "--budget-kib": case "--budget-kb": opts.budgetKib = parseBudget(next(), a); break;
      case "--gzip-budget-kib": case "--gzip-budget-kb": opts.gzipBudgetKib = parseBudget(next(), a); break;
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

function buildInlineRuntime(...modules) {
  return modules.map(source => source
    .replaceAll(/^import .* from "\.\/slime_(?:host|renderer)\.mjs";$/gm, "")
    .replaceAll(/^export \{[^}]*\};$/gm, "")
    .replaceAll(/^export /gm, "")
  ).join("\n\n");
}

function resolveWasmDescriptor(wasmBytes, descriptor, release) {
  const mod = new WebAssembly.Module(wasmBytes);
  const exports = new Set(WebAssembly.Module.exports(mod).filter(e => e.kind === "function").map(e => e.name));
  if (!descriptor) {
    const legacy = !release && exports.has("slime_init") && exports.has("slime_step");
    const optional = symbol => exports.has(symbol) ? symbol : null;
    descriptor = {
      abi_version: 1, app_name: "slime_app",
      init_export: legacy ? "slime_init" : "slime_app_init",
      step_export: legacy ? "slime_step" : "slime_app_step",
      input_layout: legacy ? "dt_only" : "bitmask_u32",
      dispose_export: optional("slime_app_dispose"),
      render_buffer_export: optional("slime_app_render_ptr"),
      render_count_export: optional("slime_app_render_count"),
    };
  }
  validateDescriptorExports(descriptor, exports);
  return { descriptor, wasmExports: [...exports].sort() };
}

const RELEASE_CSS = `*{box-sizing:border-box}html,body{margin:0;height:100%;background:#0b0e14;overflow:hidden}canvas{display:block;width:100vw;height:100vh;outline:none}`;
const RELEASE_BODY = `<canvas id="slime-canvas" width="960" height="540" tabindex="0"></canvas>`;
const RELEASE_BOOT_JS = `const canvas=document.getElementById("slime-canvas");
const app=await createSlimeReleaseApp({wasm:SLIME_WASM_BYTES,wgsl:SLIME_WGSL,manifest:SLIME_MANIFEST,descriptor:SLIME_DESCRIPTOR,canvas});
globalThis.__SLIME_APP__=app;
app.start();`;

const DEV_CSS = `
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

const DEV_BODY = `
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

const DEV_BOOT_JS = `
const $ = (id) => document.getElementById(id);
const canvas = $("slime-canvas"), bBackend = $("b-backend"), bFps = $("b-fps");
const bP99 = $("b-p99"), bUp = $("b-up"), bSz = $("b-sz"), bDot = $("b-dot"), bFocus = $("b-focus");
const btnPlay = $("btn-play"), btnStep = $("btn-step"), btnReset = $("btn-reset"), scrub = $("scrub"), bTick = $("b-tick");
let scrubbing = false;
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
  descriptor: SLIME_DESCRIPTOR,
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
bSz.textContent = \`\${sz.rawBytes} B / \${sz.gzipBytes ?? 0} B gz\`;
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

function buildSingleFileHtml({ title, wasmBase64, wgsl, manifest, descriptor, hostSrc, rendererSrc, appSrc, release }) {
  const runtimeJs = buildInlineRuntime(hostSrc, rendererSrc, appSrc);
  const css = release ? RELEASE_CSS : DEV_CSS;
  const body = release ? RELEASE_BODY : DEV_BODY;
  const boot = release ? RELEASE_BOOT_JS : DEV_BOOT_JS;
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>${escapeHtml(title)}</title>
<style>${css}</style>
</head>
<body>${body}
<script type="module">
${runtimeJs}

const SLIME_WASM_B64 = ${safeJsonEmbed(wasmBase64)};
const SLIME_WGSL = ${safeJsonEmbed(wgsl)};
const SLIME_MANIFEST = ${safeJsonEmbed(manifest)};
const SLIME_DESCRIPTOR = ${safeJsonEmbed(descriptor)};
const _bin = atob(SLIME_WASM_B64);
const SLIME_WASM_BYTES = new Uint8Array(_bin.length);
for (let i = 0; i < _bin.length; i++) SLIME_WASM_BYTES[i] = _bin.charCodeAt(i);
${boot}
</script>
</body>
</html>
`;
}

function buildDirIndexHtml({ title, hasWgsl, hasManifest, hasDescriptor, release }) {
  const css = release ? RELEASE_CSS : DEV_CSS;
  const body = release ? RELEASE_BODY : DEV_BODY;
  const boot = release ? RELEASE_BOOT_JS : DEV_BOOT_JS;
  const appFile = release ? "./slime_app_release.mjs" : "./slime_app.mjs";
  const fnName = release ? "createSlimeReleaseApp" : "createSlimeApp";
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>${escapeHtml(title)}</title>
<style>${css}</style>
</head>
<body>${body}
<script type="module">
import { ${fnName} } from "${appFile}";
const SLIME_WASM_BYTES = new Uint8Array(await (await fetch("./app.wasm")).arrayBuffer());
const SLIME_WGSL = ${hasWgsl ? 'await (await fetch("./shader.wgsl")).text()' : "null"};
const SLIME_MANIFEST = ${hasManifest ? 'await (await fetch("./manifest.json")).json()' : "null"};
const SLIME_DESCRIPTOR = ${hasDescriptor ? 'await (await fetch("./descriptor.json")).json()' : "null"};
${boot}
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
  const supplied = opts.descriptor ? await readFile(opts.descriptor, "utf8") : null;
  const { descriptor, wasmExports } = resolveWasmDescriptor(wasmBytes, supplied && JSON.parse(supplied), opts.release);
  const descRaw = supplied ?? JSON.stringify(descriptor);

  const hostSrc = await readFile(HOST_PATH, "utf8");
  const rendererSrc = await readFile(RENDERER_PATH, "utf8");
  const appPath = opts.release ? REL_APP_PATH : DEV_APP_PATH;
  const appSrc = await readFile(appPath, "utf8");

  const assets = {
    wasm: measure(wasmBytes),
    host_js: measure(hostSrc),
    renderer_js: measure(rendererSrc),
    [opts.release ? "app_release_js" : "app_dev_js"]: measure(appSrc),
  };
  if (wgsl !== null) assets.wgsl = measure(wgsl);
  if (manifestRaw !== null) assets.manifest = measure(manifestRaw);
  assets.descriptor = measure(descRaw);

  let totalRawBytes = 0;
  let totalGzipBytes = 0;

  if (opts.singleFile) {
    const html = buildSingleFileHtml({
      title: opts.title,
      wasmBase64: wasmBytes.toString("base64"),
      wgsl, manifest, descriptor, hostSrc, rendererSrc, appSrc,
      release: opts.release,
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
    await writeFile(join(outDir, "slime_renderer.mjs"), rendererSrc, "utf8");
    await writeFile(join(outDir, opts.release ? "slime_app_release.mjs" : "slime_app.mjs"), appSrc, "utf8");
    if (wgsl !== null) await writeFile(join(outDir, "shader.wgsl"), wgsl, "utf8");
    if (manifestRaw !== null) await writeFile(join(outDir, "manifest.json"), manifestRaw, "utf8");
    await writeFile(join(outDir, "descriptor.json"), descRaw, "utf8");
    const indexHtml = buildDirIndexHtml({
      title: opts.title, hasWgsl: wgsl !== null, hasManifest: manifestRaw !== null,
      hasDescriptor: true, release: opts.release,
    });
    await writeFile(join(outDir, "index.html"), indexHtml, "utf8");
    assets.index_html = measure(indexHtml);
    for (const m of Object.values(assets)) {
      totalRawBytes += m.raw_bytes;
      totalGzipBytes += m.gzip_bytes;
    }
  }

  const totalRawKib = totalRawBytes / 1024;
  const totalGzipKib = totalGzipBytes / 1024;
  const errors = [];
  if (opts.budgetBytes !== null && totalRawBytes > opts.budgetBytes) {
    errors.push(`raw bundle ${totalRawBytes} B exceeds budget ${opts.budgetBytes} B`);
  }
  if (opts.gzipBudgetBytes !== null && totalGzipBytes > opts.gzipBudgetBytes) {
    errors.push(`gzip bundle ${totalGzipBytes} B exceeds budget ${opts.gzipBudgetBytes} B`);
  }
  if (opts.budgetKib !== null && totalRawKib > opts.budgetKib) {
    errors.push(`raw bundle ${totalRawKib.toFixed(2)} KiB exceeds budget ${opts.budgetKib} KiB`);
  }
  if (opts.gzipBudgetKib !== null && totalGzipKib > opts.gzipBudgetKib) {
    errors.push(`gzip bundle ${totalGzipKib.toFixed(2)} KiB exceeds budget ${opts.gzipBudgetKib} KiB`);
  }

  const report = {
    profile: opts.release ? "release" : "dev",
    mode: opts.singleFile ? "single-file" : "directory",
    out: opts.out,
    wasm_exports: wasmExports,
    assets,
    total: {
      raw_bytes: totalRawBytes,
      gzip_bytes: totalGzipBytes,
      decimal_mb: Number((totalRawBytes / 1_000_000).toFixed(6)),
      raw_kib: Number(totalRawKib.toFixed(3)),
      gzip_kib: Number(totalGzipKib.toFixed(3)),
      // Retained for backwards compatibility with older callers reading raw_kb/gzip_kb:
      raw_kb: Number(totalRawKib.toFixed(3)),
      gzip_kb: Number(totalGzipKib.toFixed(3)),
    },
    ...(errors.length > 0 ? { errors } : {}),
  };

  if (opts.json) {
    console.log(JSON.stringify(report, null, 2));
  } else {
    console.log(`bundle (${report.profile}, ${report.mode}): ${opts.out}`);
    for (const [k, v] of Object.entries(assets)) {
      console.log(`  ${k.padEnd(15)} ${String(v.raw_bytes).padStart(7)} B raw (${(v.raw_bytes / 1024).toFixed(2)} KiB) | ${String(v.gzip_bytes).padStart(6)} B gzip`);
    }
    console.log(`  ${"TOTAL".padEnd(15)} ${String(totalRawBytes).padStart(7)} B raw (${totalRawKib.toFixed(2)} KiB, ${(totalRawBytes / 1_000_000).toFixed(4)} MB) | ${String(totalGzipBytes).padStart(6)} B gzip (${totalGzipKib.toFixed(2)} KiB)`);
    for (const e of errors) console.error(`ERROR: ${e}`);
  }
  if (errors.length > 0) process.exit(1);
}

main().catch((err) => {
  console.error(`ERROR: ${err?.message ?? err}`);
  process.exit(1);
});
