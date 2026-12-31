// Mesh identity is the immutable import, never an array index or GPU handle.
export const vector = (p, n = 3) => Array.isArray(p) && p.length === n &&
  Array.from(p).every(x => typeof x === "number" && Number.isFinite(Math.fround(x)));
const sub = (a, b) => a.map((x, i) => x - b[i]);
const cross = ([x,y,z], [u,v,w]) => [y*w-z*v, z*u-x*w, x*v-y*u];
const dot = (a, b) => a[0]*b[0] + a[1]*b[1] + a[2]*b[2];
const buffers = new WeakMap();

export function vertices(mesh) {
  return buffers.get(mesh).slice();
}

export function compile(part, index, issues) {
  const {id, frame, material_slot: slot, param_name: parameter, closed, indexed} = part;
  const source = {part: index, id, parameter, frame};
  if (typeof id !== "string" || !id || typeof parameter !== "string" ||
      typeof indexed !== "boolean" || typeof closed !== "boolean" ||
      !Number.isSafeInteger(slot) || slot < 0) throw TypeError("invalid part " + index);
  if (!Array.isArray(part.positions) || !part.positions.length ||
      !Array.from(part.positions).every(p => vector(p))) throw TypeError("invalid positions in " + id);
  const points = part.positions.map(p => p.map(Math.fround));
  const indices = indexed ? part.indices : Array.from(points.keys());
  if (!Array.isArray(indices) || !indices.length || indices.length % 3 ||
      !Array.from(indices).every(i => Number.isSafeInteger(i) && i >= 0 && i < points.length))
    throw RangeError("invalid index in " + id);
  const min = points[indices[0]].slice(), max = min.slice();
  const edges = new Map();
  const packed = new Float32Array(indices.length * 6);
  const neighbors = Array.from({length: indices.length/3}, () => []);
  function edge(a, b, triangle) {
    const x = a.join(","), y = b.join(",");
    const key = x < y ? x + ":" + y : y + ":" + x;
    if (!edges.has(key)) edges.set(key, []);
    edges.get(key).push({triangle, forward: x < y});
  }
  for (let i = 0; i < indices.length; i += 3) {
    const triangle = i / 3;
    const abc = indices.slice(i, i + 3).map(j => points[j]);
    const [a, b, c] = abc;
    const n = cross(sub(b,a), sub(c,a));
    const norm = Math.hypot(...n);
    if (!norm) throw RangeError("degenerate triangle " + triangle + " in " + id);
    for (const [j, p] of abc.entries()) {
      edge(p, abc[(j + 1) % 3], triangle);
      for (let k = 0; k < 3; k++) {
        min[k] = Math.min(min[k], p[k]);
        max[k] = Math.max(max[k], p[k]);
      }
      packed.set(p, (i + j) * 6);
      packed.set(n.map(x => x / norm), (i + j) * 6 + 3);
    }
  }
  const bad = new Set();
  for (const faces of edges.values()) {
    if (faces.length === 1 && !closed) continue;
    if (closed && faces.length === 2) {
      const [a,b] = faces;
      neighbors[a.triangle].push(b.triangle);
      neighbors[b.triangle].push(a.triangle);
    }
    if (faces.length !== 2 || faces[0].forward === faces[1].forward) {
      for (const {triangle} of faces) bad.add(triangle);
    }
  }
  // Each edge-connected shell has its own origin and signed volume.
  // A large positive solid cannot compensate for a smaller inverted one.
  if (closed) {
    const seen = new Uint8Array(neighbors.length);
    for (let start=0; start<neighbors.length; start++) {
      if (seen[start]) continue;
      const base = points[indices[3*start]];
      const pending = [start];
      let volume = 0;
      while (pending.length) {
        const t = pending.pop();
        if (seen[t]) continue;
        seen[t] = 1;
        const a = points[indices[3*t]], b = points[indices[3*t+1]], c = points[indices[3*t+2]];
        volume += dot(sub(a,base),cross(sub(b,a),sub(c,a)));
        for (const other of neighbors[t]) if (!seen[other]) pending.push(other);
      }
      if (volume <= 0) bad.add(start);
    }
  }
  for (const triangle of bad) {
    issues.push({...source, kind: "winding", triangle, indices: indices.slice(3*triangle, 3*triangle+3)});
  }
  const mesh = Object.freeze({...source, slot, min: Object.freeze(min), max: Object.freeze(max),
    count: indices.length});
  buffers.set(mesh, packed);
  return mesh;
}

// Closest two-sided triangle hit. The inverse instance transform preserves
// ray parameter t even with non-uniform scale.
export function trace(items, origin, direction) {
  if (!vector(origin) || !vector(direction) || !Math.hypot(...direction)) throw TypeError("invalid ray");
  let hit;
  for (const {mesh, position, scale, id, room} of items) {
    const p = sub(origin, position).map((x,i) => x / scale[i]);
    const d = direction.map((x,i) => x / scale[i]);
    const b = buffers.get(mesh);
    for (let i = 0; i < b.length; i += 18) {
      const a = b.subarray(i, i+3);
      const ab = sub(b.subarray(i+6,i+9), a), ac = sub(b.subarray(i+12,i+15), a);
      const h = cross(d, ac), det = dot(ab, h);
      if (det === 0) continue;
      const s = sub(p,a), u = dot(s,h)/det;
      if (u < 0 || u > 1) continue;
      const q = cross(s, ab), v = dot(d,q)/det;
      if (v < 0 || u+v > 1) continue;
      const t = dot(ac,q)/det;
      if (t >= 0 && (!hit || t < hit.t)) hit = {id, room, part: mesh.part, triangle: i/18, t};
    }
  }
  return hit;
}
