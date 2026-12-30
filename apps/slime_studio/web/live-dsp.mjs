// Included only in development bundles. The worklet consumes prepared PCM;
// the dedicated Worker owns all Wasm instances and DSP state.
const studioPcm = {
  frames:128, slots:8, lead:6, controls:16,
  read:0, write:1, generation:2, underruns:3, fault:4, probe:5, wake:6,
  callbacks:7, clockDiscontinuities:8, maxClockStep:9, silentBlocks:10,
  activeWasm:11, stagedWasm:12, peakWasm:13, minAvailable:14, maxAvailable:15,
};

function studioPcmReceiver(pcm) {
  class StudioPcmReceiver extends AudioWorkletProcessor {
    constructor({processorOptions:{buffer}}) {
      super();
      this.control = new Int32Array(buffer);
      this.samples = new Float32Array(buffer);
      this.previousFrame = -1;
    }
    process(_inputs, outputs) {
      const control = this.control;
      const samples = this.samples;
      const left = outputs[0]?.[0], right = outputs[0]?.[1];
      if (left?.length !== pcm.frames || right?.length !== pcm.frames || left === right ||
          (left.buffer === right.buffer && left.byteOffset < right.byteOffset + right.byteLength && right.byteOffset < left.byteOffset + left.byteLength)) {
        Atomics.compareExchange(control, pcm.fault, 0, 1);
        Atomics.add(control, pcm.wake, 1);
        Atomics.notify(control, pcm.wake, 1);
        return false;
      }
      const read = Atomics.load(control, pcm.read);
      const available = (Atomics.load(control, pcm.write) - read) >>> 0;
      if (available < Atomics.load(control, pcm.minAvailable)) Atomics.store(control, pcm.minAvailable, available);
      if (available > Atomics.load(control, pcm.maxAvailable)) Atomics.store(control, pcm.maxAvailable, available);
      if (this.previousFrame >= 0) {
        const step = currentFrame - this.previousFrame;
        if (step !== pcm.frames) Atomics.add(control, pcm.clockDiscontinuities, 1);
        if (step > Atomics.load(control, pcm.maxClockStep)) Atomics.store(control, pcm.maxClockStep, step);
      }
      this.previousFrame = currentFrame;
      if (available === 0) {
        Atomics.add(control, pcm.underruns, 1);
        left.fill(0);
        right.fill(0);
        Atomics.add(control, pcm.callbacks, 1);
        return true;
      }
      const slot = read & (pcm.slots - 1);
      const tag = pcm.controls + slot * 2;
      const offset = pcm.controls + pcm.slots * 2 + (slot + 1) * pcm.frames * 2;
      let silent = true;
      for (let i = 0; i < pcm.frames; i++) {
        left[i] = samples[offset + i];
        right[i] = samples[offset + pcm.frames + i];
        silent = silent && left[i] === 0 && right[i] === 0;
      }
      if (silent) Atomics.add(control, pcm.silentBlocks, 1);
      const probe = control[tag + 1];
      if (probe !== 0) {
        const tap = pcm.controls + pcm.slots * 2;
        samples.set(left, tap);
        samples.set(right, tap + pcm.frames);
      }
      Atomics.store(control, pcm.generation, control[tag]);
      Atomics.store(control, pcm.read, read + 1);
      Atomics.add(control, pcm.callbacks, 1);
      if (probe !== 0) Atomics.store(control, pcm.probe, probe);
      Atomics.add(control, pcm.wake, 1);
      Atomics.notify(control, pcm.wake, 1);
      return true;
    }
  }
  registerProcessor("slime-studio-pcm", StudioPcmReceiver);
}

function studioDspProducer(pcm) {
  let active, staged, baseline, generation = 0;
  let control, samples, commands, commandFloats, abi, sampleRate;
  let commandCapacity, commandStride;
  const outL = new Float32Array(pcm.frames);
  const outR = new Float32Array(pcm.frames);
  const inputs = [], outputs = [[outL, outR]], parameters = {};

  function instantiate(wasmModule) {
    return new SlimeSlimeStudioCoreProcessor({processorOptions:{wasmModule, sampleRate, maxBlockFrames:pcm.frames}});
  }

  function applyCommands() {
    let head = Atomics.load(commands, CTRL_HEAD);
    const tail = Atomics.load(commands, CTRL_TAIL);
    const pending = (tail - head) >>> 0;
    if (pending > commandCapacity) throw Error("Command ring overflow or corruption");
    let drained = 0;
    while (head !== tail && drained < commandCapacity) {
      const word = (SPSC_HEADER_BYTES >>> 2) + (head & (commandCapacity - 1)) * commandStride;
      const kind = commands[word], key = commands[word + 2], velocity = commandFloats[word + 3];
      if (kind === DSP_CMD_KIND.SET_PARAM) active._applyParam(key, velocity);
      active._fnEvent(active._statePtr, kind, commands[word + 1], key, velocity, sampleRate);
      head = (head + 1) | 0;
      drained++;
    }
    Atomics.store(commands, CTRL_HEAD, head);
  }

  function render() {
    applyCommands();
    if (!staged) {
      if (!active.process(inputs, outputs, parameters)) throw Error("Active DSP render failed");
      return null;
    }
    const { id, processor } = staged;
    staged = null;
    const state = active._u8.slice(active._statePtr, active._statePtr + abi.state.byte_size);
    const params = active._u8.slice(active._paramsPtr, active._paramsPtr + abi.params_struct.byte_size);
    processor._u8.set(state, processor._statePtr);
    processor._u8.set(params, processor._paramsPtr);
    const rendered = processor.process(inputs, outputs, parameters);
    const accepted = rendered && outL.every(Number.isFinite) && outR.every(Number.isFinite);
    if (accepted) {
      active = processor;
      generation++;
      Atomics.store(control, pcm.activeWasm, active._u8.byteLength);
    } else if (!active.process(inputs, outputs, parameters)) {
      throw Error("Active DSP render failed after rejected edit");
    }
    Atomics.store(control, pcm.stagedWasm, 0);
    return { id, accepted, generation, state, params, sampleRate, fault:processor._faultCode };
  }

  function pump() {
    try {
      const signal = Atomics.load(control, pcm.wake);
      if (Atomics.load(control, pcm.fault)) throw Error("Live DSP playback failed. Restart the session.");
      let write = Atomics.load(control, pcm.write);
      while (((write - Atomics.load(control, pcm.read)) >>> 0) < pcm.lead) {
        const result = render();
        const slot = write & (pcm.slots - 1);
        const tag = pcm.controls + slot * 2;
        const offset = pcm.controls + pcm.slots * 2 + (slot + 1) * pcm.frames * 2;
        control[tag] = generation;
        control[tag + 1] = result?.id ?? 0;
        samples.set(outL, offset);
        samples.set(outR, offset + pcm.frames);
        Atomics.store(control, pcm.write, ++write);
        write |= 0;
        if (result) postMessage({...result, block:write >>> 0}, [result.state.buffer, result.params.buffer]);
      }
      const wake = Atomics.waitAsync(control, pcm.wake, signal);
      if (wake.async) wake.value.then(pump);
      else queueMicrotask(pump);
    } catch (error) {
      Atomics.compareExchange(control, pcm.fault, 0, 2);
      postMessage({ error:error.message });
    }
  }

  globalThis.onmessage = async ({data}) => {
    try {
      if (data.type === "start") {
        abi = data.manifest;
        baseline = data.module;
        sampleRate = data.sampleRate;
        if (!Number.isFinite(sampleRate) || sampleRate <= 0) throw Error("Invalid sampleRate");
        control = new Int32Array(data.pcmBuffer);
        samples = new Float32Array(data.pcmBuffer);
        commands = new Int32Array(data.commandBuffer);
        commandFloats = new Float32Array(data.commandBuffer);
        commandCapacity = Atomics.load(commands, CTRL_CAPACITY);
        if (commandCapacity <= 0 || (commandCapacity & (commandCapacity - 1)) !== 0) throw Error("Invalid command ring capacity");
        const rawCommandStride = Atomics.load(commands, CTRL_STRIDE);
        if (rawCommandStride < 16 || (rawCommandStride & 3) !== 0) throw Error("Invalid command ring stride");
        if (data.commandBuffer.byteLength < SPSC_HEADER_BYTES + commandCapacity * rawCommandStride) throw Error("Command ring buffer too small");
        commandStride = rawCommandStride >>> 2;
        if (typeof Atomics.waitAsync !== "function") throw Error("Live DSP requires Atomics.waitAsync");
        active = instantiate(baseline);
        Atomics.store(control, pcm.activeWasm, active._u8.byteLength);
        Atomics.store(control, pcm.peakWasm, active._u8.byteLength);
        pump();
        if (!Atomics.load(control, pcm.fault)) postMessage({ id:data.id });
        return;
      }
      if (!data.restore && (data.manifest?.no_alloc_verified !== true ||
          JSON.stringify(data.manifest) !== JSON.stringify(abi))) {
        throw Error("DSP ABI changed. Restart the session to use this build.");
      }
      const module = data.restore ? baseline : await WebAssembly.compile(data.bytes);
      for (const abiPart of ["imports", "exports"]) {
        if (JSON.stringify(WebAssembly.Module[abiPart](module)) !== JSON.stringify(WebAssembly.Module[abiPart](baseline))) {
          throw Error("DSP module interface changed. Restart the session to use this build.");
        }
      }
      const processor = instantiate(module);
      staged = { id:data.id, processor };
      Atomics.store(control, pcm.stagedWasm, processor._u8.byteLength);
      const wasmBytes = active._u8.byteLength + processor._u8.byteLength;
      Atomics.store(control, pcm.peakWasm, Math.max(Atomics.load(control, pcm.peakWasm), wasmBytes));
    } catch (error) {
      postMessage({ id:data.id, error:error.message });
    }
  };
}

async function openStudioLiveDsp(context, module, commandBuffer) {
  const pcm = studioPcm;
  const buffer = new SharedArrayBuffer(4 * (pcm.controls + pcm.slots * 2 + (pcm.slots + 1) * pcm.frames * 2));
  const control = new Int32Array(buffer);
  Atomics.store(control, pcm.minAvailable, pcm.slots);
  const commands = new Int32Array(commandBuffer);
  const workletUrl = workletURL(`(${studioPcmReceiver})(${JSON.stringify(pcm)});`);
  const workerUrl = workletURL(`${ASSETS.worklet}\n(${studioDspProducer})(${JSON.stringify(pcm)});`);
  let pending = null, next = 0, node, worker, failure;
  function fail(error) {
    pending?.reject(error);
  }
  function stop(error) {
    failure ??= Error("Live DSP playback failed. Restart the session. " + error.message);
    Atomics.compareExchange(control, pcm.fault, 0, 2);
    fail(failure);
    worker.terminate();
  }

  async function request(data) {
    if (pending) throw Error("A DSP edit is already in progress");
    const id = ++next;
    const timer = data.type === "start" ? setTimeout(() => fail(Error("DSP worker timed out")), 5000) : null;
    try {
      return await new Promise((resolve, reject) => {
        pending = {id, resolve, reject};
        worker.postMessage({...data, id});
      });
    } finally {
      clearTimeout(timer);
      pending = null;
    }
  }

  try {
    worker = new Worker(workerUrl, { type:"module" });
    worker.onerror = event => stop(Error(event.message));
    worker.onmessage = ({data}) => {
      if (data.error && data.id === undefined) stop(Error(data.error));
      else if (data.error && data.id === pending?.id) fail(Error(data.error));
      else if (pending && data.id === pending.id) pending.resolve(data);
    };
    await Promise.all([
      context.audioWorklet.addModule(workletUrl),
      request({type:"start", pcmBuffer:buffer, commandBuffer, module,
        sampleRate:context.sampleRate, manifest:ASSETS.workletManifest}),
    ]);
    node = new AudioWorkletNode(context, "slime-studio-pcm", {
      numberOfInputs:0, numberOfOutputs:1, outputChannelCount:[2],
      processorOptions:{buffer},
    });
    node.onprocessorerror = () => stop(Error("AudioWorklet processor error"));
    node.connect(context.destination);
  } catch (error) {
    worker?.terminate();
    throw error;
  } finally {
    URL.revokeObjectURL(workletUrl);
    URL.revokeObjectURL(workerUrl);
  }

  let editing = false, closed = false, activeArtifact = null;
  function stats() {
    let blocks, buffered;
    do {
      blocks = Atomics.load(control, pcm.read) >>> 0;
      buffered = (Atomics.load(control, pcm.write) - blocks) >>> 0;
    } while (blocks !== (Atomics.load(control, pcm.read) >>> 0));
    return {blocks, buffered,
      generation:Atomics.load(control, pcm.generation), fault:Atomics.load(control, pcm.fault),
      underruns:Atomics.load(control, pcm.underruns) >>> 0,
      droppedCommands:Atomics.load(commands, CTRL_DROPPED) >>> 0,
      callbacks:Atomics.load(control, pcm.callbacks) >>> 0,
      clockDiscontinuities:Atomics.load(control, pcm.clockDiscontinuities) >>> 0,
      maxClockStep:Atomics.load(control, pcm.maxClockStep) >>> 0,
      silentBlocks:Atomics.load(control, pcm.silentBlocks) >>> 0,
      minAvailable:Atomics.load(control, pcm.minAvailable),
      maxAvailable:Atomics.load(control, pcm.maxAvailable),
      activeWasmBytes:Atomics.load(control, pcm.activeWasm),
      stagedWasmBytes:Atomics.load(control, pcm.stagedWasm),
      peakWasmBytes:Atomics.load(control, pcm.peakWasm),
      leadFrames:pcm.lead * pcm.frames, transportBytes:buffer.byteLength, commandBytes:commandBuffer.byteLength};
  }
  return {
    async edit(artifact) {
      if (closed || editing) throw Error("DSP session unavailable for this edit");
      if (failure || Atomics.load(control, pcm.fault)) {
        throw failure ?? Error("Live DSP playback failed. Restart the session.");
      }
      if (context.state !== "running") throw Error("Resume Studio audio before editing DSP");
      editing = true;
      const start = performance.now();
      try {
        const result = await request({type:"edit", ...artifact, restore:artifact === null});
        // The worker has published the block. A timeout here cannot revoke it.
        while (Atomics.load(control, pcm.probe) !== result.id) {
          if (closed || Atomics.load(control, pcm.fault)) {
            throw Error("Edited DSP block was not played");
          }
          await new Promise(resolve => setTimeout(resolve, 4));
        }
        const offset = pcm.controls + pcm.slots * 2;
        const audio = new Uint32Array(buffer, offset * 4, pcm.frames * 2);
        if (result.accepted) activeArtifact = artifact;
        return {...result, state:Array.from(result.state), params:Array.from(result.params),
          audioBits:Array.from(audio), observedMs:performance.now() - start};
      } finally {
        editing = false;
      }
    },
    stats,
    currentArtifact: () => activeArtifact,
    playedGeneration: () => Atomics.load(control, pcm.generation),
    close() {
      closed = true;
      fail(Error("DSP session closed"));
      node.disconnect();
      worker.terminate();
    },
  };
}
