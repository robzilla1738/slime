import assert from "node:assert/strict";
import { chromeResult } from "./chrome-result.mjs";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { loadMaps } from "./maps.mjs";
import { loadCompute } from "./maps.compute.mjs";
import { loadAdaptiveCompute } from "./maps.compute.auto.mjs";

const wasm = readFileSync("maps.wasm");
const { instance } = await WebAssembly.instantiate(readFileSync("plain/maps.wasm"));
assert.equal(instance.exports.mul(2, 5), 10);
assert(!Object.keys(instance.exports).some(s => s.startsWith("__slime_batch_")));
assert.equal((await loadMaps(wasm)).scale(2, 5), 10);

let requests = 0;
Object.defineProperty(globalThis, "navigator", { value: {
  gpu: { requestAdapter: async () => { requests++; return null; } },
} });
const scale = await loadCompute("scale", { backend: "cpu", wasm });
assert.equal(requests, 0);
assert.equal(scale.backend, "cpu");
assert.equal(scale.fallbackReason, null);
assert.equal(scale.device, null);
assert.throws(() => scale.bindGPU(1), /live WebGPU/);
const x = new Float32Array([0, 2, 3, 4]).subarray(1);
const y = new Float32Array([-2, 5, 3]);
assert.deepEqual(new Float32Array((await scale.run(3, x, y)).buffer), new Float32Array([-4, 15, 12]));
const shared = new Float32Array([3, 4, 5, 0, 0, 0, 42]);
const target = shared.subarray(3);
const pending = scale.runInto(target, 3, shared, y);
await assert.rejects(scale.run(1, x, y), /busy/);
assert.equal(await pending, target);
assert.deepEqual([...shared], [3, 4, 5, -6, 20, 15, 42]);
await assert.rejects(scale.runInto(shared.subarray(2), 3, shared, y), /overlaps/);
await assert.rejects(scale.runInto(shared, 3, shared.subarray(2), y), /overlaps/);
await assert.rejects(scale.runInto(x, 3, x, y), /overlaps/);
await assert.rejects(scale.runInto(new Uint8Array(11), 3, x, y), /Invalid output/);
await assert.rejects(scale.runInto(undefined, 3, x, y), /Invalid output/);
await assert.rejects(scale.runInto(new Uint8Array(new SharedArrayBuffer(12)), 3, x, y), /unshared/);
await assert.rejects(scale.run(4, x, y), /Invalid input/);
await assert.rejects(scale.run(-1, x, y), /count/);
await assert.rejects(scale.run(1, x), /input views/);
await assert.rejects(loadCompute("missing", { wasm }), /Unknown/);
await assert.rejects(loadCompute("scale", { backend: "gpu", wasm }), /unavailable/);
scale.destroy();
await assert.rejects(loadAdaptiveCompute("scale", { wasm, maxReadbackBytes:-1 }), /limit/);
const capped = await loadAdaptiveCompute("scale", { wasm, minGpuCount:0, maxReadbackBytes:11 });
const beforeRequests = requests;
for (let i = 0; i < 2; i++) {
  const output = await capped.run(3, x, y);
  assert.deepEqual([...new Float32Array(output.buffer)], [-4,15,12]);
  assert.equal(capped.lastDecision.reason, "readback limit");
  assert.equal(capped.lastDecision.readbackBytes, 0);
}
assert.equal(requests, beforeRequests);
capped.destroy();
// Hard limits run before device acquisition or any recovery copy.
for (const [limit, exact, reason] of [
  ["maxSnapshotBytes",24,"snapshot limit"],
  ["maxUploadBytes",28,"upload limit"],
  ["maxGpuBufferBytes",52,"GPU buffer limit"],
]) {
  await assert.rejects(loadAdaptiveCompute("scale", {wasm,[limit]:1.5}), /limit/);
  const bounded = await loadAdaptiveCompute("scale", {wasm,minGpuCount:1,[limit]:exact - 1});
  for (let i = 0; i < 2; i++) {
    assert.deepEqual([...new Float32Array((await bounded.run(3,x,y)).buffer)], [-4,15,12]);
    const d = bounded.lastDecision;
    assert.equal(d.reason,reason);
    assert.equal(d.gpuEstimate.rejected,reason);
    assert.equal(d.snapshotBytes + d.uploadBytes + d.readbackBytes,0);
    assert.equal(d.setupMs,0);
  }
  bounded.destroy();
}
assert.equal(requests,beforeRequests);
// Synthetic cumulative readings exercise selection logic, not physical energy.
function fixtureMeter() {
  let total = 100;
  const meter = {
    calibrationId:"fixture", domain:"fixture", resolutionJ:0.5, delta:1, reads:0,
    readJoules() {
      if (++meter.reads % 2 === 0) total += meter.delta;
      return total;
    },
  };
  return meter;
}

const energyOptions = { wasm, minGpuCount:1, maxReadbackBytes:11, objective:"energy" };
await assert.rejects(loadAdaptiveCompute("scale", { wasm, energyMeter:fixtureMeter() }), /energy/i);
for (const invalid of [
  { calibrationId: " " }, { domain: 1 }, { resolutionJ: 0 }, { resolutionJ: Infinity },
  { resolutionJ: "1" }, { readJoules: 1 },
]) {
  await assert.rejects(loadAdaptiveCompute("scale", {
    ...energyOptions, energyMeter: { ...fixtureMeter(), ...invalid },
  }), /energy/i);
}
for (const readJoules of [() => -1, () => NaN, () => Promise.resolve(10), () => { throw Error("offline"); }]) {
  const invalid = await loadAdaptiveCompute("scale", {
    ...energyOptions, energyMeter: { ...fixtureMeter(), readJoules },
  });
  await assert.rejects(invalid.run(3, x, y), /energy/i);
  assert.equal(invalid.lastDecision, null);
  invalid.destroy();
}
const meter = fixtureMeter();
const constrained = await loadAdaptiveCompute("scale", { ...energyOptions, energyMeter:meter });
for (let i = 0; i < 5; i++) {
  const result = await constrained.run(3, x, y);
  assert.deepEqual([...new Float32Array(result.buffer)], [-4,15,12]);
  const d = constrained.lastDecision;
  assert.equal(d.backend, "cpu");
  assert.equal(d.gpuRejected, "readback limit");
  assert.equal(d.uploadBytes + d.snapshotBytes + d.readbackBytes, 0);
  assert.equal(d.energy.startJ, 100 + i);
  assert.equal(d.energy.endJ, 101 + i);
  assert.equal(d.energy.observedJ, 1);
  assert(Object.isFrozen(d.energy) && Object.isFrozen(d.energy.predictedJ));
  assert.equal(d.energy.sampled, i !== 0);
  assert.equal(d.energy.predictedJ.gpu, null);
  assert.equal(meter.reads, 2 * (i + 1));
}
assert.equal(requests, beforeRequests);
meter.delta = 0.25;
await assert.rejects(constrained.run(3, x, y), /resolution/i);
assert.equal(constrained.lastDecision, null);
meter.delta = 1;
meter.domain = "changed";
await assert.rejects(constrained.run(3, x, y), /calibration/i);
assert.equal(constrained.lastDecision, null);
constrained.destroy();

// A failed GPU probe cannot provide a clean CPU sample.
const noDevice = await loadAdaptiveCompute("scale", {
  wasm, objective: "energy", minGpuCount: 1, energyMeter: fixtureMeter(),
});
await noDevice.run(3, x, y);
assert.deepEqual([...new Float32Array((await noDevice.run(3, x, y)).buffer)], [-4,15,12]);
assert.match(noDevice.lastDecision.gpuRejected, /unavailable/);
assert.equal(noDevice.lastDecision.energy.observedJ, null);
assert.equal(noDevice.lastDecision.energy.sampled, false);
noDevice.destroy();

const adaptive = await loadAdaptiveCompute("scale", { wasm, minGpuCount:1 });
assert.equal(adaptive.lastDecision, null);
const firstRun = adaptive.run(3, x, y);
await assert.rejects(adaptive.run(3, x, y), /busy/);
await firstRun;
assert.equal(adaptive.lastDecision.reason,"CPU calibration");
assert.equal(adaptive.lastDecision.energy, null);
await adaptive.run(3, x, y);
assert.match(adaptive.lastDecision.reason,/unavailable/);
assert.equal(adaptive.lastDecision.backend,"cpu");
await assert.rejects(adaptive.run(3, x), /input views/);
assert.equal(adaptive.lastDecision, null);
adaptive.destroy();
await assert.rejects(adaptive.run(3,x,y), /destroyed/);
await assert.rejects(scale.run(1, x, y), /destroyed/);

const adjust = await loadCompute("adjust", { wasm: await WebAssembly.compile(wasm) });
assert.equal(adjust.backend, "cpu");
assert.match(adjust.fallbackReason, /unavailable/);
assert.equal(adjust.outputStride, 32);
await assert.rejects(adjust.runStepsGPU(1, 2, {}, {}, x), /live WebGPU/);
await checkRecords(adjust);
console.log(JSON.stringify(await checkIntegerLanes(loadCompute,{backend:"cpu",wasm})));
console.log(JSON.stringify(await checkLanes(loadCompute,{backend:"cpu",wasm})));
console.log(JSON.stringify(await checkDivision(loadCompute,{backend:"cpu",wasm})));
console.log(JSON.stringify(await checkNormalize(loadCompute,{backend:"cpu",wasm})));
console.log(JSON.stringify(await checkRound(loadCompute,{backend:"cpu",wasm})));
const cpuScale = await loadCompute("scale", { backend: "cpu", wasm });
const cpuConvert = await loadCompute("convert", { backend: "cpu", wasm });
await checkSequence(adjust, cpuScale, cpuConvert);
await checkControls(await loadCompute("drive", { backend:"cpu", wasm }));
cpuScale.destroy();
cpuConvert.destroy();
adjust.destroy();

// Shared with the physical browser test. Deliberately use nonzero padding and
// offsets, cross both chunk limits, then reuse the allocation for a short run.
async function checkRecords(kernel) {
  for (const n of [0, 1, 64, 67, 262149, 5]) {
    const p = new Float32Array(n * 8 + 1).subarray(1);
    for (let i = 0; i < n; i++) p.set([i, 9, 9, 9, i, -i, 3, 5], i * 8);
    const scratch = new Float32Array(n * 8 + 2).fill(-99);
    const out = scratch.subarray(1);
    const result = await kernel.runInto(out, n, p, new Float32Array([2]));
    if (result !== out || scratch[0] !== -99 || scratch.at(-1) !== -99) throw Error("output bounds");
    for (let i = 0; i < n; i++) {
      const j = i * 8;
      if (out[j] !== i + 5 || out[j+4] !== i*2 || out[j+5] !== -i*2 || out[j+6] !== 6 || out[j+7] !== 5) {
        throw Error("bad " + kernel.backend + " record " + i + " of " + n);
      }
    }
  }
}

async function checkSequence(kernel, scale, convert) {
  if (!kernel.canStep || !scale.canStep || convert.canStep) throw Error("wrong feedback type");
  async function rejects(promise, message) {
    try { await promise; } catch (error) { if (String(error).includes(message)) return; throw error; }
    throw Error("Expected rejection: " + message);
  }
  const one = new Float32Array([1]);
  await rejects(convert.runSteps(1, 2, one), "result type");
  for (const n of [undefined, 0, -1, 1.5, 4294967296]) {
    await rejects(scale.runSteps(1, n, one, one), "steps");
  }
  const record = new Float32Array([0, 7, 7, 7, 1, 2, 3, 5]);
  await rejects(kernel.runSteps(1, 3, record, one), "input 1");
  await rejects(kernel.runStepsInto(record, 1, 2, record, new Float32Array([2,3])), "overlaps");
  const alias = new Float32Array(10);
  await rejects(kernel.runStepsInto(alias.subarray(2), 1, 3, record, alias), "overlaps");
  const factors = new Float32Array([2, 3, 4]);
  const x = new Float32Array([2, -1, 3]);
  const state = new Float32Array((await scale.runSteps(3, 3, x, factors)).buffer);
  if (state.join() !== "16,-27,192" || x.join() !== "2,-1,3") throw Error("fixed field changed");
  for (const [n, steps] of [[0, 1], [1, 2], [67, 65], [262149, 3], [7, 66]]) {
    const input = new Float32Array(n * 8 + 2).subarray(1);
    for (let i=0; i<n; i++) input.set([i,7,7,7,1,2,3,5], i*8);
    const history = new Float32Array(steps + 1).subarray(1).fill(1);
    history[0] = -2;
    if (steps > 1) history[steps-1] = 3;
    const data = new Float32Array(n * 8 + 2).fill(-99);
    const out = data.subarray(1);
    const result = await kernel.runStepsInto(out, n, steps, input, history);
    if (result !== out || data[0] !== -99 || data.at(-1) !== -99) throw Error("tail overwrite");
    for (let i=0; i<n; i++) {
      const j = i*8;
      if (out[j] !== i+5*steps || out[j+1] !== 0 || out[j+2] !== 0 || out[j+3] !== 0 ||
          out[j+4] !== -6 || out[j+5] !== -12 || out[j+6] !== -18 || out[j+7] !== 5 ||
          input[j] !== i || input[j+1] !== 7 || input[j+4] !== 1) {
        throw Error("invalid " + kernel.backend + " sequence at " + i + "/" + n + " steps " + steps);
      }
    }
  }
}

// Distinct uniform widths, a fixed field between them and noncommuting
// steps across both submission boundaries. Compare every bit with runInto.
async function checkControls(kernel) {
  const n = 67, steps = 131;
  const x = Float32Array.from({length:n}, (_, i) => i - 30);
  const y = Float32Array.from(x, v => 3*v);
  const gain = Float32Array.from({length:steps}, (_, i) => i % 3 ? 1 : -1);
  const force = Float32Array.from({length:4*steps}, (_, i) => i % 17 - 9);
  const a = new Float32Array(n), b = new Float32Array(n);
  let state = x;
  for (let i = 0; i < steps; i++) {
    state = await kernel.runInto(state === a ? b : a, n, state, gain.subarray(i), y, force.subarray(i*4));
  }
  const bytes = await kernel.runSteps(n, steps, x, gain, y, force);
  const reference = new Uint8Array(state.buffer);
  if (!bytes.every((v,i) => v === reference[i])) throw Error("uniform history reordered");
  kernel.destroy();
}

async function checkTraffic(kernel) {
  const n = 100003, steps = 129;
  const input = new Float32Array(n * 8);
  for (let i=0; i<n; i++) input.set([i,7,7,7,1,2,3,5], i*8);
  const history = new Float32Array(steps).fill(1);
  let uploads = 0, downloads = 0, maps = 0, submits = 0, dispatches = 0;
  const hooks = [
    [GPUQueue.prototype, "writeBuffer", args => { uploads += args[4] ?? args[2].byteLength; }],
    [GPUQueue.prototype, "submit", () => submits++],
    [GPUComputePassEncoder.prototype, "dispatchWorkgroups", () => dispatches++],
    [GPUBuffer.prototype, "mapAsync", args => { maps++; downloads += args[2]; }],
  ];
  for (const hook of hooks) {
    const [proto, name, observe] = hook;
    hook.push(proto[name]);
    proto[name] = function(...args) { observe(args); return hook[3].apply(this,args); };
  }
  try {
    const out = new Float32Array((await kernel.runSteps(n, steps, input, history)).buffer);
    if (out.at(-8) !== n-1+steps*5) throw Error("last record lost");
    if (uploads !== input.byteLength + history.byteLength + 4 || downloads !== input.byteLength ||
        maps !== 1 || submits !== 3 || dispatches !== steps) {
      throw Error(JSON.stringify({uploads,downloads,maps,submits,dispatches}));
    }
  } finally {
    for (const [proto,name,,original] of hooks) proto[name] = original;
  }
  return {vendor:kernel.device.adapterInfo?.vendor, n,steps,uploads,downloads,maps,submits,dispatches};
}

// Repeat using caller-owned storage. No COPY_DST on the second buffer.
// An even sequence returns the first buffer and must preserve both tails.
async function checkResident(kernel) {
  const {device} = kernel;
  const n = 67, steps = 130;
  const U = GPUBufferUsage;
  const resources = [];
  function storage(values) {
    const buffer = device.createBuffer({size:values.byteLength,usage:U.COPY_SRC|U.STORAGE,mappedAtCreation:true});
    new Float32Array(buffer.getMappedRange()).set(values);
    buffer.unmap();
    resources.push(buffer);
    return buffer;
  }
  async function read(buffer) {
    const temp = device.createBuffer({size:buffer.size,usage:U.COPY_DST|U.MAP_READ});
    resources.push(temp);
    const encoder = device.createCommandEncoder();
    encoder.copyBufferToBuffer(buffer,0,temp,0,buffer.size);
    device.queue.submit([encoder.finish()]);
    await temp.mapAsync(GPUMapMode.READ);
    return new Float32Array(temp.getMappedRange()).slice();
  }
  async function rejects(work, reason) {
    try { await work; } catch (e) { if (String(e).includes(reason)) return; throw e; }
    throw Error("Expected rejection: "+reason);
  }
  const x = Float32Array.from({length:n+3},(_,i)=>i-9);
  const y = Float32Array.from(x,v=>3*v);
  const a = storage(x), b = storage(new Float32Array(x.length).fill(-777)), fixed = storage(y);
  const gain = Float32Array.from({length:steps+3},(_,i)=>i%3 ? 1 : -1).subarray(3);
  const controls = Float32Array.from({length:4*steps+2},(_,i)=>i%11-5).subarray(2);
  try {
    await rejects(kernel.runStepsGPU(0,1,a,b,gain,fixed,controls),"count");
    await rejects(kernel.runStepsGPU(n+4,1,a,b,gain,fixed,controls),"buffer");
    await rejects(kernel.runStepsGPU(n,2,a,a,gain,fixed,controls),"overlaps");
    await rejects(kernel.runStepsGPU(n,2,a,b,gain,a,controls),"overlaps");
    await rejects(kernel.runStepsGPU(n,2,a,b,gain,b,controls),"overlaps");
    await rejects(kernel.runStepsGPU(n,steps,a,b,gain,fixed,controls.subarray(1)),"input 3");
    const running = kernel.runStepsGPU(n,steps,a,b,gain,fixed,controls);
    await rejects(kernel.runStepsGPU(n,1,a,b,gain,fixed,controls),"busy");
    if (await running !== a) throw Error("even step destination");
    const even = await read(a), odd = await read(b), field = await read(fixed);
    for (let i=0;i<x.length;i++) {
      let v = x[i], previous = -777;
      if (i<n) for (let j=0;j<steps;j++) {
        previous = v;
        v = v*gain[j]+y[i]*controls[j*4]+controls[j*4+3];
      }
      if (v!==even[i] || previous!==odd[i] || field[i]!==y[i]) throw Error("resident lane "+i);
    }
    if (await kernel.runStepsGPU(n,1,a,b,gain,fixed,controls) !== b) throw Error("odd step destination");
  } finally {
    resources.forEach(b=>b.destroy());
    kernel.destroy();
  }
}

// The nearest binary32 values on either side of a tie matter. Adding
// 0.5 before truncation can round the predecessor up to the tie.
async function checkIntegerLanes(loadCompute,options) {
  const count = 67;
  for (const [name,Type,limit] of [["cap",Uint32Array,4294967294],["signed",Int32Array,16777219]]) {
    const kernel = await loadCompute(name,options);
    const values = name==="cap" ? [0,1,16777217,4294967295,4294967294] :
      [-2147483647,-16777217,0,16777217,2147483647];
    const input = Type.from({length:count*4},(_,i)=>values[i%values.length]);
    const uniform = new Type([limit]);
    const result = new Type(count*4+4).fill(777);
    if (name==="signed" && kernel.backend==="cpu") {
      for (let lane=0;lane<4;lane++) {
        const bad = input.slice();
        bad[4*(count-1)+lane] = -2147483648;
        await assert.rejects(kernel.runInto(result,count,bad,uniform),WebAssembly.RuntimeError);
      }
    }
    await kernel.runInto(result,count,input,uniform);
    for (const [i,v] of input.entries()) {
      const want = name==="cap" ? Math.min((~v)>>>0,limit) : Math.min(limit,Math.max(-limit,-v));
      if (result[i]!==want) throw Error(name+" integer lane "+i+" expected "+want+" got "+result[i]);
    }
    if (!result.subarray(count*4).every(v=>v===777)) throw Error("integer tail overwritten");
    kernel.destroy();
  }
  return {backend:options.backend,integerLanes:count*8};
}

async function checkLanes(loadCompute, options) {
  const count = 67;
  const data = new Float32Array(count*4);
  for (let i=0;i<count;i++) data.set([i,1,2,-i],i*4);
  const bound = x => Math.min(2, Math.max(-2,x));
  const models = {
    repeat_cell: () => 0.75,
    mirror: x => 0.25-x,
    ratio: x => Math.fround(1/(4*Math.abs(x)+1)),
    blend: (x,i) => 0.75*bound(x)+0.25*bound(data[i^3]),
    bands: x => [0,0.15625,1.5,1.84375][x&3],
  };
  const adjacentLanes = [];
  const value = new Float32Array(1), bits = new Uint32Array(value.buffer);
  function brackets(v,d) {
    if (!(v>0 && Number.isFinite(v))) return false;
    const error = v*d-1;
    value[0] = v;
    bits[0] += error<0 ? 1 : -1;
    return error===0 || error*(value[0]*d-1)<0;
  }
  for (const [name,expected] of Object.entries(models)) {
    const kernel = await loadCompute(name,options);
    const out = new Float32Array(128*4).fill(-99);
    // Require exact results for a separate sweep of power-of-two divisors.
    if (name==="ratio") {
      const powers = Float32Array.from(data,(_,i)=>(2**(i%25)-1)/4);
      await kernel.runInto(out,count,powers,new Float32Array([0.25]));
      for (let i=0;i<powers.length;i++) {
        if (out[i]!==2**(-(i%25))) throw Error("inexact power of two at "+i);
      }
    }
    await kernel.runInto(out,count,data,new Float32Array([0.25]));
    kernel.destroy();
    for (const [i,v] of out.entries()) {
      const want = i < data.length ? expected(data[i],i) : -99;
      if (v===want) continue;
      if (name==="ratio" && options.backend==="gpu" && i<data.length && brackets(v,4*Math.abs(data[i])+1)) {
        adjacentLanes.push(i);
      } else throw Error(options.backend+" "+name+" lane "+i+" expected "+want+" got "+v);
    }
  }
  // Keep the measured precision floor in addition to the per-value bound.
  if (adjacentLanes.length > 14) throw Error("division precision regression at lanes "+adjacentLanes);
  return {backend:options.backend,kernels:Object.keys(models),count,adjacent:adjacentLanes.length,adjacentLanes};
}

async function checkDivision(loadCompute, options) {
  const n = 67;
  const data = new Float32Array(n*4);
  for (let i=0;i<n;i++) data.set([i,1,2,-i],i*4);
  const ratio = await loadCompute("precise_ratio", options);
  const exact = new Float32Array((await ratio.run(n,data,new Float32Array([0.25]))).buffer);
  ratio.destroy();
  for (const [i,x] of data.entries()) {
    if (exact[i] !== Math.fround(1/(4*Math.abs(x)+1))) throw Error("precise_ratio at "+i);
  }

  // Sample all finite exponent pairs, including gradual underflow and overflow.
  // A ratio of two binary32 significands has at most a 24-bit denominator.
  // Binary64 has enough extra precision to resolve binary32 midpoints.
  const pairs = [];
  const bits = new Uint32Array(1);
  const value = new Float32Array(bits.buffer);
  let seed = 0x2606;
  function sample(exponent) {
    seed = (Math.imul(seed,1664525)+1013904223)>>>0;
    bits[0] = (exponent<<23) | (seed & 0x807fffff);
    return value[0];
  }
  for (let x=0;x<255;x++) for (let y=0;y<255;y++) pairs.push([sample(x),sample(y)]);
  for (const x of [NaN,Infinity,-Infinity,0,-0,1,-1,2**-149,3*2**-149,5*2**-149,2**-126-2**-149,2**-126,2**128-2**104]) {
    for (const y of [NaN,Infinity,-Infinity,2,-2,1,-1,0,-0,2**-149,2**-126,2**128-2**104]) pairs.push([x,y]);
  }
  for (const width of [1,2,3,4]) {
    const stride = width===3 ? 4 : width;
    const rows = Math.ceil(pairs.length/width);
    const lane = i => Math.floor(i/width)*stride + i%width;
    const a = new Float32Array(rows*stride);
    const b = new Float32Array(rows*stride).fill(1);
    pairs.forEach(([x,y],i) => { a[lane(i)]=x; b[lane(i)]=y; });
    const name = width===1 ? "quotient" : "quotient"+width;
    const kernel = await loadCompute(name,options);
    const out = new Float32Array((await kernel.run(rows,a,b)).buffer);
    kernel.destroy();
    for (const [i,[x,y]] of pairs.entries()) {
      const expected = Math.fround(x/y);
      const got = out[lane(i)];
      if (!Object.is(got,expected)) {
        throw Error(options.backend+" "+name+" "+x+"/"+y+" expected "+expected+" got "+got+" at "+i);
      }
    }
  }
  return {backend:options.backend,exactRatio:data.length,divisionPairs:pairs.length,widths:[1,2,3,4]};
}

async function checkNormalize(loadCompute, options) {
  let records = 0;
  for (const width of [2,3,4]) {
    const stride = width === 3 ? 4 : width;
    const rows = [Array(width).fill(0), Array(width).fill(-0)];
    for (let axis=0; axis<width; axis++) {
      for (const sign of [-1,1]) {
        for (let exp=-126; exp<=127; exp++) {
          const row = Array(width).fill(0);
          row[axis] = sign * 2**exp;
          rows.push(row);
        }
        // At -65 just one of the two squares is subnormal. At -66 both are.
        for (const exp of [-66,-65,0,48]) {
          const row = Array(width).fill(0);
          row[axis] = sign * 3 * 2**exp;
          row[(axis+1)%width] = 4 * 2**exp;
          rows.push(row);
        }
        // The first scaled square rounds to 1.5 from below or 2.5
        // from above. Round the exact squares once to get 1 or 3 units.
        // The second contributes 1, 5 or an exact 4.5 that rounds to 4.
        for (const [a,b] of [[0.8660253882408142,0.75],[1.1180340051651,1.625],[1.1180340051651,1.5]]) {
          const row = Array(width).fill(0);
          row[axis] = sign * a * 2**-74;
          row[(axis+1)%width] = b * 2**-74;
          rows.push(row);
        }
      }
    }
    const data = new Float32Array(rows.length*stride).fill(123);
    rows.forEach((row,i) => data.set(row,i*stride));
    const kernel = await loadCompute("unit"+width, options);
    const out = new Float32Array((await kernel.run(rows.length,data)).buffer);
    kernel.destroy();
    for (const [i,row] of rows.entries()) {
      // Rounding each square is significant when the f32 length underflows
      // or overflows. A zero length yields positive zero even for -0 inputs.
      const sum = row.reduce((s,x) => Math.fround(s+Math.fround(x*x)),0);
      const length = Math.fround(Math.sqrt(sum));
      for (let lane=0; lane<width; lane++) {
        const expected = length === 0 ? 0 : Math.fround(row[lane]/length);
        const got = out[i*stride+lane];
        if (!Object.is(got,expected)) {
          const show = x => Object.is(x,-0) ? "-0" : String(x);
          throw Error(options.backend+" normalize("+row.map(show)+") lane "+lane+" expected "+show(expected)+" got "+show(got));
        }
      }
    }
    records += rows.length;
  }
  return {backend:options.backend,normalizedVectors:records,widths:[2,3,4]};
}

async function checkRound(loadCompute, options) {
  const values = [0.5,-0.5,2.5,-2.5,0,-0,1,-1];
  const bits = new Uint32Array(1);
  const f = new Float32Array(bits.buffer);
  for (const x of [0.5,1.5,2.5,3.5,1024.5,65535.5,4194304.5,8388607.5,8388608,16777216]) {
    f[0] = x;
    const center = bits[0];
    for (const delta of [-1,0,1]) {
      bits[0] = center+delta;
      values.push(f[0],-f[0]);
    }
  }
  // Probe every finite exponent, including subnormals and both signs.
  let seed = 0x2606;
  for (let exponent=0;exponent<255;exponent++) {
    for (let j=0;j<16;j++) {
      seed = (Math.imul(1664525,seed)+1013904223)>>>0;
      const mantissa = j === 0 ? 0 : j === 1 ? 0x7fffff : seed & 0x7fffff;
      bits[0] = (exponent<<23) | mantissa;
      values.push(f[0],-f[0]);
    }
  }
  for (const [name,width] of [["nearest",1],["nearest2",2],["nearest3",3],["nearest4",4]]) {
    const stride = width === 3 ? 4 : width;
    const n = Math.ceil(values.length/width);
    const data = new Float32Array(n*stride).fill(123);
    const lane = i => Math.floor(i/width)*stride + i%width;
    values.forEach((v,i) => { data[lane(i)] = v; });
    const kernel = await loadCompute(name, options);
    const out = new Float32Array((await kernel.run(n,data)).buffer);
    kernel.destroy();
    for (const [i,v] of values.entries()) {
      // For binary32 inputs with a fractional part this sum is exact at
      // every rounding boundary in binary64.
      const expected = Math.sign(v)*Math.floor(Math.abs(v)+0.5);
      const got = out[lane(i)];
      if (!Object.is(got,expected)) {
        const show = x => Object.is(x,-0) ? "-0" : String(x);
        throw Error(kernel.backend+" "+name+" round("+show(v)+") expected "+show(expected)+" got "+show(got)+" at lane "+i);
      }
    }
  }
  return {backend:options.backend,roundingValues:values.length,widths:[1,2,3,4]};
}

async function checkEnergy(loadAdaptiveCompute, device) {
  const disposable = await (await navigator.gpu.requestAdapter()).requestDevice();
  const energyMeter = fixtureMeter();
  const runner = await loadAdaptiveCompute("scale", {
    device:disposable, minGpuCount:1, objective:"energy", energyMeter,
  });
  const values = Float32Array.of(1,2,3);
  const factors = Float32Array.of(2,3,4);
  async function step(delta, backend, sampled, interrupted = false) {
    energyMeter.delta = delta;
    const reads = energyMeter.reads;
    const output = await runner.runSteps(3, 2, values, factors);
    const d = runner.lastDecision;
    const e = d.energy;
    if (String(new Float32Array(output.buffer)) !== "4,18,48" || d.backend !== backend
        || energyMeter.reads !== reads + 2 || e.calibrationId !== "fixture"
        || e.domain !== "fixture" || e.resolutionJ !== 0.5 || e.sampled !== sampled
        || e.observedJ !== (interrupted ? null : delta) || !!d.interrupted !== interrupted) {
      throw Error("energy observation " + JSON.stringify(d));
    }
    return d;
  }
  async function calibrate(cpu, gpu) {
    // Invert warmup costs and inject a single GPU outlier. Selecting by
    // first reading, latest reading or mean must disagree with the median.
    const cold = await step(1, "cpu", false);
    if (!Object.values(cold.energy.predictedJ).every(v => v === null)) {
      throw Error("stale predictions " + JSON.stringify(cold));
    }
    await step(128, "gpu", false);
    for (const cost of [gpu, gpu, 96]) {
      const a = await step(cpu, "cpu", true);
      const b = await step(cost, "gpu", true);
      if ([a,b].some(d => d.reason === "measured energy")) throw Error("premature energy choice");
    }
  }
  try {
    await calibrate(8, 2);
    const best = await step(2, "gpu", true);
    if (best.reason !== "measured energy" || best.energy.predictedJ.cpu !== 8
        || best.energy.predictedJ.gpu !== 2) throw Error("energy median " + JSON.stringify(best));

    const submit = disposable.queue.submit.bind(disposable.queue);
    disposable.queue.submit = commands => {
      submit(commands);
      values.fill(-1);
      disposable.destroy();
    };
    const recovered = await step(16, "cpu", false, true);
    if (!Object.values(recovered.energy.predictedJ).every(v => v === null)) {
      throw Error("loss retained energy history " + JSON.stringify(recovered));
    }
    values.set([1,2,3]);
    for (const cpu of [4, 4.25]) {
      runner.resetDevice(device);
      await calibrate(cpu, 4);
      const tied = await step(cpu, "cpu", true);
      if (tied.reason !== "energy within resolution") throw Error("energy tie " + JSON.stringify(tied));
    }
  } finally {
    runner.destroy();
  }
}

async function browserTest() {
  const { loadWorkerCompute } = await import("./maps.compute.workers.mjs");
  const pool = await loadWorkerCompute("scale", { workers: 3 });
  try {
    const result = await pool.run(7, Float32Array.of(1,2,3,4,5,6,7), new Float32Array(7).fill(2));
    if (String(new Float32Array(result.buffer)) !== "2,4,6,8,10,12,14"
        || String(pool.lastRun.ranges.map(r => r.count)) !== "2,2,3")
      throw Error("invalid browser worker partition");
  } finally {
    await pool.destroy();
  }
  const { loadCompute } = await import("./maps.compute.mjs");
  const kernel = await loadCompute("adjust", { backend: "gpu" }).catch(async error => {
    const adapter = await navigator.gpu.requestAdapter();
    if (!adapter) throw error;
    const device = await adapter.requestDevice();
    const code = await (await fetch("./maps.wgsl")).text();
    const info = await device.createShaderModule({code}).getCompilationInfo();
    for (const m of info.messages) {
      if (m.type==="error") throw Error("WGSL "+m.lineNum+":"+m.linePos+" "+m.message);
    }
    throw error;
  });
  const device = kernel.device;
  if (kernel.backend !== "gpu") throw Error("expected WebGPU");
  await checkRecords(kernel);
  const { loadAdaptiveCompute } = await import("./maps.compute.auto.mjs");
  await checkEnergy(loadAdaptiveCompute, device);
  const chooser = await loadAdaptiveCompute("scale", {device,minGpuCount:1});
  for (const reason of ["CPU calibration", "GPU calibration", "measured cost"]) {
    const out = await chooser.runSteps(3, 2, new Float32Array([1,2,3]), new Float32Array([2,3,4]));
    const decision = chooser.lastDecision;
    if (String(new Float32Array(out.buffer)) !== "4,18,48" || decision.reason !== reason
        || decision.readbackBytes !== (decision.backend === "gpu" ? 12 : 0)) {
      throw Error("adaptive steps " + JSON.stringify(decision));
    }
  }
  chooser.destroy();

  const combined = await import("./vector/maps.compute.auto.mjs");
  const three = await combined.loadAdaptiveCompute("scale", {device,simd:true,minGpuCount:1});
  const trace = [];
  const left = new Float32Array(100003).fill(3), right = new Float32Array(100003).fill(2);
  for (const reason of ["CPU calibration","SIMD calibration","GPU calibration","measured cost"]) {
    const result = await three.runSteps(left.length,2,left,right);
    const d = three.lastDecision;
    if (!new Float32Array(result.buffer).every(v => v === 12) || d.reason !== reason ||
        d.eligible.join() !== "cpu,simd,gpu" || d.gpuRejected || d.simdRejected ||
        (d.backend !== "gpu" && d.uploadBytes + d.readbackBytes !== 0)) {
      throw Error("three-way selection " + JSON.stringify(d));
    }
    trace.push(d.backend);
  }
  const final = three.lastDecision;
  const times = {cpu:final.cpuMs,simd:final.simdMs,gpu:final.gpuMs};
  if (trace.slice(0,3).join() !== "cpu,simd,gpu" || !Object.values(times).every(Number.isFinite) ||
      times[final.backend] !== Math.min(...Object.values(times))) throw Error("wrong choice " + JSON.stringify(final));
  three.destroy();

  const four = await combined.loadAdaptiveCompute("scale", { device, simd:true, workers:3 });
  const fourTrace = [];
  try {
    for (let i = 0; i < 5; i++) {
      const result = await four.runSteps(left.length, 2, left, right);
      const d = four.lastDecision;
      if (!new Float32Array(result.buffer).every(v => v === 12)
          || d.eligible.join() !== "cpu,simd,workers,gpu" || d.workerRejected)
        throw Error("four-way selection " + JSON.stringify(d));
      if (d.backend === "workers" && (d.workerRun.inputBytes !== left.length * 8
          || d.workerRun.outputBytes !== left.length * 4 || d.workerRun.ranges.length !== 3
          || d.snapshotBytes !== left.length * 8 || d.uploadBytes || d.readbackBytes))
        throw Error("worker transfer accounting " + JSON.stringify(d));
      fourTrace.push(d.backend);
    }
    const d = four.lastDecision;
    const prices = d.eligible.map(id => d[id + "Ms"]);
    if (fourTrace.slice(0, 4).join() !== "cpu,simd,workers,gpu" || d.reason !== "measured cost"
        || !prices.every(Number.isFinite) || d[d.backend + "Ms"] !== Math.min(...prices))
      throw Error("four-way choice " + JSON.stringify(d));
  } finally {
    await four.close();
  }

  // Compare the adaptive sidecar's price to actual WebGPU requests. Step 65
  // uploads another uniform set but must reuse the first 64 buffers.
  const limited = await loadAdaptiveCompute("drive", {device,minGpuCount:1,
    maxGpuBufferBytes:1332, maxSnapshotBytes:1324, maxUploadBytes:1328, maxReadbackBytes:268});
  async function drive(n, steps, backend, reason) {
    const values = new Float32Array(n).fill(2);
    const result = await limited.runSteps(n, steps, values, new Float32Array(steps).fill(1),
      values, new Float32Array(4*steps).fill(1));
    const d = limited.lastDecision;
    if (!new Float32Array(result.buffer).every(x => x === 2 + steps*3)
        || d.backend !== backend || d.reason !== reason) throw Error("drive " + JSON.stringify(d));
  }
  await drive(67,1,"cpu","CPU calibration");
  await drive(67,1,"gpu","GPU calibration");
  // A fresh pool fits, but adding 63 uniform sets to the old one would not.
  await drive(3,65,"cpu","GPU buffer limit");
  if (limited.lastDecision.gpuEstimate.bufferBytes !== 2356) throw Error("retained capacity");
  limited.resetDevice(device);
  await drive(3,65,"cpu","CPU calibration");
  let allocated = 0, writes = 0;
  const createBuffer = device.createBuffer;
  const writeBuffer = device.queue.writeBuffer;
  device.createBuffer = function(desc) {
    allocated += desc.size;
    return createBuffer.call(this,desc);
  };
  device.queue.writeBuffer = function(...args) {
    writes += args[4] ?? args[2].byteLength;
    return writeBuffer.apply(this,args);
  };
  try {
    await drive(3,65,"gpu","GPU calibration");
    const d = limited.lastDecision;
    if (allocated !== 1332 || writes !== 1328 || d.gpuEstimate.bufferBytes !== allocated ||
        d.uploadBytes !== writes || d.snapshotBytes !== 1324 || d.readbackBytes !== 12 ||
        d.runMs !== d.snapshotMs + d.synchronizedMs || d.elapsedMs < d.runMs) {
      throw Error("adaptive accounting " + JSON.stringify({allocated,writes,d}));
    }
    const n = 262145; // Two 16 MiB chunks at 64 bytes per element.
    const big = await loadAdaptiveCompute("adjust", {device,minGpuCount:1,maxUploadBytes:n*32 + 16});
    try {
      const values = new Float32Array(n*8);
      values[8*n - 1] = 5;
      const gain = new Float32Array([2]);
      const cpu = await big.run(n, values, gain);
      writes = allocated = 0;
      const gpu = await big.run(n, values, gain);
      const chosen = big.lastDecision;
      if (chosen.backend !== "gpu" || chosen.gpuEstimate.chunks !== 2 ||
          writes !== n*32 + 16 || chosen.uploadBytes !== writes ||
          chosen.gpuEstimate.bufferBytes !== allocated || !gpu.every((v,i) => v === cpu[i])) {
        throw Error("adaptive chunk accounting " + JSON.stringify({allocated,writes,chosen}));
      }
    } finally {
      big.destroy();
    }
  } finally {
    // Restore prototype lookup so later instrumentation sees every call.
    delete device.createBuffer;
    delete device.queue.writeBuffer;
    limited.destroy();
  }

  // Lose a separate real device immediately after submitting the first GPU
  // calibration. The successful CPU retry must use the original arguments.
  const disposable = await (await navigator.gpu.requestAdapter()).requestDevice();
  const resilient = await loadAdaptiveCompute("scale", {device:disposable,minGpuCount:1});
  const numbers = new Float32Array([1,2,3]);
  const factors = new Float32Array([2,3,4]);
  await resilient.runSteps(3,2,numbers,factors);
  let submitted = false;
  const submit = disposable.queue.submit.bind(disposable.queue);
  disposable.queue.submit = commands => {
    submit(commands);
    submitted = true;
    numbers.fill(-1);
    disposable.destroy();
  };
  const replayed = await resilient.runSteps(3,2,numbers,factors);
  const afterLoss = resilient.lastDecision;
  if (!submitted || String(new Float32Array(replayed.buffer)) !== "4,18,48" ||
      afterLoss.backend !== "cpu" || !afterLoss.interrupted ||
      afterLoss.readbackBytes !== null || afterLoss.uploadBytes !== null || afterLoss.snapshotBytes !== 24) {
    throw Error("adaptive recovery " + JSON.stringify(afterLoss));
  }
  resilient.resetDevice(device);
  numbers.set([1,2,3]);
  await resilient.runSteps(3,2,numbers,factors);
  const rejoined = await resilient.runSteps(3,2,numbers,factors);
  if (resilient.lastDecision.backend !== "gpu" ||
      String(new Float32Array(rejoined.buffer)) !== "4,18,48") {
    throw Error("adaptive rejoin failed");
  }
  resilient.destroy();
  const integers = await checkIntegerLanes(loadCompute,{backend:"gpu",device});
  const lanes = await checkLanes(loadCompute,{backend:"gpu",device});
  const division = await checkDivision(loadCompute,{backend:"gpu",device});
  const normalization = await checkNormalize(loadCompute,{backend:"gpu",device});
  const rounding = await checkRound(loadCompute,{backend:"gpu",device});
  const scaleSteps = await loadCompute("scale", { backend: "gpu", device });
  const convert = await loadCompute("convert", { backend: "gpu", device });
  await checkSequence(kernel, scaleSteps, convert);
  await checkControls(await loadCompute("drive", { backend:"gpu", device }));
  await checkResident(await loadCompute("drive", { backend:"gpu", device }));
  const stats = await checkTraffic(kernel);
  scaleSteps.destroy();
  convert.destroy();
  const resident = await loadCompute("adjust", { backend: "gpu", device });
  if (resident.device !== device) throw Error("runner replaced caller device");
  device.pushErrorScope("validation");
  const U = GPUBufferUsage;
  const n = 67;
  const initial = new Float32Array(128 * 8).fill(-99);
  for (let i = 0; i < n; i++) initial.set([i, 0, 0, 0, -i, i, 3, 5], i * 8);
  const allocate = (data, usage) => {
    const buffer = device.createBuffer({ size: data.byteLength, usage: usage | U.COPY_DST });
    device.queue.writeBuffer(buffer, 0, data);
    return buffer;
  };
  const a = allocate(initial, U.STORAGE | U.VERTEX | U.COPY_SRC);
  const b = allocate(initial, U.STORAGE | U.VERTEX | U.COPY_SRC);
  const factor = allocate(new Float32Array([2]), U.UNIFORM);
  const ab = resident.bindGPU(n, b, a, factor);
  const ba = resident.bindGPU(n, a, b, factor);
  function rejects(operation, expected) {
    try { operation(); } catch (e) { if (String(e).includes(expected)) return; throw e; }
    throw Error("Expected rejection " + expected);
  }
  rejects(() => resident.bindGPU(0, a, b, factor), "count");
  rejects(() => resident.bindGPU(129, a, b, factor), "buffer");
  rejects(() => resident.bindGPU(n, b, b, factor), "overlaps");
  rejects(() => resident.bindGPU(n, b, a, a), "buffer");
  // Three steps in one submission, no host round trip between dispatches.
  const encoder = device.createCommandEncoder();
  const pass = encoder.beginComputePass();
  ab.dispatch(pass);
  ba.dispatch(pass);
  ab.dispatch(pass);
  pass.end();
  const read = device.createBuffer({ size: b.size, usage: U.MAP_READ | U.COPY_DST });
  encoder.copyBufferToBuffer(b, 0, read, 0, b.size);
  device.queue.submit([encoder.finish()]);
  await read.mapAsync(GPUMapMode.READ);
  const state = new Float32Array(read.getMappedRange());
  for (let i = 0; i < n; i++) {
    const j = i * 8;
    if (state[j] !== i + 15 || state[j+4] !== -i*8 || state[j+5] !== i*8 || state[j+6] !== 24 || state[j+7] !== 5) {
      throw Error("bad resident record " + i);
    }
  }
  if (!state.subarray(n * 8).every(v => v === -99)) throw Error("tail changed");
  read.unmap();
  ba.destroy();
  rejects(() => ba.dispatch(pass), "destroyed");
  resident.destroy();
  rejects(() => ab.dispatch(pass), "destroyed");
  // Prove the borrowed device and app buffers outlive the resident runner.
  device.queue.writeBuffer(a, 0, initial);
  const error = await device.popErrorScope();
  if (error) throw Error(error.message);
  for (const buffer of [a, b, factor, read]) buffer.destroy();
  kernel.destroy();
  const scale = await loadCompute("scale");
  if (scale.backend !== "gpu") throw Error("auto failed to select WebGPU");
  const result = await scale.run(1, new Float32Array([3]), new Float32Array([-2]));
  if (new Float32Array(result.buffer)[0] !== -6) throw Error("wrong product");
  scale.destroy();
  return {...stats,rounding,lanes,integers,division,normalization,trace,times,fourTrace};
}

if (process.env.SLIME_TEST_CHROME) {
  const html = `<script type="module">
    ${fixtureMeter}
    ${checkEnergy}
    ${checkRecords}
    ${checkSequence}
    ${checkControls}
    ${checkResident}
    ${checkNormalize}
    ${checkRound}
    ${checkDivision}
    ${checkLanes}
    ${checkIntegerLanes}
    ${checkTraffic}
    (${browserTest})().then(JSON.stringify, e => String(e.stack || e))
      .then(body => fetch("/result", { method: "POST", body }));
  </script>`;
  const files = new Map([
    ["/", ["text/html", html]],
    ["/maps.compute.mjs", ["text/javascript", readFileSync("maps.compute.mjs")]],
    ["/maps.compute.workers.mjs", ["text/javascript", readFileSync("maps.compute.workers.mjs")]],
    ["/maps.compute.worker.mjs", ["text/javascript", readFileSync("maps.compute.worker.mjs")]],
    ["/maps.compute.auto.mjs", ["text/javascript", readFileSync("maps.compute.auto.mjs")]],
    ["/maps.wasm", ["application/wasm", wasm]],
    ["/maps.wgsl", ["text/plain", readFileSync("maps.wgsl")]],
  ]);
  for (const asset of ["maps.compute.mjs","maps.compute.auto.mjs","maps.compute.workers.mjs","maps.compute.worker.mjs","maps.wasm","maps.wgsl"]) {
    files.set("/vector/"+asset,[files.get("/"+asset)[0],readFileSync("vector/"+asset)]);
  }
  const { promise, resolve } = Promise.withResolvers();
  const server = createServer(async (req, res) => {
    if (req.method === "POST" && req.url === "/result") {
      let body = "";
      for await (const chunk of req) body += chunk;
      res.end();
      resolve(body);
      return;
    }
    const file = files.get(req.url);
    if (!file) return res.writeHead(404).end();
    res.writeHead(200, { "Content-Type": file[0] }).end(file[1]);
  });
  await new Promise(done => server.listen(0, "127.0.0.1", done));
  const result = await chromeResult(process.env.SLIME_TEST_CHROME, [
    "--headless=new", "--no-first-run", "--user-data-dir=" + process.cwd() + "/chrome",
    "http://127.0.0.1:" + server.address().port,
  ], server, promise, 30000);
  assert.ok(result.startsWith("{"), result);
  assert.equal(JSON.parse(result).maps, 1);
  console.log(result);
}
