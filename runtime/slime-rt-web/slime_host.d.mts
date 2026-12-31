export type SlimeTrapCode = 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 13 | 14 | 15 | 16 | 17;
export const SLIME_TRAP: Readonly<Record<string, SlimeTrapCode>>;
export function trapName(code: number): string;
export function formatTrapDetail(kind: string | undefined, val0: bigint | number, val1: bigint | number, code: number, siteDetail?: string): string;
export interface TrapReport {
  readonly report: string;
  readonly detail: string;
  readonly site: TrapSite | null;
  readonly frames: readonly { function: string; file: string; line: number; col: number }[];
}
export function formatTrapReport(
  code: number,
  siteId: number,
  val0: bigint | number,
  val1: bigint | number,
  callStack?: readonly (readonly [funcId: number, callerSiteId: number])[],
  traps?: TrapTable | null
): TrapReport;
export interface TrapSite {
  readonly id: number;
  readonly file?: string;
  readonly line?: number;
  readonly col?: number;
  readonly function?: string;
  readonly code: number;
  readonly expr?: string;
  readonly operand_kind?: string;
  readonly detail?: string;
}
export interface TrapFunc {
  readonly id: number;
  readonly name: string;
  readonly file?: string;
  readonly line?: number;
  readonly col?: number;
}
export interface TrapTable {
  readonly funcs?: readonly TrapFunc[];
  readonly sites?: readonly TrapSite[];
}
export class SlimeTrapError extends WebAssembly.RuntimeError {
  readonly code: number;
  readonly trapKind: string;
  readonly loc: string;
  readonly report: string | null;
  readonly detail: string;
  readonly siteId: number;
  readonly val0: bigint;
  readonly val1: bigint;
  readonly file: string;
  readonly line: number;
  readonly col: number;
  readonly function: string;
  readonly exprLabel: string;
  readonly stackFrames: readonly { function: string; file: string; line: number; col: number }[];
  constructor(code: number, message?: string, loc?: string, extra?: Record<string, unknown> | null);
}
export type ColumnType = "u8" | "i8" | "u16" | "i16" | "i32" | "u32" | "f32" | "f64" | "i64" | "u64";
export interface ColumnArrayMap {
  u8: Uint8Array;
  i8: Int8Array;
  u16: Uint16Array;
  i16: Int16Array;
  i32: Int32Array;
  u32: Uint32Array;
  f32: Float32Array;
  f64: Float64Array;
  i64: BigInt64Array;
  u64: BigUint64Array;
}
export interface LiveView<K extends ColumnType = "f32"> {
  readonly offset: number;
  readonly count: number;
  readonly type: K;
  readonly generation: number;
  readonly byteOffset: number;
  readonly byteLength: number;
  readonly length: number;
  readonly isDetached: boolean;
  readonly view: ColumnArrayMap[K];
  read(index: number): ColumnArrayMap[K][number];
  write(index: number, value: ColumnArrayMap[K][number]): void;
  subarray(start?: number, end?: number): ColumnArrayMap[K];
  snapshot(): ColumnArrayMap[K];
  toArray(): ColumnArrayMap[K][number][];
}
export interface SlimeLoadStats {
  readonly downloadBytes: number;
  readonly transferMode: "streaming" | "buffered" | "memory" | "module";
  readonly streaming: boolean;
  readonly compileMs: number;
}
export interface SlimeLoadOptions {
  readonly memory?: WebAssembly.Memory;
  readonly initialPages?: number;
  readonly maximumPages?: number;
  readonly initialHeapOffset?: number;
  readonly growable?: boolean;
  readonly loadMode?: "auto" | "streaming" | "buffered";
  readonly maxDownloadBytes?: number;
  readonly traps?: TrapTable | null;
  readonly onLog?: (msg: string) => void;
  readonly onPrint?: (chunk: string) => void;
  readonly onTrap?: (err: SlimeTrapError) => void;
  readonly now?: () => number;
  readonly extraSlimeImports?: Record<string, WebAssembly.ImportValue>;
  readonly extraEnvImports?: Record<string, WebAssembly.ImportValue>;
  readonly extraImports?: WebAssembly.Imports;
}
export class SlimeLinearMemory {
  readonly memory: WebAssembly.Memory;
  readonly exports: Record<string, unknown>;
  readonly growable: boolean;
  readonly heapBase: number;
  bumpCursor: number;
  highWater: number;
  readonly generation: number;
  readonly buffer: ArrayBufferLike;
  readonly byteLength: number;
  readonly u8: Uint8Array;
  readonly i32: Int32Array;
  readonly u32: Uint32Array;
  readonly f32: Float32Array;
  readonly f64: Float64Array;
  readonly view: DataView;
  constructor(memory: WebAssembly.Memory, exports?: Record<string, unknown>, options?: { initialHeapOffset?: number; growable?: boolean });
  grow(pages: number): number;
  ensureCapacity(endOffset: number): void;
  alloc(size: number, align?: number): number;
  reset(mark?: number): void;
  slabAlloc(size: number, align?: number): number;
  slabFree(ptr: number, size: number, align?: number): void;
  checkRange(offset: number, byteLength: number): void;
  readBytes(offset: number, length: number): Uint8Array;
  writeBytes(offset: number, data: ArrayBufferView | ArrayLike<number>): number;
  readUtf8(offset: number, length: number): string;
  readCString(offset: number, maxLen?: number): string;
  writeUtf8(str: string, options?: { nullTerminate?: boolean; align?: number }): { ptr: number; len: number; byteLength: number };
  readTyped(offset: number, count: number, type?: ColumnType): (number | bigint)[];
  columnView<K extends ColumnType = "f32">(offset: number, count: number, type?: K): ColumnArrayMap[K];
  liveView<K extends ColumnType = "f32">(offset: number, count: number, type?: K): LiveView<K>;
}
export interface SlimeWasmHost {
  readonly module: WebAssembly.Module;
  readonly instance: WebAssembly.Instance;
  readonly exports: WebAssembly.Exports;
  readonly memory: SlimeLinearMemory | null;
  readonly rawBytes: Uint8Array | null;
  readonly traps: TrapTable | null;
  readonly loadStats: SlimeLoadStats;
  listExports(): { name: string; kind: string }[];
  measure(level?: number): Promise<{ rawBytes: number; gzipBytes: number | null; rawKb: number; gzipKb: number | null }>;
  call(name: string, ...args: unknown[]): unknown;
  mountWebGPU(canvas: unknown, gpuOptions?: Record<string, unknown>): Promise<{ gpu: unknown; start(): void; stop(): void }>;
}
export function alignUp(value: number, align?: number): number;
export function measureWasmBytes(bytes: BufferSource, level?: number): Promise<{ rawBytes: number; gzipBytes: number | null; rawKb: number; gzipKb: number | null }>;
export function createSlimeImports(getMemory: () => SlimeLinearMemory | null, options?: SlimeLoadOptions): WebAssembly.Imports;
export function bootstrapWebGPU(canvas: unknown, options?: Record<string, unknown>): Promise<Record<string, unknown>>;
export function loadSlimeWasm(source: Uint8Array | ArrayBuffer | Response | WebAssembly.Module, options?: SlimeLoadOptions): Promise<SlimeWasmHost>;
