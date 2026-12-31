import test from "node:test";
import assert from "node:assert/strict";

// The four outward normals of this unit tetrahedron point toward -Z, -Y,
// -X and (1,1,1). Edge (0,1) occurs exactly twice in opposing directions.
const part = {
  id: "hull", frame: 0, param_name: "keel", material_slot: 0, indexed: true, closed: true,
  positions: [[0,0,0],[1,0,0],[0,1,0],[0,0,1]],
  indices: [0,2,1, 0,1,3, 0,3,2, 1,2,3],
};
const asset = {
  schema: "slime.asset_scene.v1", name: "dock", units: "m", frame_count: 1,
  parts: [part, {...part, id: "pier"}],
};
const level = {
  materials: [[1,0.5,0,0]],
  nodes: [
    {id: "bow", mesh: "hull", collider: "box"},
    {id: "stern", mesh: "pier", position: [1,0,0], collider: "box"},
  ],
  seams: [["bow","stern",0.01]],
};

test("independent bounds control distinguishes touching, separation and penetration", () => {
  const extent = Math.max(...part.positions.map(p => p[0]));
  assert.deepEqual([1,1.5,0.25].map(x => x - extent), [0,0.5,-0.75]);
});

test("original parts, triangles, nodes and parameters survive simultaneous defects", async () => {
  const {audit} = await import("../scene.mjs");
  assert.deepEqual(audit(asset, level), []);
  const broken = structuredClone(asset);
  broken.parts[0].indices.splice(1, 2, 1, 2);
  const map = structuredClone(level);
  map.nodes[1].position[0] = 1.5;
  map.nodes.push({id: "tilted", mesh: "pier", scale: [0,1,1]});
  map.nodes.push({id: "rock", mesh: "pier", position: [0.25,0,0], collider: "box"});
  const issues = audit(broken, map);
  assert.deepEqual([...new Set(issues.map(x => x.kind))].sort(), ["collision","gap","transform","winding"]);
  const flip = issues.find(x => x.kind === "winding");
  assert.deepEqual([flip.part, flip.triangle, flip.parameter], [0,0,"keel"]);
  assert.equal(issues.find(x => x.kind === "transform").node, "tilted");
  for (const [kind, value, node] of [["gap",0.5,"stern"],["collision",0.75,"rock"]]) {
    const issue = issues.find(x => x.kind === kind);
    assert.equal(issue.distance, value);
    assert.deepEqual(issue.sources.map(x => [x.node,x.part]), [["bow",0],[node,1]]);
  }
});

test("reload is transactional, mesh-local and agrees with clean import", async () => {
  const {Scene} = await import("../scene.mjs");
  const scene = new Scene(asset, level);
  const old = scene.mesh("hull"), pier = scene.mesh("pier");
  const invalid = structuredClone(part);
  invalid.indices[0] = 9;
  assert.throws(() => scene.replace(invalid), /index/);
  assert.equal(scene.mesh("hull"), old);
  const change = structuredClone(part);
  change.positions[2][1] = 2;
  scene.replace(change);
  const cold = new Scene({...asset, parts: [change, asset.parts[1]]}, level);
  assert.deepEqual(scene.mesh("hull"), cold.mesh("hull"));
  assert.notEqual(scene.mesh("hull"), old);
  assert.equal(scene.mesh("pier"), pier);
  change.positions[2][1] = 9;
  assert.deepEqual(scene.mesh("hull").max, [1,2,1]);
});
