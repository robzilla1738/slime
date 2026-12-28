#!/usr/bin/env node
/**
 * Offline 3D asset inspector (schema: slime.asset_report.v1).
 * Layer 1: Data integrity validation (exit 2 on invalid input).
 * Layer 2: Domain-neutral geometry measurements (no judgments or defaults).
 * Layer 3: Project-supplied declarative rules (exit 1 on failure/incomplete).
 */

import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

const EPS = 1e-6;
const QUANT = 1e4;

function parseArgs(argv) {
  const opts = {
    caseName: "",
    input: "",
    slime: "target/release/slime",
    variant: "main",
    backend: "native",
    rules: "",
    cameras: "",
    out: "target/asset-review",
  };
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a === "--case") opts.caseName = argv[++i] ?? "";
    else if (a === "--input") opts.input = argv[++i] ?? "";
    else if (a === "--slime") opts.slime = argv[++i] ?? "";
    else if (a === "--variant") opts.variant = argv[++i] ?? "";
    else if (a === "--backend") opts.backend = argv[++i] ?? "";
    else if (a === "--rules") opts.rules = argv[++i] ?? "";
    else if (a === "--cameras") opts.cameras = argv[++i] ?? "";
    else if (a === "--out") opts.out = argv[++i] ?? "";
    else throw new Error(`unknown flag: ${a}`);
  }
  return opts;
}

function sub(a, b) {
  return [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
}
function add(a, b) {
  return [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
}
function scale(a, s) {
  return [a[0] * s, a[1] * s, a[2] * s];
}
function dot(a, b) {
  return a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
}
function cross(a, b) {
  return [
    a[1] * b[2] - a[2] * b[1],
    a[2] * b[0] - a[0] * b[2],
    a[0] * b[1] - a[1] * b[0],
  ];
}
function lenSq(a) {
  return dot(a, a);
}
function len(a) {
  return Math.sqrt(lenSq(a));
}
function dist(a, b) {
  return len(sub(a, b));
}
function clamp(v, lo, hi) {
  return v < lo ? lo : v > hi ? hi : v;
}
function round4(v) {
  const r = Math.round(v * 10000) / 10000;
  return Object.is(r, -0) ? 0 : r;
}
function roundPt(p) {
  return [round4(p[0]), round4(p[1]), round4(p[2])];
}
function vKey(p) {
  return `${Math.round(p[0] * QUANT)},${Math.round(p[1] * QUANT)},${Math.round(p[2] * QUANT)}`;
}

function getTriangles(part) {
  const tris = [];
  const pos = part.positions;
  if (part.indexed) {
    const idx = part.indices;
    for (let i = 0; i < idx.length; i += 3) {
      tris.push([pos[idx[i]], pos[idx[i + 1]], pos[idx[i + 2]]]);
    }
  } else {
    for (let i = 0; i < pos.length; i += 3) {
      tris.push([pos[i], pos[i + 1], pos[i + 2]]);
    }
  }
  return tris;
}

function triAabb(t) {
  return {
    min: [
      Math.min(t[0][0], t[1][0], t[2][0]),
      Math.min(t[0][1], t[1][1], t[2][1]),
      Math.min(t[0][2], t[1][2], t[2][2]),
    ],
    max: [
      Math.max(t[0][0], t[1][0], t[2][0]),
      Math.max(t[0][1], t[1][1], t[2][1]),
      Math.max(t[0][2], t[1][2], t[2][2]),
    ],
  };
}

function aabbOverlaps(a, b, pad = 0) {
  return (
    a.min[0] <= b.max[0] + pad &&
    a.max[0] + pad >= b.min[0] &&
    a.min[1] <= b.max[1] + pad &&
    a.max[1] + pad >= b.min[1] &&
    a.min[2] <= b.max[2] + pad &&
    a.max[2] + pad >= b.min[2]
  );
}

function validateScene(scene) {
  const errors = [];
  if (!scene || typeof scene !== "object") {
    return [{ part: null, element: null, kind: "MalformedScene", detail: "root must be an object" }];
  }
  if (!Array.isArray(scene.parts) || scene.parts.length === 0) {
    return [{ part: null, element: null, kind: "EmptyScene", detail: "scene.parts must be a non-empty array" }];
  }
  for (let p = 0; p < scene.parts.length; p += 1) {
    const part = scene.parts[p];
    const partId = typeof part?.id === "string" ? part.id : `part[${p}]`;
    if (!Array.isArray(part?.positions) || part.positions.length === 0) {
      errors.push({ part: partId, element: 0, kind: "EmptyPart", detail: "positions must be non-empty" });
      continue;
    }
    for (let i = 0; i < part.positions.length; i += 1) {
      const pt = part.positions[i];
      if (!Array.isArray(pt) || pt.length !== 3 || !pt.every((c) => typeof c === "number" && Number.isFinite(c))) {
        errors.push({ part: partId, element: i, kind: "NonFinitePosition", detail: `invalid position at vertex ${i}` });
      }
    }
    const indexed = Boolean(part.indexed);
    if (indexed) {
      if (!Array.isArray(part.indices) || part.indices.length === 0 || part.indices.length % 3 !== 0) {
        errors.push({ part: partId, element: part.indices?.length ?? 0, kind: "BadIndexCount", detail: "indices length must be a positive multiple of 3" });
      } else {
        for (let i = 0; i < part.indices.length; i += 1) {
          const idx = part.indices[i];
          if (!Number.isInteger(idx) || idx < 0 || idx >= part.positions.length) {
            errors.push({ part: partId, element: i, kind: "IndexOutOfRange", detail: `index ${idx} out of range [0, ${part.positions.length})` });
          }
        }
      }
    } else if (part.positions.length % 3 !== 0) {
      errors.push({ part: partId, element: part.positions.length, kind: "BadIndexCount", detail: "triangle-list positions length must be a multiple of 3" });
    }
  }
  return errors;
}

function measurePart(part) {
  const tris = getTriangles(part);
  const min = [Infinity, Infinity, Infinity];
  const max = [-Infinity, -Infinity, -Infinity];
  for (const p of part.positions) {
    for (let c = 0; c < 3; c += 1) {
      if (p[c] < min[c]) min[c] = p[c];
      if (p[c] > max[c]) max[c] = p[c];
    }
  }

  const degenerateFaces = [];
  const halfEdges = new Map();
  const undirected = new Map();
  const parent = new Map();
  const find = (k) => {
    let r = k;
    while (parent.get(r) !== r) r = parent.get(r);
    let cur = k;
    while (parent.get(cur) !== r) {
      const nxt = parent.get(cur);
      parent.set(cur, r);
      cur = nxt;
    }
    return r;
  };
  const union = (a, b) => {
    const ra = find(a);
    const rb = find(b);
    if (ra !== rb) parent.set(ra, rb);
  };

  let signedVolume = 0;
  for (let ti = 0; ti < tris.length; ti += 1) {
    const [a, b, c] = tris[ti];
    const e1 = sub(b, a);
    const e2 = sub(c, a);
    const area = 0.5 * len(cross(e1, e2));
    if (area < 1e-9) degenerateFaces.push(ti);
    signedVolume += dot(a, cross(b, c)) / 6.0;

    const ka = vKey(a);
    const kb = vKey(b);
    const kc = vKey(c);
    for (const k of [ka, kb, kc]) {
      if (!parent.has(k)) parent.set(k, k);
    }
    union(ka, kb);
    union(kb, kc);

    const edges = [
      [ka, kb],
      [kb, kc],
      [kc, ka],
    ];
    for (const [u, v] of edges) {
      if (u === v) continue;
      const dKey = `${u}->${v}`;
      const list = halfEdges.get(dKey) ?? [];
      list.push(ti);
      halfEdges.set(dKey, list);
      const uKey = u < v ? `${u}|${v}` : `${v}|${u}`;
      const uList = undirected.get(uKey) ?? [];
      uList.push({ tri: ti, dir: u < v ? 1 : -1 });
      undirected.set(uKey, uList);
    }
  }

  const roots = new Set();
  for (const k of parent.keys()) roots.add(find(k));

  let boundaryEdges = 0;
  let nonManifoldEdges = 0;
  let inconsistentEdges = 0;
  const conflictCounts = new Map();
  for (const [, uses] of undirected) {
    if (uses.length === 1) {
      boundaryEdges += 1;
    } else if (uses.length === 2) {
      if (uses[0].dir === uses[1].dir) {
        inconsistentEdges += 1;
        conflictCounts.set(uses[0].tri, (conflictCounts.get(uses[0].tri) ?? 0) + 1);
        conflictCounts.set(uses[1].tri, (conflictCounts.get(uses[1].tri) ?? 0) + 1);
      }
    } else {
      nonManifoldEdges += 1;
    }
  }

  let maxConflict = 0;
  for (const c of conflictCounts.values()) {
    if (c > maxConflict) maxConflict = c;
  }
  const flippedTriangles = [];
  if (maxConflict > 0) {
    const threshold = maxConflict >= 2 ? maxConflict : 1;
    for (const [ti, c] of conflictCounts) {
      if (c >= threshold) flippedTriangles.push(ti);
    }
    flippedTriangles.sort((a, b) => a - b);
  }

  const isClosedManifold = boundaryEdges === 0 && nonManifoldEdges === 0;
  const invertedShell = Boolean(part.closed) && isClosedManifold && signedVolume < -1e-6;
  const hasWindingDefect = inconsistentEdges > 0 || invertedShell;

  return {
    id: part.id,
    param_name: part.param_name ?? "",
    frame: part.frame ?? 0,
    closed: Boolean(part.closed),
    indexed: Boolean(part.indexed),
    material_slot: part.material_slot ?? 0,
    vertex_count: part.positions.length,
    triangle_count: tris.length,
    bounds: {
      min: roundPt(min),
      max: roundPt(max),
      size: roundPt(sub(max, min)),
    },
    component_count: roots.size,
    degenerate_faces: degenerateFaces,
    boundary_edge_count: boundaryEdges,
    non_manifold_edge_count: nonManifoldEdges,
    inconsistent_edge_count: inconsistentEdges,
    is_closed_manifold: isClosedManifold,
    signed_volume: round4(signedVolume),
    inverted_shell: invertedShell,
    flipped_triangles: flippedTriangles,
    has_winding_defect: hasWindingDefect,
    _tris: tris,
    _aabb: { min, max },
  };
}

function pointInTri2D(p, a, b, c) {
  const s1 = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
  const s2 = (c[0] - b[0]) * (p[1] - b[1]) - (c[1] - b[1]) * (p[0] - b[0]);
  const s3 = (a[0] - c[0]) * (p[1] - c[1]) - (a[1] - c[1]) * (p[0] - c[0]);
  const hasNeg = s1 < -EPS || s2 < -EPS || s3 < -EPS;
  const hasPos = s1 > EPS || s2 > EPS || s3 > EPS;
  return !(hasNeg && hasPos);
}

function segCross2D(a, b, c, d) {
  const o = (p, q, r) => (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]);
  const o1 = o(a, b, c);
  const o2 = o(a, b, d);
  const o3 = o(c, d, a);
  const o4 = o(c, d, b);
  return o1 * o2 < -EPS && o3 * o4 < -EPS;
}

function projectCoplanar(t1, t2, n) {
  const ax = Math.abs(n[0]);
  const ay = Math.abs(n[1]);
  const az = Math.abs(n[2]);
  const pick = ax >= ay && ax >= az ? (p) => [p[1], p[2]] : ay >= az ? (p) => [p[0], p[2]] : (p) => [p[0], p[1]];
  const p = t1.map(pick);
  const q = t2.map(pick);
  for (let i = 0; i < 3; i += 1) {
    if (pointInTri2D(p[i], q[0], q[1], q[2]) || pointInTri2D(q[i], p[0], p[1], p[2])) return true;
  }
  for (let i = 0; i < 3; i += 1) {
    for (let j = 0; j < 3; j += 1) {
      if (segCross2D(p[i], p[(i + 1) % 3], q[j], q[(j + 1) % 3])) return true;
    }
  }
  return false;
}

function segmentTriStrictHit(p0, p1, tri) {
  const d = sub(p1, p0);
  const e1 = sub(tri[1], tri[0]);
  const e2 = sub(tri[2], tri[0]);
  const h = cross(d, e2);
  const a = dot(e1, h);
  if (Math.abs(a) < EPS) return null;
  const f = 1.0 / a;
  const s = sub(p0, tri[0]);
  const u = f * dot(s, h);
  if (u < EPS || u > 1.0 - EPS) return null;
  const q = cross(s, e1);
  const v = f * dot(d, q);
  if (v < EPS || u + v > 1.0 - EPS) return null;
  const t = f * dot(e2, q);
  if (t > EPS && t < 1.0 - EPS) {
    return add(p0, scale(d, t));
  }
  return null;
}

/** Strict triangle-triangle intersection test (catches interior face crossings). */
function triTriIntersect(t1, t2) {
  const n1 = cross(sub(t1[1], t1[0]), sub(t1[2], t1[0]));
  const n2 = cross(sub(t2[1], t2[0]), sub(t2[2], t2[0]));
  if (lenSq(n1) < 1e-18 || lenSq(n2) < 1e-18) return null;

  const d1 = -dot(n1, t1[0]);
  const s2 = t2.map((v) => dot(n1, v) + d1);
  const l1 = len(n1);
  if (s2.every((s) => Math.abs(s) <= EPS * l1)) {
    // Only flag strict coplanar overlap when centroids are distinctly separated in area
    return projectCoplanar(t1, t2, n1) ? scale(add(add(t1[0], t1[1]), add(t2[0], t2[1])), 0.25) : null;
  }
  if (s2.every((s) => s > -EPS * l1) || s2.every((s) => s < EPS * l1)) return null;

  const d2 = -dot(n2, t2[0]);
  const s1 = t1.map((v) => dot(n2, v) + d2);
  const l2 = len(n2);
  if (s1.every((s) => s > -EPS * l2) || s1.every((s) => s < EPS * l2)) return null;

  for (let i = 0; i < 3; i += 1) {
    const hitA = segmentTriStrictHit(t1[i], t1[(i + 1) % 3], t2);
    if (hitA) return hitA;
    const hitB = segmentTriStrictHit(t2[i], t2[(i + 1) % 3], t1);
    if (hitB) return hitB;
  }
  return null;
}

function closestPointOnSegment(p, a, b) {
  const ab = sub(b, a);
  const d = lenSq(ab);
  if (d < 1e-18) return a;
  const t = clamp(dot(sub(p, a), ab) / d, 0, 1);
  return add(a, scale(ab, t));
}

function closestPointOnTri(p, tri) {
  const [a, b, c] = tri;
  const ab = sub(b, a);
  const ac = sub(c, a);
  const ap = sub(p, a);
  const d1 = dot(ab, ap);
  const d2 = dot(ac, ap);
  if (d1 <= 0 && d2 <= 0) return a;

  const bp = sub(p, b);
  const d3 = dot(ab, bp);
  const d4 = dot(ac, bp);
  if (d3 >= 0 && d4 <= d3) return b;

  const vc = d1 * d4 - d3 * d2;
  if (vc <= 0 && d1 >= 0 && d3 <= 0) return add(a, scale(ab, d1 / (d1 - d3)));

  const cp = sub(p, c);
  const d5 = dot(ab, cp);
  const d6 = dot(ac, cp);
  if (d6 >= 0 && d5 <= d6) return c;

  const vb = d5 * d2 - d1 * d6;
  if (vb <= 0 && d2 >= 0 && d6 <= 0) return add(a, scale(ac, d2 / (d2 - d6)));

  const va = d3 * d6 - d5 * d4;
  if (va <= 0 && d4 - d3 >= 0 && d5 - d6 >= 0) {
    const w = (d4 - d3) / (d4 - d3 + (d5 - d6));
    return add(b, scale(sub(c, b), w));
  }

  const denom = 1.0 / (va + vb + vc);
  const v = vb * denom;
  const w = vc * denom;
  return add(a, add(scale(ab, v), scale(ac, w)));
}

function closestSegments(p1, q1, p2, q2) {
  const d1 = sub(q1, p1);
  const d2 = sub(q2, p2);
  const r = sub(p1, p2);
  const a = dot(d1, d1);
  const e = dot(d2, d2);
  const f = dot(d2, r);
  let s = 0;
  let t = 0;
  if (a <= 1e-18 && e <= 1e-18) return [p1, p2];
  if (a <= 1e-18) {
    t = clamp(f / e, 0, 1);
  } else {
    const c = dot(d1, r);
    if (e <= 1e-18) {
      s = clamp(-c / a, 0, 1);
    } else {
      const b = dot(d1, d2);
      const denom = a * e - b * b;
      s = denom !== 0 ? clamp((b * f - c * e) / denom, 0, 1) : 0;
      t = (b * s + f) / e;
      if (t < 0) {
        t = 0;
        s = clamp(-c / a, 0, 1);
      } else if (t > 1) {
        t = 1;
        s = clamp((b - c) / a, 0, 1);
      }
    }
  }
  return [add(p1, scale(d1, s)), add(p2, scale(d2, t))];
}

function triTriClosest(t1, t2) {
  let bestD = Infinity;
  let bestA = t1[0];
  let bestB = t2[0];
  const check = (a, b) => {
    const d = dist(a, b);
    if (d < bestD) {
      bestD = d;
      bestA = a;
      bestB = b;
    }
  };
  for (let i = 0; i < 3; i += 1) {
    check(t1[i], closestPointOnTri(t1[i], t2));
    check(closestPointOnTri(t2[i], t1), t2[i]);
  }
  for (let i = 0; i < 3; i += 1) {
    for (let j = 0; j < 3; j += 1) {
      const [ca, cb] = closestSegments(t1[i], t1[(i + 1) % 3], t2[j], t2[(j + 1) % 3]);
      check(ca, cb);
    }
  }
  return { distance: bestD, point_a: bestA, point_b: bestB };
}

function measurePair(a, b) {
  const bAabbs = b._tris.map(triAabb);
  const intersections = [];
  let minDist = Infinity;
  let closestA = a._tris[0][0];
  let closestB = b._tris[0][0];

  const overlapBroad = aabbOverlaps(a._aabb, b._aabb, 0);
  if (overlapBroad) {
    for (let i = 0; i < a._tris.length; i += 1) {
      const ab = triAabb(a._tris[i]);
      for (let j = 0; j < b._tris.length; j += 1) {
        if (!aabbOverlaps(ab, bAabbs[j], 0)) continue;
        const hit = triTriIntersect(a._tris[i], b._tris[j]);
        if (hit) {
          intersections.push({ tri_a: i, tri_b: j, location: roundPt(hit) });
        }
      }
    }
  }

  if (intersections.length > 0) {
    minDist = 0;
    closestA = intersections[0].location;
    closestB = intersections[0].location;
  } else {
    for (let i = 0; i < a._tris.length; i += 1) {
      for (let j = 0; j < b._tris.length; j += 1) {
        const res = triTriClosest(a._tris[i], b._tris[j]);
        if (res.distance < minDist) {
          minDist = res.distance;
          closestA = res.point_a;
          closestB = res.point_b;
        }
      }
    }
  }

  return {
    part_a: a.id,
    part_b: b.id,
    frame: a.frame,
    broadphase_overlap: overlapBroad,
    intersects: intersections.length > 0,
    intersection_count: intersections.length,
    intersections: intersections.slice(0, 16),
    min_distance: round4(minDist),
    closest_a: roundPt(closestA),
    closest_b: roundPt(closestB),
  };
}

function stripInternal(part) {
  const { _tris, _aabb, ...pub } = part;
  return pub;
}

function evaluateRules(rules, partReports, pairReports, metrics) {
  const results = [];
  const highlights = [];
  const framesMatch = (ruleFrames, frame) =>
    !Array.isArray(ruleFrames) || ruleFrames.length === 0 || ruleFrames.includes(frame);

  for (const rule of rules) {
    const base = {
      rule_id: rule.id,
      kind: rule.kind,
      units: rule.units ?? "",
      tolerance: rule.tolerance ?? 0,
      parameter: rule.parameter ?? "",
      description: rule.description ?? "",
    };

    if (rule.kind === "consistent_winding") {
      const targets = partReports.filter(
        (p) => (rule.part === "*" || p.id === rule.part) && framesMatch(rule.frames, p.frame),
      );
      if (targets.length === 0) {
        results.push({ ...base, status: "incomplete", part_a: rule.part, frame: null, measured: null, limit: 0, location: null });
        continue;
      }
      const bad = targets.filter((p) => p.has_winding_defect);
      if (bad.length === 0) {
        results.push({ ...base, status: "pass", part_a: rule.part, frame: targets[0].frame, measured: 0, limit: 0, location: null });
      } else {
        for (const p of bad) {
          const triIdx = p.flipped_triangles[0] ?? 0;
          const tri = p._tris[triIdx];
          const center = tri ? roundPt(scale(add(add(tri[0], tri[1]), tri[2]), 1 / 3)) : p.bounds.min;
          highlights.push({ frame: p.frame, part: p.id, kind: "flipped_face", triangles: p.flipped_triangles, center });
          results.push({
            ...base,
            status: "fail",
            part_a: p.id,
            frame: p.frame,
            measured: p.inconsistent_edge_count,
            limit: 0,
            signed_volume: p.signed_volume,
            flipped_triangles: p.flipped_triangles,
            location: center,
            parameter: rule.parameter || p.param_name,
          });
        }
      }
    } else if (rule.kind === "no_degenerate_faces") {
      const targets = partReports.filter(
        (p) => (rule.part === "*" || p.id === rule.part) && framesMatch(rule.frames, p.frame),
      );
      if (targets.length === 0) {
        results.push({ ...base, status: "incomplete", part_a: rule.part, frame: null, measured: null, limit: 0, location: null });
        continue;
      }
      const bad = targets.filter((p) => p.degenerate_faces.length > 0);
      if (bad.length === 0) {
        results.push({ ...base, status: "pass", part_a: rule.part, frame: targets[0].frame, measured: 0, limit: 0, location: null });
      } else {
        for (const p of bad) {
          results.push({
            ...base,
            status: "fail",
            part_a: p.id,
            frame: p.frame,
            measured: p.degenerate_faces.length,
            limit: 0,
            degenerate_faces: p.degenerate_faces,
            location: p.bounds.min,
          });
        }
      }
    } else if (rule.kind === "max_component_count") {
      const targets = partReports.filter(
        (p) => (rule.part === "*" || p.id === rule.part) && framesMatch(rule.frames, p.frame),
      );
      const limit = rule.limit ?? 1;
      const bad = targets.filter((p) => p.component_count > limit);
      results.push({
        ...base,
        status: targets.length === 0 ? "incomplete" : bad.length === 0 ? "pass" : "fail",
        part_a: rule.part,
        frame: bad[0]?.frame ?? targets[0]?.frame ?? 0,
        measured: bad[0]?.component_count ?? Math.max(...targets.map((p) => p.component_count), 0),
        limit,
        location: bad[0]?.bounds.min ?? null,
      });
    } else if (rule.kind === "max_gap" || rule.kind === "min_clearance" || rule.kind === "allow_overlap") {
      const pairs = pairReports.filter(
        (pr) =>
          ((pr.part_a === rule.part_a && pr.part_b === rule.part_b) ||
            (pr.part_a === rule.part_b && pr.part_b === rule.part_a)) &&
          framesMatch(rule.frames, pr.frame),
      );
      if (pairs.length === 0) {
        results.push({ ...base, status: "incomplete", part_a: rule.part_a, part_b: rule.part_b, frame: null, measured: null, limit: rule.limit ?? 0, location: null });
        continue;
      }
      const tol = rule.tolerance ?? 0;
      if (rule.kind === "allow_overlap") {
        const worst = Math.max(...pairs.map((p) => p.intersection_count));
        const maxPairs = rule.max_pairs ?? Infinity;
        results.push({
          ...base,
          status: worst <= maxPairs ? "allowed" : "fail",
          part_a: rule.part_a,
          part_b: rule.part_b,
          frame: pairs[0].frame,
          measured: worst,
          limit: Number.isFinite(maxPairs) ? maxPairs : null,
          location: pairs.find((p) => p.intersects)?.intersections[0]?.location ?? null,
        });
      } else if (rule.kind === "max_gap") {
        const limit = rule.limit ?? 0;
        const bad = pairs.filter((p) => p.min_distance > limit + tol);
        if (bad.length === 0) {
          const worst = Math.max(...pairs.map((p) => p.min_distance));
          results.push({ ...base, status: "pass", part_a: rule.part_a, part_b: rule.part_b, frame: pairs[0].frame, measured: worst, limit, location: null });
        } else {
          for (const pr of bad) {
            const mid = roundPt(scale(add(pr.closest_a, pr.closest_b), 0.5));
            highlights.push({ frame: pr.frame, part: `${pr.part_a}+${pr.part_b}`, kind: "gap", a: pr.closest_a, b: pr.closest_b, center: mid });
            results.push({
              ...base,
              status: "fail",
              part_a: pr.part_a,
              part_b: pr.part_b,
              frame: pr.frame,
              measured: pr.min_distance,
              limit,
              location: mid,
            });
          }
        }
      } else {
        const limit = rule.limit ?? 0;
        const bad = pairs.filter((p) => p.intersects || p.min_distance < limit - tol);
        if (bad.length === 0) {
          const worst = Math.min(...pairs.map((p) => p.min_distance));
          results.push({ ...base, status: "pass", part_a: rule.part_a, part_b: rule.part_b, frame: pairs[0].frame, measured: worst, limit, location: null });
        } else {
          for (const pr of bad) {
            const loc = pr.intersects ? pr.intersections[0].location : roundPt(scale(add(pr.closest_a, pr.closest_b), 0.5));
            highlights.push({
              frame: pr.frame,
              part: `${pr.part_a}+${pr.part_b}`,
              kind: pr.intersects ? "collision" : "clearance",
              center: loc,
              intersections: pr.intersections,
            });
            results.push({
              ...base,
              status: "fail",
              part_a: pr.part_a,
              part_b: pr.part_b,
              frame: pr.frame,
              measured: pr.min_distance,
              intersects: pr.intersects,
              intersection_count: pr.intersection_count,
              limit,
              location: loc,
            });
          }
        }
      }
    } else if (rule.kind === "min_metric" || rule.kind === "max_metric") {
      const m = metrics.find((x) => x.name === rule.metric_name && (!rule.part || x.part_id === rule.part));
      if (!m) {
        results.push({ ...base, status: "incomplete", part_a: rule.part ?? null, frame: null, measured: null, limit: rule.limit ?? 0, location: null });
        continue;
      }
      const tol = rule.tolerance ?? 0;
      const ok = rule.kind === "min_metric" ? m.value >= rule.limit - tol : m.value <= rule.limit + tol;
      results.push({
        ...base,
        status: ok ? "pass" : "fail",
        part_a: m.part_id,
        frame: 0,
        measured: m.value,
        limit: rule.limit,
        parameter: rule.parameter || m.param_name,
        source: "generator_metadata",
        location: null,
      });
    } else {
      results.push({ ...base, status: "incomplete", reason: `unsupported rule kind: ${rule.kind}` });
    }
  }
  return { results, highlights };
}

function makeBasis(dir) {
  const f = scale(dir, 1 / len(dir));
  const upRef = Math.abs(f[1]) < 0.9 ? [0, 1, 0] : [1, 0, 0];
  const rightRaw = cross(upRef, f);
  const right = scale(rightRaw, 1 / len(rightRaw));
  const up = cross(f, right);
  return { right, up, forward: f };
}

function escapeXml(s) {
  return String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}

function renderSvg(parts, viewDir, title, opts = {}) {
  const width = 480;
  const height = 360;
  const basis = makeBasis(viewDir);
  const proj = (p) => [dot(p, basis.right), dot(p, basis.up), dot(p, basis.forward)];

  let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
  const allTris = [];
  for (const part of parts) {
    for (let ti = 0; ti < part._tris.length; ti += 1) {
      const t = part._tris[ti];
      const q = t.map(proj);
      const depth = (q[0][2] + q[1][2] + q[2][2]) / 3;
      const n = cross(sub(t[1], t[0]), sub(t[2], t[0]));
      const nl = len(n);
      const shade = nl > 1e-9 ? clamp(0.35 + 0.65 * Math.abs(dot(scale(n, 1 / nl), basis.forward)), 0, 1) : 0.5;
      allTris.push({ part: part.id, ti, q, depth, shade, slot: part.material_slot });
      for (const v of q) {
        if (v[0] < minX) minX = v[0];
        if (v[0] > maxX) maxX = v[0];
        if (v[1] < minY) minY = v[1];
        if (v[1] > maxY) maxY = v[1];
      }
    }
  }
  if (opts.focus) {
    const fc = proj(opts.focus);
    const r = opts.focusRadius ?? 25;
    minX = fc[0] - r;
    maxX = fc[0] + r;
    minY = fc[1] - r;
    maxY = fc[1] + r;
  }
  const spanX = Math.max(maxX - minX, 1);
  const spanY = Math.max(maxY - minY, 1);
  const s = Math.min((width - 40) / spanX, (height - 56) / spanY);
  const cx = (minX + maxX) * 0.5;
  const cy = (minY + maxY) * 0.5;
  const toSvg = (v) => [round4(width * 0.5 + (v[0] - cx) * s), round4(height * 0.5 + 10 - (v[1] - cy) * s)];

  const palette = ["#78a0c8", "#a4b888", "#c8a078", "#9e8ec0"];
  allTris.sort((a, b) => a.depth - b.depth);

  const lines = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
    `<rect width="100%" height="100%" fill="#16191f"/>`,
    `<text x="12" y="20" fill="#d8dde6" font-family="monospace" font-size="12">${escapeXml(title)}</text>`,
  ];
  const highlightSet = new Set();
  for (const h of opts.highlights ?? []) {
    if (h.kind === "flipped_face") {
      for (const ti of h.triangles ?? []) highlightSet.add(`${h.part}:${ti}`);
    }
  }
  for (const t of allTris) {
    const pts = t.q.map(toSvg).map((p) => `${p[0]},${p[1]}`).join(" ");
    const flagged = highlightSet.has(`${t.part}:${t.ti}`);
    const base = flagged ? "#d92626" : palette[t.slot % palette.length];
    const opacity = round4(0.45 + 0.5 * t.shade);
    lines.push(`<polygon points="${pts}" fill="${base}" fill-opacity="${opacity}" stroke="${flagged ? "#ff8080" : "#0e1116"}" stroke-width="${flagged ? 1.5 : 0.7}"/>`);
  }
  for (const h of opts.highlights ?? []) {
    if (h.kind === "gap" && h.a && h.b) {
      const p1 = toSvg(proj(h.a));
      const p2 = toSvg(proj(h.b));
      lines.push(`<line x1="${p1[0]}" y1="${p1[1]}" x2="${p2[0]}" y2="${p2[1]}" stroke="#ff4040" stroke-width="2.5" stroke-dasharray="4 3"/>`);
    } else if (h.center) {
      const pc = toSvg(proj(h.center));
      lines.push(`<circle cx="${pc[0]}" cy="${pc[1]}" r="8" fill="none" stroke="#ff4040" stroke-width="2"/>`);
    }
  }
  lines.push(`</svg>`);
  return lines.join("\n") + "\n";
}

function loadScene(opts) {
  if (opts.input) {
    return JSON.parse(fs.readFileSync(path.resolve(opts.input), "utf8"));
  }
  if (!opts.caseName) {
    throw new Error("pass --case <name> or --input <scene.json>");
  }
  const caseDir = path.resolve("bench/asset_3d", opts.caseName);
  const args = ["run", caseDir, "--backend", opts.backend];
  if (opts.variant && opts.variant !== "main") {
    args.push("--fn", opts.variant);
  }
  const raw = execFileSync(path.resolve(opts.slime), args, { encoding: "utf8", maxBuffer: 32 * 1024 * 1024 });
  return JSON.parse(raw.trim());
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  const outDir = path.resolve(opts.out);
  fs.mkdirSync(outDir, { recursive: true });

  const scene = loadScene(opts);
  const dataErrors = validateScene(scene);
  if (dataErrors.length > 0) {
    const report = {
      schema: "slime.asset_report.v1",
      asset: scene?.name ?? null,
      status: "invalid_input",
      data_errors: dataErrors,
      measurements: null,
      rule_results: [],
    };
    fs.writeFileSync(path.join(outDir, "report.json"), JSON.stringify(report, null, 2) + "\n");
    process.stderr.write(`invalid_input: ${dataErrors.length} error(s)\n`);
    process.exit(2);
  }

  const partReports = scene.parts.map(measurePart);
  const byFrame = new Map();
  for (const p of partReports) {
    const list = byFrame.get(p.frame) ?? [];
    list.push(p);
    byFrame.set(p.frame, list);
  }
  const pairReports = [];
  for (const [, fParts] of byFrame) {
    for (let i = 0; i < fParts.length; i += 1) {
      for (let j = i + 1; j < fParts.length; j += 1) {
        pairReports.push(measurePair(fParts[i], fParts[j]));
      }
    }
  }

  const measurements = {
    units: scene.units ?? "mm",
    frame_count: scene.frame_count ?? byFrame.size,
    parts: partReports.map(stripInternal),
    pairs: pairReports,
    metrics: scene.metrics ?? [],
  };
  const geometryHash = crypto
    .createHash("sha256")
    .update(JSON.stringify({ parts: scene.parts, metrics: scene.metrics ?? [], measurements }))
    .digest("hex");

  const rulesObj = opts.rules ? JSON.parse(fs.readFileSync(path.resolve(opts.rules), "utf8")) : { rules: [] };
  const rules = Array.isArray(rulesObj.rules) ? rulesObj.rules : [];
  const { results: ruleResults, highlights } = evaluateRules(rules, partReports, pairReports, scene.metrics ?? []);

  const hasFail = ruleResults.some((r) => r.status === "fail");
  const hasIncomplete = ruleResults.some((r) => r.status === "incomplete");
  const status = hasFail ? "rule_failed" : hasIncomplete ? "incomplete" : rules.length === 0 ? "measured" : "pass";

  const previewFrame = highlights[0]?.frame ?? 0;
  const previewParts = byFrame.get(previewFrame) ?? partReports;
  fs.writeFileSync(path.join(outDir, "front.svg"), renderSvg(previewParts, [0, 0, 1], `${scene.name} front (f=${previewFrame})`));
  fs.writeFileSync(path.join(outDir, "side.svg"), renderSvg(previewParts, [1, 0, 0], `${scene.name} side (f=${previewFrame})`));
  fs.writeFileSync(path.join(outDir, "top.svg"), renderSvg(previewParts, [0, 1, 0], `${scene.name} top (f=${previewFrame})`));
  fs.writeFileSync(path.join(outDir, "iso.svg"), renderSvg(previewParts, [1, 0.8, 1], `${scene.name} iso (f=${previewFrame})`));
  fs.writeFileSync(path.join(outDir, "overlay.svg"), renderSvg(previewParts, [1, 0.8, 1], `${scene.name} overlay (f=${previewFrame})`, { highlights }));
  if (highlights.length > 0 && highlights[0].center) {
    fs.writeFileSync(
      path.join(outDir, "closeup.svg"),
      renderSvg(previewParts, [1, 0.8, 1], `${scene.name} closeup (${highlights[0].kind})`, {
        highlights,
        focus: highlights[0].center,
        focusRadius: 30,
      }),
    );
  }
  if (opts.cameras) {
    const cams = JSON.parse(fs.readFileSync(path.resolve(opts.cameras), "utf8"));
    for (const cam of cams.cameras ?? []) {
      fs.writeFileSync(
        path.join(outDir, `cam_${cam.name}.svg`),
        renderSvg(previewParts, cam.dir, `${scene.name} ${cam.name}`),
      );
    }
  }

  const report = {
    schema: "slime.asset_report.v1",
    asset: scene.name,
    variant: opts.variant,
    backend: opts.input ? "file" : opts.backend,
    rules_file: opts.rules || null,
    geometry_sha256: geometryHash,
    status,
    data_errors: [],
    measurements,
    rule_results: ruleResults,
  };
  fs.writeFileSync(path.join(outDir, "report.json"), JSON.stringify(report, null, 2) + "\n");
  process.stdout.write(`${scene.name} [${opts.variant}]: ${status} (${ruleResults.length} rule(s))\n`);
  process.exit(hasFail || hasIncomplete ? 1 : 0);
}

main();
