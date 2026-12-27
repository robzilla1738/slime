export interface AdaptiveDecision {
  readonly backend: "cpu" | "gpu";
  readonly count: number;
  readonly steps: number;
  readonly reason: string;
  readonly cpuMs: number | null;
  readonly gpuMs: number | null;
  readonly runMs: number;
  readonly elapsedMs: number;
  readonly readbackBytes: number;
}
export interface AdaptiveKernel {
  readonly lastDecision: AdaptiveDecision | null;
  run(count: number, ...views: ArrayBufferView[]): Promise<Uint8Array>;
  runSteps(count: number, steps: number, ...views: ArrayBufferView[]): Promise<Uint8Array>;
  destroy(): void;
}
export type AdaptiveOptions<D = object> = Omit<ComputeOptions<D>, "backend"> & {
  minGpuCount?: number;
  maxReadbackBytes?: number;
};
export function loadAdaptiveCompute<D = object>(name: KernelName, options?: AdaptiveOptions<D>): Promise<AdaptiveKernel>;
