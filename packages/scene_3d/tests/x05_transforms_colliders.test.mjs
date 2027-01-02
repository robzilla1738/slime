import assert from "node:assert/strict";
import test from "node:test";
import {audit, Scene, trace} from "../scene.mjs";
import {batch} from "../device.mjs";
import {
  mat4ExtractRotationQuat,
  mat4ExtractScale,
  mat4ExtractTranslation,
  mat4Invert,
  mat4Mul,
  mat4TransformPoint,
  quatFromAxisAngle,
  quatIdentity,
  quatToMat4,
  skinLinearBlend,
  stepRigidBody,
} from "../transforms.mjs";

const approx = (a, b, eps = 1e-5) => assert.ok(Math.abs(a - b) <= eps, `${a} != ${b}`);

const cube = {
  id: "cube", frame: 0, param_name: "side", material_slot: 0, indexed: true, closed: true,
  positions: [
    [0,0,0],[1,0,0],[1,1,0],[0,1,0],
    [0,0,1],[1,0,1],[1,1,1],[0,1,1],
  ],
  indices: [
    0,2,1, 0,3,2,
    4,5,6, 4,6,7,
    0,1,5, 0,5,4,
    2,3,7, 2,7,6,
    0,4,7, 0,7,3,
    1,2,6, 1,6,5,
  ],
};
const asset = {schema: "slime.asset_scene.v1", name: "x05_unit", units: "m", frame_count: 1, parts: [cube]};
const materials = [[0.2, 0.4, 0.6, 1]];

test("Scene supports rotation, matrix, and transform nodes and rejects invalid ones", () => {
  const qz90 = quatFromAxisAngle([0, 0, 1], Math.PI / 2);
  const m = quatToMat4(qz90, [2, 3, 4], [2, 1, 3]);
  const level = {
    materials,
    nodes: [
      {id: "rot", mesh: "cube", position: [1, 0, 0], rotation: qz90},
      {id: "mat", mesh: "cube", matrix: m},
      {id: "tr", mesh: "cube", transform: {position: [0, 5, 0], rotation: qz90, scale: [2, 2, 2]}},
      {id: "child", mesh: "cube", parent: "rot", position: [1, 0, 0]},
    ],
  };
  assert.deepEqual(audit(asset, level), []);
  const scene = new Scene(asset, level);
  const items = new Map(scene.items().map(i => [i.id, i]));

  // [1,0,0] rotated +90 deg around Z + [1,0,0] => [1,1,0]; [0,1,0] => [0,0,0]
  approx(items.get("rot").min[0], 0);
  approx(items.get("rot").max[0], 1);
  approx(items.get("rot").min[1], 0);
  approx(items.get("rot").max[1], 1);

  // Matrix node round-trips TRS cleanly
  const matItem = items.get("mat");
  approx(matItem.position[0], 2);
  approx(matItem.position[1], 3);
  approx(matItem.position[2], 4);
  approx(matItem.scale[0], 2);
  approx(matItem.scale[1], 1);
  approx(matItem.scale[2], 3);
  const qBack = mat4ExtractRotationQuat(matItem.matrix);
  approx(Math.abs(qBack[2]), Math.abs(qz90[2]));
  approx(Math.abs(qBack[3]), Math.abs(qz90[3]));

  // Child of rotated parent inherits rotation: local (1,0,0) -> world (1,1,0)
  approx(items.get("child").position[0], 1);
  approx(items.get("child").position[1], 1);
  approx(items.get("child").position[2], 0);

  // Ray trace hits rotated mesh with exact parameter t
  const hit = trace([items.get("rot")], [0.5, 0.5, 5], [0, 0, -2]);
  assert.ok(hit && hit.id === "rot");
  approx(hit.t, 2);

  // Invalid matrix, zero quaternion, bad transform object all emit kind:"transform"
  for (const badNode of [
    {id: "b1", mesh: "cube", matrix: []},
    {id: "b2", mesh: "cube", matrix: [0,0,0,0, 0,0,0,0, 0,0,0,0, 0,0,0,1]},
    {id: "b3", mesh: "cube", rotation: [0, 0, 0, 0]},
    {id: "b4", mesh: "cube", transform: "nope"},
    {id: "b5", mesh: "cube", transform: {scale: [1, -1, 1]}},
  ]) {
    const issues = audit(asset, {materials, nodes: [badNode]});
    assert.equal(issues[0]?.kind, "transform", badNode.id);
  }
});

test("Scene supports sphere, capsule, aabb, and mesh colliders", () => {
  // Unit cubes [0,1]^3 with inscribed sphere radius 0.5:
  // Diagonal separation [0.85, 0.85, 0] has center dist ~1.202 > 1.0 (NO sphere collision, YES box collision).
  const sphereOk = audit(asset, {
    materials,
    nodes: [
      {id: "s1", mesh: "cube", collider: "sphere"},
      {id: "s2", mesh: "cube", position: [0.85, 0.85, 0], collider: "sphere"},
    ],
  });
  assert.deepEqual(sphereOk, []);
  const sphereHit = audit(asset, {
    materials,
    nodes: [
      {id: "s1", mesh: "cube", collider: "sphere"},
      {id: "s2", mesh: "cube", position: [0.5, 0, 0], collider: "sphere"},
    ],
  });
  assert.equal(sphereHit[0]?.kind, "collision");
  approx(sphereHit[0].distance, 0.5);

  const boxHit = audit(asset, {
    materials,
    nodes: [
      {id: "b1", mesh: "cube", collider: "aabb"},
      {id: "b2", mesh: "cube", position: [0.85, 0.85, 0], collider: "box"},
    ],
  });
  assert.equal(boxHit[0]?.kind, "collision");

  const capHit = audit(asset, {
    materials,
    nodes: [
      {id: "c1", mesh: "cube", scale: [1, 3, 1], collider: "capsule"},
      {id: "c2", mesh: "cube", position: [0.6, 1.0, 0], collider: "sphere"},
    ],
  });
  assert.equal(capHit[0]?.kind, "collision");
  approx(capHit[0].distance, 0.4);

  const capMiss = audit(asset, {
    materials,
    nodes: [
      {id: "c1", mesh: "cube", scale: [1, 3, 1], collider: "capsule"},
      {id: "c2", mesh: "cube", position: [1.1, 1.0, 0], collider: "sphere"},
    ],
  });
  assert.deepEqual(capMiss, []);

  // Rotated cube mesh vs sphere near corner: mesh misses where world AABB would falsely collide
  const qz45 = quatFromAxisAngle([0, 0, 1], Math.PI / 4);
  const meshMiss = audit(asset, {
    materials,
    nodes: [
      {id: "m1", mesh: "cube", rotation: qz45, collider: "mesh"},
      {id: "m2", mesh: "cube", position: [0.6, 0.9, 0], scale: [0.2, 0.2, 0.2], collider: "sphere"},
    ],
  });
  assert.deepEqual(meshMiss, []);

  const meshHit = audit(asset, {
    materials,
    nodes: [
      {id: "m1", mesh: "cube", rotation: qz45, collider: "mesh"},
      {id: "m2", mesh: "cube", position: [-0.2, 0.5, 0.3], scale: [0.4, 0.4, 0.4], collider: "sphere"},
    ],
  });
  assert.equal(meshHit[0]?.kind, "collision");

  // Unknown collider still throws loudly
  assert.throws(() => new Scene(asset, {materials, nodes: [{id: "x", mesh: "cube", collider: "donut"}]}), /unsupported collider/);
});

test("device.batch accepts matrix-only items and mat4Invert round-trips rigid/skin poses", () => {
  let body = {pos: [1, 2, 3], vel: [0, 0, 0], rot: quatIdentity(), angVel: [0, Math.PI / 2, 0]};
  for (let i = 0; i < 100; i++) body = stepRigidBody(body, 0.01);
  const m = quatToMat4(body.rot, body.pos, [2, 3, 4]);
  const inv = mat4Invert(m);
  assert.ok(inv);
  const p = [0.25, -0.5, 1.5];
  const back = mat4TransformPoint(inv, mat4TransformPoint(m, p));
  for (let k = 0; k < 3; k++) approx(back[k], p[k], 1e-4);
  approx(mat4ExtractTranslation(m)[0], 1, 1e-4);
  approx(mat4ExtractScale(m)[1], 3, 1e-4);
  const prod = mat4Mul(m, inv);
  approx(prod[0], 1, 1e-4);
  approx(prod[5], 1, 1e-4);
  approx(prod[10], 1, 1e-4);
  approx(prod[15], 1, 1e-4);

  const skinned = skinLinearBlend([1, 0, 0], [{pos: body.pos, rot: body.rot, scale: 1}], [1], [0]);
  const viaMat = mat4TransformPoint(quatToMat4(body.rot, body.pos, [1, 1, 1]), [1, 0, 0]);
  for (let k = 0; k < 3; k++) approx(skinned[k], viaMat[k], 1e-4);

  const scene = new Scene(asset, {materials, nodes: [{id: "n", mesh: "cube", matrix: m}]});
  const [it] = scene.items();
  const [grp] = batch([{mesh: it.mesh, matrix: it.matrix, material: it.material}]);
  assert.equal(grp.data.length, 10);
  approx(grp.data[0], 1, 1e-4);
  approx(grp.data[3], 2, 1e-4);
  approx(grp.data[6], 0.2, 1e-4);
});
