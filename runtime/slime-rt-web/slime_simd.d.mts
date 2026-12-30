
/** Forced four-lane Wasm. Requires count >= 4 and a compiled SIMD adapter. */
export type SimdKernel = Pick<ComputeKernel, "run" | "runInto" | "runSteps" | "runStepsInto" | "outputStride" | "loadStats" | "destroy"> & {
  readonly backend: "simd";
  readonly lanes: 4;
};
export function loadSimdCompute(name: KernelName, options?: Pick<ComputeOptions, "wasm" | "response" | "loadMode" | "maxDownloadBytes" | "maxMemoryBytes" | "shared" | "imports">): Promise<SimdKernel>;
