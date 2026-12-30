export interface JspiLoadStats {
  readonly downloadBytes: number;
  readonly transferMode: "streaming" | "buffered" | "memory" | "module";
  readonly streaming: boolean;
  readonly compileMs: number;
}
export interface JspiLoadOptions {
  readonly loadMode?: "auto" | "streaming" | "buffered";
  readonly maxDownloadBytes?: number;
  readonly suspending?: readonly string[] | ReadonlySet<string>;
}
export interface JspiModule {
  readonly module: WebAssembly.Module;
  readonly instance: WebAssembly.Instance;
  readonly exports: WebAssembly.Exports;
  readonly loadStats: JspiLoadStats;
  promising<T extends (...args: unknown[]) => unknown>(name: string): (...args: Parameters<T>) => Promise<Awaited<ReturnType<T>>>;
}
export function supportsJspi(): boolean;
export function wrapSuspendingImport<T extends (...args: unknown[]) => Promise<unknown>>(fn: T): T;
export function wrapPromisingExport<T extends (...args: unknown[]) => unknown>(fn: T): (...args: Parameters<T>) => Promise<Awaited<ReturnType<T>>>;
export function loadSuspendingWasm(
  source: WebAssembly.Module | Response | BufferSource,
  imports?: WebAssembly.Imports,
  options?: JspiLoadOptions
): Promise<JspiModule>;
