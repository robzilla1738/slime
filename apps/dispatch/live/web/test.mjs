// Independent Node verification of the Slime-compiled Dispatch Live Wasm module
// AND offline standalone HTML bundle size budget (A16 <= 1 MiB gzip).
import assert from "node:assert/strict";
import { readFileSync, statSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { pathToFileURL } from "node:url";

const root = resolve(fileURLToPath(new URL("../../../../", import.meta.url)));
const genDir = resolve(process.env.DISPATCH_LIVE_WEB_GEN ?? `${root}/target/dispatch-live/web`);
const modUrl = pathToFileURL(`${genDir}/dispatch_live.mjs`).href;
const { loadDispatchLive } = await import(modUrl);
const wasmBytes = readFileSync(`${genDir}/dispatch_live.wasm`);
const mod = await loadDispatchLive(wasmBytes, { initialPages: 64, maximumPages: 2048, growable: true });

// 1. Contract version & reflection boundaries
assert.equal(mod.contract_version(), 1);
assert.equal(mod.reflect_coord(-1n), 1);
assert.equal(mod.reflect_coord(0n), 0);
assert.equal(mod.reflect_coord(32767n), 32767);
assert.equal(mod.reflect_coord(32768n), 32766);
assert.equal(mod.reflect_coord(65534n), 0);
assert.equal(mod.reflect_coord(-2147483648n) <= 32767, true);
assert.equal(mod.reflect_coord(2147483647n + 32767n) <= 32767, true);

// 2. Max distance & zero sentinel ID=0 / u32::MAX
assert.equal(mod.score_distance_i64(32767, 32767, 1, 0, 0, 0, 46340), 2147352578n);
assert.equal(mod.score_distance_i64(32767, 32767, 0, 0, 0, 0, 65535), -1n);
assert.equal(mod.score_distance_i64(32767, 32767, 1, 1, 0, 0, 65535), -1n);
const topEdge = mod.query_top8_soa(
  new Uint32Array([4294967295, 0, 3, 5, 11, 7]),
  new Uint32Array([32767, 0, 10, 10, 11, 9]),
  new Uint32Array([32767, 0, 10, 10, 10, 10]),
  new Uint32Array([1, 1, 0, 2, 1, 1]),
  new Uint32Array([0, 0, 0, 1, 0, 0]),
  10, 10, 1,
);
assert.equal(topEdge.count, 2);
assert.deepEqual(topEdge.ids.slice(0, 2), [7, 11]);
assert.deepEqual(topEdge.distances.slice(0, 2), [1, 1]);

// 3. Stable compaction preserves input order
const comp = mod.compact_page16_soa(
  new Uint32Array([4294967295, 0, 3, 5, 11, 7]),
  new Uint32Array([32767, 0, 10, 10, 11, 9]),
  new Uint32Array([32767, 0, 10, 10, 10, 10]),
  new Uint32Array([1, 1, 0, 2, 1, 1]),
  new Uint32Array([0, 0, 0, 1, 0, 0]),
  0, 0, 65535, 0,
);
assert.equal(comp.total_eligible, 4);
assert.deepEqual(comp.indices.slice(0, 4), [0, 1, 4, 5]);

// 4. All 11 frozen public seed digests match exact oracle SHA-256 (including 1,048,579!)
const seeds = JSON.parse(readFileSync(`${root}/bench/v008/oracle/live_public_seeds.json`, "utf8")).seeds;
for (const entry of seeds) {
  const hex = mod.fixture_digest_hex(BigInt(entry.seed), entry.count, entry.queries);
  const got = String.fromCharCode(...hex.bytes);
  assert.equal(got, entry.digest, `Wasm digest mismatch for ${entry.name}`);
}

// 5. Flagship 1,048,579-location Wasm query matches independent Python oracle!
const flagshipQ0 = mod.fixture_query_at(1048579n, 1048579, 0);
const wasmTop = mod.fixture_query_top8(1048579n, 1048579, flagshipQ0.x, flagshipQ0.y, flagshipQ0.radius);
const pyCheck = execFileSync(
  "python3",
  [
    "-B",
    "-c",
    `
import json, sys
sys.path.insert(0, ${JSON.stringify(`${root}/bench/v008/oracle`)})
import live_oracle as o
fix = o.generate_fixture(1048579, 1048579, 4)
print(json.dumps({"q0": fix["queries"][0], "sel": o.rank_locations(fix["snapshot"], fix["queries"][0])}))
`,
  ],
  { encoding: "utf8" },
);
const expected = JSON.parse(pyCheck);
assert.deepEqual(flagshipQ0, expected.q0);
assert.equal(wasmTop.count, expected.sel.results.length);
for (let i = 0; i < wasmTop.count; i++) {
  assert.equal(wasmTop.ids[i], expected.sel.results[i].id);
  assert.equal(wasmTop.distances[i], expected.sel.results[i].distance_squared);
}

// 6. Verify reserve/cancel state guard exports
assert.equal(mod.check_reserve_code(0n, 0n, 1n, true, 10, 10, 1, 0, 0, 0, 10, 10, 1), 1); // stale_generation
assert.equal(mod.check_reserve_code(0n, 0n, 0n, false, 0, 0, 0, 0, 0, 0, 10, 10, 1), 2); // unknown_location
assert.equal(mod.check_reserve_code(0n, 0n, 0n, true, 10, 10, 1, 0, 2, 0, 10, 10, 1), 3); // stale_version
assert.equal(mod.check_reserve_code(0n, 0n, 0n, true, 10, 10, 0, 0, 0, 0, 10, 10, 1), 4); // ineligible
assert.equal(mod.check_reserve_code(0n, 0n, 0n, true, 10, 10, 1, 0, 0, 0, 10, 10, 1), 0); // ok
assert.equal(mod.check_cancel_code(0n, 0n, 1n, true, 0, 1), 1); // stale_generation
assert.equal(mod.check_cancel_code(0n, 0n, 0n, true, 4294967295, 1), 4); // capacity_overflow
assert.equal(mod.check_cancel_code(0n, 0n, 0n, true, 0, 1), 0); // ok

// 7. Verify offline bundle size <= 1 MiB gzip (A16)
const sizeReport = JSON.parse(readFileSync(`${root}/target/dispatch-live/size.json`, "utf8"));
assert.ok(sizeReport.gzip_bytes <= 1048576, `bundle too large: ${sizeReport.gzip_bytes}`);
assert.ok(statSync(`${root}/target/dispatch-live/index.html`).size === sizeReport.bytes);

// 8. Verify apiPort host-hijack rejection and corrupt localStorage guard in client.mjs
const clientSrc = readFileSync(`${root}/apps/dispatch/live/web/client.mjs`, "utf8");
assert.match(clientSrc, /function resolveApiPort\(search\)/);
assert.match(clientSrc, /\/\^\\d\{1,5\}\$\//);
assert.match(clientSrc, /function loadStoredPending\(\)/);
const portFn = new Function("return (" + clientSrc.match(/function resolveApiPort\(search\) \{[\s\S]*?\n\}/)[0] + ")")();
assert.equal(portFn("?apiPort=80@evil.example"), "8793");
assert.equal(portFn("?apiPort=0"), "8793");
assert.equal(portFn("?apiPort=65536"), "8793");
assert.equal(portFn("?apiPort=9001"), "9001");
assert.equal(portFn(""), "8793");

console.log(
  `PASS Dispatch Live Wasm parity (11/11 seeds + 1,048,579 flagship query + guards + bundle ${sizeReport.gzip_bytes} B gzip)`,
);
