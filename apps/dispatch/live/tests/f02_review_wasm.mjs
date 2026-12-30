// Independent blind adversarial Wasm tests for Dispatch Live (F02).
// Exercises the Slime-compiled `packages/dispatch_live` Wasm module directly
// through `apps/dispatch/live/web/compute.mjs` against independent JS/BigInt
// reference implementations of apps/dispatch/live/CONTRACT.md.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { resolve } from "node:path";
import { loadDispatchLive } from "../../../../target/dispatch-live/web/dispatch_live.mjs";

const root = resolve(import.meta.dirname, "../../../..");
const wasmPath = resolve(root, "target/dispatch-live/web/dispatch_live.wasm");
const wasmBytes = new Uint8Array(readFileSync(wasmPath));
const mod = await loadDispatchLive(wasmBytes, { initialPages: 64, maximumPages: 2048, growable: true });

// Minimal wrapper matching apps/dispatch/live/web/compute.mjs
const compute = {
  contractVersion: () => mod.contract_version(),
  isValidLocation: (x, y, closed) => mod.export_is_valid_location(x, y, closed),
  isValidQuery: (x, y, radius) => mod.export_is_valid_query(x, y, radius),
  reflect: (value) => mod.reflect_coord(BigInt(value)),
  scoreDistance: (lx, ly, cap, closed, qx, qy, radius) => {
    const d = mod.score_distance_i64(lx, ly, cap, closed, qx, qy, radius);
    return d < 0n ? null : Number(d);
  },
  checkReserveCode: (wg, lseq, rg, found, lx, ly, cap, cl, lv, rv, qx, qy, qr) =>
    mod.check_reserve_code(BigInt(wg), BigInt(lseq), BigInt(rg), found, lx, ly, cap, cl, lv, rv, qx, qy, qr),
  checkCancelCode: (wg, lseq, rg, found, cap, lv) =>
    mod.check_cancel_code(BigInt(wg), BigInt(lseq), BigInt(rg), found, cap, lv),
  fixtureDigest(seed, count, queries = 4) {
    const hex = mod.fixture_digest_hex(BigInt(seed), count, queries);
    return String.fromCharCode(...hex.bytes);
  },
  fixtureLocationAt: (seed, id) => mod.fixture_location_at(BigInt(seed), id),
  fixtureQueryAt: (seed, count, index) => mod.fixture_query_at(BigInt(seed), count, index),
  fixtureTop8(seed, count, q) {
    const t = mod.fixture_query_top8(BigInt(seed), count, q.x, q.y, q.radius);
    return Array.from({ length: t.count }, (_, i) => ({ distance_squared: t.distances[i], id: t.ids[i] }));
  },
  queryTop8(locations, q) {
    const n = locations.length;
    const ids = new Uint32Array(n), xs = new Uint32Array(n), ys = new Uint32Array(n), caps = new Uint32Array(n), closeds = new Uint32Array(n);
    for (let i = 0; i < n; i++) {
      ids[i] = locations[i].id; xs[i] = locations[i].x; ys[i] = locations[i].y; caps[i] = locations[i].capacity; closeds[i] = locations[i].closed;
    }
    const t = mod.query_top8_soa(ids, xs, ys, caps, closeds, q.x, q.y, q.radius);
    return Array.from({ length: t.count }, (_, i) => ({ distance_squared: t.distances[i], id: t.ids[i] }));
  },
  compactPage16(locations, q, offset = 0) {
    const n = locations.length;
    const ids = new Uint32Array(n), xs = new Uint32Array(n), ys = new Uint32Array(n), caps = new Uint32Array(n), closeds = new Uint32Array(n);
    for (let i = 0; i < n; i++) {
      ids[i] = locations[i].id; xs[i] = locations[i].x; ys[i] = locations[i].y; caps[i] = locations[i].capacity; closeds[i] = locations[i].closed;
    }
    const page = mod.compact_page16_soa(ids, xs, ys, caps, closeds, q.x, q.y, q.radius, offset);
    const eligibleIds = [];
    for (let i = 0; i < page.page_count; i++) eligibleIds.push(locations[page.indices[i]].id);
    return { offset: page.offset, totalEligible: page.total_eligible, eligibleIds };
  },
};

const SPLITMIX_GAMMA = 0x9e3779b97f4a7c15n;
const SPLITMIX_MUL1 = 0xbf58476d1ce4e5b9n;
const SPLITMIX_MUL2 = 0x94d049bb133111ebn;
const MASK64 = (1n << 64n) - 1n;

function smix(s) {
  let z = s & MASK64;
  z = ((z ^ (z >> 30n)) * SPLITMIX_MUL1) & MASK64;
  z = ((z ^ (z >> 27n)) * SPLITMIX_MUL2) & MASK64;
  return (z ^ (z >> 31n)) & MASK64;
}

function refReflect(v) {
  const b = BigInt(v);
  const period = 65534n;
  const ring = ((b % period) + period) % period;
  return Number(ring <= 32767n ? ring : period - ring);
}

function refLocAt(seed, id) {
  let s = (BigInt(seed) + SPLITMIX_GAMMA * BigInt(id) * 3n) & MASK64;
  s = (s + SPLITMIX_GAMMA) & MASK64; const a = smix(s);
  s = (s + SPLITMIX_GAMMA) & MASK64; const b = smix(s);
  s = (s + SPLITMIX_GAMMA) & MASK64; const c = smix(s);
  return {
    id,
    x: Number(a % 32768n),
    y: Number(b % 32768n),
    capacity: Number(c % 4n),
    closed: Number((c >> 8n) & 1n),
    version: Number((c >> 16n) & 7n),
  };
}

function refQueryAt(seed, count, idx) {
  let s = (BigInt(seed) + SPLITMIX_GAMMA * (BigInt(count) + BigInt(idx)) * 3n) & MASK64;
  s = (s + SPLITMIX_GAMMA) & MASK64; const a = smix(s);
  s = (s + SPLITMIX_GAMMA) & MASK64; const b = smix(s);
  s = (s + SPLITMIX_GAMMA) & MASK64; const c = smix(s);
  return {
    x: Number(a % 32768n),
    y: Number(b % 32768n),
    radius: Number(c % 65536n),
  };
}

// 1. Contract version and reflection boundaries including i64::MIN / i64::MAX / i32::MIN / i32::MAX.
assert.equal(compute.contractVersion(), 1);
const reflectCases = [
  0n, 1n, -1n, 32767n, 32768n, -32767n, -32768n, 65533n, 65534n, 65535n,
  -65533n, -65534n, -65535n,
  -2147483648n, 2147483647n,
  -2147483648n + 32767n, 2147483647n + 32767n,
  -9223372036854775808n, 9223372036854775807n,
];
for (const v of reflectCases) {
  assert.equal(compute.reflect(v), refReflect(v), `reflect mismatch for ${v}`);
}

// 2. Eligibility and wide squared distance (overflows signed i32!).
assert.equal(compute.scoreDistance(32767, 32767, 1, 0, 0, 0, 46340), 2147352578);
assert.equal(compute.scoreDistance(32767, 32767, 1, 0, 0, 0, 46339), null);
assert.equal(compute.scoreDistance(32767, 32767, 1, 0, 0, 0, 65535), 2147352578);
assert.equal(compute.scoreDistance(0, 0, 1, 0, 32767, 32767, 46340), 2147352578);
assert.equal(compute.scoreDistance(0, 0, 0, 0, 0, 0, 0), null);
assert.equal(compute.scoreDistance(0, 0, 1, 1, 0, 0, 0), null);
assert.equal(compute.scoreDistance(32768, 0, 1, 0, 0, 0, 65535), null);
assert.equal(compute.scoreDistance(0, 0, 1, 0, 32768, 0, 65535), null);
assert.equal(compute.scoreDistance(0, 0, 1, 0, 0, 0, 65536), null);
assert.equal(compute.isValidLocation(32767, 32767, 1), true);
assert.equal(compute.isValidLocation(32768, 0, 0), false);
assert.equal(compute.isValidLocation(0, 0, 2), false);
assert.equal(compute.isValidQuery(32767, 32767, 65535), true);
assert.equal(compute.isValidQuery(0, 0, 65536), false);

// 3. No sentinel IDs: id=0 and id=u32::MAX with >8 exact ties in scrambled order.
const tieIds = [4294967295, 100, 5, 0, 42, 9, 1, 8, 7, 6, 4, 3, 2, 10];
const tieLocs = tieIds.map((id) => ({ id, x: 100, y: 100, capacity: 1, closed: 0, version: 0 }));
const tieRes = compute.queryTop8(tieLocs, { x: 100, y: 100, radius: 0 });
assert.deepEqual(
  tieRes,
  [0, 1, 2, 3, 4, 5, 6, 7].map((id) => ({ distance_squared: 0, id })),
);

// 4. Reverse-sorted input with full/closed decoys at d^2 = 0 and boundary d^2 = r^2.
const decoys = [
  { id: 0, x: 10, y: 10, capacity: 0, closed: 0, version: 0 },
  { id: 1, x: 10, y: 10, capacity: 99, closed: 1, version: 0 },
  { id: 4294967295, x: 10, y: 10, capacity: 1, closed: 0, version: 0 },
  { id: 2, x: 13, y: 14, capacity: 1, closed: 0, version: 0 }, // d^2 = 25
  { id: 3, x: 13, y: 15, capacity: 1, closed: 0, version: 0 }, // d^2 = 34 (out)
];
assert.deepEqual(compute.queryTop8(decoys, { x: 10, y: 10, radius: 5 }), [
  { distance_squared: 0, id: 4294967295 },
  { distance_squared: 25, id: 2 },
]);

// 5. Invalid location rows in SoA: must not sneak into top-8 or compactPage16.
const badLocs = [
  { id: 10, x: 32768, y: 0, capacity: 1, closed: 0, version: 0 },
  { id: 11, x: 0, y: 0, capacity: 1, closed: 2, version: 0 },
  { id: 12, x: 0, y: 0, capacity: 1, closed: 0, version: 0 },
];
assert.deepEqual(compute.queryTop8(badLocs, { x: 0, y: 0, radius: 65535 }), [
  { distance_squared: 0, id: 12 },
]);
assert.deepEqual(compute.compactPage16(badLocs, { x: 0, y: 0, radius: 65535 }, 0), {
  offset: 0,
  totalEligible: 1,
  eligibleIds: [12],
});

// 6. Stable compaction pagination across >16 eligible items and boundary offsets.
const compLocs = [];
const expectedComp = [];
for (let i = 0; i < 65; i++) {
  const id = 1000 - i; // intentionally descending IDs to prove input-order stability
  const eligible = i % 3 !== 0 && i % 5 !== 0;
  compLocs.push({
    id,
    x: 50,
    y: 50,
    capacity: i % 3 === 0 ? 0 : 2,
    closed: i % 5 === 0 ? 1 : 0,
    version: 0,
  });
  if (eligible) expectedComp.push(id);
}
assert.ok(expectedComp.length > 32);
for (const offset of [0, 1, 15, 16, 17, 31, 32, expectedComp.length - 1, expectedComp.length, 9999]) {
  const page = compute.compactPage16(compLocs, { x: 50, y: 50, radius: 0 }, offset);
  assert.equal(page.offset, offset);
  assert.equal(page.totalEligible, expectedComp.length);
  assert.deepEqual(page.eligibleIds, expectedComp.slice(offset, offset + 16));
}

// 7. Reserve/cancel state guard priority order (including u64::MAX and u32::MAX).
const U64_MAX = 18446744073709551615n;
const U32_MAX = 4294967295;
// reserve: stale_gen -> unknown_loc -> stale_ver -> ineligible -> ver_ovf -> gen_ovf -> ledger_ovf -> ok
assert.equal(compute.checkReserveCode(1n, 0n, 0n, false, 0, 0, 0, 1, 0, 99, 0, 0, 0), 1);
assert.equal(compute.checkReserveCode(1n, 0n, 1n, false, 0, 0, 0, 1, 0, 99, 0, 0, 0), 2);
assert.equal(compute.checkReserveCode(1n, 0n, 1n, true, 0, 0, 0, 1, 5, 4, 0, 0, 0), 3);
assert.equal(compute.checkReserveCode(1n, 0n, 1n, true, 0, 0, 0, 0, 5, 5, 0, 0, 0), 4);
assert.equal(compute.checkReserveCode(U64_MAX, U64_MAX, U64_MAX, true, 0, 0, 1, 0, U32_MAX, U32_MAX, 0, 0, 0), 5);
assert.equal(compute.checkReserveCode(U64_MAX, U64_MAX, U64_MAX, true, 0, 0, 1, 0, 0, 0, 0, 0, 0), 6);
assert.equal(compute.checkReserveCode(1n, U64_MAX, 1n, true, 0, 0, 1, 0, 0, 0, 0, 0, 0), 7);
assert.equal(compute.checkReserveCode(1n, 10n, 1n, true, 0, 0, 1, 0, 0, 0, 0, 0, 0), 0);
// cancel: stale_gen -> unknown_loc -> ver_ovf -> cap_ovf -> gen_ovf -> ledger_ovf -> ok
assert.equal(compute.checkCancelCode(1n, 0n, 0n, false, U32_MAX, U32_MAX), 1);
assert.equal(compute.checkCancelCode(1n, 0n, 1n, false, U32_MAX, U32_MAX), 2);
assert.equal(compute.checkCancelCode(U64_MAX, U64_MAX, U64_MAX, true, U32_MAX, U32_MAX), 3);
assert.equal(compute.checkCancelCode(U64_MAX, U64_MAX, U64_MAX, true, U32_MAX, 0), 4);
assert.equal(compute.checkCancelCode(U64_MAX, U64_MAX, U64_MAX, true, 0, 0), 5);
assert.equal(compute.checkCancelCode(1n, U64_MAX, 1n, true, 0, 0), 6);
assert.equal(compute.checkCancelCode(1n, 10n, 1n, true, 0, 0), 0);

// 8. Jump-ahead SplitMix64 with seed = U64_MAX and count = 1,048,579.
for (const seed of [0n, 1n, 1048579n, U64_MAX]) {
  assert.deepEqual(compute.fixtureLocationAt(seed, 0), refLocAt(seed, 0));
  assert.deepEqual(compute.fixtureLocationAt(seed, 1048578), refLocAt(seed, 1048578));
  assert.deepEqual(compute.fixtureQueryAt(seed, 1048579, 0), refQueryAt(seed, 1048579, 0));
  assert.deepEqual(compute.fixtureQueryAt(seed, 1048579, 3), refQueryAt(seed, 1048579, 3));
}

// 9. ALL 11 frozen public seed digests match bench/v008/oracle/live_public_seeds.json.
const seedsJson = JSON.parse(readFileSync(resolve(root, "bench/v008/oracle/live_public_seeds.json"), "utf8"));
const seeds = Array.isArray(seedsJson) ? seedsJson : seedsJson.seeds;
assert.ok(seeds.length >= 11, `expected >=11 frozen seeds, got ${seeds.length}`);
for (const s of seeds) {
  const got = compute.fixtureDigest(BigInt(s.seed), s.count, s.queries ?? s.query_count);
  assert.equal(got, s.digest ?? s.sha256, `digest mismatch for seed ${s.name ?? s.seed}`);
}

// 10. Verify empty fixture query returns [] and max-size u64 seed works.
assert.deepEqual(compute.fixtureTop8(U64_MAX, 0, { x: 0, y: 0, radius: 65535 }), []);

// 11. Verify standalone offline HTML bundle has zero external http(s):// asset URLs and obeys <= 1 MiB gzip.
const htmlPath = resolve(root, "target/dispatch-live/index.html");
const sizeReport = JSON.parse(readFileSync(resolve(root, "target/dispatch-live/size.json"), "utf8"));
const html = readFileSync(htmlPath, "utf8");
assert.ok(sizeReport.gzip_bytes <= 1048576, `gzip bundle ${sizeReport.gzip_bytes} > 1 MiB`);
assert.equal(createHash("sha256").update(html).digest("hex"), sizeReport.sha256);
// Only allowed http URLs in standalone HTML are xmlns SVG and loopback service base template.
const httpUrls = html.match(/https?:\/\/[^\s"'`<>)]+/g) ?? [];
for (const u of httpUrls) {
  assert.ok(
    u.startsWith("http://www.w3.org/2000/svg") || u.startsWith("http://127.0.0.1:"),
    `unexpected external URL in standalone bundle: ${u}`,
  );
}

console.log(`PASS f02_review_wasm.mjs (${seeds.length} seeds verified, bundle gzip=${sizeReport.gzip_bytes} B)`);
