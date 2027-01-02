// Independent blind adversarial tests for X05 transforms & colliders.
// Written BEFORE reading author tests or diffs in helium2-prov-pkgs.
import assert from "node:assert/strict";
import test from "node:test";
import { Scene, audit, trace } from "../scene.mjs";

function cubeAsset() {
  // Asymmetric thin slab: X in [-2, 2], Y in [-0.5, 0.5], Z in [-0.5, 0.5]
  const p = [
    [-2, -0.5, -0.5], [2, -0.5, -0.5], [2, 0.5, -0.5], [-2, 0.5, -0.5],
    [-2, -0.5,  0.5], [2, -0.5,  0.5], [2, 0.5,  0.5], [-2, 0.5,  0.5],
  ];
  const idx = [
    0, 2, 1, 0, 3, 2, // -Z
    4, 5, 6, 4, 6, 7, // +Z
    0, 1, 5, 0, 5, 4, // -Y
    2, 3, 7, 2, 7, 6, // +Y
    0, 4, 7, 0, 7, 3, // -X
    1, 2, 6, 1, 6, 5, // +X
  ];
  return {
    schema: "slime.asset_scene.v1",
    name: "slab",
    units: "m",
    frame_count: 1,
    parts: [{
      id: "slab",
      param_name: "p",
      frame: 0,
      indexed: true,
      closed: true,
      material_slot: 0,
      positions: p,
      indices: idx,
    }],
  };
}

test("90-deg Y rotation updates AABB and ray trace hit/miss", () => {
  const s = Math.SQRT1_2;
  const level = {
    nodes: [{
      id: "rot",
      mesh: "slab",
      position: [0, 0, 0],
      rotation: [0, s, 0, s],
      collider: "box",
    }],
    materials: [[1, 1, 1, 1]],
  };
  const scene = new Scene(cubeAsset(), level);
  const items = scene.items();
  assert.equal(items.length, 1);
  // After 90 deg Y rotation, slab spans ~[-0.5, 0.5] in X and ~[-2, 2] in Z
  assert.ok(Math.abs(items[0].max[0] - 0.5) < 1e-4, `bad max X: ${items[0].max}`);
  assert.ok(Math.abs(items[0].max[2] - 2.0) < 1e-4, `bad max Z: ${items[0].max}`);
  // Ray along +Y at (1.5, -5, 0) must MISS rotated slab (was inside unrotated X=[-2,2])
  assert.equal(trace(items, [1.5, -5, 0], [0, 1, 0]), undefined);
  // Ray along +Y at (0, -5, 1.5) must HIT rotated slab!
  const hit = trace(items, [0, -5, 1.5], [0, 1, 0]);
  assert.ok(hit && hit.id === "rot", `expected hit on rotated slab, got ${JSON.stringify(hit)}`);
});

test("parent rotation composes into child world transform", () => {
  const s = Math.SQRT1_2;
  const level = {
    nodes: [
      { id: "p", mesh: "slab", position: [10, 0, 0], rotation: [0, s, 0, s] },
      { id: "c", mesh: "slab", parent: "p", position: [3, 0, 0] },
    ],
    materials: [[1, 1, 1, 1]],
  };
  const items = new Scene(cubeAsset(), level).items();
  const child = items.find((i) => i.id === "c");
  // Rotating (3, 0, 0) by +90 deg Y gives (0, 0, -3) + (10, 0, 0) = (10, 0, -3)
  const cx = (child.min[0] + child.max[0]) / 2;
  const cz = (child.min[2] + child.max[2]) / 2;
  assert.ok(Math.abs(cx - 10) < 1e-4 && Math.abs(Math.abs(cz) - 3) < 1e-4, `bad child center: (${cx}, ${cz})`);
});

test("sphere & capsule colliders report collision when overlapping and clear when separated", () => {
  const asset = cubeAsset();
  // Inscribed sphere radius for [-2,2]x[-0.5,0.5]x[-0.5,0.5] is 0.5; overlap at dx=0.5, clear at dx=1.5.
  const overlap = audit(asset, {
    nodes: [
      { id: "a", mesh: "slab", position: [0, 0, 0], collider: "sphere" },
      { id: "b", mesh: "slab", position: [0.5, 0, 0], collider: "capsule" },
    ],
    materials: [[1, 1, 1, 1]],
  });
  assert.ok(overlap.some((x) => x.kind === "collision"), `expected collision, got ${JSON.stringify(overlap)}`);

  const apart = audit(asset, {
    nodes: [
      { id: "a", mesh: "slab", position: [0, 0, 0], collider: "sphere" },
      { id: "b", mesh: "slab", position: [1.5, 0, 0], collider: "capsule" },
    ],
    materials: [[1, 1, 1, 1]],
  });
  assert.ok(!apart.some((x) => x.kind === "collision"), `unexpected collision: ${JSON.stringify(apart)}`);
});

test("zero quaternion and malformed matrix fail closed", () => {
  const asset = cubeAsset();
  assert.throws(() => new Scene(asset, {
    nodes: [{ id: "bad_q", mesh: "slab", rotation: [0, 0, 0, 0] }],
    materials: [[1, 1, 1, 1]],
  }), "zero quaternion must throw");
  assert.throws(() => new Scene(asset, {
    nodes: [{ id: "bad_m", mesh: "slab", matrix: [1, 0, 0] }],
    materials: [[1, 1, 1, 1]],
  }), "short matrix must throw");
});
