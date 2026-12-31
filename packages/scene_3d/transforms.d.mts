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
