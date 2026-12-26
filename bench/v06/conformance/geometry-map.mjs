// Usage: node bench/v06/conformance/geometry-map.mjs path/to/slime [path/to/chrome]
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

async function checkGeometry(loadCompute, options) {
  const kernel = await loadCompute("steer", options);
  const assert = (condition, message) => { if (!condition) throw Error(message); };
  const lanes = [0, 1, 2, 4, 5, 6];
  const padding = [3, 7, 9, 10, 11];
  const pad = 123456;
  const steps = 3;
  let seed = 0xb20d43;
  const sample = () => {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return (seed >>> 24) % 7 - 3;
  };
  const coverage = { negative: 0, nonnegative: 0, lane0: 0, lane1: 0 };
  const counts = [0, 1, 16, 17, 18, 35, 513];
  let rows = 0;
  try {
    assert(kernel.backend === options.backend && kernel.outputStride === 48, "backend or stride");
    for (const count of counts) {
      const state = new Float32Array(count * 12).fill(pad);
      const tags = new Uint32Array(state.buffer);
      const drift = new Float32Array(count * 4).fill(pad);
      const axis = new Float32Array([1, -2, 3, -3, 1, 2, 2, 3, -1]);
      const expected = [];
      for (let i = 0; i < count; i++) {
        const at = 12 * i;
        for (const lane of lanes) state[at + lane] = sample();
        tags[at + 8] = (0x80000000 | 6351 * i) >>> 0;
        for (let d = 0; d < 3; d++) drift[4 * i + d] = sample();
        const velocity = drift.subarray(4 * i, 4 * i + 3);
        let bank = [state.slice(at, at + 3), state.slice(at + 4, at + 7)];
        let tag = tags[at + 8];
        for (let step = 0; step < steps; step++) {
          const side = tag & 1;
          coverage["lane" + side]++;
          const [x, y, z] = bank[side];
          const [a, b, c] = velocity;
          const cross = [y * c - z * b, z * a - x * c, x * b - y * a];
          const score = cross.reduce((sum, component, d) => sum + component * axis[3 * step + d], 0);
          coverage[score < 0 ? "negative" : "nonnegative"]++;
          const chosen = bank[side];
          const next = cross.map((v, d) => score < 0 ? velocity[d] - v : chosen[d] + v);
          bank = [next, [score, cross[2], x]];
          tag = (tag ^ 1) >>> 0;
        }
        expected.push({ lanes: [...bank[0], ...bank[1]], tag });
      }
      const original = new Uint32Array(state.buffer).slice();
      const guarded = new Float32Array(count * 12 + 2).fill(pad);
      const out = guarded.subarray(1, -1);
      const outputTags = new Uint32Array(out.buffer, out.byteOffset, out.length);
      assert(await kernel.runStepsInto(out, count, steps, state, drift, axis) === out, "output identity");
      assert(guarded[0] === pad && guarded.at(-1) === pad, "output guard overwritten");
      for (let i = 0; i < count; i++) {
        const at = i * 12;
        assert(outputTags[at + 8] === expected[i].tag, `${count}:${i} tag`);
        for (let j = 0; j < lanes.length; j++) {
          assert(out[at + lanes[j]] === expected[i].lanes[j], `${count}:${i} lane ${j}`);
        }
        for (const lane of padding) assert(outputTags[at + lane] === 0, `${count}:${i} padding ${lane}`);
      }
      assert(original.every((v, i) => v === tags[i]), "input state changed");
      rows += count;
    }
    assert(Object.values(coverage).every(n => n > 0), "missing branch or index coverage");
    return { backend: kernel.backend, counts, rows, steps, coverage };
  } finally {
    kernel.destroy();
  }
}

const [binary, browserPath] = process.argv.slice(2);
assert(binary, "Usage: geometry-map.mjs path/to/slime [path/to/chrome]");
const chrome = [browserPath, process.env.SLIME_TEST_CHROME,
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/usr/bin/google-chrome", "/usr/bin/chromium"].find(path => path && existsSync(path));
assert(chrome, "Set SLIME_TEST_CHROME to a Chrome executable");
const scratch = mkdtempSync(join(tmpdir(), "slime-geometry-map-"));
const fixture = fileURLToPath(new URL("./geometry-map.slime", import.meta.url));
const build = spawnSync(resolve(binary), ["build", fixture, "--target", "web", "--lib", "--release",
  "--emit-compute", "--out", scratch], { encoding: "utf8" });
assert.equal(build.status, 0, build.stderr || build.error?.message);
const glue = join(scratch, "geometry_map.compute.mjs");
const { loadCompute } = await import(pathToFileURL(glue));
const cpu = await checkGeometry(loadCompute, {
  backend: "cpu",
  wasm: readFileSync(join(scratch, "geometry_map.wasm")),
});

const gpuModule = `import { loadCompute } from "./geometry_map.compute.mjs";
const run = ${checkGeometry};
try {
  const adapter = await navigator.gpu.requestAdapter();
  if (!adapter) throw Error("WebGPU adapter unavailable");
  const { vendor, architecture, isFallbackAdapter } = adapter.info;
  const device = await adapter.requestDevice();
  let result;
  try {
    result = await run(loadCompute, { backend: "gpu", device });
  } finally {
    device.destroy();
  }
  result.adapter = { vendor, architecture, isFallbackAdapter };
  await fetch("/result", { method: "POST", body: JSON.stringify(result) });
} catch (error) {
  await fetch("/result", { method: "POST", body: JSON.stringify({ error: String(error.stack ?? error) }) });
}`;
const routes = {
  "/": ["text/html", '<script type="module" src="/check.mjs"></script>'],
  "/check.mjs": ["text/javascript", gpuModule],
  "/geometry_map.compute.mjs": ["text/javascript", readFileSync(glue)],
  "/geometry_map.wgsl": ["text/plain", readFileSync(join(scratch, "geometry_map.wgsl"))],
};
const server = createServer();
const result = new Promise((finish, fail) => {
  server.on("request", async (req, res) => {
    if (req.method === "POST" && req.url === "/result") {
      try {
        let body = "";
        for await (const chunk of req) body += chunk;
        const data = JSON.parse(body);
        res.end();
        if (data.error) fail(Error(data.error));
        else finish(data);
      } catch (error) {
        res.destroy();
        fail(error);
      }
      return;
    }
    const route = Object.hasOwn(routes, req.url) && routes[req.url];
    if (!route) { res.writeHead(404).end(); return; }
    const [type, body] = route;
    res.writeHead(200, { "Content-Type": type }).end(body);
  });
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
const chromeProcess = spawn(chrome, ["--headless=new", "--enable-unsafe-webgpu", "--ignore-gpu-blocklist",
  "--no-first-run", "--no-default-browser-check", `--user-data-dir=${join(scratch, "chrome")}`,
  `http://127.0.0.1:${server.address().port}/`], { stdio: "ignore" });
let timeout;
try {
  const gpu = await Promise.race([result, new Promise((_, reject) => {
    chromeProcess.once("error", reject);
    chromeProcess.once("exit", code => reject(Error(`Chrome exited before reporting: ${code}`)));
    timeout = setTimeout(() => reject(Error("WebGPU verification timed out")), 30_000);
  })]);
  assert.deepEqual(gpu.coverage, cpu.coverage);

  const uniformScratch = mkdtempSync(join(tmpdir(), "slime-uniform-layout-"));
  const uniformFixture = fileURLToPath(new URL("./uniform-layout.slime", import.meta.url));
  const uniformBuild = spawnSync(resolve(binary), ["build", uniformFixture, "--target", "web", "--lib", "--release",
    "--emit-compute", "--out", uniformScratch], { encoding: "utf8" });
  assert.equal(uniformBuild.status, 0, uniformBuild.stderr || uniformBuild.error?.message);
  const uniformGlue = join(uniformScratch, "uniform_layout.compute.mjs");
  const uniformManifest = JSON.parse(readFileSync(join(uniformScratch, "uniform_layout.manifest.json"), "utf8"));
  const { loadCompute: loadUniform } = await import(pathToFileURL(uniformGlue));

  async function checkUniforms(loadFn, options) {
    const assert = (cond, msg) => { if (!cond) throw Error(msg); };
    const counts = [0, 1, 16, 17, 18, 35, 513];
    const paramsKernel = await loadFn("apply_params", options);
    const nestedKernel = await loadFn("apply_nested", options);
    try {
      const paramsBuf = new ArrayBuffer(80);
      const pv = new DataView(paramsBuf);
      // Poison all std140 padding bytes so any mis-indexed read fails loudly.
      new Uint8Array(paramsBuf).fill(0xff);
      const values = [1.5, -2.25, 3.0, 0.75];
      const axis = [10.0, -20.0, 30.0];
      for (let i = 0; i < 4; i++) pv.setFloat32(i * 16, values[i], true);
      for (let i = 0; i < 3; i++) pv.setFloat32(64 + i * 4, axis[i], true);
      const sum = values[0] + values[1] + values[2] + values[3];

      const nestedBuf = new ArrayBuffer(240);
      new Uint8Array(nestedBuf).fill(0xff);
      const nv = new DataView(nestedBuf);
      for (let i = 0; i < 4; i++) nv.setFloat32(i * 16, values[i], true);
      for (let i = 0; i < 3; i++) nv.setFloat32(64 + i * 4, axis[i], true);
      // weights: [vec2; 2] at offset 80, stride 16 (80, 96)
      const w0 = [2.0, -1.0], w1 = [-0.5, 4.0];
      nv.setFloat32(80, w0[0], true); nv.setFloat32(84, w0[1], true);
      nv.setFloat32(96, w1[0], true); nv.setFloat32(100, w1[1], true);
      // dirs: [vec3; 2] at offset 112, stride 16 (112, 128)
      const d0 = [1.0, 2.0, 3.0], d1 = [-2.0, 0.5, 1.5];
      for (let i = 0; i < 3; i++) nv.setFloat32(112 + i * 4, d0[i], true);
      for (let i = 0; i < 3; i++) nv.setFloat32(128 + i * 4, d1[i], true);
      // xform: mat2 std140 at offset 144, col stride 16 (144, 160)
      const xform = [2.0, -1.0, 0.5, 3.0]; // col0=(2,-1), col1=(0.5,3)
      nv.setFloat32(144, xform[0], true); nv.setFloat32(148, xform[1], true);
      nv.setFloat32(160, xform[2], true); nv.setFloat32(164, xform[3], true);
      // basis: mat3 std140 at offset 176, col stride 16 (176, 192, 208)
      const basis = [1.0, 0.0, 2.0, 0.0, -1.0, 0.5, 0.25, 1.0, 1.0];
      for (let c = 0; c < 3; c++) for (let r = 0; r < 3; r++) {
        nv.setFloat32(176 + c * 16 + r * 4, basis[c * 3 + r], true);
      }
      // tail: ScalarTail at offset 224 (size 16)
      const gain = 2.0;
      nv.setFloat32(224, gain, true);

      const wx = w0[0] + w1[0], wy = w0[1] + w1[1];
      const rwx = xform[0] * wx + xform[2] * wy;
      const rwy = xform[1] * wx + xform[3] * wy;
      const ds = [d0[0] + d1[0], d0[1] + d1[1], d0[2] + d1[2]];
      const db = [
        basis[0] * ds[0] + basis[3] * ds[1] + basis[6] * ds[2],
        basis[1] * ds[0] + basis[4] * ds[1] + basis[7] * ds[2],
        basis[2] * ds[0] + basis[5] * ds[1] + basis[8] * ds[2],
      ];

      const pad = 123456;
      const uParams = new Uint8Array(paramsBuf);
      const uNested = new Uint8Array(nestedBuf);
      let rows = 0;
      for (const count of counts) {
        const input = new Float32Array(count * 4);
        for (let i = 0; i < count; i++) {
          input[i * 4] = i * 0.25 - 3.0;
          input[i * 4 + 1] = i * 0.5 - 1.0;
          input[i * 4 + 2] = (i % 7) - 3.0;
          input[i * 4 + 3] = 0.125 * i;
        }
        const g1 = new Float32Array(count * 4 + 2).fill(pad);
        const o1 = g1.subarray(1, -1);
        await paramsKernel.runInto(o1, count, input, uParams);
        assert(g1[0] === pad && g1.at(-1) === pad, "params guard");
        for (let i = 0; i < count; i++) {
          const j = i * 4;
          const want = [input[j] + axis[0] + sum, input[j + 1] + axis[1], input[j + 2] + axis[2], input[j + 3] + values[3]];
          for (let k = 0; k < 4; k++) {
            assert(o1[j + k] === want[k], `params ${count}:${i}.${k} got ${o1[j + k]} want ${want[k]}`);
          }
        }
        const g2 = new Float32Array(count * 4 + 2).fill(pad);
        const o2 = g2.subarray(1, -1);
        await nestedKernel.runInto(o2, count, input, uNested);
        assert(g2[0] === pad && g2.at(-1) === pad, "nested guard");
        for (let i = 0; i < count; i++) {
          const j = i * 4;
          const want = [
            (input[j] + axis[0] + sum + rwx) * gain,
            input[j + 1] + axis[1] + rwy + db[0],
            input[j + 2] + axis[2] + db[1],
            input[j + 3] + db[2],
          ];
          for (let k = 0; k < 4; k++) {
            assert(o2[j + k] === want[k], `nested ${count}:${i}.${k} got ${o2[j + k]} want ${want[k]}`);
          }
        }
        rows += count;
      }
      return { backend: options.backend, counts, rows, paramsBytes: uParams.byteLength, nestedBytes: uNested.byteLength };
    } finally {
      paramsKernel.destroy();
      nestedKernel.destroy();
    }
  }

  const uniformCpu = await checkUniforms(loadUniform, {
    backend: "cpu",
    wasm: readFileSync(join(uniformScratch, "uniform_layout.wasm")),
  });
  const uniformServer = createServer();
  const uniformRoutes = {
    "/": ["text/html", '<script type="module" src="/check.mjs"></script>'],
    "/check.mjs": ["text/javascript", `import { loadCompute } from "./uniform_layout.compute.mjs";
const run = ${checkUniforms};
try {
  const adapter = await navigator.gpu.requestAdapter();
  if (!adapter) throw Error("WebGPU adapter unavailable");
  const { vendor, architecture, isFallbackAdapter } = adapter.info;
  const device = await adapter.requestDevice();
  let result;
  try { result = await run(loadCompute, { backend: "gpu", device }); }
  finally { device.destroy(); }
  result.adapter = { vendor, architecture, isFallbackAdapter };
  await fetch("/result", { method: "POST", body: JSON.stringify(result) });
} catch (error) {
  await fetch("/result", { method: "POST", body: JSON.stringify({ error: String(error.stack ?? error) }) });
}`],
    "/uniform_layout.compute.mjs": ["text/javascript", readFileSync(uniformGlue)],
    "/uniform_layout.wgsl": ["text/plain", readFileSync(join(uniformScratch, "uniform_layout.wgsl"))],
  };
  const uniformResult = new Promise((finish, fail) => {
    uniformServer.on("request", async (req, res) => {
      if (req.method === "POST" && req.url === "/result") {
        let body = "";
        for await (const chunk of req) body += chunk;
        const data = JSON.parse(body);
        res.end();
        if (data.error) fail(Error(data.error));
        else finish(data);
        return;
      }
      const route = Object.hasOwn(uniformRoutes, req.url) && uniformRoutes[req.url];
      if (!route) { res.writeHead(404).end(); return; }
      res.writeHead(200, { "Content-Type": route[0] }).end(route[1]);
    });
  });
  await new Promise(r => uniformServer.listen(0, "127.0.0.1", r));
  const uniformChrome = spawn(chrome, ["--headless=new", "--enable-unsafe-webgpu", "--ignore-gpu-blocklist",
    "--no-first-run", "--no-default-browser-check", `--user-data-dir=${join(uniformScratch, "chrome")}`,
    `http://127.0.0.1:${uniformServer.address().port}/`], { stdio: "ignore" });
  let uniformTimeout;
  let uniformGpu;
  try {
    uniformGpu = await Promise.race([uniformResult, new Promise((_, reject) => {
      uniformChrome.once("error", reject);
      uniformChrome.once("exit", code => reject(Error(`Chrome exited before reporting: ${code}`)));
      uniformTimeout = setTimeout(() => reject(Error("Uniform WebGPU verification timed out")), 30_000);
    })]);
  } finally {
    clearTimeout(uniformTimeout);
    uniformChrome.kill();
    uniformServer.close();
  }
  assert.equal(uniformManifest.uniforms.find(u => u.name === "apply_params_input_params").byte_size, 80);
  assert.equal(uniformManifest.uniforms.find(u => u.name === "apply_nested_input_cfg").byte_size, 240);
  console.log(JSON.stringify({ cpu, gpu, uniformCpu, uniformGpu }));
} finally {
  clearTimeout(timeout);
  chromeProcess.kill();
  server.close();
}
