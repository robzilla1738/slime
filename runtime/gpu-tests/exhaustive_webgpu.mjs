// Browser WebGPU exactness verification runner for Slime M01 (`emit_m01_suite`).
// Usage: node runtime/gpu-tests/exhaustive_webgpu.mjs [fixtures_dir]
import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import http from "node:http";
import { createRequire } from "node:module";

const fxDir = path.resolve(process.argv[2] ?? "target/m01-fixtures");
const kernels = [
  { name: "k01_add", arity: 2 },
  { name: "k02_sub", arity: 2 },
  { name: "k03_mul", arity: 2 },
  { name: "k04_div", arity: 2 },
  { name: "k05_sqrt", arity: 1 },
  { name: "k06_fma", arity: 3 },
  { name: "k07_lt", arity: 2 },
];
const extraExactKernels = [
  { name: "k19_inv_sqrt", arity: 1 },
  { name: "k20_hypot", arity: 2 },
  { name: "k21_exp", arity: 1 },
  { name: "k22_exp2", arity: 1 },
  { name: "k23_log", arity: 1 },
  { name: "k24_log2", arity: 1 },
  { name: "k25_sin", arity: 1 },
  { name: "k26_cos", arity: 1 },
  { name: "k27_tan", arity: 1 },
  { name: "k28_atan", arity: 1 },
  { name: "k29_atan2", arity: 2 },
  { name: "k30_pow", arity: 2 },
  { name: "ex_asin", arity: 1 },
  { name: "ex_acos", arity: 1 },
];

const allWgslFiles = fs.readdirSync(fxDir).filter((f) => f.endsWith(".wgsl")).sort();
const shaders = {};
for (const f of allWgslFiles) {
  const key = f.slice(0, -5);
  shaders[key] = fs.readFileSync(path.join(fxDir, f), "utf8");
}

const pageHtml = `<!doctype html><html><body><script type="module">
const SHADERS = ${JSON.stringify(shaders)};
const ALL_KEYS = ${JSON.stringify(Object.keys(shaders))};
const KERNELS = ${JSON.stringify(kernels)};
const EXTRA_EXACT = ${JSON.stringify(extraExactKernels)};
const N = 65536;
const N_TRANS = 4096;
function nextStrat(idx, slot) {
  let x = (BigInt(idx) * 3n + BigInt(slot) + 0x511ae010n) & 0xffffffffffffffffn;
  x = (x + 0x9e3779b97f4a7c15n) & 0xffffffffffffffffn;
  x = ((x ^ (x >> 30n)) * 0xbf58476d1ce4e5b9n) & 0xffffffffffffffffn;
  x = ((x ^ (x >> 27n)) * 0x94d049bb133111ebn) & 0xffffffffffffffffn;
  x = (x ^ (x >> 31n)) & 0xffffffffffffffffn;
  const sign = Number((x >> 63n) << 31n) >>> 0;
  const b = Number(x & 7n);
  if (b < 4) return (sign | ((97 + Number((x >> 8n) % 60n)) << 23) | (Number(x >> 16n) & 0x7fffff)) >>> 0;
  if (b === 4) return (sign | ((1 + Number((x >> 8n) % 254n)) << 23) | (Number(x >> 16n) & 0x7fffff)) >>> 0;
  if (b === 5) return (sign | (Number(x >> 16n) & 0x7fffff)) >>> 0;
  if (b === 6) {
    const m = Number((x >> 8n) % 3n);
    const e = m === 0 ? 1 : m === 1 ? 127 : 254;
    return (sign | (e << 23) | (Number(x >> 16n) & 0x7fffff)) >>> 0;
  }
  const spec = [0, 0x80000000, 0x7f800000, 0xff800000, 0x7fc00000, 0x7fc01234, 0x00800000, 0x007fffff];
  return spec[Number((x >> 8n) & 7n)] >>> 0;
}
function isNan(u) { return (u & 0x7f800000) === 0x7f800000 && (u & 0x007fffff) !== 0; }
function eqExact(a, b) { return (isNan(a) && isNan(b)) || (a >>> 0) === (b >>> 0); }

function fnv1a64Canonical(arr) {
  let h = 0xcbf29ce484222325n;
  for (let i = 0; i < arr.length; i++) {
    const u = isNan(arr[i]) ? 0x7fc00000 : (arr[i] >>> 0);
    h ^= BigInt(u);
    h = (h * 0x100000001b3n) & 0xffffffffffffffffn;
  }
  return "0x" + h.toString(16).padStart(16, "0");
}

async function run() {
  if (!navigator.gpu) return { ok: false, error: "WebGPU unavailable" };
  const adapter = await navigator.gpu.requestAdapter();
  if (!adapter) return { ok: false, error: "No WebGPU adapter" };
  const device = await adapter.requestDevice();
  const info = adapter.info ?? {};
  // Compile-verify EVERY emitted WGSL shader in fixtures_dir.
  const compileErrors = [];
  for (const key of ALL_KEYS) {
    const mod = device.createShaderModule({ code: SHADERS[key], label: key });
    const ci = await mod.getCompilationInfo();
    const errs = ci.messages.filter((m) => m.type === "error");
    if (errs.length > 0) {
      compileErrors.push({ shader: key, errors: errs.map((e) => ({ line: e.lineNum, col: e.linePos, msg: e.message })) });
    }
  }
  if (compileErrors.length > 0) {
    return { ok: false, compiled: ALL_KEYS.length, compileErrors };
  }
  const a = new Uint32Array(N), b = new Uint32Array(N), c = new Uint32Array(N);
  for (let i = 0; i < N; i++) { a[i] = nextStrat(i, 0); b[i] = nextStrat(i, 1); c[i] = nextStrat(i, 2); }
  const mkIn = (arr) => {
    const buf = device.createBuffer({ size: arr.byteLength, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST });
    device.queue.writeBuffer(buf, 0, arr);
    return buf;
  };
  const bufA = mkIn(a), bufB = mkIn(b), bufC = mkIn(c);
  const bufO = device.createBuffer({ size: N * 4, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC });
  const bufR = device.createBuffer({ size: N * 4, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
  const exec = async (key, arity, count) => {
    const mod = device.createShaderModule({ code: SHADERS[key], label: key });
    const pipe = await device.createComputePipelineAsync({ layout: "auto", compute: { module: mod, entryPoint: "main" } });
    const entries = [{ binding: 0, resource: { buffer: bufA } }];
    if (arity >= 2) entries.push({ binding: 1, resource: { buffer: bufB } });
    if (arity >= 3) entries.push({ binding: 2, resource: { buffer: bufC } });
    entries.push({ binding: arity, resource: { buffer: bufO } });
    const bg = device.createBindGroup({ layout: pipe.getBindGroupLayout(0), entries });
    const enc = device.createCommandEncoder();
    const pass = enc.beginComputePass();
    pass.setPipeline(pipe);
    pass.setBindGroup(0, bg);
    pass.dispatchWorkgroups(count / 64);
    pass.end();
    enc.copyBufferToBuffer(bufO, 0, bufR, 0, count * 4);
    device.queue.submit([enc.finish()]);
    await bufR.mapAsync(GPUMapMode.READ, 0, count * 4);
    const out = new Uint32Array(bufR.getMappedRange(0, count * 4).slice(0));
    bufR.unmap();
    return out;
  };
  const results = [];
  for (const k of KERNELS) {
    const fast = await exec(k.name + "__fast", k.arity, N);
    const exact = await exec(k.name + "__exact", k.arity, N);
    let diffs = 0;
    for (let i = 0; i < N; i++) {
      if (k.name === "k07_lt" ? fast[i] !== exact[i] : !eqExact(fast[i], exact[i])) diffs++;
    }
    results.push({ kernel: k.name, fast_vs_exact_diffs: diffs, exact_fnv1a64: fnv1a64Canonical(exact) });
  }
  const trans = [];
  for (const k of EXTRA_EXACT) {
    const fast = await exec(k.name + "__fast", k.arity, N_TRANS);
    const exact = await exec(k.name + "__exact", k.arity, N_TRANS);
    let diffs = 0;
    for (let i = 0; i < N_TRANS; i++) {
      if (!eqExact(fast[i], exact[i])) diffs++;
    }
    trans.push({ kernel: k.name, n: N_TRANS, fast_vs_exact_diffs: diffs, exact_fnv1a64: fnv1a64Canonical(exact) });
  }
  return {
    ok: true,
    compiled_shaders: ALL_KEYS.length,
    adapter: { vendor: info.vendor, architecture: info.architecture, isFallback: info.isFallbackAdapter ?? false },
    n: N,
    results,
    transcendentals: trans,
  };
}
window.__m01Result = run();
</script></body></html>`;

function loadPlaywright() {
  const req = createRequire(import.meta.url);
  if (process.env.PLAYWRIGHT_PATH) return req(process.env.PLAYWRIGHT_PATH);
  try {
    return req("playwright");
  } catch {
    const npxRoot = path.join(os.homedir(), ".npm", "_npx");
    if (fs.existsSync(npxRoot)) {
      for (const entry of fs.readdirSync(npxRoot)) {
        const cand = path.join(npxRoot, entry, "node_modules", "playwright");
        if (fs.existsSync(cand)) return req(cand);
      }
    }
    return null;
  }
}
const playwright = loadPlaywright();
if (!playwright) {
  console.error("SKIP: playwright not installed");
  process.exit(0);
}

const server = http.createServer((_, res) => {
  res.writeHead(200, { "content-type": "text/html" });
  res.end(pageHtml);
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const { port } = server.address();
const url = `http://127.0.0.1:${port}/`;

function newestPlaywrightExe(prefix, relParts) {
  const root = path.join(os.homedir(), "Library/Caches/ms-playwright");
  if (!fs.existsSync(root)) return undefined;
  const matches = fs.readdirSync(root).filter((d) => d.startsWith(prefix)).sort().reverse();
  for (const d of matches) {
    const p = path.join(root, d, ...relParts);
    if (fs.existsSync(p)) return p;
  }
  return undefined;
}
const chromeExe = fs.existsSync("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")
  ? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
  : newestPlaywrightExe("chromium-", ["chrome-mac-arm64", "Google Chrome for Testing.app", "Contents", "MacOS", "Google Chrome for Testing"]);
const webkitExe = newestPlaywrightExe("webkit-", ["pw_run.sh"]);

for (const [label, launch] of [
  ["chromium", () => playwright.chromium.launch({ executablePath: chromeExe, headless: true, args: ["--enable-unsafe-webgpu", "--use-gl=angle", "--use-angle=metal", "--ignore-gpu-blocklist"] })],
  ["webkit", () => playwright.webkit.launch({ executablePath: webkitExe, headless: true })],
]) {
  let browser;
  try {
    browser = await launch();
    const page = await browser.newPage();
    await page.goto(url);
    const res = await page.evaluate(() => window.__m01Result);
    console.log(label, JSON.stringify(res, null, 2));
  } catch (e) {
    console.log(label, "ERROR:", e.message);
  } finally {
    if (browser) await browser.close();
  }
}
server.closeAllConnections?.();
server.close();
process.exit(0);
