// Remain importable in projects without WebGPU ambient declarations.
type PlatformType<K extends string, Fallback> =
  typeof globalThis extends Record<K, { prototype: infer T }> ? T : Fallback;
type Device = PlatformType<"GPUDevice", object>;
type Buffer = PlatformType<"GPUBuffer", { readonly size: number; readonly usage: number }>;
type Pass = PlatformType<"GPUComputePassEncoder", { dispatchWorkgroups(x: number): void }>;
export interface ComputeBinding {
  dispatch(pass: Pass): void;
  destroy(): void;
}
export interface ComputeOptions<D = Device> {
  device?: D;
  backend?: "auto" | "cpu" | "gpu";
  wasm?: BufferSource | WebAssembly.Module;
  imports?: WebAssembly.Imports;
  wgsl?: string;
}
export interface ComputeKernel<D = Device> {
  readonly device: D | null;
  bindGPU(count: number, output: Buffer, ...inputs: Buffer[]): ComputeBinding;
  readonly backend: "cpu" | "gpu";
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
export function loadCompute<D extends Device = Device>(name: KernelName, options?: ComputeOptions<D>): Promise<ComputeKernel<D>>;
