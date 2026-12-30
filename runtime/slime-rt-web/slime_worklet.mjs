/**
 * Lock-free SharedArrayBuffer SPSC command ring and WebAudio AudioWorklet helper
 * matching the header layout emitted by `slime build --lib --target web-worklet`.
 */

export const SPSC_HEADER_BYTES = 64;
export const SPSC_MAGIC = 0x534c5247;
export const SPSC_VERSION = 1;

export const CTRL_MAGIC = 0;
export const CTRL_VERSION = 1;
export const CTRL_CAPACITY = 2;
export const CTRL_STRIDE = 3;
export const CTRL_HEAD = 4;
export const CTRL_TAIL = 8;
export const CTRL_DROPPED = 12;
export const CTRL_BLOCKS = 13;
export const CTRL_COMMANDS = 14;
export const CTRL_FAULT = 15;

export const DSP_CMD_KIND = Object.freeze({
  NOTE_ON: 0,
  NOTE_OFF: 1,
  SET_PARAM: 2,
  ALL_NOTES_OFF: 3,
});

function isPowerOfTwo(n) {
  return Number.isInteger(n) && n > 0 && (n & (n - 1)) === 0;
}

function alignUp8(n) {
  return (n + 7) & ~7;
}

/**
 * Single-producer, single-consumer lock-free command ring over `SharedArrayBuffer`.
 *
 * Main thread (producer) writes payload bytes and publishes `CTRL_TAIL` with `Atomics.store`.
 * AudioWorklet thread (consumer) reads `CTRL_TAIL` with `Atomics.load`, copies slots directly
 * into pre-allocated WASM linear memory, and publishes `CTRL_HEAD` with `Atomics.store`.
 */
export class SlimeSpscRing {
  /**
   * @param {{ capacity?: number, strideBytes?: number, buffer?: SharedArrayBuffer }} [options]
   */
  constructor(options = {}) {
    let capacity;
    let strideBytes;
    let buffer;
    if (options.buffer !== undefined && options.buffer !== null) {
      if (!(options.buffer instanceof SharedArrayBuffer) || options.buffer.byteLength < SPSC_HEADER_BYTES) {
        throw new RangeError(`SharedArrayBuffer too small: need at least ${SPSC_HEADER_BYTES} bytes`);
      }
      const ctrl = new Int32Array(options.buffer, 0, 16);
      if (
        Atomics.load(ctrl, CTRL_MAGIC) !== SPSC_MAGIC ||
        Atomics.load(ctrl, CTRL_VERSION) !== SPSC_VERSION
      ) {
        throw new Error("Invalid Slime SPSC ring SharedArrayBuffer header");
      }
      capacity = Atomics.load(ctrl, CTRL_CAPACITY);
      strideBytes = Atomics.load(ctrl, CTRL_STRIDE);
      if (!isPowerOfTwo(capacity)) {
        throw new RangeError(`SPSC ring capacity must be a power of two, got ${capacity}`);
      }
      if (strideBytes < 8 || strideBytes % 4 !== 0) {
        throw new RangeError(`SPSC ring strideBytes must be >= 8 and 4-byte aligned, got ${strideBytes}`);
      }
      if (options.capacity !== undefined && options.capacity !== capacity) {
        throw new RangeError(`SPSC ring capacity mismatch: option ${options.capacity} != header ${capacity}`);
      }
      if (options.strideBytes !== undefined && alignUp8(options.strideBytes) !== strideBytes) {
        throw new RangeError(`SPSC ring strideBytes mismatch: option ${options.strideBytes} != header ${strideBytes}`);
      }
      const byteLength = SPSC_HEADER_BYTES + capacity * strideBytes;
      if (options.buffer.byteLength < byteLength) {
        throw new RangeError(`SharedArrayBuffer too small: need ${byteLength} bytes`);
      }
      buffer = options.buffer;
    } else {
      capacity = options.capacity ?? 256;
      strideBytes = alignUp8(options.strideBytes ?? 16);
      if (!isPowerOfTwo(capacity)) {
        throw new RangeError(`SPSC ring capacity must be a power of two, got ${capacity}`);
      }
      if (strideBytes < 8 || strideBytes % 4 !== 0) {
        throw new RangeError(`SPSC ring strideBytes must be >= 8 and 4-byte aligned, got ${strideBytes}`);
      }
      buffer = new SharedArrayBuffer(SPSC_HEADER_BYTES + capacity * strideBytes);
    }

    this.buffer = buffer;
    this.capacity = capacity;
    this.strideBytes = strideBytes;
    this._mask = capacity - 1;
    this._strideWords = strideBytes >>> 2;
    this._dataOffset = SPSC_HEADER_BYTES;
    this._ctrl = new Int32Array(buffer, 0, 16);
    this._u8 = new Uint8Array(buffer);
    this._u32 = new Uint32Array(buffer);
    this._dv = new DataView(buffer);

    if (options.buffer === undefined || options.buffer === null) {
      Atomics.store(this._ctrl, CTRL_MAGIC, SPSC_MAGIC);
      Atomics.store(this._ctrl, CTRL_VERSION, SPSC_VERSION);
      Atomics.store(this._ctrl, CTRL_CAPACITY, capacity);
      Atomics.store(this._ctrl, CTRL_STRIDE, strideBytes);
      Atomics.store(this._ctrl, CTRL_HEAD, 0);
      Atomics.store(this._ctrl, CTRL_TAIL, 0);
      Atomics.store(this._ctrl, CTRL_DROPPED, 0);
      Atomics.store(this._ctrl, CTRL_BLOCKS, 0);
      Atomics.store(this._ctrl, CTRL_COMMANDS, 0);
      Atomics.store(this._ctrl, CTRL_FAULT, 0);
    }
  }

  get dropped() {
    return Atomics.load(this._ctrl, CTRL_DROPPED) >>> 0;
  }

  get blocks() {
    return Atomics.load(this._ctrl, CTRL_BLOCKS) >>> 0;
  }

  get commandsConsumed() {
    return Atomics.load(this._ctrl, CTRL_COMMANDS) >>> 0;
  }

  get faultCode() {
    return Atomics.load(this._ctrl, CTRL_FAULT) | 0;
  }

  /** Number of commands currently queued (approximate snapshot). */
  get available() {
    const tail = Atomics.load(this._ctrl, CTRL_TAIL) >>> 0;
    const head = Atomics.load(this._ctrl, CTRL_HEAD) >>> 0;
    return (tail - head) >>> 0;
  }

  /**
   * Push raw bytes for one `@copy` command struct into the ring.
   * Returns `false` and increments `dropped` if the ring is full.
   */
  pushBytes(bytes) {
    if (bytes.byteLength > this.strideBytes) {
      throw new RangeError(`Command payload ${bytes.byteLength} exceeds stride ${this.strideBytes}`);
    }
    const tail = Atomics.load(this._ctrl, CTRL_TAIL) >>> 0;
    const head = Atomics.load(this._ctrl, CTRL_HEAD) >>> 0;
    if (((tail - head) >>> 0) >= this.capacity) {
      Atomics.add(this._ctrl, CTRL_DROPPED, 1);
      return false;
    }
    const slotOff = this._dataOffset + (tail & this._mask) * this.strideBytes;
    if (bytes.byteLength < this.strideBytes) {
      this._u8.fill(0, slotOff, slotOff + this.strideBytes);
    }
    this._u8.set(bytes, slotOff);
    Atomics.store(this._ctrl, CTRL_TAIL, (tail + 1) | 0);
    return true;
  }

  /**
   * Push a canonical 16-byte `DspCmd { kind: u32, channel: u32, key: u32, velocity: f32 }`.
   */
  pushCommand(kind, channel, key, velocity) {
    if (this.strideBytes < 16) {
      throw new RangeError(`pushCommand requires strideBytes >= 16, got ${this.strideBytes}`);
    }
    const tail = Atomics.load(this._ctrl, CTRL_TAIL) >>> 0;
    const head = Atomics.load(this._ctrl, CTRL_HEAD) >>> 0;
    if (((tail - head) >>> 0) >= this.capacity) {
      Atomics.add(this._ctrl, CTRL_DROPPED, 1);
      return false;
    }
    const slotOff = this._dataOffset + (tail & this._mask) * this.strideBytes;
    const dv = this._dv;
    dv.setUint32(slotOff, kind >>> 0, true);
    dv.setUint32(slotOff + 4, channel >>> 0, true);
    dv.setUint32(slotOff + 8, key >>> 0, true);
    dv.setFloat32(slotOff + 12, velocity, true);
    Atomics.store(this._ctrl, CTRL_TAIL, (tail + 1) | 0);
    return true;
  }

  noteOn(channel, key, velocity) {
    return this.pushCommand(DSP_CMD_KIND.NOTE_ON, channel, key, velocity);
  }

  noteOff(channel, key) {
    return this.pushCommand(DSP_CMD_KIND.NOTE_OFF, channel, key, 0);
  }

  setParam(paramId, value) {
    return this.pushCommand(DSP_CMD_KIND.SET_PARAM, 0, paramId, value);
  }

  allNotesOff() {
    return this.pushCommand(DSP_CMD_KIND.ALL_NOTES_OFF, 0, 0, 0);
  }
}

export function createSpscRing(options = {}) {
  return new SlimeSpscRing(options);
}

/**
 * Load a generated `.worklet.mjs` processor and instantiate an `AudioWorkletNode`
 * wired to a pre-compiled `WebAssembly.Module` and lock-free `SlimeSpscRing`.
 */
export async function createSlimeWorkletNode(audioContext, workletUrl, wasmSource, options = {}) {
  await audioContext.audioWorklet.addModule(workletUrl);
  const wasmModule =
    wasmSource instanceof WebAssembly.Module
      ? wasmSource
      : await WebAssembly.compile(wasmSource);
  const ring = options.ring ?? new SlimeSpscRing({
    capacity: options.capacity ?? 256,
    strideBytes: options.strideBytes ?? 16,
  });
  const numberOfInputs = options.numberOfInputs ?? 0;
  const node = new AudioWorkletNode(audioContext, options.processorName, {
    numberOfInputs,
    numberOfOutputs: 1,
    ...(numberOfInputs > 0 ? { channelCount: 2, channelCountMode: "explicit" } : {}),
    outputChannelCount: [2],
    processorOptions: {
      wasmModule,
      ringBuffer: ring.buffer,
      maxBlockFrames: options.maxBlockFrames ?? 256,
      sampleRate: audioContext.sampleRate,
    },
  });
  return { node, ring };
}
