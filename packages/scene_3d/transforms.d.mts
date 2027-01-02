export function quatIdentity(): [number, number, number, number];
export function quatNorm(q: [number, number, number, number]): number;
export function quatNormalize(q: [number, number, number, number]): [number, number, number, number];
export function quatConjugate(q: [number, number, number, number]): [number, number, number, number];
export function quatMul(a: [number, number, number, number], b: [number, number, number, number]): [number, number, number, number];
export function quatFromAxisAngle(axis: [number, number, number], angle: number): [number, number, number, number];
export function quatRotateVec3(q: [number, number, number, number], v: [number, number, number]): [number, number, number];
export interface RigidBodyState {
  pos: [number, number, number];
  vel: [number, number, number];
  rot: [number, number, number, number];
  angVel: [number, number, number];
}
export function stepRigidBody(body: RigidBodyState, dt: number): RigidBodyState;
export interface JointTransform {
  rot: [number, number, number, number];
  pos: [number, number, number];
  scale?: number;
}
export function skinLinearBlend(
  point: [number, number, number],
  joints: JointTransform[],
  weights: number[],
  indices: number[],
): [number, number, number];
export type Mat4 = [
  number, number, number, number,
  number, number, number, number,
  number, number, number, number,
  number, number, number, number,
];
export function mat4Identity(): Mat4;
export function mat4IsValid(m: number[]): boolean;
export function quatToMat4(
  qIn?: [number, number, number, number],
  pos?: [number, number, number],
  scale?: [number, number, number],
): Mat4;
export function mat4Mul(a: Mat4, b: Mat4): Mat4;
export function mat4Invert(m: Mat4): Mat4 | null;
export function mat4TransformPoint(m: Mat4, p: [number, number, number]): [number, number, number];
export function mat4TransformDirection(m: Mat4, d: [number, number, number]): [number, number, number];
export function mat4ExtractTranslation(m: Mat4): [number, number, number];
export function mat4ExtractScale(m: Mat4): [number, number, number];
export function mat4ExtractRotationQuat(m: Mat4): [number, number, number, number];
