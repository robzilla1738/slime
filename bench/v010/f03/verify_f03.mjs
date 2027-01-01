// End-to-end F03 verification orchestrator ("Execute one source everywhere").
//
// Proves:
// 1. Failing-first control: missing backend, over-budget forced GPU, and loss at
//    submission / completion / publish all fail closed without mutating state.
// 2. Public graph API (`apps/dispatch/compute/live-graph.mjs`) auto placement,
//    forced devices, bounded transfers (0 B intermediate readback), and odd-tile
//    first-divergence inspection.
// 3. Real Slime Wasm (`dispatch_live.wasm`) executed in Node AND headless Chrome
//    with exact parity against independent `bench/v008/oracle/live_oracle.py`.
// 4. Real native scalar, ARM NEON SIMD, parallel 4-thread CPU, and physical
//    Apple M5 Max Metal 4 GPU (`MTLMathModeSafe`) across odd-tile 17, 100,003,
//    and flagship 1,048,579 locations with resident RGB8 render consumer.
// 5. Real SHA-256-sealed SLMDEVR1 envelope verified by both
//    `apps/dispatch/compute/device-replay-check.mjs` AND `slime open --json`.
// 6. Generated Rust consumer (`slime build packages/dispatch_live --target rust`)
//    swapping cleanly back to prior pure-Rust component with zero app-logic edits.
// 7. Existing Dispatch web runner contract (`apps/dispatch/web/runner.test.cjs`).
// 8. Zero app-specific recognition (`dispatch_live`/`dispatch_score`) in compiler `crates/`.

import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import {
  buildDispatchLiveGraph,
  executeGraph,
  inspectFirstDivergence,
  selectPlacement,
} from "../../../apps/dispatch/compute/live-graph.mjs";
import { verifyDeviceReplayEnvelope } from "../../../apps/dispatch/compute/device-replay-check.mjs";

const root = resolve(fileURLToPath(new URL("../../..", import.meta.url)));
const outDir = resolve(process.env.F03_OUT ?? `${root}/target/f03-out`);
const slimeBin = resolve(process.env.SLIME_BIN ?? `${root}/target/release/slime`);
const chromePath = process.env.SLIME_TEST_CHROME ?? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
mkdirSync(outDir, { recursive: true });

function run(cmd, args, opts = {}) {
  return execFileSync(cmd, args, { encoding: "utf8", cwd: root, ...opts });
}

// 1. Verify zero app-specific recognition in compiler crates (ignoring test fixture paths).
const grepOut = run("python3", [
  "-B",
  "-c",
  `
import pathlib, sys
root = pathlib.Path(${JSON.stringify(root)}) / "crates"
hits = []
for p in root.rglob("*.rs"):
    if "tests" in p.parts:
        continue
    text = p.read_text(errors="ignore")
    if "dispatch_live" in text or "dispatch_score" in text:
        hits.append(str(p))
assert not hits, f"app-specific recognition in compiler: {hits}"
print("COMPILER_CLEAN")
`,
]);
assert.match(grepOut, /COMPILER_CLEAN/);

// 2. Public graph API: auto placement, forced devices, explicit limits, 3-point loss injection, odd-tile divergence.
const tinyState = {
  generation: 0,
  tick_seq: 0,
  locations: [
    { id: 0, x: 10, y: 10, capacity: 1, closed: 0, version: 0 },
    { id: 7, x: 9, y: 10, capacity: 1, closed: 0, version: 0 },
    { id: 11, x: 11, y: 10, capacity: 1, closed: 0, version: 0 },
    { id: 3, x: 10, y: 10, capacity: 0, closed: 0, version: 0 },
  ],
};
const snapshotBefore = JSON.stringify(tinyState);
const q = { x: 10, y: 10, radius: 1 };

const gSmall = buildDispatchLiveGraph({ pointCount: 4, workgroupSize: 128 });
const gBig = buildDispatchLiveGraph({ pointCount: 1048579, workgroupSize: 128 });
assert.equal(gBig.oddTileTail, 3);
assert.equal(selectPlacement(gSmall, { mode: "auto" }).selected, "scalar");
assert.equal(selectPlacement(gBig, { mode: "auto" }).selected, "gpu_metal");
assert.throws(
  () => selectPlacement(gBig, { mode: "gpu_metal", limits: { maxGpuBufferBytes: 1024 } }),
  (err) => err.code === "E_BUDGET_EXCEEDED",
);
assert.equal(
  selectPlacement(gBig, { mode: "auto", limits: { maxGpuBufferBytes: 1024 } }).selected,
  "workers",
);
assert.throws(
  () => selectPlacement(gBig, { mode: "gpu_metal", available: ["scalar"] }),
  (err) => err.code === "E_ROUTE_UNAVAILABLE",
);
for (const badLimit of [Number.NaN, -1, Number.POSITIVE_INFINITY]) {
  assert.throws(
    () => selectPlacement(gBig, { mode: "gpu_metal", limits: { maxGpuBufferBytes: badLimit } }),
    (err) => err.code === "E_INVALID_LIMIT",
  );
}
assert.throws(
  () => executeGraph(tinyState, { query: q, mode: "browser_wasm" }),
  (err) => err.code === "E_ROUTE_UNAVAILABLE",
);
assert.throws(() => inspectFirstDivergence([], [], 0), RangeError);
assert.throws(() => inspectFirstDivergence([], [], -8), RangeError);
assert.throws(() => inspectFirstDivergence([], [], Number.NaN), RangeError);

for (const phase of ["submission", "completion", "publish"]) {
  assert.throws(
    () => executeGraph(tinyState, { events: [{ kind: "move", id: 0, dx: 5, dy: 0 }], query: q, injectLossAt: phase }),
    (err) => err.phase === phase,
  );
  assert.equal(JSON.stringify(tinyState), snapshotBefore, `state mutated on ${phase} loss`);
}

const normalRun = executeGraph(tinyState, { query: q, captureCheckpoints: false });
assert.deepEqual(normalRun.selectedIds, [0, 7, 11]);
assert.equal(normalRun.transfers.intermediateReadbackBytes, 0);
assert.equal(normalRun.transfers.noReadbackIntermediateRestored, true);

// Build odd-tile 19-lane graph (workgroup 8 -> tail 3) and mutate lane 17.
const oddState = {
  generation: 0,
  tick_seq: 0,
  locations: Array.from({ length: 19 }, (_, id) => ({ id, x: id, y: 0, capacity: 1, closed: 0, version: 0 })),
};
const capOk = executeGraph(oddState, { query: { x: 0, y: 0, radius: 30 }, workgroupSize: 8, captureCheckpoints: true });
assert.ok(capOk.transfers.extraCaptureBytes > 0);
assert.equal(capOk.transfers.extraSyncBarriers, 2);
const capMut = structuredClone(capOk.checkpoints);
capMut[0].values[17] ^= 1;
const div = inspectFirstDivergence(capOk.checkpoints, capMut, 8);
assert.equal(div.stageIndex, 1);
assert.equal(div.globalLane, 17);
assert.equal(div.tileIndex, 2);
assert.equal(div.laneInTile, 1);
assert.equal(div.isOddTileTail, true);
assert.deepEqual(div.reproWindowLanes, [16, 19]);

const restoredRun = executeGraph(oddState, { query: { x: 0, y: 0, radius: 30 }, workgroupSize: 8, captureCheckpoints: false });
assert.equal(restoredRun.transfers.intermediateReadbackBytes, 0);
assert.equal(restoredRun.transfers.noReadbackIntermediateRestored, true);

// 3. Build & verify exact Slime Wasm (`dispatch_live.wasm`) + emitted @cpu_gpu WGSL shaders in Node AND real headless Chrome.
const webGen = `${outDir}/web`;
run(slimeBin, ["build", `${root}/packages/dispatch_live`, "--offline", "--lib", "--target", "web", "--release", "--emit-shaders", "--out", webGen]);
const wgslText = readFileSync(`${webGen}/dispatch_live.wgsl`, "utf8");
assert.ok(wgslText.includes("dispatch_score_gpu") && wgslText.includes("dispatch_score_exact_u32"), "missing @cpu_gpu WGSL entries");
const { loadDispatchLive } = await import(pathToFileURL(`${webGen}/dispatch_live.mjs`).href);
const wasmBytes = readFileSync(`${webGen}/dispatch_live.wasm`);
const wasmMod = await loadDispatchLive(wasmBytes, { initialPages: 64, maximumPages: 2048, growable: true });
const wasmGraphRun = executeGraph(tinyState, { query: q, mode: "browser_wasm", wasmDispatch: wasmMod });
assert.deepEqual(wasmGraphRun.selectedIds, [0, 7, 11]);
const wasmQ0 = wasmMod.fixture_query_at(1048579n, 1048579, 0);
const wasmFlagship = wasmMod.fixture_query_top8(1048579n, 1048579, wasmQ0.x, wasmQ0.y, wasmQ0.radius);

// Headless Chrome browser proof (inlines slime_host + dispatch_live.wasm so it runs offline!).
const htmlPath = `${outDir}/f03_chrome.html`;
let glue = readFileSync(`${webGen}/dispatch_live.mjs`, "utf8");
glue = glue.replace(/from "\.\/(slime_host\.[^"]+\.mjs)"/g, (_, file) => {
  const hostB64 = readFileSync(`${webGen}/${file}`).toString("base64");
  return `from "data:text/javascript;base64,${hostB64}"`;
});
const b64 = wasmBytes.toString("base64");
writeFileSync(
  htmlPath,
  `<!doctype html><meta charset="utf-8"><pre id="out">PENDING</pre><script type="module">
${glue}
const bin = Uint8Array.from(atob("${b64}"), c => c.charCodeAt(0));
const mod = await loadDispatchLive(bin, { initialPages: 64, maximumPages: 2048, growable: true });
const q0 = mod.fixture_query_at(1048579n, 1048579, 0);
const top = mod.fixture_query_top8(1048579n, 1048579, q0.x, q0.y, q0.radius);
document.getElementById("out").textContent = JSON.stringify({
  ids: Array.from(top.ids.slice(0, top.count)),
  dists: Array.from(top.distances.slice(0, top.count)),
});
</script>`,
);
const chromeDom = run(chromePath, [
  "--headless=new",
  "--disable-gpu",
  "--no-first-run",
  "--disable-background-networking",
  "--virtual-time-budget=10000",
  "--dump-dom",
  pathToFileURL(htmlPath).href,
]);
const chromeMatch = chromeDom.match(/<pre id="out">(\{[^<]+\})<\/pre>/);
assert.ok(chromeMatch, `Chrome did not produce JSON result: ${chromeDom.slice(0, 400)}`);
const chromeRes = JSON.parse(chromeMatch[1]);

// 3b. Live headless Chrome WebGPU compute probe: compiles & dispatches the REAL compiler-emitted
// `dispatch_live.wgsl` (`dispatch_score_exact_u32_`, bindings 4..12) over the 17-point odd-tile fixture.
// Uses CDP (`--remote-debugging-port=0` + Node 24 WebSocket) so async `mapAsync` never races `--virtual-time-budget`.
const wgslEntryMatch = wgslText.match(/fn\s+(dispatch_score_exact_u32_?)\s*\(/);
assert.ok(wgslEntryMatch, "missing dispatch_score_exact_u32 compute entry point in dispatch_live.wgsl");
const wgslEntry = wgslEntryMatch[1];
const webgpuHtml = `${outDir}/f03_webgpu.html`;
writeFileSync(
  webgpuHtml,
  `<!doctype html><meta charset="utf-8"><pre id="gpu">PENDING</pre><script type="module">
window.__f03_gpu_done = false;
window.__f03_gpu_res = null;
const finish = (obj) => {
  window.__f03_gpu_res = obj;
  document.getElementById("gpu").textContent = JSON.stringify(obj);
  window.__f03_gpu_done = true;
};
try {
  if (!navigator.gpu) { finish({ available: false, reason: "no_navigator_gpu" }); }
  else {
    const adapter = await navigator.gpu.requestAdapter();
    if (!adapter) { finish({ available: false, reason: "no_adapter" }); }
    else {
      const device = await adapter.requestDevice();
      const shader = device.createShaderModule({ code: ${JSON.stringify(wgslText)} });
      const infoLog = await shader.getCompilationInfo();
      const errs = infoLog.messages.filter(m => m.type === "error");
      if (errs.length > 0) {
        finish({ available: true, error: "shader_compile_error: " + errs.map(e => e.message).join("; ") });
      } else {
        const n = 17;
        const xs = new Uint32Array([10, 9, 11, 10, 32767, 0, 10, 5, 20, 10, 12, 8, 10, 10, 10, 10, 10]);
        const ys = new Uint32Array([10, 10, 10, 10, 32767, 0, 10, 10, 10, 13, 10, 10, 10, 10, 10, 10, 10]);
        const caps = new Uint32Array([1, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]);
        const cl = new Uint32Array([0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        const mk = (arr, usage) => {
          const b = device.createBuffer({ size: Math.max(16, arr.byteLength), usage, mappedAtCreation: true });
          new Uint32Array(b.getMappedRange()).set(arr); b.unmap(); return b;
        };
        const mkU32 = (v) => mk(new Uint32Array([v, 0, 0, 0]), GPUBufferUsage.UNIFORM);
        const bX = mk(xs, GPUBufferUsage.STORAGE);
        const bY = mk(ys, GPUBufferUsage.STORAGE);
        const bC = mk(caps, GPUBufferUsage.STORAGE);
        const bL = mk(cl, GPUBufferUsage.STORAGE);
        const bQx = mkU32(10);
        const bQy = mkU32(10);
        const bRsq = mkU32(25);
        const bCnt = mkU32(n);
        const bOut = device.createBuffer({ size: n * 4, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC });
        const bRead = device.createBuffer({ size: n * 4, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
        const pipe = device.createComputePipeline({ layout: "auto", compute: { module: shader, entryPoint: ${JSON.stringify(wgslEntry)} } });
        const bg = device.createBindGroup({ layout: pipe.getBindGroupLayout(0), entries: [
          { binding: 4, resource: { buffer: bX } },
          { binding: 5, resource: { buffer: bY } },
          { binding: 6, resource: { buffer: bC } },
          { binding: 7, resource: { buffer: bL } },
          { binding: 8, resource: { buffer: bQx } },
          { binding: 9, resource: { buffer: bQy } },
          { binding: 10, resource: { buffer: bRsq } },
          { binding: 11, resource: { buffer: bOut } },
          { binding: 12, resource: { buffer: bCnt } },
        ]});
        const enc = device.createCommandEncoder();
        const pass = enc.beginComputePass();
        pass.setPipeline(pipe); pass.setBindGroup(0, bg); pass.dispatchWorkgroups(1); pass.end();
        enc.copyBufferToBuffer(bOut, 0, bRead, 0, n * 4);
        device.queue.submit([enc.finish()]);
        await bRead.mapAsync(GPUMapMode.READ);
        const got = Array.from(new Uint32Array(bRead.getMappedRange()));
        bRead.unmap();
        const info = adapter.info ?? {};
        finish({ available: true, entryPoint: ${JSON.stringify(wgslEntry)}, source: "dispatch_live.wgsl", vendor: info.vendor ?? "", arch: info.architecture ?? "", got });
      }
    }
  }
} catch (e) {
  finish({ available: true, error: String(e) });
}
</script>`,
);

async function runChromeWebGpu(url) {
  const proc = spawn(
    chromePath,
    [
      "--headless=new",
      "--enable-unsafe-webgpu",
      "--no-first-run",
      "--disable-background-networking",
      "--remote-debugging-port=0",
      url,
    ],
    { stdio: ["ignore", "ignore", "pipe"] },
  );
  let stderr = "";
  const wsUrl = await new Promise((resolveUrl, rejectUrl) => {
    const timer = setTimeout(() => rejectUrl(new Error(`chrome_cdp_timeout: ${stderr.slice(0, 300)}`)), 15000);
    proc.stderr.on("data", (chunk) => {
      stderr += chunk.toString("utf8");
      const m = stderr.match(/DevTools listening on (ws:\/\/[^\s]+)/);
      if (m) { clearTimeout(timer); resolveUrl(m[1]); }
    });
    proc.on("exit", (code) => { clearTimeout(timer); rejectUrl(new Error(`chrome_exited_${code}: ${stderr.slice(0, 300)}`)); });
  });
  let ws;
  try {
    const port = new URL(wsUrl).port;
    const targetsRes = await fetch(`http://127.0.0.1:${port}/json/list`);
    const targets = await targetsRes.json();
    const page = targets.find((t) => t.type === "page") ?? targets[0];
    assert.ok(page && page.webSocketDebuggerUrl, "missing Chrome CDP page target");
    ws = new WebSocket(page.webSocketDebuggerUrl);
    await new Promise((res, rej) => { ws.addEventListener("open", res, { once: true }); ws.addEventListener("error", rej, { once: true }); });
    let nextId = 1;
    const evalJs = (expression) => new Promise((res, rej) => {
      const id = nextId++;
      const onMsg = (ev) => {
        const msg = JSON.parse(String(ev.data));
        if (msg.id === id) {
          ws.removeEventListener("message", onMsg);
          if (msg.error) rej(new Error(JSON.stringify(msg.error)));
          else res(msg.result?.result?.value);
        }
      };
      ws.addEventListener("message", onMsg);
      ws.send(JSON.stringify({ id, method: "Runtime.evaluate", params: { expression, returnByValue: true, awaitPromise: true } }));
    });
    const deadline = Date.now() + 20000;
    while (Date.now() < deadline) {
      const done = await evalJs("Boolean(window.__f03_gpu_done)");
      if (done) return await evalJs("window.__f03_gpu_res");
      await new Promise((r) => setTimeout(r, 100));
    }
    throw new Error("webgpu_poll_timeout");
  } finally {
    try { ws?.close(); } catch {}
    proc.kill("SIGKILL");
  }
}

const parsedGpu = await runChromeWebGpu(pathToFileURL(webgpuHtml).href);
let webgpuResult;
if (!parsedGpu || typeof parsedGpu !== "object") {
  throw new Error("WebGPU probe returned invalid payload");
}
if (parsedGpu.error) {
  throw new Error(`WebGPU emitted dispatch_live.wgsl probe failed: ${parsedGpu.error}`);
}
if (parsedGpu.available) {
  const want = [0, 1, 1, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 25, 0xffffffff, 9, 4, 4, 0, 0, 0, 0, 0];
  assert.deepEqual(parsedGpu.got, want, "WebGPU emitted dispatch_live.wgsl mismatch");
  webgpuResult = {
    available: true,
    matched: true,
    source: parsedGpu.source,
    entryPoint: parsedGpu.entryPoint,
    vendor: parsedGpu.vendor,
    arch: parsedGpu.arch,
  };
} else {
  webgpuResult = { available: false, matched: false, reason: parsedGpu.reason };
}

// 4. Independent Python oracle reference for n in [17, 100003, 1048579].
const oracleJson = run("python3", [
  "-B",
  "-c",
  `
import json, sys
sys.path.insert(0, ${JSON.stringify(`${root}/bench/v008/oracle`)})
import live_oracle as o
out = {}
for n in (17, 100003, 1048579):
    fix = o.generate_fixture(n, n, 1)
    sel = o.rank_locations(fix["snapshot"], fix["queries"][0])
    out[str(n)] = {
        "ids": [r["id"] for r in sel["results"]],
        "dists": [r["distance_squared"] for r in sel["results"]],
    }
print(json.dumps(out))
`,
]);
const oracle = JSON.parse(oracleJson);
assert.deepEqual(Array.from(wasmFlagship.ids.slice(0, wasmFlagship.count)), oracle["1048579"].ids);
assert.deepEqual(chromeRes.ids, oracle["1048579"].ids);
assert.deepEqual(chromeRes.dists, oracle["1048579"].dists);

// 5. Compile & run live Apple M5 Max Metal 4 + ARM NEON SIMD + pthreads parallel + scalar runner.
const metalBin = `${outDir}/live_metal_and_parallel`;
run("clang", [
  "-O2",
  "-fobjc-arc",
  "-framework", "Foundation",
  "-framework", "Metal",
  `${root}/bench/v010/f03/live_metal_and_parallel.m`,
  "-o", metalBin,
]);
const slmPath = `${outDir}/f03_metal_replay.slimecase`;
const metalOut = run(metalBin, [slmPath]);
assert.match(metalOut, /F03_GPU_DELTA_EXACT=1/);
assert.match(metalOut, /F03_METAL_ALL_EXACT=1/);
for (const n of ["17", "100003", "1048579"]) {
  const expIds = oracle[n].ids.join(",");
  const expDists = oracle[n].dists.join(",");
  assert.ok(metalOut.includes(`ids=[${expIds}] dists=[${expDists}]`), `oracle mismatch for n=${n}\n${metalOut}`);
}

// 6. Verify real SLMDEVR1 envelope via both Node verifier and `slime open --json`.
const env = JSON.parse(readFileSync(slmPath, "utf8"));
const envSummary = verifyDeviceReplayEnvelope(env);
assert.equal(envSummary.isRealGpu, true);
assert.equal(envSummary.totalLanes, 1048579);
assert.equal(envSummary.oddTileTail, 3);
assert.equal(envSummary.noReadbackRestored, true);
const slimeOpen = JSON.parse(run(slimeBin, ["open", slmPath, "--json"]));
assert.equal(slimeOpen.format, "SLMDEVR1");
assert.equal(slimeOpen.is_real_gpu, true);
assert.equal(slimeOpen.can_certify_device_timing, true);
assert.equal(slimeOpen.odd_tile_tail, 3);

// 7. Real generated Rust consumer & rollback swap proof (`packages/dispatch_live` -> `--target rust`).
const rustOut = run("bash", [`${root}/bench/v010/f03/rust_host_swap.sh`], {
  env: { ...process.env, SLIME_BIN: slimeBin, F03_WORK: `${outDir}/rust-swap` },
});
assert.match(rustOut, /F03_RUST_SWAP_OK/);

// 8. Existing Dispatch web runner contract (build gitignored server + compute kernel).
run("bash", [`${root}/apps/dispatch/server/build.sh`], {
  env: { ...process.env, SLIME_BIN: slimeBin },
});
run("bash", [`${root}/apps/dispatch/compute/build.sh`], {
  env: { ...process.env, SLIME_BIN: slimeBin },
});
run("node", ["--test", `${root}/apps/dispatch/web/runner.test.cjs`]);

// Save structured summary JSON (no personal paths).
const runLines = metalOut.split("\n").filter((l) => l.startsWith("F03_RUN "));
const summary = {
  schema: "slime.f03.summary.v1",
  compilerAppRecognitionFree: true,
  oracleMatchedCounts: [17, 100003, 1048579],
  wasmFlagshipIds: Array.from(wasmFlagship.ids.slice(0, wasmFlagship.count)),
  chromeFlagshipIds: chromeRes.ids,
  chromeFlagshipDists: chromeRes.dists,
  webgpu: webgpuResult,
  metalRuns: runLines,
  slmdevr1: envSummary,
  slimeOpen,
  rustSwapOk: true,
  oddTileDivergence: div,
  wasmBytes: wasmBytes.length,
};
writeFileSync(`${outDir}/summary.json`, JSON.stringify(summary, null, 2));
console.log(JSON.stringify(summary, null, 2));
