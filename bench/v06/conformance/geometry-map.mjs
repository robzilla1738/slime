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
  console.log(JSON.stringify({ cpu, gpu }));
} finally {
  clearTimeout(timeout);
  chromeProcess.kill();
  server.close();
}
