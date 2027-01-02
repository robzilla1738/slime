import {compile, trace, vector, worldTriangles} from "./geometry.mjs";
import {
  mat4ExtractRotationQuat,
  mat4ExtractScale,
  mat4ExtractTranslation,
  mat4Identity,
  mat4IsValid,
  mat4Mul,
  mat4TransformDirection,
  mat4TransformPoint,
  quatIdentity,
  quatNorm,
  quatNormalize,
  quatToMat4,
} from "./transforms.mjs";

const source = item => ({node: item.id, part: item.mesh.part, parameter: item.mesh.parameter,
  frame: item.mesh.frame, id: item.mesh.id});
const origin = [0,0,0], unit = [1,1,1], identityQuat = quatIdentity(), identityMat = mat4Identity();
const COLLIDERS = new Set(["box", "aabb", "sphere", "capsule", "mesh"]);
const vecSub = (a, b) => [a[0]-b[0], a[1]-b[1], a[2]-b[2]];
const vecDot = (a, b) => a[0]*b[0] + a[1]*b[1] + a[2]*b[2];
const vecCross = (a, b) => [a[1]*b[2]-a[2]*b[1], a[2]*b[0]-a[0]*b[2], a[0]*b[1]-a[1]*b[0]];
const vecLen = a => Math.hypot(a[0], a[1], a[2]);
const vecDist = (a, b) => Math.hypot(a[0]-b[0], a[1]-b[1], a[2]-b[2]);
const isIdentityQ = q => q[0] === 0 && q[1] === 0 && q[2] === 0 && q[3] === 1;
const validScale = v => vector(v) && v.every(x => Math.fround(x) > 0);

function validQuat(q) {
  return vector(q, 4) && quatNorm(q) > 1e-7;
}

function pointToAabbDist(p, min, max) {
  const cx = Math.min(Math.max(p[0], min[0]), max[0]);
  const cy = Math.min(Math.max(p[1], min[1]), max[1]);
  const cz = Math.min(Math.max(p[2], min[2]), max[2]);
  return Math.hypot(p[0]-cx, p[1]-cy, p[2]-cz);
}

function pointToSegDist(p, a, b) {
  const ab = vecSub(b, a);
  const len2 = vecDot(ab, ab);
  const t = len2 <= 1e-18 ? 0 : Math.min(1, Math.max(0, vecDot(vecSub(p, a), ab) / len2));
  return vecDist(p, [a[0]+ab[0]*t, a[1]+ab[1]*t, a[2]+ab[2]*t]);
}

function segToSegDist(p1, q1, p2, q2) {
  const d1 = vecSub(q1, p1), d2 = vecSub(q2, p2), r = vecSub(p1, p2);
  const a = vecDot(d1, d1), e = vecDot(d2, d2), f = vecDot(d2, r);
  let s, t;
  if (a <= 1e-18 && e <= 1e-18) return vecDist(p1, p2);
  if (a <= 1e-18) { s = 0; t = Math.min(1, Math.max(0, f / e)); }
  else {
    const c = vecDot(d1, r);
    if (e <= 1e-18) { t = 0; s = Math.min(1, Math.max(0, -c / a)); }
    else {
      const b = vecDot(d1, d2), denom = a * e - b * b;
      s = denom > 1e-18 ? Math.min(1, Math.max(0, (b * f - c * e) / denom)) : 0;
      t = (b * s + f) / e;
      if (t < 0) { t = 0; s = Math.min(1, Math.max(0, -c / a)); }
      else if (t > 1) { t = 1; s = Math.min(1, Math.max(0, (b - c) / a)); }
    }
  }
  return vecDist([p1[0]+d1[0]*s, p1[1]+d1[1]*s, p1[2]+d1[2]*s], [p2[0]+d2[0]*t, p2[1]+d2[1]*t, p2[2]+d2[2]*t]);
}

function segToAabbDist(a, b, min, max) {
  // Distance from a segment to a convex box is unimodal on [0, 1].
  let lo = 0, hi = 1;
  const at = t => pointToAabbDist([a[0]+(b[0]-a[0])*t, a[1]+(b[1]-a[1])*t, a[2]+(b[2]-a[2])*t], min, max);
  for (let i = 0; i < 40; i++) {
    const m1 = lo + (hi - lo) / 3, m2 = hi - (hi - lo) / 3;
    if (at(m1) <= at(m2)) hi = m2; else lo = m1;
  }
  return at((lo + hi) * 0.5);
}

function closestPointOnTri(p, a, b, c) {
  const ab = vecSub(b, a), ac = vecSub(c, a), ap = vecSub(p, a);
  const d1 = vecDot(ab, ap), d2 = vecDot(ac, ap);
  if (d1 <= 0 && d2 <= 0) return a;
  const bp = vecSub(p, b), d3 = vecDot(ab, bp), d4 = vecDot(ac, bp);
  if (d3 >= 0 && d4 <= d3) return b;
  const vc = d1 * d4 - d3 * d2;
  if (vc <= 0 && d1 >= 0 && d3 <= 0) { const v = d1 / (d1 - d3); return [a[0]+ab[0]*v, a[1]+ab[1]*v, a[2]+ab[2]*v]; }
  const cp = vecSub(p, c), d5 = vecDot(ab, cp), d6 = vecDot(ac, cp);
  if (d6 >= 0 && d5 <= d6) return c;
  const vb = d5 * d2 - d1 * d6;
  if (vb <= 0 && d2 >= 0 && d6 <= 0) { const w = d2 / (d2 - d6); return [a[0]+ac[0]*w, a[1]+ac[1]*w, a[2]+ac[2]*w]; }
  const va = d3 * d6 - d5 * d4;
  if (va <= 0 && (d4 - d3) >= 0 && (d5 - d6) >= 0) {
    const w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
    return [b[0]+(c[0]-b[0])*w, b[1]+(c[1]-b[1])*w, b[2]+(c[2]-b[2])*w];
  }
  const denom = 1 / (va + vb + vc);
  const v = vb * denom, w = vc * denom;
  return [a[0]+ab[0]*v+ac[0]*w, a[1]+ab[1]*v+ac[1]*w, a[2]+ab[2]*v+ac[2]*w];
}

function triIntersectsAabb(tri, min, max) {
  const c = [(min[0]+max[0])*0.5, (min[1]+max[1])*0.5, (min[2]+max[2])*0.5];
  const e = [(max[0]-min[0])*0.5, (max[1]-min[1])*0.5, (max[2]-min[2])*0.5];
  const v = tri.map(p => vecSub(p, c));
  const f = [vecSub(v[1], v[0]), vecSub(v[2], v[1]), vecSub(v[0], v[2])];
  const axes = [[1,0,0],[0,1,0],[0,0,1], vecCross(f[0], f[1])];
  for (let i = 0; i < 3; i++) for (let j = 0; j < 3; j++) axes.push(vecCross(axes[i], f[j]));
  for (const ax of axes) {
    if (vecDot(ax, ax) <= 1e-18) continue;
    const p0 = vecDot(v[0], ax), p1 = vecDot(v[1], ax), p2 = vecDot(v[2], ax);
    const r = e[0]*Math.abs(ax[0]) + e[1]*Math.abs(ax[1]) + e[2]*Math.abs(ax[2]);
    if (Math.min(p0, p1, p2) > r || Math.max(p0, p1, p2) < -r) return false;
  }
  return true;
}

function triIntersectsTri(t1, t2) {
  const e1 = [vecSub(t1[1], t1[0]), vecSub(t1[2], t1[1]), vecSub(t1[0], t1[2])];
  const e2 = [vecSub(t2[1], t2[0]), vecSub(t2[2], t2[1]), vecSub(t2[0], t2[2])];
  const axes = [vecCross(e1[0], e1[1]), vecCross(e2[0], e2[1])];
  for (const a of e1) for (const b of e2) axes.push(vecCross(a, b));
  for (const ax of axes) {
    if (vecDot(ax, ax) <= 1e-18) continue;
    const p1 = t1.map(v => vecDot(v, ax)), p2 = t2.map(v => vecDot(v, ax));
    if (Math.max(...p1) <= Math.min(...p2) || Math.max(...p2) <= Math.min(...p1)) return false;
  }
  return true;
}

function aabbDepth(a, b) {
  return Math.min(...a.max.map((x,k) => Math.min(x-b.min[k], b.max[k]-a.min[k])));
}

function colliderShape(item) {
  const kind = item.collider === "box" ? "aabb" : item.collider;
  const lc = [0,1,2].map(k => (item.mesh.min[k]+item.mesh.max[k])*0.5);
  const ls = [0,1,2].map(k => item.mesh.max[k]-item.mesh.min[k]);
  const center = mat4TransformPoint(item.matrix, lc);
  if (kind === "sphere") {
    const r = 0.5 * Math.min(ls[0]*item.scale[0], ls[1]*item.scale[1], ls[2]*item.scale[2]);
    return {kind, center, r};
  }
  if (kind === "capsule") {
    const r = 0.5 * Math.min(ls[0]*item.scale[0], ls[2]*item.scale[2]);
    const halfSeg = Math.max(0, 0.5 * ls[1]*item.scale[1] - r);
    const upRaw = mat4TransformDirection(item.matrix, [0, 1, 0]);
    const upLen = vecLen(upRaw) || 1;
    const up = [upRaw[0]/upLen, upRaw[1]/upLen, upRaw[2]/upLen];
    return {
      kind, r,
      a: [center[0]-up[0]*halfSeg, center[1]-up[1]*halfSeg, center[2]-up[2]*halfSeg],
      b: [center[0]+up[0]*halfSeg, center[1]+up[1]*halfSeg, center[2]+up[2]*halfSeg],
    };
  }
  if (kind === "mesh") {
    return {kind, closed: Boolean(item.mesh.closed), min: item.min, max: item.max, tris: worldTriangles(item.mesh, item.matrix)};
  }
  return {kind: "aabb", min: item.min, max: item.max};
}

function pointInsideClosedMesh(p, tris) {
  // Cast ray in +X with tiny irrational offset on Y/Z to avoid hitting shared edges/vertices.
  const d = [1, 1.37e-6, 2.91e-6];
  let hits = 0;
  for (const [a, b, c] of tris) {
    const ab = vecSub(b, a), ac = vecSub(c, a);
    const h = vecCross(d, ac), det = vecDot(ab, h);
    if (Math.abs(det) <= 1e-12) continue;
    const f = 1 / det, s = vecSub(p, a), u = f * vecDot(s, h);
    if (u < 0 || u > 1) continue;
    const q = vecCross(s, ab), v = f * vecDot(d, q);
    if (v < 0 || u + v > 1) continue;
    if (f * vecDot(ac, q) > 1e-9) hits++;
  }
  return (hits & 1) === 1;
}

function contactDepth(itemA, itemB) {
  const sa = colliderShape(itemA), sb = colliderShape(itemB);
  const pair = [sa, sb].sort((x, y) => x.kind.localeCompare(y.kind));
  const [x, y] = pair;
  if (x.kind === "aabb" && y.kind === "aabb") return aabbDepth(x, y);
  if (x.kind === "sphere" && y.kind === "sphere") return (x.r + y.r) - vecDist(x.center, y.center);
  if (x.kind === "aabb" && y.kind === "sphere") return y.r - pointToAabbDist(y.center, x.min, x.max);
  if (x.kind === "capsule" && y.kind === "capsule") return (x.r + y.r) - segToSegDist(x.a, x.b, y.a, y.b);
  if (x.kind === "capsule" && y.kind === "sphere") return (x.r + y.r) - pointToSegDist(y.center, x.a, x.b);
  if (x.kind === "aabb" && y.kind === "capsule") return y.r - segToAabbDist(y.a, y.b, x.min, x.max);
  // Mesh narrowphase guarded by AABB broadphase.
  const broad = aabbDepth(itemA, itemB);
  if (broad <= 0) return broad;
  if (x.kind === "mesh" && y.kind === "sphere") {
    let best = Infinity;
    for (const tri of x.tris) best = Math.min(best, vecDist(y.center, closestPointOnTri(y.center, tri[0], tri[1], tri[2])));
    if (x.closed && pointInsideClosedMesh(y.center, x.tris)) return y.r + best;
    return y.r - best;
  }
  if (x.kind === "capsule" && y.kind === "mesh") {
    let best = Infinity;
    for (const tri of y.tris) {
      let lo = 0, hi = 1;
      const at = t => {
        const p = [x.a[0]+(x.b[0]-x.a[0])*t, x.a[1]+(x.b[1]-x.a[1])*t, x.a[2]+(x.b[2]-x.a[2])*t];
        return vecDist(p, closestPointOnTri(p, tri[0], tri[1], tri[2]));
      };
      for (let i = 0; i < 24; i++) {
        const m1 = lo + (hi - lo) / 3, m2 = hi - (hi - lo) / 3;
        if (at(m1) <= at(m2)) hi = m2; else lo = m1;
      }
      best = Math.min(best, at((lo + hi) * 0.5));
    }
    if (y.closed && (pointInsideClosedMesh(x.a, y.tris) || pointInsideClosedMesh(x.b, y.tris))) return x.r + best;
    return x.r - best;
  }
  if (x.kind === "aabb" && y.kind === "mesh") {
    return y.tris.some(tri => triIntersectsAabb(tri, x.min, x.max)) ? broad : 0;
  }
  if (x.kind === "mesh" && y.kind === "mesh") {
    for (const t1 of x.tris) for (const t2 of y.tris) if (triIntersectsTri(t1, t2)) return broad;
    return 0;
  }
  return broad;
}

function order(nodes) {
  const byId = new Map(), result = [];
  for (const node of nodes) {
    if (typeof node.id !== "string" || !node.id || byId.has(node.id)) throw Error("invalid or duplicate node");
    byId.set(node.id, node);
  }
  const seen = new Set();
  for (let node of nodes) {
    const path = [], visiting = new Set();
    while (node && !seen.has(node.id)) {
      if (visiting.has(node)) throw Error("cycle at " + node.id);
      visiting.add(node);
      path.push(node);
      if (node.parent === undefined) break;
      node = byId.get(node.parent);
      if (!node) throw Error("unknown parent");
    }
    for (const n of path.reverse()) {
      result.push(n);
      seen.add(n.id);
    }
  }
  return result;
}

function resolveLocal(node) {
  if ("matrix" in node) {
    if (!mat4IsValid(node.matrix)) return null;
    return {matrix: [...node.matrix], isAxisAligned: false};
  }
  if ("transform" in node) {
    const tr = node.transform;
    if (!tr || typeof tr !== "object" || Array.isArray(tr)) return null;
    if ("matrix" in tr) {
      if (!mat4IsValid(tr.matrix)) return null;
      return {matrix: [...tr.matrix], isAxisAligned: false};
    }
    const p = tr.position ?? origin;
    const s = tr.scale ?? unit;
    const r = tr.rotation ?? identityQuat;
    if (!vector(p) || !validScale(s) || !validQuat(r)) return null;
    const q = quatNormalize(r);
    return {matrix: quatToMat4(q, p, s), position: p, scale: s, rotation: q, isAxisAligned: isIdentityQ(q)};
  }
  const p = node.position ?? origin;
  const s = node.scale ?? unit;
  const r = "rotation" in node ? node.rotation : identityQuat;
  if (!vector(p) || !validScale(s) || !validQuat(r)) return null;
  const q = quatNormalize(r);
  return {matrix: quatToMat4(q, p, s), position: p, scale: s, rotation: q, isAxisAligned: !("rotation" in node) || isIdentityQ(q)};
}

function pose(mesh, node, parent, material, dx, issues) {
  const local = resolveLocal(node);
  if (local) {
    const axisAligned = local.isAxisAligned && parent.isAxisAligned;
    let position, scale, rotation, worldMatrix, min, max;
    if (axisAligned) {
      position = local.position.map((x,i) => x * parent.scale[i] + parent.position[i]);
      position[0] += dx;
      scale = local.scale.map((x,i) => x * parent.scale[i]);
      rotation = identityQuat;
      worldMatrix = quatToMat4(rotation, position, scale);
      const world = v => v.map((x,i) => x * scale[i] + position[i]);
      min = world(mesh.min);
      max = world(mesh.max);
    } else {
      worldMatrix = mat4Mul(parent.matrix, local.matrix);
      worldMatrix[12] += dx;
      if (!mat4IsValid(worldMatrix)) {
        issues.push({kind: "transform", ...source({mesh, id: node.id})});
        return;
      }
      position = mat4ExtractTranslation(worldMatrix);
      scale = mat4ExtractScale(worldMatrix);
      rotation = mat4ExtractRotationQuat(worldMatrix);
      min = [Infinity, Infinity, Infinity];
      max = [-Infinity, -Infinity, -Infinity];
      for (const ix of [0, 1]) for (const iy of [0, 1]) for (const iz of [0, 1]) {
        const pt = mat4TransformPoint(worldMatrix, [
          ix ? mesh.max[0] : mesh.min[0],
          iy ? mesh.max[1] : mesh.min[1],
          iz ? mesh.max[2] : mesh.min[2],
        ]);
        for (let k = 0; k < 3; k++) {
          if (pt[k] < min[k]) min[k] = pt[k];
          if (pt[k] > max[k]) max[k] = pt[k];
        }
      }
    }
    if (vector(position) && validScale(scale) && vector(min) && vector(max)) {
      return {id: node.id, mesh, position, scale, rotation, matrix: worldMatrix, isAxisAligned: axisAligned,
        material, min, max, collider: node.collider};
    }
  }
  issues.push({kind: "transform", ...source({mesh,id: node.id})});
}

function checkContacts(items, seams, issues) {
  const bodies = [...items.values()].filter(a => a.collider);
  function report(kind, a, b, distance) {
    issues.push({kind, sources: [source(a), source(b)], distance});
  }
  for (let i = 0; i < bodies.length; i++) {
    const a = bodies[i];
    for (let j = i+1; j < bodies.length; j++) {
      const b = bodies[j];
      const depth = contactDepth(a, b);
      if (depth > 0) report("collision", a, b, depth);
    }
  }
  for (const [first, second, limit] of seams) {
    if (!Number.isFinite(limit) || limit < 0) throw Error("invalid seam tolerance");
    const a = items.get(first), b = items.get(second);
    if (!a || !b) {
      if (issues.some(x => x.kind === "transform")) continue;
      throw Error("missing seam node");
    }
    const gap = Math.hypot(...a.max.map((x,k) => Math.max(0, b.min[k]-x, a.min[k]-b.max[k])));
    if (gap > limit) report("gap", a, b, gap);
  }
}

// A level names actors independently from meshes. Every frame is checked
// on import, including contacts that only happen mid-animation.
class Import {
  constructor(asset, level, issues) {
    if (asset.schema !== "slime.asset_scene.v1" || !Number.isSafeInteger(asset.frame_count) ||
        asset.frame_count < 1 || asset.frame_count > 65536 || !Array.isArray(asset.parts) || !asset.parts.length ||
        typeof asset.name !== "string" || typeof asset.units !== "string" || !asset.units)
      throw Error("invalid slime.asset_scene.v1");
    this.units = asset.units;
    this.frames = asset.frame_count;
    this.nodes = order(structuredClone(level.nodes));
    this.seams = structuredClone(level.seams ?? []);
    this.materials = level.materials.map(m => {
      if (!vector(m,4) || m.some(x => x < 0 || x > 1)) throw Error("invalid material");
      return Object.freeze([...m]);
    });
    this.tracks = new Map();
    for (const [i, part] of asset.parts.entries()) {
      const mesh = compile(part, i, issues);
      if (!Number.isSafeInteger(mesh.frame) || mesh.frame < 0 || mesh.frame >= this.frames)
        throw Error("frame out of range");
      if (!this.tracks.has(mesh.id)) this.tracks.set(mesh.id, new Map());
      const track = this.tracks.get(mesh.id);
      if (track.has(mesh.frame)) throw Error("duplicate frame for " + mesh.id);
      track.set(mesh.frame, mesh);
    }
    for (const [id, track] of this.tracks) {
      if (!track.has(0) || (track.size !== 1 && track.size !== this.frames))
        throw Error("incomplete animation for " + id);
    }
    for (const n of this.nodes) {
      if (!this.tracks.has(n.mesh)) throw Error("unknown mesh for " + n.id);
      if (n.collider !== undefined && !COLLIDERS.has(n.collider)) {
        throw Error("unsupported collider: " + n.collider);
      }
      if (n.period !== undefined && (!Number.isSafeInteger(n.period) || n.period < 1 || n.period > 0xffffffff))
        throw Error("invalid animation period");
      if (n.drive !== undefined && typeof n.drive !== "boolean") throw Error("expected drive flag");
      if (n.drive && (!n.collider || n.parent !== undefined || this.tracks.get(n.mesh).size > 1 || this.units !== "m"))
        throw Error("drive requires a root static collider in metres");
    }
    const needed = new Set(this.nodes.filter(n => n.collider).map(n => n.id));
    for (const {id,parent} of this.nodes.slice().reverse()) {
      if (needed.has(id) && parent !== undefined) needed.add(parent);
    }
    this.physical = this.nodes.filter(n => needed.has(n.id));
    this.validate(issues);
  }

  validate(issues) {
    for (let frame = 0; frame < this.frames; frame++) {
      checkContacts(this.items(() => ({frame}), issues), this.seams, issues);
    }
  }

  items(state, issues, physical = false) {
    const map = new Map();
    for (const node of physical ? this.physical : this.nodes) {
      const track = this.tracks.get(node.mesh);
      const {frame = 0, offset = 0} = state(node, track.size);
      const mesh = track.get(track.size === 1 ? 0 : frame);
      if (!mesh) throw RangeError("invalid frame for " + node.id);
      const slot = node.material ?? mesh.slot;
      if (!Number.isSafeInteger(slot) || !this.materials[slot]) throw Error("missing material for " + node.id);
      const parent = node.parent === undefined
        ? {position: origin, scale: unit, matrix: identityMat, isAxisAligned: true}
        : map.get(node.parent);
      if (!parent) continue;
      const item = pose(mesh, node, parent, this.materials[slot], offset/1000, issues);
      if (item) map.set(node.id, item);
    }
    return map;
  }
}

export function audit(asset, level) {
  const issues = [];
  new Import(asset, level, issues);
  return issues;
}

function checked(issues) {
  if (issues.length) throw Object.assign(new Error("scene rejected: " + issues[0].kind), {issues});
}

export class Scene {
  #data;
  constructor(asset, level) {
    const issues = [];
    this.#data = new Import(asset, level, issues);
    checked(issues);
  }
  mesh(id, frame = 0) {
    return this.#data.tracks.get(id)?.get(frame);
  }
  replace(part) {
    const old = this.mesh(part.id, part.frame);
    if (!old) throw Error("missing replacement target");
    const issues = [];
    const next = compile(part, old.part, issues);
    const track = this.#data.tracks.get(part.id);
    track.set(part.frame, next);
    try {
      this.#data.validate(issues);
      checked(issues);
    } catch (e) {
      track.set(part.frame, old);
      throw e;
    }
  }
  items(state = () => ({}), physical = false) {
    const issues = [];
    const result = [...this.#data.items((n,count) => state(n.id,n.period ?? 1,count), issues, physical).values()];
    checked(issues);
    return result;
  }
  get actors() {
    return this.#data.nodes.filter(n => n.drive || this.#data.tracks.get(n.mesh).size > 1)
      .map(n => ({id: n.id, drive: !!n.drive}));
  }
}

export {trace};
