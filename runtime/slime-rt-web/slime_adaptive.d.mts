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
export interface AdaptiveCpuEstimate {
  readonly outputBytes: number;
  /** Minimum total Wasm adapter scratch, including retained pages. */
  readonly minimumBytes: number;
  readonly chunk: number;
  readonly chunks: number;
  /** Scalar instance page reservation for this call. */
  readonly scratchBytes: number;
  /** All adapter reservations before this call. */
  readonly retainedBytes: number;
  /** Total reservation across instances if this call uses scalar. */
  readonly totalBytes: number;
}
export interface AdaptiveWorkerEstimate {
  /** Total reservation across instances if this call uses workers. */
  readonly scratchBytes: number;
  readonly workers: number;
  readonly snapshotBytes: number;
  readonly inputBytes: number;
  readonly outputBytes: number;
  readonly rejected: string | null;
}
export type AdaptiveBackend = "cpu" | "simd" | "workers" | "gpu";
export interface AdaptiveDecision {
  readonly backend: AdaptiveBackend;
  readonly objective: "latency" | "memory";
  readonly cpuEstimate: AdaptiveCpuEstimate;
  readonly simdScratchBytes: number;
  /** Total reservation across live Wasm instances after execution. */
  readonly reservedScratchBytes: number;
  readonly eligible: readonly AdaptiveBackend[];
  readonly simdRejected: string | null;
  readonly workerEstimate: AdaptiveWorkerEstimate;
  readonly workerRejected: string | null;
  readonly workerRun: WorkerRun | null;
  readonly workersMs: number | null;
  readonly gpuRejected: string | null;
  readonly simdMs: number | null;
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
  /** Discard an active call. True if cancellation was requested. */
  cancel(): boolean;
  /** Re-enable probing after worker loss and forget timing history. */
  resetWorkers(): Promise<void>;
  destroy(): void;
  /** Dispose idle resources and await worker termination. */
  close(): Promise<void>;
}
export type AdaptiveOptions<D = object> = Omit<ComputeOptions<D>, "backend"> & {
  /** Memory minimizes page growth and avoids additional execution instances. */
  objective?: "latency" | "memory";
  /** Page-rounded adapter scratch above initial Wasm memories across all instances. */
  maxCpuScratchBytes?: number;
  /** Byte length of the final result. */
  maxOutputBytes?: number;
  /** Include an explicitly compiled SIMD adapter in measured selection. */
  simd?: boolean;
  /** At least four elements. Defaults to four when SIMD is enabled. */
  minSimdCount?: number;
  /** Opt into a pool of 2–16 workers. Zero (default) disables it. */
  workers?: number;
  /** At least one element per worker, default minimum 4096. */
  minWorkerCount?: number;
  /** Worker input and output payloads, default 64 MiB. */
  maxWorkerTransferBytes?: number;
  /** Per worker startup and execution deadline in milliseconds. */
  workerTimeoutMs?: number;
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
