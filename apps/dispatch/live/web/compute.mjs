// Thin JS adapter around the Slime-compiled `packages/dispatch_live` Wasm module.
// Zero scoring, reflection, compaction, top-8, or SplitMix64 rules live in JS.
import { loadDispatchLive } from "./generated/dispatch_live.mjs";

export async function createDispatchLiveCompute(wasmBytes) {
  const bytes =
    wasmBytes ??
    new Uint8Array(
      await (await fetch(new URL("./generated/dispatch_live.wasm", import.meta.url))).arrayBuffer(),
    );
  const mod = await loadDispatchLive(bytes, { initialPages: 64, maximumPages: 2048, growable: true });

  return {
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
    fixtureLocationAt(seed, id) {
      return mod.fixture_location_at(BigInt(seed), id);
    },
    fixtureQueryAt(seed, count, index) {
      return mod.fixture_query_at(BigInt(seed), count, index);
    },
    fixtureTop8(seed, count, q) {
      const t = mod.fixture_query_top8(BigInt(seed), count, q.x, q.y, q.radius);
      const results = [];
      for (let i = 0; i < t.count; i++) {
        results.push({ distance_squared: t.distances[i], id: t.ids[i] });
      }
      return results;
    },
    queryTop8(locations, q) {
      const n = locations.length;
      const ids = new Uint32Array(n);
      const xs = new Uint32Array(n);
      const ys = new Uint32Array(n);
      const caps = new Uint32Array(n);
      const closeds = new Uint32Array(n);
      for (let i = 0; i < n; i++) {
        const l = locations[i];
        ids[i] = l.id;
        xs[i] = l.x;
        ys[i] = l.y;
        caps[i] = l.capacity;
        closeds[i] = l.closed;
      }
      const t = mod.query_top8_soa(ids, xs, ys, caps, closeds, q.x, q.y, q.radius);
      const results = [];
      for (let i = 0; i < t.count; i++) {
        results.push({ distance_squared: t.distances[i], id: t.ids[i] });
      }
      return results;
    },
    compactPage16(locations, q, offset = 0) {
      const n = locations.length;
      const ids = new Uint32Array(n);
      const xs = new Uint32Array(n);
      const ys = new Uint32Array(n);
      const caps = new Uint32Array(n);
      const closeds = new Uint32Array(n);
      for (let i = 0; i < n; i++) {
        const l = locations[i];
        ids[i] = l.id;
        xs[i] = l.x;
        ys[i] = l.y;
        caps[i] = l.capacity;
        closeds[i] = l.closed;
      }
      const page = mod.compact_page16_soa(ids, xs, ys, caps, closeds, q.x, q.y, q.radius, offset);
      const eligibleIds = [];
      for (let i = 0; i < page.page_count; i++) {
        eligibleIds.push(locations[page.indices[i]].id);
      }
      return {
        offset: page.offset,
        totalEligible: page.total_eligible,
        eligibleIds,
      };
    },
    wasmByteLength: bytes.byteLength,
  };
}
