export interface SlimePageApi {
  readonly state: unknown;
  readonly target: Element;
  hasJspi(): boolean;
  hasWorkers(): boolean;
  hasWebGpu(): boolean;
  probeWebGpu(): Promise<{ available: boolean; vendor: string | null; error?: string }>;
  $(selector: string, root?: ParentNode): Element | null;
  setText(el: Element | null, value: unknown): void;
  setAttr(el: Element | null, name: string, value: unknown): void;
  on<K extends keyof HTMLElementEventMap>(
    el: EventTarget | null,
    event: K | string,
    handler: (ev: Event) => void,
    options?: AddEventListenerOptions | boolean
  ): () => void;
  focus(selectorOrEl: string | HTMLElement | null): void;
  announce(message: unknown): void;
  morph(html: string, el?: Element): boolean;
}

export interface SlimeWasmModule {
  readonly module: WebAssembly.Module;
  readonly instance: WebAssembly.Instance;
  readonly exports: WebAssembly.Exports;
  readonly jspi: boolean;
  callAsync(name: string, ...args: unknown[]): Promise<unknown>;
}

export type IslandFactory = (el: HTMLElement, props: Record<string, unknown>, api: SlimePageApi) => unknown;

export function hasJspi(): boolean;
export function hasWorkers(): boolean;
export function hasWebGpu(): boolean;
export function probeWebGpu(): Promise<{ available: boolean; vendor: string | null; error?: string }>;
export function isSafeRelativeUrl(raw: string): boolean;
export function isSafeAttrUrl(raw: string): boolean;
export function morph(target: Element | null, html: string): boolean;
export function readState(id?: string): unknown;
export function loadWasm(
  source: string | URL | Response | ArrayBuffer | ArrayBufferView | WebAssembly.Module,
  imports?: WebAssembly.Imports,
  options?: { suspending?: readonly string[] }
): Promise<SlimeWasmModule>;
export function createPageApi(opts?: { target?: Element; state?: unknown }): SlimePageApi;
export function hydrate(
  root?: ParentNode,
  factories?: Record<string, IslandFactory>,
  opts?: { target?: Element; state?: unknown }
): { api: SlimePageApi; mounted: unknown[] };
export function enhance(opts?: {
  root?: ParentNode;
  target?: string;
  onSwap?: (info: { url: string; status: number }) => void;
  onError?: (err: unknown) => void;
}): { navigate(rawUrl: string, push?: boolean): Promise<boolean>; dispose(): void };
export function connectEvents(
  url: string,
  opts?: {
    events?: readonly string[];
    withCredentials?: boolean;
    maxRetryMs?: number;
    onOpen?: () => void;
    onMessage?: (ev: MessageEvent) => void;
    onEvent?: (name: string, ev: MessageEvent) => void;
    onError?: () => void;
  }
): { close(): void };
export function connectSocket(
  pathOrUrl: string,
  opts?: {
    allowCrossOrigin?: boolean;
    maxQueue?: number;
    maxRetryMs?: number;
    onOpen?: () => void;
    onMessage?: (data: unknown) => void;
    onClose?: () => void;
    onError?: () => void;
  }
): { send(data: string | ArrayBufferView | Blob | ArrayBuffer): boolean; close(): void };
