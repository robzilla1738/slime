const VALID_OPS = new Set([
  "gemm",
  "bmm",
  "stencil_3x3",
  "conv2d",
  "fused_elem",
  "spmv",
  "fft1d",
  "reduce",
  "solve",
]);

const VALID_ROUTES = new Set([
  "auto",
  "scalar",
  "simd",
  "gpu_metal",
  "vendor_accelerate",
  "vendor_mps",
]);

const VALID_POLICIES = new Set([
  "exact_bits",
  "f32_strict",
  "f32_compensated",
  "f64_ref",
  "within_abs_rel",
]);

function assertPosInt(value, label) {
  if (!Number.isSafeInteger(value) || value <= 0) {
    throw new RangeError(`${label} must be a positive safe integer, got ${value}`);
  }
}

function isGpuRoute(route) {
  return route === "gpu_metal" || route === "vendor_mps";
}

function permitsReorder(policy) {
  return policy !== "exact_bits" && policy !== "f32_strict";
}

function computeFlops(node) {
  switch (node.op) {
    case "gemm":
      return 2 * node.m * node.n * node.k;
    case "bmm":
      return 2 * node.batch * node.m * node.n * node.k;
    case "stencil_3x3":
      return 18 * node.batch * node.m * node.n;
    case "conv2d":
      return 2 * node.batch * node.m * node.n * node.k;
    case "fused_elem":
      return 12 * node.batch * node.m;
    case "spmv":
      return 2 * node.k;
    case "fft1d":
      return 5 * node.m * node.k;
    case "reduce":
      return node.batch * node.m;
    case "solve":
      return node.m * node.m * node.m;
    default:
      throw new RangeError(`Unsupported op: ${node.op}`);
  }
}

/**
 * Validates a `slime.tensor.graph.v1` node and resolves the execution route.
 * Explicit vendor or GPU routes fail closed when unavailable or incompatible
 * with the requested element precision.
 */
export function planTensorNode(node, caps) {
  if (!node || typeof node !== "object") {
    throw new TypeError("node must be an object");
  }
  if (!VALID_OPS.has(node.op)) {
    throw new RangeError(`unknown tensor op: ${node.op}`);
  }
  if (!VALID_ROUTES.has(node.requestedRoute)) {
    throw new RangeError(`unknown tensor route: ${node.requestedRoute}`);
  }
  if (!VALID_POLICIES.has(node.policy)) {
    throw new RangeError(`unknown precision policy: ${node.policy}`);
  }
  assertPosInt(node.batch, "batch");
  assertPosInt(node.m, "m");
  assertPosInt(node.n, "n");
  if (node.op === "gemm" || node.op === "bmm") {
    assertPosInt(node.k, "k");
  } else if (!Number.isSafeInteger(node.k) || node.k < 0) {
    throw new RangeError(`k must be a non-negative safe integer, got ${node.k}`);
  }
  if (node.elemBytes !== 4 && node.elemBytes !== 8) {
    throw new RangeError(`elemBytes must be 4 or 8, got ${node.elemBytes}`);
  }

  let selectedRoute = node.requestedRoute;
  if (selectedRoute === "gpu_metal") {
    if (!caps?.metal) throw new Error("E_ROUTE_UNAVAILABLE: gpu_metal");
    if (node.elemBytes === 8) throw new Error("E_INVALID_PRECISION: metal compute lacks native f64");
  } else if (selectedRoute === "vendor_mps") {
    if (!caps?.mps) throw new Error("E_ROUTE_UNAVAILABLE: vendor_mps");
    if (node.elemBytes === 8) throw new Error("E_INVALID_PRECISION: mps matrix lacks native f64");
  } else if (selectedRoute === "vendor_accelerate") {
    if (!caps?.accelerate) throw new Error("E_ROUTE_UNAVAILABLE: vendor_accelerate");
  } else if (selectedRoute === "simd") {
    if (!caps?.simd) throw new Error("E_ROUTE_UNAVAILABLE: simd");
  } else if (selectedRoute === "auto") {
    const flops = computeFlops(node);
    if (!permitsReorder(node.policy)) {
      selectedRoute = "scalar";
    } else if (caps?.metal && node.elemBytes === 4 && (node.resident || flops >= 64_000_000)) {
      selectedRoute = "gpu_metal";
    } else if (caps?.accelerate && flops >= 1_000_000) {
      selectedRoute = "vendor_accelerate";
    } else if (caps?.simd && flops >= 65_536) {
      selectedRoute = "simd";
    } else {
      selectedRoute = "scalar";
    }
  }

  const flops = computeFlops(node);
  const eb = node.elemBytes;
  const logicalReadBytes =
    node.op === "gemm"
      ? (node.m * node.k + node.k * node.n) * eb
      : node.op === "bmm"
        ? node.batch * (node.m * node.k + node.k * node.n) * eb
        : node.batch * node.m * node.n * eb;
  const logicalWriteBytes =
    node.op === "gemm"
      ? node.m * node.n * eb
      : node.op === "bmm"
        ? node.batch * node.m * node.n * eb
        : node.op === "reduce"
          ? eb
          : node.batch * node.m * node.n * eb;
  const uploadBytes = isGpuRoute(selectedRoute) && !node.resident ? logicalReadBytes : 0;
  const readbackBytes = isGpuRoute(selectedRoute) && !node.resident ? logicalWriteBytes : 0;
  const residentBytes = isGpuRoute(selectedRoute) ? logicalReadBytes + logicalWriteBytes : 0;

  return {
    schema: "slime.tensor.graph.v1",
    node: { ...node },
    selectedRoute,
    flops,
    movement: {
      uploadBytes,
      readbackBytes,
      scratchBytes: 0,
      residentBytes,
      logicalReadBytes,
      logicalWriteBytes,
      hostCopyBytes: 0,
    },
  };
}

/**
 * Computes numerical error metrics independently from data movement.
 */
export function compareNumericalError(
  actual,
  expected,
  policy,
  absTol,
  relTol,
) {
  if (actual.length !== expected.length) {
    throw new RangeError(`length mismatch: ${actual.length} vs ${expected.length}`);
  }
  const defaults = {
    exact_bits: [0, 0],
    f32_strict: [1e-5, 1e-5],
    f32_compensated: [1e-6, 1e-6],
    f64_ref: [1e-12, 1e-12],
    within_abs_rel: [1e-5, 1e-5],
  };
  const [defAbs, defRel] = defaults[policy] ?? [];
  if (defAbs === undefined) throw new RangeError(`unknown policy: ${policy}`);
  const aTol = absTol ?? defAbs;
  const rTol = relTol ?? defRel;
  if (!(aTol >= 0) || !(rTol >= 0)) {
    throw new RangeError("tolerances must be non-negative finite numbers");
  }

  let maxAbs = 0;
  let maxRel = 0;
  let sqErr = 0;
  let sqRef = 0;
  let nonFiniteCount = 0;
  let withinPolicy = true;
  for (let i = 0; i < actual.length; i++) {
    const a = Number(actual[i]);
    const e = Number(expected[i]);
    if (!Number.isFinite(a) || !Number.isFinite(e)) {
      nonFiniteCount++;
      withinPolicy = false;
      continue;
    }
    const diff = Math.abs(a - e);
    const denom = Math.abs(e);
    const rel = denom > 0 ? diff / denom : diff;
    if (diff > maxAbs) maxAbs = diff;
    if (rel > maxRel) maxRel = rel;
    sqErr += diff * diff;
    sqRef += e * e;
    if (policy === "exact_bits") {
      if (!Object.is(a, e)) withinPolicy = false;
    } else if (diff > aTol + rTol * denom) {
      withinPolicy = false;
    }
  }
  const rmse = actual.length > 0 ? Math.sqrt(sqErr / actual.length) : 0;
  const l2Rel = sqRef > 0 ? Math.sqrt(sqErr) / Math.sqrt(sqRef) : Math.sqrt(sqErr);
  return {
    elements: actual.length,
    maxAbs,
    maxRel,
    l2Rel,
    rmse,
    nonFiniteCount,
    withinPolicy,
  };
}

/**
 * Portable Neumaier-compensated FP64 reference GEMM supporting transposes and leading dims.
 */
export function scalarGemmF64(a, b, m, k, n, opts = {}) {
  assertPosInt(m, "m");
  assertPosInt(k, "k");
  assertPosInt(n, "n");
  const transA = Boolean(opts.transA);
  const transB = Boolean(opts.transB);
  const lda = opts.lda ?? (transA ? m : k);
  const ldb = opts.ldb ?? (transB ? k : n);
  const alpha = opts.alpha ?? 1.0;
  const beta = opts.beta ?? 0.0;
  const out = opts.c ? new Float64Array(opts.c) : new Float64Array(m * n);
  if (out.length !== m * n) throw new RangeError("output size mismatch");

  for (let i = 0; i < m; i++) {
    for (let j = 0; j < n; j++) {
      let sum = 0.0;
      let comp = 0.0;
      for (let p = 0; p < k; p++) {
        const av = transA ? a[p * lda + i] : a[i * lda + p];
        const bv = transB ? b[j * ldb + p] : b[p * ldb + j];
        const prod = av * bv;
        const t = sum + prod;
        comp += Math.abs(sum) >= Math.abs(prod) ? (sum - t) + prod : (prod - t) + sum;
        sum = t;
      }
      const prev = beta === 0.0 ? 0.0 : beta * out[i * n + j];
      out[i * n + j] = alpha * (sum + comp) + prev;
    }
  }
  return out;
}
