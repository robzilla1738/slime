import assert from "node:assert/strict";
import test from "node:test";
import {audit, Scene, trace} from "../scene.mjs";

const points = [[0,0,0], [1,0,0], [0,1,0], [0,0,1]];
const outer = [0,2,1, 0,1,3, 0,3,2, 1,2,3];
const smaller = outer.map(i => i + 4);
const stone = {
  id: "stone", frame: 0, material_slot: 0, param_name: "radius", indexed: true, closed: true,
  positions: points.concat(points.map(([x,y,z]) => [5+x/2,y/2,z/2])),
  indices: outer.concat(smaller)
};
const asset = {schema: "slime.asset_scene.v1", name: "pair", units: "m", frame_count: 1, parts: [stone]};
const post = {id: "post", mesh: "stone", position: [1,2,3], scale: [2,3,4]};
const level = {nodes: [post], materials: [[0.5,0.4,0.3,1]]};

test("separate closed solids cannot hide an inward shell behind a larger outward one", () => {
  assert.deepEqual(audit(asset, level), []);
  const inverted = {...stone, indices: outer.concat([...smaller].reverse())};
  const errors = audit({...asset, parts: [inverted]}, level);
  assert.ok(errors.some(e => e.kind === "winding" && e.triangle >= 4 && e.triangle < 8 &&
    e.frame === 0 && e.part === 0 && e.parameter === "radius"));
  const scene = new Scene(asset, level);
  const previous = scene.mesh("stone");
  assert.throws(() => scene.replace(inverted), /winding/);
  assert.strictEqual(scene.mesh("stone"), previous);
});

test("non-uniformly scaled ray returns parameter and nearest triangle across replacements", () => {
  const scene = new Scene(asset, level);
  const cast = () => trace(scene.items(), [1.2,2.3,9], [0,0,-2]);
  const {id, part, triangle, t} = cast();
  assert.deepEqual([id,part,triangle], ["post",0,3]);
  assert.ok(Math.abs(t - 1.4) < 1e-6);
  const old = scene.mesh("stone");
  assert.throws(() => scene.replace({...stone, indices: outer.slice(3)}), /winding/);
  assert.strictEqual(scene.mesh("stone"), old);
  scene.replace({...stone, positions: stone.positions.map(([x,y,z]) => [x,y,z/2])});
  assert.notStrictEqual(scene.mesh("stone"), old);
  assert.ok(Math.abs(cast().t - 2.2) < 1e-6);
});
