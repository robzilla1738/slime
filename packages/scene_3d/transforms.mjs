// Deterministic 3D unit-quaternion rotation, rigid-body integration, and
// linear-blend skinning helpers matching `packages/scene_3d/src/lib.slime`.

function isFiniteVec(v, n = 3) {
  return Array.isArray(v) && v.length === n && v.every(x => typeof x === "number" && Number.isFinite(x));
}

export function quatIdentity() {
  return [0, 0, 0, 1];
}

export function quatNorm(q) {
  if (!isFiniteVec(q, 4)) throw new Error("invalid quaternion");
  return Math.hypot(q[0], q[1], q[2], q[3]);
}

export function quatNormalize(q) {
  const n = quatNorm(q);
  if (n <= 1e-7) throw new Error("zero-length quaternion");
  return [q[0] / n, q[1] / n, q[2] / n, q[3] / n];
}

export function quatConjugate(q) {
  if (!isFiniteVec(q, 4)) throw new Error("invalid quaternion");
  return [-q[0], -q[1], -q[2], q[3]];
}

export function quatMul(a, b) {
  if (!isFiniteVec(a, 4) || !isFiniteVec(b, 4)) throw new Error("invalid quaternion");
  return [
    a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
    a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
    a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
    a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
  ];
}

export function quatFromAxisAngle(axis, angle) {
  if (!isFiniteVec(axis, 3) || typeof angle !== "number" || !Number.isFinite(angle)) {
    throw new Error("invalid axis-angle");
  }
  const len = Math.hypot(axis[0], axis[1], axis[2]);
  if (len <= 1e-7) return quatIdentity();
  const half = angle * 0.5;
  const s = Math.sin(half) / len;
  return [axis[0] * s, axis[1] * s, axis[2] * s, Math.cos(half)];
}

export function quatRotateVec3(qIn, v) {
  if (!isFiniteVec(v, 3)) throw new Error("invalid vec3");
  const q = quatNormalize(qIn);
  const tx = 2 * (q[1] * v[2] - q[2] * v[1]);
  const ty = 2 * (q[2] * v[0] - q[0] * v[2]);
  const tz = 2 * (q[0] * v[1] - q[1] * v[0]);
  return [
    v[0] + q[3] * tx + (q[1] * tz - q[2] * ty),
    v[1] + q[3] * ty + (q[2] * tx - q[0] * tz),
    v[2] + q[3] * tz + (q[0] * ty - q[1] * tx),
  ];
}

export function stepRigidBody(body, dt) {
  if (typeof dt !== "number" || !Number.isFinite(dt) || dt < 0) {
    throw new Error("invalid dt");
  }
  if (!isFiniteVec(body?.pos) || !isFiniteVec(body?.vel) || !isFiniteVec(body?.rot, 4) || !isFiniteVec(body?.angVel)) {
    throw new Error("invalid rigid body");
  }
  const pos = [body.pos[0] + body.vel[0] * dt, body.pos[1] + body.vel[1] * dt, body.pos[2] + body.vel[2] * dt];
  const omega = Math.hypot(body.angVel[0], body.angVel[1], body.angVel[2]);
  const dq = omega > 1e-7 ? quatFromAxisAngle(body.angVel, omega * dt) : quatIdentity();
  const rot = quatNormalize(quatMul(dq, quatNormalize(body.rot)));
  return { pos, vel: [...body.vel], rot, angVel: [...body.angVel] };
}

export function skinLinearBlend(point, joints, weights, indices) {
  if (!isFiniteVec(point, 3)) throw new Error("invalid point");
  if (!Array.isArray(joints) || !joints.length) throw new Error("empty joints");
  if (!Array.isArray(weights) || !Array.isArray(indices) || weights.length !== indices.length || !weights.length) {
    throw new Error("invalid skin weights/indices");
  }
  let wSum = 0;
  let ox = 0, oy = 0, oz = 0;
  for (let i = 0; i < weights.length; i++) {
    const w = weights[i];
    const idx = indices[i];
    if (typeof w !== "number" || !Number.isFinite(w) || w < 0) throw new Error("invalid bone weight");
    if (!Number.isSafeInteger(idx) || idx < 0 || idx >= joints.length) throw new Error("bone index out of range");
    const j = joints[idx];
    const s = j.scale ?? 1;
    if (!isFiniteVec(j.pos) || !isFiniteVec(j.rot, 4) || typeof s !== "number" || !Number.isFinite(s) || s <= 0) {
      throw new Error("invalid joint transform");
    }
    const r = quatRotateVec3(j.rot, point);
    ox += (r[0] * s + j.pos[0]) * w;
    oy += (r[1] * s + j.pos[1]) * w;
    oz += (r[2] * s + j.pos[2]) * w;
    wSum += w;
  }
  if (Math.abs(wSum - 1) > 1e-4) throw new Error("bone weights must sum to 1");
  return [ox, oy, oz];
}
