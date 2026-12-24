// Independent slow reference oracles for Slime v0.3 Frozen Contracts (`v0.3-contract-1`).
// Written in plain JS with IEEE-754 Math.fround / BigInt checked math and textbook
// reference slot tables — zero shared code with Slime or Rust implementations.

import crypto from "node:crypto";

const f32 = Math.fround;

export function deriveHeldOutSeed(contractRevision, workloadId) {
  const digest = crypto
    .createHash("sha256")
    .update(`slime-v0.3-heldout:${contractRevision}:${workloadId}`, "utf8")
    .digest();
  const v = digest.readUInt32LE(0);
  return v === 0 ? 1 : v;
}

export function xorshift32(state) {
  let s = state >>> 0;
  s = (s ^ ((s << 13) >>> 0)) >>> 0;
  s = (s ^ (s >>> 17)) >>> 0;
  s = (s ^ ((s << 5) >>> 0)) >>> 0;
  return s >>> 0;
}

function unitF32(state) {
  return f32(f32(state & 65535) * f32(1.0 / 65536.0));
}

function truncI32(x) {
  return Math.trunc(x) | 0;
}

function imul32(a, b) {
  return Math.imul(a | 0, b | 0) | 0;
}

function foldParticleChecksum(chk, px, py, vx, vy, life) {
  const qpx = truncI32(f32(px * f32(16.0)));
  const qpy = truncI32(f32(py * f32(16.0)));
  const qvx = truncI32(f32(vx * f32(16.0)));
  const qvy = truncI32(f32(vy * f32(16.0)));
  const qlf = truncI32(f32(life * f32(256.0)));
  let c = chk | 0;
  c = (imul32(c, 31) + qpx) | 0;
  c = (imul32(c, 31) + qpy) | 0;
  c = (imul32(c, 31) + qvx) | 0;
  c = (imul32(c, 31) + qvy) | 0;
  c = (imul32(c, 31) + qlf) | 0;
  return c | 0;
}

/**
 * Independent slow oracle for W3 · Dense Particles (`v0.3-contract-1`).
 */
export function oracleW3Particles(n, ticks, seed) {
  let rng = (seed >>> 0) === 0 ? 2463534242 : seed >>> 0;
  const rows = new Array(n);
  for (let i = 0; i < n; i++) {
    rng = xorshift32(rng);
    const px = f32(unitF32(rng) * f32(1000.0));
    rng = xorshift32(rng);
    const py = f32(unitF32(rng) * f32(1000.0));
    rng = xorshift32(rng);
    const vx = f32(f32(unitF32(rng) - f32(0.5)) * f32(120.0));
    rng = xorshift32(rng);
    const vy = f32(f32(unitF32(rng) - f32(0.5)) * f32(120.0));
    rows[i] = { px, py, vx, vy, life: f32(10.0) };
  }

  let initChecksum = 0;
  for (const p of rows) {
    initChecksum = foldParticleChecksum(initChecksum, p.px, p.py, p.vx, p.vy, p.life);
  }

  const dt = f32(0.016);
  const gravity = f32(-9.81);
  const gdt = f32(gravity * dt);
  for (let t = 0; t < ticks; t++) {
    for (let i = 0; i < n; i++) {
      const p = rows[i];
      let vx = p.vx;
      let vy = f32(p.vy + gdt);
      let px = f32(p.px + f32(vx * dt));
      let py = f32(p.py + f32(vy * dt));
      if (px < f32(0.0)) {
        px = f32(-px);
        vx = f32(-vx);
      }
      if (px > f32(1000.0)) {
        px = f32(f32(2000.0) - px);
        vx = f32(-vx);
      }
      if (py < f32(0.0)) {
        py = f32(-py);
        vy = f32(-vy);
      }
      if (py > f32(1000.0)) {
        py = f32(f32(2000.0) - py);
        vy = f32(-vy);
      }
      p.px = px;
      p.py = py;
      p.vx = vx;
      p.vy = vy;
      p.life = f32(p.life - dt);
    }
  }

  let checksum = 0;
  for (const p of rows) {
    checksum = foldParticleChecksum(checksum, p.px, p.py, p.vx, p.vy, p.life);
  }
  return {
    construction_checksum: String(initChecksum),
    checksum: String(checksum),
  };
}

function shouldSurviveW2(i, survivalPct, pattern, draw) {
  if (survivalPct === 0) return false;
  if (survivalPct >= 100) return true;
  if (pattern === 0) {
    const cur = Math.floor(((i + 1) * survivalPct) / 100);
    const prev = Math.floor((i * survivalPct) / 100);
    return cur > prev;
  }
  if (pattern === 1) {
    return i % 100 < survivalPct;
  }
  return draw % 100 < survivalPct;
}

/**
 * Independent slow slot-table oracle for W2 · Stable Table Filtering (`v0.3-contract-1`).
 * Tracks exact predicate call count (must be strictly 1 per input row), exact survivor
 * insertion order, updated fields, and every live/stale generational handle.
 */
export function oracleW2StableFilter(n, survivalPct, pattern, seed) {
  let rng = (seed >>> 0) === 0 ? 2463534242 : seed >>> 0;
  const dense = [];
  const slots = [];
  const probes = [];

  for (let i = 0; i < n; i++) {
    rng = xorshift32(rng);
    const px = f32(unitF32(rng) * f32(100.0));
    rng = xorshift32(rng);
    const py = f32(unitF32(rng) * f32(100.0));
    rng = xorshift32(rng);
    const vx = f32(f32(unitF32(rng) - f32(0.5)) * f32(40.0));
    rng = xorshift32(rng);
    const vy = f32(f32(unitF32(rng) - f32(0.5)) * f32(40.0));
    rng = xorshift32(rng);
    const alive = shouldSurviveW2(i, survivalPct, pattern, rng);
    const life = alive ? f32(2.0) : f32(0.05);
    const slotIdx = i;
    slots.push({ denseIdx: i, gen: 1, alive: true });
    dense.push({ slotIdx, px, py, vx, vy, life });
    probes.push({ slotIdx, gen: 1, expectedAlive: alive });
  }

  let setupChecksum = n | 0;
  for (const p of dense) {
    setupChecksum = foldParticleChecksum(setupChecksum, p.px, p.py, p.vx, p.vy, p.life);
  }

  // Textbook stable filter verifying predicate runs strictly once per row.
  const dt = f32(0.25);
  let predicateCalls = 0;
  const survivors = [];
  for (const row of dense) {
    predicateCalls += 1;
    row.px = f32(row.px + f32(row.vx * dt));
    row.py = f32(row.py + f32(row.vy * dt));
    row.life = f32(row.life - dt);
    if (row.life > f32(0.0)) {
      const newDenseIdx = survivors.length;
      survivors.push(row);
      slots[row.slotIdx].denseIdx = newDenseIdx;
    } else {
      slots[row.slotIdx].alive = false;
      slots[row.slotIdx].gen = (slots[row.slotIdx].gen + 1) >>> 0;
    }
  }
  if (predicateCalls !== n) {
    throw new Error(`oracle invariant violated: predicateCalls=${predicateCalls} != n=${n}`);
  }

  let plainChecksum = survivors.length | 0;
  for (const p of survivors) {
    plainChecksum = foldParticleChecksum(plainChecksum, p.px, p.py, p.vx, p.vy, p.life);
  }

  // Full handle validity check across all N initial handles.
  let handleChecksum = plainChecksum;
  let liveOk = 0;
  let staleOk = 0;
  for (const pr of probes) {
    const slot = slots[pr.slotIdx];
    const present = slot.alive && slot.gen === pr.gen;
    if (pr.expectedAlive) {
      if (!present) throw new Error(`oracle handle missing at slot ${pr.slotIdx}`);
      const row = survivors[slot.denseIdx];
      const qx = truncI32(f32(row.px * f32(16.0)));
      liveOk = (liveOk + 1) | 0;
      handleChecksum = (imul32(handleChecksum, 31) + qx) | 0;
    } else {
      if (present) throw new Error(`oracle stale handle remained valid at slot ${pr.slotIdx}`);
      staleOk = (staleOk + 1) | 0;
    }
  }
  handleChecksum = (imul32(handleChecksum, 31) + liveOk) | 0;
  handleChecksum = (imul32(handleChecksum, 31) + staleOk) | 0;

  return {
    survivor_count: survivors.length,
    predicate_calls: predicateCalls,
    setup_checksum: String(setupChecksum),
    plain_checksum: String(plainChecksum),
    handle_checksum: String(handleChecksum),
  };
}

/**
 * Independent slow BigInt checked-arithmetic oracle for W4 · Order Policy (`v0.3-contract-1`).
 */
export function oracleW4OrderPolicy(n, skewed, seed) {
  let rng = (seed >>> 0) === 0 ? 2463534242 : seed >>> 0;
  let inserted = 0n;
  let unchanged = 0n;
  let rejected = 0n;
  let conflicts = 0n;
  let malformed = 0n;
  let totalCents = 0n;
  let legacyDeltaCents = 0n;

  for (let i = 0; i < n; i++) {
    rng = xorshift32(rng);
    const bucket = rng % 100;
    rng = xorshift32(rng);
    const mag = BigInt(rng & 16383);
    let cents = mag;
    let oldCents = 0n;
    let flags = 0;
    if (skewed === 1) {
      if (bucket < 70) flags = 0;
      else if (bucket < 90) { flags = 1; oldCents = cents; }
      else if (bucket < 94) { flags = 1; oldCents = cents + 25n; }
      else if (bucket < 98) { flags = 0; cents = -(mag + 1n); }
      else flags = 2;
    } else {
      if (bucket < 30) flags = 0;
      else if (bucket < 50) { flags = 1; oldCents = cents; }
      else if (bucket < 70) { flags = 1; oldCents = cents + 25n; }
      else if (bucket < 90) { flags = 0; cents = -(mag + 1n); }
      else flags = 2;
    }

    if ((flags & 2) !== 0) {
      malformed += 1n;
    } else if (cents < 0n) {
      rejected += 1n;
    } else if ((flags & 1) === 0) {
      inserted += 1n;
      totalCents += cents;
    } else if (oldCents === cents) {
      unchanged += 1n;
    } else {
      conflicts += 1n;
      legacyDeltaCents += oldCents - cents;
    }
  }

  const checksum = BigInt.asIntN(
    64,
    inserted * 3n +
      unchanged * 5n +
      rejected * 7n +
      conflicts * 11n +
      malformed * 13n +
      totalCents +
      legacyDeltaCents * 17n,
  );
  return {
    inserted: Number(inserted),
    unchanged: Number(unchanged),
    rejected: Number(rejected),
    conflicts: Number(conflicts),
    malformed: Number(malformed),
    total_cents: totalCents.toString(),
    legacy_delta_cents: legacyDeltaCents.toString(),
    checksum: checksum.toString(),
  };
}

export function oracleW4Legacy(n, seed) {
  let rng = (seed >>> 0) === 0 ? 2463534242 : seed >>> 0;
  let inserted = 0n;
  let unchanged = 0n;
  let rejected = 0n;
  let conflicts = 0n;
  let totalCents = 0n;
  for (let i = 0; i < n; i++) {
    rng = xorshift32(rng);
    const cents = BigInt((rng & 16383) - 2000);
    const hasExisting = (i & 1) === 1;
    const oldCents = (i & 3) === 3 ? cents : cents + 25n;
    if (cents < 0n) rejected += 1n;
    else if (!hasExisting) { inserted += 1n; totalCents += cents; }
    else if (oldCents === cents) unchanged += 1n;
    else conflicts += 1n;
  }
  const checksum = BigInt.asIntN(
    64,
    inserted * 3n + unchanged * 5n + rejected * 7n + conflicts * 11n + totalCents,
  );
  return { checksum: checksum.toString() };
}

/**
 * Independent reference oracle for W1 · JSONL log filter & fixed-bucket histogram.
 */
export function oracleW1JsonlLog(jsonlText, { minLevel = 2, bucketMs = 1000 } = {}) {
  const LEVELS = { DEBUG: 0, INFO: 1, WARN: 2, ERROR: 3 };
  const buf = Buffer.from(jsonlText, "utf8");
  const matched = [];
  const errors = [];
  const bins = new Map();
  let offset = 0;
  let lineNo = 0;

  while (offset < buf.length) {
    let end = buf.indexOf(0x0a, offset);
    if (end === -1) end = buf.length;
    lineNo += 1;
    const rawEnd = end > offset && buf[end - 1] === 0x0d ? end - 1 : end;
    const lineStr = buf.subarray(offset, rawEnd).toString("utf8");
    const lineStart = offset;
    const lineLen = rawEnd - offset;
    offset = end + 1;
    if (lineLen === 0) continue;

    let obj;
    try {
      obj = JSON.parse(lineStr);
    } catch {
      errors.push({ line: lineNo, byte_offset: lineStart, kind: "malformed_json" });
      continue;
    }
    if (
      typeof obj !== "object" ||
      obj === null ||
      !Number.isInteger(obj.ts_ms) ||
      obj.ts_ms < 0 ||
      !(obj.level in LEVELS) ||
      typeof obj.component !== "string" ||
      typeof obj.msg !== "string"
    ) {
      errors.push({ line: lineNo, byte_offset: lineStart, kind: "invalid_schema" });
      continue;
    }
    const lvl = LEVELS[obj.level];
    if (lvl >= minLevel) {
      matched.push({ line: lineNo, byte_offset: lineStart, byte_len: lineLen, ts_ms: obj.ts_ms, level: obj.level });
      const b = Math.floor(obj.ts_ms / bucketMs);
      bins.set(b, (bins.get(b) ?? 0) + 1);
    }
  }

  const sortedBins = [...bins.entries()].sort((a, b) => a[0] - b[0]);
  const digest = crypto
    .createHash("sha256")
    .update(JSON.stringify({ matched, errors, bins: sortedBins }))
    .digest("hex");
  return { matched_count: matched.length, error_count: errors.length, bins: sortedBins, errors, digest };
}

/**
 * Independent reference Dijkstra oracle for W6 · Priority Queue & Weighted Graph Traversal.
 * Deterministic lowest-node-ID tie-break and checked i64 distance overflow detection.
 */
export function oracleW6Dijkstra(vCount, edges, source) {
  const I64_MAX = 9223372036854775807n;
  const adj = Array.from({ length: vCount }, () => []);
  for (const [u, v, w] of edges) {
    adj[u].push([v, BigInt(w)]);
  }
  const dist = new Array(vCount).fill(null);
  const visited = new Array(vCount).fill(false);
  let overflowDetected = false;
  dist[source] = 0n;

  for (let step = 0; step < vCount; step++) {
    let bestU = -1;
    let bestD = null;
    for (let u = 0; u < vCount; u++) {
      if (visited[u] || dist[u] === null) continue;
      if (bestD === null || dist[u] < bestD || (dist[u] === bestD && u < bestU)) {
        bestD = dist[u];
        bestU = u;
      }
    }
    if (bestU === -1) break;
    visited[bestU] = true;
    for (const [to, w] of adj[bestU]) {
      if (w < 0n) throw new Error("negative edge weight disallowed in Dijkstra contract");
      const cand = bestD + w;
      if (cand > I64_MAX) {
        overflowDetected = true;
        continue;
      }
      if (dist[to] === null || cand < dist[to]) {
        dist[to] = cand;
      }
    }
  }

  let reachable = 0;
  let unreachable = 0;
  let hash = 0n;
  for (let u = 0; u < vCount; u++) {
    if (dist[u] === null) {
      unreachable += 1;
      hash = BigInt.asIntN(64, hash * 31n + BigInt(u + 1) * 1000003n);
    } else {
      reachable += 1;
      hash = BigInt.asIntN(64, hash * 31n + dist[u]);
    }
  }
  return {
    reachable,
    unreachable,
    overflow_detected: overflowDetected,
    checksum: hash.toString(),
  };
}
