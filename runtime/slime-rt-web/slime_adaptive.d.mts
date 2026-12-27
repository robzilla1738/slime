export interface AdaptiveGpuEstimate {
  /** Before device acquisition, chunking assumes only the loader's size limit. */
  readonly deviceKnown: boolean;
  readonly chunks: number;
  readonly snapshotBytes: number;
  readonly uploadBytes: number;
  readonly readbackBytes: number;
  /** Requested WebGPU buffer bytes including retained storage and staging. */
  readonly bufferBytes: number;
  readonly rejected: string | null;
}
export interface AdaptiveDecision {
  readonly backend: "cpu" | "gpu";
  readonly count: number;
  readonly steps: number;
  readonly reason: string;
  readonly cpuMs: number | null;
  readonly gpuMs: number | null;
  readonly runMs: number;
  readonly elapsedMs: number;
  readonly setupMs: number;
  readonly snapshotMs: number;
  /** Host time through synchronized completion, including any loss recovery. */
  readonly synchronizedMs: number;
  readonly gpuEstimate: AdaptiveGpuEstimate;
  readonly uploadBytes: number | null;
  readonly interrupted: boolean;
  readonly snapshotBytes: number;
  /** Unknown if the device disappeared during a submission. */
  readonly readbackBytes: number | null;
}
export interface AdaptiveKernel<D = object> {
  readonly lastDecision: AdaptiveDecision | null;
  run(count: number, ...views: ArrayBufferView[]): Promise<Uint8Array>;
  runSteps(count: number, steps: number, ...views: ArrayBufferView[]): Promise<Uint8Array>;
  resetDevice(replacement?: D): void;
  destroy(): void;
}
export type AdaptiveOptions<D = object> = Omit<ComputeOptions<D>, "backend"> & {
  minGpuCount?: number;
  maxReadbackBytes?: number;
  /** Recovery copy of all active input spans on the host. */
  maxSnapshotBytes?: number;
  /** All queue writes, including per-chunk counts and uniform series. */
  maxUploadBytes?: number;
  /** Entire retained GPUBuffer pool, excluding driver-internal allocations. */
  maxGpuBufferBytes?: number;
};
export function loadAdaptiveCompute<D = object>(name: KernelName, options?: AdaptiveOptions<D>): Promise<AdaptiveKernel<D>>;
