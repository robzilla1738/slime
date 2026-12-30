
// Emitted only for --emit-compute --simd128. Reuse the regular Wasm
// adapter's private instance, validation, chunking and alias checks.
export async function loadSimdCompute(name, options = {}) {
  if (options.backend !== undefined) throw new TypeError("SIMD mode cannot override backend");
  const spec = kernels.get(name);
  if (!spec) throw new Error("Unknown Slime kernel " + name);
  if (!spec.simd) throw new Error("SIMD unavailable for " + name +
    ": expected one strict f32 +, -, * or / on two storage arguments in declaration order");
  if (!probeWebCapabilities().simd128) throw new Error("WebAssembly SIMD128 is unavailable in this runtime");
  const key = Symbol();
  kernels.set(key, {...spec, batch: spec.batch + "_simd"});
  let runner;
  try {
    runner = await loadCompute(key, {...options, backend:"cpu"});
  } finally {
    kernels.delete(key);
  }
  const wrap = (method, index) => async (...args) => {
    const count = args[index];
    if (!Number.isInteger(count) || count < 4) throw new RangeError("Forced SIMD needs at least four elements");
    return runner[method](...args);
  };
  return Object.freeze({
    backend:"simd", lanes:4, outputStride:runner.outputStride,
    get loadStats() { return runner.loadStats; },
    run:wrap("run",0), runInto:wrap("runInto",1),
    runSteps:wrap("runSteps",0), runStepsInto:wrap("runStepsInto",1),
    destroy:runner.destroy,
  });
}
