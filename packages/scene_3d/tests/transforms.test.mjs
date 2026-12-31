import assert from "node:assert/strict";
import test from "node:test";
import {
  quatIdentity,
  quatNorm,
  quatNormalize,
  quatConjugate,
  quatMul,
  quatFromAxisAngle,
  quatRotateVec3,
  stepRigidBody,
  skinLinearBlend,
} from "../transforms.mjs";

const approx = (a, b, eps = 1e-5) => assert.ok(Math.abs(a - b) <= eps, `${a} != ${b}`);

test("unit quaternion rotation, inverse, and composition", () => {
  const qz = quatFromAxisAngle([0, 0, 1], Math.PI / 2);
  const rx = quatRotateVec3(qz, [1, 0, 0]);
  approx(rx[0], 0);
  approx(rx[1], 1);
  approx(rx[2], 0);

  const id = quatMul(qz, quatConjugate(qz));
  approx(id[3], 1);
  approx(id[0], 0);
  approx(id[1], 0);
  approx(id[2], 0);

  const qx = quatFromAxisAngle([1, 0, 0], Math.PI / 2);
  const r1 = quatRotateVec3(quatMul(qx, qz), [1, 0, 0]);
  const r2 = quatRotateVec3(qx, quatRotateVec3(qz, [1, 0, 0]));
  for (let i = 0; i < 3; i++) approx(r1[i], r2[i]);

  assert.throws(() => quatNormalize([0, 0, 0, 0]));
});

test("rigid-body exponential-map angular velocity integration keeps unit norm", () => {
  let body = { pos: [0, 0, 0], vel: [1, -2, 0.5], rot: quatIdentity(), angVel: [0, 0, Math.PI / 2] };
  for (let i = 0; i < 1000; i++) {
    body = stepRigidBody(body, 0.001);
  }
  approx(body.pos[0], 1, 1e-4);
  approx(body.pos[1], -2, 1e-4);
  approx(body.pos[2], 0.5, 1e-4);
  approx(quatNorm(body.rot), 1, 1e-6);
  const v = quatRotateVec3(body.rot, [1, 0, 0]);
  approx(v[0], 0, 1e-4);
  approx(v[1], 1, 1e-4);
  approx(v[2], 0, 1e-4);

  assert.throws(() => stepRigidBody(body, -0.01));
  assert.throws(() => stepRigidBody(body, Number.NaN));
});

test("linear-blend skinning parity and validation", () => {
  const j0 = { rot: quatIdentity(), pos: [0, 0, 0], scale: 1 };
  const j1 = { rot: quatFromAxisAngle([0, 0, 1], Math.PI / 2), pos: [2, 0, 0], scale: 1 };
  const out = skinLinearBlend([1, 0, 0], [j0, j1], [0.5, 0.5], [0, 1]);
  approx(out[0], 1.5);
  approx(out[1], 0.5);
  approx(out[2], 0);

  assert.throws(() => skinLinearBlend([1, 0, 0], [j0, j1], [0.5, 0.1], [0, 1]));
  assert.throws(() => skinLinearBlend([1, 0, 0], [j0, j1], [1.0], [5]));
  assert.throws(() => skinLinearBlend([1, 0, 0], [j0, j1], [-0.5, 1.5], [0, 1]));
});
