import {compile, trace, vector} from "./geometry.mjs";

const source = item => ({node: item.id, part: item.mesh.part, parameter: item.mesh.parameter,
  frame: item.mesh.frame, id: item.mesh.id});
const origin = [0,0,0], unit = [1,1,1];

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

function pose(mesh, node, parent, material, dx, issues) {
  const {position:p = origin,scale:s = unit} = node;
  const valid = v => vector(v) && v.every(x => Math.fround(x) > 0);
  if (vector(p) && valid(s) && !("rotation" in node || "matrix" in node || "transform" in node)) {
    const position = p.map((x,i) => x * parent.scale[i] + parent.position[i]);
    position[0] += dx;
    const scale = s.map((x,i) => x * parent.scale[i]);
    const world = v => v.map((x,i) => x * scale[i] + position[i]);
    const min = world(mesh.min), max = world(mesh.max);
    if (vector(position) && valid(scale) && vector(min) && vector(max)) {
      return {id: node.id, mesh, position, scale, material, min, max, collider: node.collider};
    }
  }
  issues.push({kind: "transform", ...source({mesh,id: node.id})});
}

function checkContacts(items, seams, issues) {
  const boxes = [...items.values()].filter(a => a.collider);
  function report(kind, a, b, distance) {
    issues.push({kind, sources: [source(a), source(b)], distance});
  }
  for (let i = 0; i < boxes.length; i++) {
    const a = boxes[i];
    for (let j = i+1; j < boxes.length; j++) {
      const b = boxes[j];
      const depth = Math.min(...a.max.map((x,k) => Math.min(x-b.min[k], b.max[k]-a.min[k])));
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
      if (n.collider !== undefined && n.collider !== "box") throw Error("expected box collider");
      if (n.period !== undefined && (!Number.isSafeInteger(n.period) || n.period < 1 || n.period > 0xffffffff))
        throw Error("invalid animation period");
      if (n.drive !== undefined && typeof n.drive !== "boolean") throw Error("expected drive flag");
      if (n.drive && (!n.collider || n.parent !== undefined || this.tracks.get(n.mesh).size > 1 || this.units !== "m"))
        throw Error("drive requires a root static box in metres");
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
      const parent = node.parent === undefined ? {position: origin, scale: unit} : map.get(node.parent);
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
