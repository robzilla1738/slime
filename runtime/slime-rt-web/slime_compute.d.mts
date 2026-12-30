// Remain importable in projects without WebGPU ambient declarations.
type PlatformType<K extends string, Fallback> =
  typeof globalThis extends Record<K, { prototype: infer T }> ? T : Fallback;
type Device = PlatformType<"GPUDevice", object>;
type Buffer = PlatformType<"GPUBuffer", { readonly size: number; readonly usage: number }>;
type Pass = PlatformType<"GPUComputePassEncoder", { dispatchWorkgroups(x: number): void }>;
export interface WebCapabilities {
  readonly crossOriginIsolated: boolean;
  readonly isSecureContext: boolean;
  readonly fileOrigin: boolean;
  readonly offlineSingleFile: boolean;
  readonly sharedArrayBuffer: boolean;
  readonly atomics: boolean;
  readonly atomicsWaitAsync: boolean;
  readonly sharedMemory: boolean;
  readonly isolatedSharedViews: boolean;
  readonly simd128: boolean;
  readonly streaming: boolean;
  readonly workers: boolean;
  readonly webgpu: boolean;
  readonly jspi: boolean;
}
export interface WorkerComputeLike {
  readonly backend: "workers";
  readonly outputStride: number;
  readonly stats: {
    readonly workers: number;
    readonly startupMs: number;
    readonly workerSpawnMs: number;
    readonly compileMs: number;
    readonly downloadBytes: number;
    readonly transferMode: "streaming" | "buffered" | "memory" | "module";
    readonly streaming: boolean;
    readonly shared: boolean;
  };
  readonly lastRun: Record<string, unknown> | null;
  run(count: number, ...inputs: ArrayBufferView[]): Promise<Uint8Array>;
  runSteps(count: number, steps: number, ...inputs: ArrayBufferView[]): Promise<Uint8Array>;
  destroy(): Promise<void>;
}
export interface ComputeLoadStats {
  /** Bytes downloaded/read for the `.wasm` module (excludes companion `.mjs`/`.wgsl` assets). */
  readonly downloadBytes: number;
  readonly transferMode: "streaming" | "buffered" | "memory" | "module" | "gpu";
  readonly streaming: boolean;
  readonly compileMs: number;
  readonly startupMs: number;
  readonly memoryBytes: number;
  readonly memoryGrowthCount: number;
  readonly memoryGrownBytes: number;
}
export type ComputeBackend = "auto" | "cpu" | "scalar" | "simd" | "workers" | "gpu";
export interface ComputeBinding {
  dispatch(pass: Pass): void;
  destroy(): void;
}
export interface ComputeOptions<D = Device> {
  device?: D;
  backend?: ComputeBackend;
  wasm?: BufferSource | WebAssembly.Module;
  response?: Response;
  loadMode?: "auto" | "streaming" | "buffered";
  maxDownloadBytes?: number;
  maxMemoryBytes?: number;
  shared?: boolean;
  workers?: number;
  maxTransferBytes?: number;
  timeoutMs?: number;
  signal?: AbortSignal;
  workerUrl?: string | URL;
  workerSource?: string;
  workerLoader?: { loadWorkerCompute(name: KernelName, options?: Record<string, unknown>): Promise<WorkerComputeLike> };
  imports?: WebAssembly.Imports;
  wgsl?: string;
}
export interface ComputeKernel<D = Device> {
  readonly device: D | null;
  readonly loadStats: ComputeLoadStats;
  bindGPU(count: number, output: Buffer, ...inputs: Buffer[]): ComputeBinding;
  readonly backend: "cpu" | "gpu" | "simd" | "workers";
  readonly fallbackReason: string | null;
  readonly outputStride: number;
  readonly canStep: boolean;
  /** Feed the output back into input zero. Supply one value per step for each uniform. */
  /** Alternate two distinct storage buffers. Returns the buffer holding the last step.
   * Additional storage inputs are fixed GPU buffers. Uniforms are host views, one value per step. */
  runStepsGPU<B extends Buffer>(count: number, steps: number, state: B, alternate: B, ...inputs: (Buffer | ArrayBufferView)[]): Promise<B>;
  runSteps(count: number, steps: number, ...inputs: ArrayBufferView[]): Promise<Uint8Array>;
  runStepsInto<T extends ArrayBufferView>(output: T, count: number, steps: number, ...inputs: ArrayBufferView[]): Promise<T>;
  run(count: number, ...inputs: ArrayBufferView[]): Promise<Uint8Array>;
  runInto<T extends ArrayBufferView>(output: T, count: number, ...inputs: ArrayBufferView[]): Promise<T>;
  destroy(): void;
}
export function probeWebCapabilities(): WebCapabilities;
export function loadCompute(name: KernelName, options: ComputeOptions & { backend: "workers" }): Promise<WorkerComputeLike>;
export function loadCompute<D extends Device = Device>(name: KernelName, options?: ComputeOptions<D> & { backend?: Exclude<ComputeBackend, "workers"> }): Promise<ComputeKernel<D>>;
export function loadCompute<D extends Device = Device>(name: KernelName, options?: ComputeOptions<D>): Promise<ComputeKernel<D> | WorkerComputeLike>;
export function loadStreamingCompute<D extends Device = Device>(name: KernelName, options?: Omit<ComputeOptions<D>, "loadMode">): Promise<ComputeKernel<D>>;
