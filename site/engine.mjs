// Zero-dependency ES module wrapper around the raw C-ABI `slime_wasm.wasm` engine.

const encoder = new TextEncoder();
const decoder = new TextDecoder();

export async function loadSlimeEngine(wasmSource) {
  let bytes;
  if (wasmSource instanceof ArrayBuffer || ArrayBuffer.isView(wasmSource)) {
    bytes = wasmSource;
  } else {
    const res = await fetch(wasmSource);
    if (!res.ok) throw new Error(`Failed to fetch Slime engine (${res.status}): ${wasmSource}`);
    bytes = await res.arrayBuffer();
  }
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const exports = instance.exports;
  const rawBytes = bytes instanceof ArrayBuffer ? bytes.byteLength : bytes.byteLength;

  function withInputBytes(inputBytes, fn) {
    const len = inputBytes.byteLength;
    const ptr = len > 0 ? exports.slime_wasm_alloc(len) : 0;
    if (len > 0 && ptr === 0) throw new Error("WASM allocation failed");
    try {
      if (len > 0) {
        new Uint8Array(exports.memory.buffer, ptr, len).set(inputBytes);
      }
      fn(ptr, len);
      const outPtr = exports.slime_wasm_result_ptr();
      const outLen = exports.slime_wasm_result_len();
      const jsonText = decoder.decode(new Uint8Array(exports.memory.buffer, outPtr, outLen));
      return JSON.parse(jsonText);
    } finally {
      if (len > 0) exports.slime_wasm_free(ptr, len);
    }
  }

  function callJson(exportName, payload) {
    const encoded = encoder.encode(JSON.stringify(payload));
    return withInputBytes(encoded, (ptr, len) => exports[exportName](ptr, len));
  }

  function makeReq(source, opts = {}) {
    const req = { source };
    if (opts.file) req.file = opts.file;
    if (opts.files) req.files = opts.files;
    if (opts.entry) req.entry = opts.entry;
    if (opts.args) req.args = opts.args;
    if (opts.budget != null) req.budget = opts.budget;
    if (opts.fuzzCases != null) req.fuzz_cases = opts.fuzzCases;
    if (opts.seed != null) req.seed = opts.seed;
    if (opts.pointerWidth != null) req.pointer_width = opts.pointerWidth;
    if (opts.edition) req.edition = opts.edition;
    return req;
  }

  return {
    rawBytes,
    check(source, opts) {
      return callJson("slime_wasm_check", makeReq(source, opts));
    },
    run(source, entryFn = "main", budget = 2_000_000, opts = {}) {
      return callJson("slime_wasm_run", makeReq(source, { ...opts, entry: entryFn, budget }));
    },
    inspectMir(source, opts) {
      return callJson("slime_wasm_inspect_mir", makeReq(source, opts));
    },
    emitShaders(source, opts) {
      return callJson("slime_wasm_emit_shaders", makeReq(source, opts));
    },
    runTests(source, budget = 2_000_000, opts = {}) {
      return callJson("slime_wasm_run_tests", makeReq(source, { ...opts, budget }));
    },
    format(source, opts) {
      return callJson("slime_wasm_format", makeReq(source, opts));
    },
    listStd() {
      exports.slime_wasm_list_std();
      const outPtr = exports.slime_wasm_result_ptr();
      const outLen = exports.slime_wasm_result_len();
      return JSON.parse(decoder.decode(new Uint8Array(exports.memory.buffer, outPtr, outLen)));
    },
    readStd(name) {
      return withInputBytes(encoder.encode(name), (ptr, len) => exports.slime_wasm_read_std(ptr, len));
    },
    inspectWasm(wasmBytes) {
      const view = wasmBytes instanceof Uint8Array ? wasmBytes : new Uint8Array(wasmBytes);
      return withInputBytes(view, (ptr, len) => exports.slime_wasm_inspect_wasm(ptr, len));
    },
    recordTrace(source, entryFn = "main", budget = 200_000, opts = {}) {
      const req = makeReq(source, { ...opts, entry: entryFn, budget });
      if (opts.target) req.target = opts.target;
      return callJson("slime_wasm_record_trace", req);
    },
    proveEdit(source, entryFn = "main", recordedCaps = [], budget = 200_000, opts = {}) {
      const req = makeReq(source, { ...opts, entry: entryFn, budget });
      req.recorded_caps = recordedCaps;
      if (opts.clockReplay != null) req.clock_replay = opts.clockReplay;
      if (opts.sims != null) req.sims = opts.sims;
      if (opts.continueSim != null) req.continue_sim = opts.continueSim;
      if (opts.originalSource != null) req.original_source = opts.originalSource;
      if (opts.target) req.target = opts.target;
      if (opts.expectValue != null) req.expect_value = String(opts.expectValue);
      return callJson("slime_wasm_prove_edit", req);
    },
    explain(code = "--list") {
      return withInputBytes(encoder.encode(String(code)), (ptr, len) => exports.slime_wasm_explain(ptr, len));
    },
    exportProject(req) {
      return callJson("slime_wasm_export_project", req);
    },
  };
}
