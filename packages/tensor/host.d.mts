export type TensorRoute =
  | "auto"
  | "scalar"
  | "simd"
  | "gpu_metal"
  | "vendor_accelerate"
  | "vendor_mps";

export type PrecisionPolicy =
  | "exact_bits"
  | "f32_strict"
  | "f32_compensated"
  | "f64_ref"
  | "within_abs_rel";

export interface TensorGraphNode {
  id: number;
  op:
    | "gemm"
    | "bmm"
    | "stencil_3x3"
    | "conv2d"
    | "fused_elem"
    | "spmv"
    | "fft1d"
    | "reduce"
    | "solve";
  batch: number;
  m: number;
  n: number;
  k: number;
  elemBytes: 4 | 8;
  resident: boolean;
  policy: PrecisionPolicy;
  requestedRoute: TensorRoute;
}

export interface HostCapabilities {
  metal: boolean;
  accelerate: boolean;
  mps: boolean;
  simd: boolean;
}

export interface DataMovementReport {
  uploadBytes: number;
  readbackBytes: number;
  scratchBytes: number;
  residentBytes: number;
  logicalReadBytes: number;
  logicalWriteBytes: number;
  hostCopyBytes: number;
}

export interface NumericalErrorReport {
  elements: number;
  maxAbs: number;
  maxRel: number;
  l2Rel: number;
  rmse: number;
  nonFiniteCount: number;
  withinPolicy: boolean;
}

export interface PlannedExecution {
  schema: "slime.tensor.graph.v1";
  node: TensorGraphNode;
  selectedRoute: Exclude<TensorRoute, "auto">;
  flops: number;
  movement: DataMovementReport;
}

export function planTensorNode(
  node: TensorGraphNode,
  caps: HostCapabilities,
): PlannedExecution;

export function compareNumericalError(
  actual: ArrayLike<number>,
  expected: ArrayLike<number>,
  policy: PrecisionPolicy,
  absTol?: number,
  relTol?: number,
): NumericalErrorReport;

export function scalarGemmF64(
  a: Float64Array,
  b: Float64Array,
  m: number,
  k: number,
  n: number,
  opts?: {
    transA?: boolean;
    transB?: boolean;
    lda?: number;
    ldb?: number;
    alpha?: number;
    beta?: number;
    c?: Float64Array;
  },
): Float64Array;
