export class WorkerUnavailable extends Error {}
export interface WorkerRun {
  readonly count: number;
  readonly steps: number;
  readonly inputBytes: number;
  readonly outputBytes: number;
  readonly elapsedMs: number;
  readonly ranges: readonly {
    readonly start: number;
    readonly count: number;
    /** Node worker thread ID. Browser workers do not expose an ID. */
    readonly threadId: number | null;
  }[];
}
export interface WorkerCompute {
  readonly backend: "workers";
  readonly outputStride: number;
  readonly lastRun: WorkerRun | null;
  run(count: number, ...inputs: ArrayBufferView[]): Promise<Uint8Array>;
  runSteps(count: number, steps: number, ...inputs: ArrayBufferView[]): Promise<Uint8Array>;
  destroy(): Promise<void>;
}
export function loadWorkerCompute(name: KernelName, options?: {
  /** Cancel initialization. Use destroy() to stop a live pool. */
  signal?: AbortSignal;
  wasm?: BufferSource | WebAssembly.Module;
  workers?: number;
  maxTransferBytes?: number;
  timeoutMs?: number;
}): Promise<WorkerCompute>;
