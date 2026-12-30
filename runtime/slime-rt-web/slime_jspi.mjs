/**
 * Browser/Node WebAssembly JavaScript Promise Integration (JSPI) helper.
 * Allows synchronous Slime Wasm exports to await async host imports using the
 * host engine's native suspension stack instead of blocking workers.
 */

export function supportsJspi() {
  return (
    typeof WebAssembly === "object" &&
    typeof WebAssembly.Suspending === "function" &&
    typeof WebAssembly.promising === "function"
  );
}

function requireJspi() {
  if (!supportsJspi()) {
    throw new Error(
      "WebAssembly JSPI (Suspending/promising) is unavailable in this runtime"
    );
  }
}

/** Wrap an async JS import so a Wasm call can suspend while it settles. */
export function wrapSuspendingImport(fn) {
  requireJspi();
  if (typeof fn !== "function") {
    throw new TypeError("wrapSuspendingImport expects a function");
  }
  return new WebAssembly.Suspending(fn);
}

/** Wrap a Wasm export so callers receive a Promise that resolves after suspension. */
export function wrapPromisingExport(fn) {
  requireJspi();
  if (typeof fn !== "function") {
    throw new TypeError("wrapPromisingExport expects a function");
  }
  return WebAssembly.promising(fn);
}

function isStreamableResponse(response) {
  if (!response?.body || typeof WebAssembly.compileStreaming !== "function") return false;
  if (String(response.url ?? "").startsWith("file:")) return false;
  const ct = String(response.headers?.get?.("content-type") ?? "").toLowerCase();
  return ct.split(";")[0].trim() === "application/wasm";
}

/**
 * Compile and instantiate a module with suspending imports and download byte accounting.
 * `options.suspending` lists `"module.name"` import keys to wrap with `Suspending`.
 */
export async function loadSuspendingWasm(source, imports = {}, options = {}) {
  requireJspi();
  const loadMode = options.loadMode ?? "auto";
  if (!["auto", "streaming", "buffered"].includes(loadMode)) {
    throw new RangeError("Expected loadMode auto, streaming or buffered");
  }
  const maxBytes = options.maxDownloadBytes ?? Number.MAX_SAFE_INTEGER;
  if (!Number.isSafeInteger(maxBytes) || maxBytes < 0) {
    throw new RangeError("Expected nonnegative safe integer maxDownloadBytes");
  }
  const t0 = performance.now();
  let module, downloadBytes = 0, transferMode = "module", streaming = false;
  if (source instanceof WebAssembly.Module) {
    if (loadMode === "streaming") {
      throw new Error("Streaming Wasm compilation requires an HTTP(S) application/wasm Response");
    }
    module = source;
  } else if (typeof Response !== "undefined" && source instanceof Response) {
    if (!source.ok) throw new Error("Wasm download returned " + source.status);
    if (loadMode !== "buffered" && isStreamableResponse(source)) {
      let limitErr = null;
      const counter = new TransformStream({
        transform(chunk, ctrl) {
          downloadBytes += chunk.byteLength;
          if (downloadBytes > maxBytes) {
            limitErr = Object.assign(
              new RangeError(`Wasm download ${downloadBytes} exceeds limit ${maxBytes}`),
              { code: "SLIME_COMPUTE_BUDGET", resource: "Wasm download", requiredBytes: downloadBytes, limitBytes: maxBytes }
            );
            ctrl.error(limitErr);
            return;
          }
          ctrl.enqueue(chunk);
        },
      });
      const wrapped = new Response(source.body.pipeThrough(counter), {
        status: source.status,
        statusText: source.statusText,
        headers: source.headers,
      });
      try {
        module = await WebAssembly.compileStreaming(wrapped);
      } catch (err) {
        throw limitErr ?? err;
      }
      transferMode = "streaming";
      streaming = true;
    } else {
      if (loadMode === "streaming") {
        throw new Error("Streaming Wasm compilation requires an HTTP(S) application/wasm Response");
      }
      const bytes = await source.arrayBuffer();
      downloadBytes = bytes.byteLength;
      if (downloadBytes > maxBytes) {
        throw Object.assign(
          new RangeError(`Wasm download ${downloadBytes} exceeds limit ${maxBytes}`),
          { code: "SLIME_COMPUTE_BUDGET", resource: "Wasm download", requiredBytes: downloadBytes, limitBytes: maxBytes }
        );
      }
      module = await WebAssembly.compile(bytes);
      transferMode = "buffered";
    }
  } else if (ArrayBuffer.isView(source) || source instanceof ArrayBuffer) {
    if (loadMode === "streaming") {
      throw new Error("Streaming Wasm compilation requires an HTTP(S) application/wasm Response");
    }
    if ((ArrayBuffer.isView(source) ? source.buffer : source).detached) {
      throw new TypeError("Wasm source buffer is detached");
    }
    downloadBytes = source.byteLength;
    if (downloadBytes > maxBytes) {
      throw Object.assign(
        new RangeError(`Wasm download ${downloadBytes} exceeds limit ${maxBytes}`),
        { code: "SLIME_COMPUTE_BUDGET", resource: "Wasm download", requiredBytes: downloadBytes, limitBytes: maxBytes }
      );
    }
    module = await WebAssembly.compile(source);
    transferMode = "memory";
  } else {
    throw new TypeError("loadSuspendingWasm expects Module, Response, ArrayBuffer, or TypedArray");
  }
  const compileMs = performance.now() - t0;
  let suspendingSet = null;
  if (options.suspending !== undefined) {
    if (!Array.isArray(options.suspending) && !(options.suspending instanceof Set)) {
      throw new TypeError("Expected options.suspending to be an Array or Set of \"module.name\" strings");
    }
    suspendingSet = new Set(options.suspending);
  }
  const wrappedImports = {};
  for (const [mod, entries] of Object.entries(imports)) {
    wrappedImports[mod] = {};
    for (const [name, val] of Object.entries(entries ?? {})) {
      wrappedImports[mod][name] =
        typeof val === "function" && suspendingSet?.has(`${mod}.${name}`)
          ? wrapSuspendingImport(val)
          : val;
    }
  }
  const instance = await WebAssembly.instantiate(module, wrappedImports);
  const exports = instance.exports;
  return Object.freeze({
    module,
    instance,
    exports,
    loadStats: Object.freeze({ downloadBytes, transferMode, streaming, compileMs }),
    promising(name) {
      const fn = exports[name];
      if (typeof fn !== "function") {
        throw new Error(`Export "${name}" is not a callable function`);
      }
      return wrapPromisingExport(fn);
    },
  });
}
