// Browser-side WebGPU runner for E01 (served by webgpu_runner.mjs).
const N = 1000000, OPS = 6, TRIALS = 31, WARMUPS = 5, WG = 64;
const OPS_INFO = [
  ["add", "raw_add", "exact_add", "loop_raw_add", "loop_exact_add", 256, 0],
  ["mul", "raw_mul", "exact_mul", "loop_raw_mul", "loop_exact_mul", 256, 0],
  ["div", "raw_div", "exact_div", "loop_raw_div", "loop_exact_div", 256, 0],
  ["sqrt", "raw_sqrt", "exact_sqrt", "loop_raw_sqrt", "loop_exact_sqrt", 64, 1],
  ["fma", "raw_fma", "exact_fma", "loop_raw_fma", "loop_exact_fma", 256, 2],
  ["lt", "raw_lt", "exact_lt", null, null, 0, 0],
];
function isNan(b) { return (b & 0x7f800000) === 0x7f800000 && (b & 0x7fffff) !== 0; }
function same(a, b) { return (isNan(a) && isNan(b)) || a === b; }
function ordered(b) { return (b & 0x80000000) ? (~b) >>> 0 : (b | 0x80000000) >>> 0; }
function compare(got, want) {
  let differences = 0, nan_mismatch = 0, signed_zero = 0, beyond_one = 0, max_ulp = 0;
  for (let i = 0; i < N; i++) {
    const g = got[i], w = want[i];
    if (same(g, w)) continue;
    differences++;
    const gn = isNan(g), wn = isNan(w);
    if (gn !== wn) nan_mismatch++;
    if ((g & 0x7fffffff) === 0 && (w & 0x7fffffff) === 0) signed_zero++;
    if (!gn && !wn) {
      const og = ordered(g), ow = ordered(w);
      const dist = og > ow ? og - ow : ow - og;
      if (dist > max_ulp) max_ulp = dist;
      if (dist > 1) beyond_one++;
    }
  }
  return { differences, nan_mismatch, signed_zero, beyond_one_ulp: beyond_one, max_ulp };
}
function median(v) { const s = [...v].sort((a, b) => a - b); return s[s.length >> 1]; }
function percentile(v, p) {
  const s = [...v].sort((a, b) => a - b);
  let idx = Math.floor((p * s.length) / 100);
  if (idx >= s.length) idx = s.length - 1;
  return s[idx];
}

async function main() {
  const results = { adapter: null, verification: [], timing: [] };
  try {
    const adapter = await navigator.gpu.requestAdapter();
    if (!adapter) throw Error("WebGPU adapter unavailable");
    const info = adapter.info;
    results.adapter = {
      vendor: info.vendor, architecture: info.architecture, device: info.device,
      description: info.description, isFallbackAdapter: info.isFallbackAdapter,
      features: [...adapter.features],
    };
    const hasTimestamps = adapter.features.has("timestamp-query");
    const device = await adapter.requestDevice(hasTimestamps ? { requiredFeatures: ["timestamp-query"] } : {});
    device.lost.then((info) => { results.error = "device lost: " + info.message; });
    const queue = device.queue;
    const wgsl = await (await fetch("/kernels.wgsl")).text();
    const shader = device.createShaderModule({ code: wgsl });
    const infoLog = await shader.getCompilationInfo();
    const errors = infoLog.messages.filter(m => m.type === "error");
    if (errors.length) throw Error("WGSL compile error: " + errors.map(e => `${e.lineNum}:${e.linePos} ${e.message}`).join("; "));

    const cbuf = await (await fetch("/corpus.bin")).arrayBuffer();
    const ebuf = await (await fetch("/expected.bin")).arrayBuffer();
    if (cbuf.byteLength !== 3 * N * 4 || ebuf.byteLength !== OPS * N * 4) throw Error("bad data size");
    const corpus = new Uint32Array(cbuf);
    const expected = new Uint32Array(ebuf);

    const bgl = device.createBindGroupLayout({
      entries: [
        { binding: 0, visibility: GPUShaderStage.COMPUTE, buffer: { type: "read-only-storage" } },
        { binding: 1, visibility: GPUShaderStage.COMPUTE, buffer: { type: "read-only-storage" } },
        { binding: 2, visibility: GPUShaderStage.COMPUTE, buffer: { type: "read-only-storage" } },
        { binding: 3, visibility: GPUShaderStage.COMPUTE, buffer: { type: "storage" } },
        { binding: 4, visibility: GPUShaderStage.COMPUTE, buffer: { type: "uniform" } },
      ],
    });
    const layout = device.createPipelineLayout({ bindGroupLayouts: [bgl] });
    async function pipeline(name) {
      return await device.createComputePipelineAsync({ layout, compute: { module: shader, entryPoint: name } });
    }
    const pipelines = {};
    for (const op of OPS_INFO) {
      for (const k of [op[1], op[2]]) if (k) pipelines[k] = await pipeline(k);
      if (op[3]) { pipelines[op[3]] = await pipeline(op[3]); pipelines[op[4]] = await pipeline(op[4]); }
    }

    function makeBuffer(usage, data) {
      const b = device.createBuffer({ size: N * 4, usage });
      if (data) queue.writeBuffer(b, 0, data);
      return b;
    }
    const STORAGE_READ = GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST;
    const O_USAGE = GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC | GPUBufferUsage.COPY_DST;
    const params = device.createBuffer({ size: 16, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
    function makeSet(A, B, C, O) {
      return device.createBindGroup({
        layout: bgl,
        entries: [
          { binding: 0, resource: { buffer: A } },
          { binding: 1, resource: { buffer: B } },
          { binding: 2, resource: { buffer: C } },
          { binding: 3, resource: { buffer: O } },
          { binding: 4, resource: { buffer: params } },
        ],
      });
    }
    const A = makeBuffer(STORAGE_READ, corpus.subarray(0, N));
    const B = makeBuffer(STORAGE_READ, corpus.subarray(N, 2 * N));
    const C = makeBuffer(STORAGE_READ, corpus.subarray(2 * N, 3 * N));
    const O = makeBuffer(O_USAGE);
    const bgMixed = makeSet(A, B, C, O);

    // Normal-only timing inputs: repeat the first 200,000 moderate pairs.
    const an = new Uint32Array(N), bn = new Uint32Array(N), cn = new Uint32Array(N);
    for (let i = 0; i < N; i++) {
      const j = i % 200000;
      an[i] = corpus[j]; bn[i] = corpus[N + j]; cn[i] = corpus[2 * N + j];
    }
    const AN = makeBuffer(STORAGE_READ, an);
    const BN = makeBuffer(STORAGE_READ, bn);
    const CN = makeBuffer(STORAGE_READ, cn);
    const bgNormal = makeSet(AN, BN, CN, O);

    const readBuf = device.createBuffer({ size: N * 4, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
    async function readOutput() {
      const enc = device.createCommandEncoder();
      enc.copyBufferToBuffer(O, 0, readBuf, 0, N * 4);
      queue.submit([enc.finish()]);
      await readBuf.mapAsync(GPUMapMode.READ);
      const view = new Uint32Array(readBuf.getMappedRange()).slice();
      readBuf.unmap();
      return view;
    }
    async function verify(name, opIndex, bg, bindMode) {
      const enc = device.createCommandEncoder();
      const pass = enc.beginComputePass();
      pass.setPipeline(pipelines[name]);
      pass.setBindGroup(0, bg);
      pass.dispatchWorkgroups(Math.ceil(N / WG));
      pass.end();
      queue.submit([enc.finish()]);
      const got = await readOutput();
      const want = expected.subarray(opIndex * N, (opIndex + 1) * N);
      const stats = compare(got, want);
      results.verification.push({ kernel: name, op: OPS_INFO[opIndex][0], ...stats });
    }
    for (let oi = 0; oi < OPS; oi++) {
      const op = OPS_INFO[oi];
      await verify(op[1], oi, bgMixed, 0);
      await verify(op[2], oi, bgMixed, 0);
    }

    const timestampPeriod = (typeof queue.getTimestampPeriod === "function") ? queue.getTimestampPeriod() : 1.0;
    results.timestamp = { supported: hasTimestamps, period: timestampPeriod };
    async function timePair(rawName, candName, bg, reps, meta) {
      const rawPipe = pipelines[rawName], candPipe = pipelines[candName];
      const groups = Math.ceil(N / WG);
      // Warmup.
      {
        const enc = device.createCommandEncoder();
        updateParams(reps);
        for (let k = 0; k < WARMUPS; k++) {
          for (const p of [rawPipe, candPipe]) {
            const pass = enc.beginComputePass();
            pass.setPipeline(p); pass.setBindGroup(0, bg);
            pass.dispatchWorkgroups(groups); pass.end();
          }
        }
        queue.submit([enc.finish()]);
        await queue.onSubmittedWorkDone();
      }
      const total = TRIALS * 2;
      if (hasTimestamps) {
        const querySet = device.createQuerySet({ type: "timestamp", count: total * 2 });
        const resolveBuf = device.createBuffer({ size: total * 2 * 8, usage: GPUBufferUsage.QUERY_RESOLVE | GPUBufferUsage.COPY_SRC });
        const mapBuf = device.createBuffer({ size: total * 2 * 8, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
        const enc = device.createCommandEncoder();
        const orders = [];
        for (let t = 0; t < TRIALS; t++) {
          const rawFirst = (t % 2) === 0;
          orders.push(rawFirst);
          for (let slot = 0; slot < 2; slot++) {
            const isRaw = slot === 0 ? rawFirst : !rawFirst;
            const p = isRaw ? rawPipe : candPipe;
            const idx = (2 * t + slot) * 2;
            const pass = enc.beginComputePass({
              timestampWrites: { querySet, beginningOfPassWriteIndex: idx, endOfPassWriteIndex: idx + 1 },
            });
            pass.setPipeline(p); pass.setBindGroup(0, bg);
            pass.dispatchWorkgroups(groups); pass.end();
          }
        }
        enc.resolveQuerySet(querySet, 0, total * 2, resolveBuf, 0);
        enc.copyBufferToBuffer(resolveBuf, 0, mapBuf, 0, total * 2 * 8);
        queue.submit([enc.finish()]);
        await mapBuf.mapAsync(GPUMapMode.READ);
        const times = new BigUint64Array(mapBuf.getMappedRange());
        const raw = [], cand = [];
        for (let t = 0; t < TRIALS; t++) {
          const d = (slot) => Number(times[(2 * t + slot) * 2 + 1] - times[(2 * t + slot) * 2]) * timestampPeriod / 1000.0;
          const rawFirst = orders[t];
          if (rawFirst) { raw.push(d(0)); cand.push(d(1)); }
          else { cand.push(d(0)); raw.push(d(1)); }
        }
        mapBuf.unmap(); querySet.destroy(); resolveBuf.destroy(); mapBuf.destroy();
        const mr = median(raw), mc = median(cand);
        results.timing.push({
          ...meta, trials: TRIALS, raw_median_us: mr, cand_median_us: mc, ratio: mc / mr,
          raw_p95_us: percentile(raw, 95), cand_p95_us: percentile(cand, 95),
          raw_min_us: percentile(raw, 1), cand_min_us: percentile(cand, 1),
          raw_samples_us: raw, cand_samples_us: cand,
        });
      } else {
        const raw = [], cand = [];
        for (let t = 0; t < TRIALS; t++) {
          const rawFirst = (t % 2) === 0;
          const run = async (p) => {
            const enc = device.createCommandEncoder();
            const pass = enc.beginComputePass();
            pass.setPipeline(p); pass.setBindGroup(0, bg);
            pass.dispatchWorkgroups(groups); pass.end();
            const t0 = performance.now();
            queue.submit([enc.finish()]);
            await queue.onSubmittedWorkDone();
            return (performance.now() - t0) * 1000.0;
          };
          if (rawFirst) { raw.push(await run(rawPipe)); cand.push(await run(candPipe)); }
          else { cand.push(await run(candPipe)); raw.push(await run(rawPipe)); }
        }
        const mr = median(raw), mc = median(cand);
        results.timing.push({
          ...meta, trials: TRIALS, raw_median_us: mr, cand_median_us: mc, ratio: mc / mr,
          raw_p95_us: percentile(raw, 95), cand_p95_us: percentile(cand, 95),
          raw_min_us: percentile(raw, 1), cand_min_us: percentile(cand, 1),
          raw_samples_us: raw, cand_samples_us: cand,
        });
      }
    }
    function updateParams(reps) {
      const data = new Uint32Array(4);
      data[0] = reps;
      queue.writeBuffer(params, 0, data);
    }
    for (const ds of [["mixed", bgMixed], ["normal", bgNormal]]) {
      for (const op of OPS_INFO) {
        updateParams(0);
        await timePair(op[1], op[2], ds[1], 1,
          { kind: "single", dataset: ds[0], mode: "wgsl", op: op[0], pair: "portable_vs_raw", reps: 1 });
      }
    }
    for (const op of OPS_INFO) {
      if (!op[3]) continue;
      updateParams(op[5]);
      await timePair(op[3], op[4], bgMixed, op[5],
        { kind: "loop", dataset: "normal_loop", mode: "wgsl", op: op[0], pair: "portable_vs_raw", reps: op[5] });
    }
    device.destroy();
  } catch (error) {
    results.error = String(error && error.stack ? error.stack : error);
  }
  await fetch("/result", { method: "POST", body: JSON.stringify(results) });
}
main();
