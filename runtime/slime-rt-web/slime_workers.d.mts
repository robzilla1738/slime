export class WorkerUnavailable extends Error {}
export interface WorkerPoolStats {
  readonly workers: number;
  readonly startupMs: number;
  readonly workerSpawnMs: number;
  readonly compileMs: number;
  readonly downloadBytes: number;
  readonly transferMode: "streaming" | "buffered" | "memory" | "module";
  readonly streaming: boolean;
  readonly shared: boolean;
}
export interface WorkerRun {
  readonly count: number;
  readonly steps: number;
  readonly inputBytes: number;
  readonly outputBytes: number;
  readonly transferBytes: number;
  readonly shared: boolean;
  readonly startupMs: number;
  readonly downloadBytes: number;
  readonly transferMode: "streaming" | "buffered" | "memory" | "module";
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
  readonly stats: WorkerPoolStats;
  readonly lastRun: WorkerRun | null;
  run(count: number, ...inputs: ArrayBufferView[]): Promise<Uint8Array>;
  runSteps(count: number, steps: number, ...inputs: ArrayBufferView[]): Promise<Uint8Array>;
  destroy(): Promise<void>;
}
export function loadWorkerCompute(name: KernelName, options?: {
  /** Cancel initialization. Use destroy() to stop a live pool. */
  signal?: AbortSignal;
  wasm?: BufferSource | WebAssembly.Module;
  response?: Response;
  loadMode?: "auto" | "streaming" | "buffered";
  maxDownloadBytes?: number;
  maxMemoryBytes?: number;
  shared?: boolean;
  workerUrl?: string | URL;
  workerSource?: string;
  workers?: number;
  maxTransferBytes?: number;
  timeoutMs?: number;
}): Promise<WorkerCompute>;
