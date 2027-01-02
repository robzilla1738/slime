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

export function mat4Identity() {
  return [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
}

export function mat4IsValid(m) {
  if (!isFiniteVec(m, 16)) return false;
  const det =
    m[0] * (m[5] * m[10] - m[9] * m[6]) -
    m[4] * (m[1] * m[10] - m[9] * m[2]) +
    m[8] * (m[1] * m[6] - m[5] * m[2]);
  return Number.isFinite(det) && Math.abs(det) > 1e-12 &&
    m[3] === 0 && m[7] === 0 && m[11] === 0 && m[15] === 1;
}

export function quatToMat4(qIn = quatIdentity(), pos = [0, 0, 0], scale = [1, 1, 1]) {
  if (!isFiniteVec(pos, 3) || !isFiniteVec(scale, 3) || scale.some(x => x <= 0)) {
    throw new Error("invalid TRS transform");
  }
  const [x, y, z, w] = quatNormalize(qIn);
  const [sx, sy, sz] = scale;
  const xx = x * x, yy = y * y, zz = z * z;
  const xy = x * y, xz = x * z, yz = y * z;
  const wx = w * x, wy = w * y, wz = w * z;
  return [
    (1 - 2 * (yy + zz)) * sx, (2 * (xy + wz)) * sx, (2 * (xz - wy)) * sx, 0,
    (2 * (xy - wz)) * sy, (1 - 2 * (xx + zz)) * sy, (2 * (yz + wx)) * sy, 0,
    (2 * (xz + wy)) * sz, (2 * (yz - wx)) * sz, (1 - 2 * (xx + yy)) * sz, 0,
    pos[0], pos[1], pos[2], 1,
  ];
}

export function mat4Mul(a, b) {
  if (!isFiniteVec(a, 16) || !isFiniteVec(b, 16)) throw new Error("invalid mat4");
  const out = new Array(16);
  for (let col = 0; col < 4; col++) {
    const b0 = b[col * 4], b1 = b[col * 4 + 1], b2 = b[col * 4 + 2], b3 = b[col * 4 + 3];
    for (let row = 0; row < 4; row++) {
      out[col * 4 + row] = a[row] * b0 + a[4 + row] * b1 + a[8 + row] * b2 + a[12 + row] * b3;
    }
  }
  return out;
}

export function mat4Invert(m) {
  if (!mat4IsValid(m)) return null;
  const a00 = m[0], a01 = m[4], a02 = m[8];
  const a10 = m[1], a11 = m[5], a12 = m[9];
  const a20 = m[2], a21 = m[6], a22 = m[10];
  const c00 = a11 * a22 - a12 * a21;
  const c01 = -(a10 * a22 - a12 * a20);
  const c02 = a10 * a21 - a11 * a20;
  const det = a00 * c00 + a01 * c01 + a02 * c02;
  if (!Number.isFinite(det) || Math.abs(det) <= 1e-12) return null;
  const inv = 1 / det;
  const r00 = c00 * inv, r01 = -(a01 * a22 - a02 * a21) * inv, r02 = (a01 * a12 - a02 * a11) * inv;
  const r10 = c01 * inv, r11 = (a00 * a22 - a02 * a20) * inv, r12 = -(a00 * a12 - a02 * a10) * inv;
  const r20 = c02 * inv, r21 = -(a00 * a21 - a01 * a20) * inv, r22 = (a00 * a11 - a01 * a10) * inv;
  const tx = m[12], ty = m[13], tz = m[14];
  return [
    r00, r10, r20, 0,
    r01, r11, r21, 0,
    r02, r12, r22, 0,
    -(r00 * tx + r01 * ty + r02 * tz),
    -(r10 * tx + r11 * ty + r12 * tz),
    -(r20 * tx + r21 * ty + r22 * tz),
    1,
  ];
}

export function mat4TransformPoint(m, p) {
  return [
    m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
    m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
    m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
  ];
}

export function mat4TransformDirection(m, d) {
  return [
    m[0] * d[0] + m[4] * d[1] + m[8] * d[2],
    m[1] * d[0] + m[5] * d[1] + m[9] * d[2],
    m[2] * d[0] + m[6] * d[1] + m[10] * d[2],
  ];
}

export function mat4ExtractTranslation(m) {
  return [m[12], m[13], m[14]];
}

export function mat4ExtractScale(m) {
  return [
    Math.hypot(m[0], m[1], m[2]),
    Math.hypot(m[4], m[5], m[6]),
    Math.hypot(m[8], m[9], m[10]),
  ];
}

export function mat4ExtractRotationQuat(m) {
  const [sx, sy, sz] = mat4ExtractScale(m);
  if (sx <= 1e-12 || sy <= 1e-12 || sz <= 1e-12) throw new Error("degenerate transform scale");
  const m00 = m[0] / sx, m10 = m[1] / sx, m20 = m[2] / sx;
  const m01 = m[4] / sy, m11 = m[5] / sy, m21 = m[6] / sy;
  const m02 = m[8] / sz, m12 = m[9] / sz, m22 = m[10] / sz;
  const trace = m00 + m11 + m22;
  let x, y, z, w;
  if (trace > 0) {
    const s = 0.5 / Math.sqrt(trace + 1);
    w = 0.25 / s;
    x = (m21 - m12) * s;
    y = (m02 - m20) * s;
    z = (m10 - m01) * s;
  } else if (m00 > m11 && m00 > m22) {
    const s = 2 * Math.sqrt(1 + m00 - m11 - m22);
    w = (m21 - m12) / s;
    x = 0.25 * s;
    y = (m01 + m10) / s;
    z = (m02 + m20) / s;
  } else if (m11 > m22) {
    const s = 2 * Math.sqrt(1 + m11 - m00 - m22);
    w = (m02 - m20) / s;
    x = (m01 + m10) / s;
    y = 0.25 * s;
    z = (m12 + m21) / s;
  } else {
    const s = 2 * Math.sqrt(1 + m22 - m00 - m11);
    w = (m10 - m01) / s;
    x = (m02 + m20) / s;
    y = (m12 + m21) / s;
    z = 0.25 * s;
  }
  return quatNormalize([x, y, z, w]);
}
