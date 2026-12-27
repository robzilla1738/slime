import { loadAdaptiveCompute } from "./recovery.compute.auto.mjs";

// Each GPU tile needs two 32-byte records per lane. The final seven
// records and last step cross the 16 MiB tile and 64-step batch limits.
const full = 262144, count = full + 7, steps = 65;
const bytes = count * 32;
const limits = {
  minGpuCount: 1, maxOutputBytes: bytes, maxCpuScratchBytes: 65536,
  maxReadbackBytes: bytes, maxSnapshotBytes: bytes + steps * 4,
  maxUploadBytes: bytes + 2 * (4 + steps * 4),
  maxGpuBufferBytes: 3 * full * 32 + 4 + 64 * 4,
};

function require(condition, detail) {
  if (!condition) throw Error(detail);
}

async function hardware() {
  const adapter = await navigator.gpu?.requestAdapter();
  const info = adapter?.info;
  require(info && info.vendor && info.isFallbackAdapter === false &&
    !/swiftshader|llvmpipe|software/i.test(info.description + info.architecture),
    "A hardware WebGPU adapter is required");
  return adapter.requestDevice();
}

function fixture(seed) {
  const input = new Float32Array(count * 8 + 3).subarray(1);
  const gains = new Float32Array(steps + 3).subarray(1).fill(1);
  gains[0] = -2;
  gains[steps - 1] = 3;
  const expected = new Float32Array(count * 8);
  for (let i = 0; i < count; i++) {
    input.set([i + seed, 7, 8, 9, i + 1, -3, 5, 2], i * 8);
    expected.set([i + seed + steps * 2, 0, 0, 0, -6 * (i + 1), 18, -30, 2], i * 8);
  }
  return { input, gains, expected: new Uint8Array(expected.buffer) };
}

function compare(actual, expected) {
  require(actual.length === bytes, "Incomplete output");
  const first = actual.findIndex((value, i) => value !== expected[i]);
  require(first === -1, "Mismatch at output byte " + first);
}

// Use real submissions, real reads and a disposable device. Corrupt the
// first tile before the loader copies it. A retry that returns the
// completed prefix alongside the recomputed tail must fail.
function observe(device, kernel) {
  let stats, data;
  const create = device.createBuffer.bind(device);
  device.createBuffer = options => {
    const buffer = create(options);
    if (options.usage & GPUBufferUsage.MAP_READ) {
      const read = buffer.getMappedRange.bind(buffer);
      buffer.getMappedRange = (...args) => {
        const range = read(...args);
        stats.reads.push(range.byteLength);
        if (stats.reads.length === 1 && stats.mode !== "rejoin") {
          new Uint8Array(range).fill(0xff);
          data.input.fill(-99);
          data.gains.fill(0);
        }
        return range;
      };
    }
    return buffer;
  };
  const write = device.queue.writeBuffer.bind(device.queue);
  device.queue.writeBuffer = (buffer, offset, source, start, size) => {
    write(buffer, offset, source, start, size);
    const unit = source.BYTES_PER_ELEMENT ?? 1;
    stats.writeBytesRequested += size == null ? source.byteLength - (start ?? 0) * unit : size * unit;
  };
  const submit = device.queue.submit.bind(device.queue);
  device.queue.submit = commands => {
    submit(commands);
    if (++stats.submitCalls !== 3) return;
    require(stats.reads.length === 1 && stats.reads[0] === full * 32, "Missing first read");
    if (stats.mode === "loss") {
      stats.destroyedAfterSubmit = stats.submitCalls;
      device.destroy();
    }
    if (stats.mode === "cancel") require(kernel.cancel(), "Cancellation rejected");
  };
  return (mode, fixture) => {
    data = fixture;
    stats = { mode, submitCalls: 0, writeBytesRequested: 0, reads: [] };
    return stats;
  };
}

export async function check() {
  let device = await hardware();
  const vendor = device.adapterInfo.vendor;
  const kernel = await loadAdaptiveCompute("advance", { ...limits, device });
  const observations = [];
  let begin = observe(device, kernel);
  try {
    for (const mode of ["loss", "cancel", "rejoin"]) {
      if (mode === "cancel") {
        device = await hardware();
        kernel.resetDevice(device);
        begin = observe(device, kernel);
      }
      // Reuse the cancelled runner and its buffers for different input.
      const data = fixture(observations.length);
      const run = () => kernel.runSteps(count, steps, data.input, data.gains);
      if (mode !== "rejoin") {
        const baseline = fixture(100);
        compare(await kernel.runSteps(count, steps, baseline.input, baseline.gains), baseline.expected);
        require(kernel.lastDecision.backend === "cpu", "Missing CPU calibration");
      }
      const stats = begin(mode, data);
      observations.push(stats);
      if (mode === "cancel") {
        const error = await run().then(() => null, e => e);
        require(error?.name === "AbortError" && kernel.lastDecision === null, "Cancelled output escaped");
        require(stats.submitCalls >= 3 && stats.reads[0] === full * 32, "Cancelled too early");
        stats.rejected = error.name;
        continue;
      }
      compare(await run(), data.expected);
      const d = kernel.lastDecision;
      require(d.snapshotBytes === limits.maxSnapshotBytes && d.gpuEstimate.chunks === 2,
        "Wrong active snapshot or tile count");
      require(d.reservedScratchBytes === 65536 && d.cpuEstimate.chunks === 257,
        "Expected one page of scratch and 257 CPU tiles");
      if (mode === "loss") {
        require((await device.lost).reason === "destroyed", "Device survived");
        // The runtime may enqueue the last batch before the asynchronous
        // device-lost notification arrives. No second map may complete.
        require(stats.destroyedAfterSubmit === 3 && stats.reads.length === 1, "Wrong interruption boundary");
        require(d.backend === "cpu" && d.interrupted && d.reason === "device loss recovery" &&
          d.uploadBytes === null && d.readbackBytes === null, "Misreported loss");
      } else {
        require(d.backend === "gpu" && !d.interrupted && stats.submitCalls === 4, "Missing GPU rejoin");
        require(stats.writeBytesRequested === limits.maxUploadBytes && stats.writeBytesRequested === d.uploadBytes &&
          stats.reads.length === 2 && stats.reads[1] === 7 * 32 && d.readbackBytes === bytes,
          "Observed transfers differ from budget");
      }
      stats.decision = { backend: d.backend, reason: d.reason, uploadBytes: d.uploadBytes,
        readbackBytes: d.readbackBytes, scratchBytes: d.reservedScratchBytes,
        snapshotBytes: d.snapshotBytes, cpuTiles: d.cpuEstimate.chunks };
    }
    return { status: "passed", vendor, count, steps, bytes, observations };
  } finally {
    await kernel.close();
    device.destroy();
  }
}
