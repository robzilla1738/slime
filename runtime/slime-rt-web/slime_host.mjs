/**
 * Zero-dependency freestanding WebAssembly loader and runtime host for Slime.
 *
 * Works identically in Node.js (v18+) and modern browsers with WebGPU/Canvas.
 * Designed for ultra-lean freestanding Slime modules (<15 KB kernels,
 * <1 MB full games/apps) compiled with `-nostdlib`.
 */

/** Deterministic Slime trap codes matching `runtime/slime-rt-c/slime_rt.h`. */
export const SLIME_TRAP = Object.freeze({
  OK: 0,
  OVERFLOW: 1,
  DIV_ZERO: 2,
  BOUNDS: 3,
  GENERATION: 4,
  PANIC: 5,
  ASSERT: 6,
  OOM: 7,
  UNREACHABLE: 8,
  EXCLUSIVITY: 9,
  ALIGNMENT: 10,
  WRONG_TABLE: 11,
  GENERATION_EXHAUSTED: 12,
  INVALID_ENUM_TAG: 13,
  MISSING_CAPABILITY: 14,
  INVALID_REFINEMENT: 15,
  ALLOCATION_IN_NO_ALLOC: 16,
  WORLD_CONSTRAINT: 17,
});

const TRAP_NAMES = Object.freeze(
  Object.fromEntries(Object.entries(SLIME_TRAP).map(([k, v]) => [v, k]))
);

export function trapName(code) {
  return TRAP_NAMES[code] ?? `UNKNOWN(${code})`;
}

const TRAP_SITE_NONE = 0xffffffff;

function defaultTrapMessage(code) {
  switch (code) {
    case SLIME_TRAP.OVERFLOW: return "integer overflow";
    case SLIME_TRAP.DIV_ZERO: return "division by zero";
    case SLIME_TRAP.BOUNDS: return "index out of bounds";
    case SLIME_TRAP.GENERATION: return "stale generational handle";
    case SLIME_TRAP.PANIC: return "panic";
    case SLIME_TRAP.ASSERT: return "assertion failed";
    case SLIME_TRAP.OOM: return "out of memory";
    case SLIME_TRAP.UNREACHABLE: return "entered unreachable code";
    case SLIME_TRAP.EXCLUSIVITY: return "aliased mutable pair access";
    case SLIME_TRAP.ALIGNMENT: return "unaligned memory access";
    case SLIME_TRAP.WRONG_TABLE: return "handle belongs to a different table";
    case SLIME_TRAP.GENERATION_EXHAUSTED: return "table slot generation exhausted";
    case SLIME_TRAP.INVALID_ENUM_TAG: return "invalid enum discriminant";
    case SLIME_TRAP.MISSING_CAPABILITY: return "missing capability handler";
    case SLIME_TRAP.INVALID_REFINEMENT: return "refinement predicate failed";
    case SLIME_TRAP.ALLOCATION_IN_NO_ALLOC: return "allocation in @no_alloc function";
    case SLIME_TRAP.WORLD_CONSTRAINT: return "world constraint violated";
    default: return "unknown trap";
  }
}

function defaultOperandKind(code) {
  switch (code) {
    case SLIME_TRAP.BOUNDS: return "bounds";
    case SLIME_TRAP.GENERATION: return "generation";
    case SLIME_TRAP.WRONG_TABLE: return "wrong_table";
    case SLIME_TRAP.GENERATION_EXHAUSTED: return "gen_exhausted";
    case SLIME_TRAP.EXCLUSIVITY: return "aliased_pair";
    case SLIME_TRAP.INVALID_ENUM_TAG: return "enum_tag";
    case SLIME_TRAP.ALIGNMENT: return "alignment";
    case SLIME_TRAP.OOM: return "oom";
    case SLIME_TRAP.DIV_ZERO: return "div0_i64";
    default: return "none";
  }
}

function formatTrapFloat(v) {
  if (Number.isNaN(v)) return "NaN";
  if (!Number.isFinite(v)) return v < 0 ? "-inf" : "inf";
  // BigInt preserves all integer digits even where toFixed uses an exponent.
  if (Number.isInteger(v)) return BigInt(v).toString();
  let text = v.toFixed(6);
  // A binary float halfway between millionths is an odd multiple of 1/128.
  // toFixed rounds ties away from zero. Match native ties-to-even instead.
  if (Math.abs((v * 128) % 2) === 1 && Number(text.at(-1)) % 2 === 1) {
    text = text.slice(0, -1) + (Number(text.at(-1)) - 1);
  }
  return text.replace(/0+$/, "").replace(/\.$/, "");
}

function f32FromU64(bits) {
  const buf = new ArrayBuffer(4);
  const dv = new DataView(buf);
  dv.setUint32(0, Number(bits & 0xffffffffn), true);
  return dv.getFloat32(0, true);
}

function f64FromU64(bits) {
  const buf = new ArrayBuffer(8);
  const dv = new DataView(buf);
  dv.setBigUint64(0, bits, true);
  return dv.getFloat64(0, true);
}

function asI32(bits) {
  return BigInt.asIntN(32, bits);
}

function asU32(bits) {
  return BigInt.asUintN(32, bits);
}

function asI64(bits) {
  return BigInt.asIntN(64, bits);
}

/**
 * Decode `(kind, val0, val1)` into the exact human-readable detail message
 * matching `slime-mir/src/trap.rs` and `runtime/slime-rt-c/slime_rt.c`.
 */
export function formatTrapDetail(kind, val0, val1, code, siteDetail = "") {
  const v0 = typeof val0 === "bigint" ? val0 : BigInt(val0 >>> 0);
  const v1 = typeof val1 === "bigint" ? val1 : BigInt(val1 >>> 0);
  switch (kind) {
    case "none":
    case "":
    case undefined:
      return siteDetail || defaultTrapMessage(code);
    case "bounds": return `index ${v0} >= len ${v1}`;
    case "slice_range": return `range start ${v0} > end ${v1}`;
    case "add_i32": return `${asI32(v0)} + ${asI32(v1)} overflowed i32`;
    case "add_i64": return `${asI64(v0)} + ${asI64(v1)} overflowed i64`;
    case "add_u32": return `${asU32(v0)} + ${asU32(v1)} overflowed u32`;
    case "add_u64": return `${v0} + ${v1} overflowed u64`;
    case "sub_i32": return `${asI32(v0)} - ${asI32(v1)} overflowed i32`;
    case "sub_i64": return `${asI64(v0)} - ${asI64(v1)} overflowed i64`;
    case "sub_u32": return `${asU32(v0)} - ${asU32(v1)} overflowed u32`;
    case "sub_u64": return `${v0} - ${v1} overflowed u64`;
    case "mul_i32": return `${asI32(v0)} * ${asI32(v1)} overflowed i32`;
    case "mul_i64": return `${asI64(v0)} * ${asI64(v1)} overflowed i64`;
    case "mul_u32": return `${asU32(v0)} * ${asU32(v1)} overflowed u32`;
    case "mul_u64": return `${v0} * ${v1} overflowed u64`;
    case "div0_i32": return `${asI32(v0)} / 0`;
    case "div0_i64": return `${asI64(v0)} / 0`;
    case "div0_u32": return `${asU32(v0)} / 0`;
    case "div0_u64": return `${v0} / 0`;
    case "div_ovf_i32": return `${asI32(v0)} / ${asI32(v1)} overflowed i32`;
    case "div_ovf_i64": return `${asI64(v0)} / ${asI64(v1)} overflowed i64`;
    case "rem0_i32": return `${asI32(v0)} % 0`;
    case "rem0_i64": return `${asI64(v0)} % 0`;
    case "rem0_u32": return `${asU32(v0)} % 0`;
    case "rem0_u64": return `${v0} % 0`;
    case "rem_ovf_i32": return `${asI32(v0)} % ${asI32(v1)} overflowed i32`;
    case "rem_ovf_i64": return `${asI64(v0)} % ${asI64(v1)} overflowed i64`;
    case "shl_ovf": return `shift left amount ${v0} >= bit width ${v1}`;
    case "shr_ovf": return `shift right amount ${v0} >= bit width ${v1}`;
    case "neg_ovf_i32": return `-(${asI32(v0)}) overflowed i32`;
    case "neg_ovf_i64": return `-(${asI64(v0)}) overflowed i64`;
    case "cast_i64": return `cast operand ${asI64(v0)} out of range`;
    case "cast_u64": return `cast operand ${v0} out of range`;
    case "cast_f32": return `cast operand ${formatTrapFloat(f32FromU64(v0))} out of range`;
    case "cast_f64": return `cast operand ${formatTrapFloat(f64FromU64(v0))} out of range`;
    case "generation": {
      const tid = asU32(v0 >> 32n);
      const slot = asU32(v0);
      const exp = asU32(v1 >> 32n);
      const got = asU32(v1);
      return `stale handle (table ${tid}, slot ${slot}, got gen ${got}, expected gen ${exp})`;
    }
    case "wrong_table": return `handle belongs to table ${v1}, expected table ${v0}`;
    case "gen_exhausted": {
      const tid = asU32(v0 >> 32n);
      const slot = asU32(v0);
      return `generation exhausted (table ${tid}, slot ${slot}, gen ${v1})`;
    }
    case "aliased_pair": return `aliased mutable pair (table ${v0}, slot ${v1})`;
    case "enum_tag": return `invalid enum tag ${v0} (expected ${v1})`;
    case "enum_tag_lt": return `invalid enum tag ${v0} (expected < ${v1})`;
    case "alignment": return `address 0x${v0.toString(16)} is not ${v1}-byte aligned`;
    case "refine_i64": return `refinement failed for value ${asI64(v0)}`;
    case "refine_u64": return `refinement failed for value ${v0}`;
    case "refine_f32": return `refinement failed for value ${formatTrapFloat(f32FromU64(v0))}`;
    case "refine_f64": return `refinement failed for value ${formatTrapFloat(f64FromU64(v0))}`;
    case "oom": return `out of memory requesting ${v0} bytes`;
    case "task_failure": {
      // Long names follow TrapCode::as_str in slime-mir.
      const child = [null, "IntegerOverflow", "DivideByZero", "OutOfBounds",
        "StaleHandle", "Panic", "AssertFailed", "OutOfMemory", "Unreachable",
        "AliasedPairMut", "Alignment", "WrongTable", "GenerationExhausted",
        "InvalidEnumTag", "MissingCapability", "InvalidRefinement",
        "AllocationInNoAlloc", "WorldConstraint"][Number(v0)];
      return child ? `panic after child task trapped with ${child} (${v0})`
                   : `panic after child task returned status ${v0}`;
    }
    case "call_depth": return `call depth ${v0} exceeded limit ${v1}`;
    default: return defaultTrapMessage(code);
  }
}

/**
 * Format a canonical Slime crash report matching `slime-vm`, `slime-cranelift`,
 * and native LLVM (`runtime/slime-rt-c/slime_rt.c`) byte-for-byte.
 */
export function formatTrapReport(code, siteId, val0, val1, callStack = [], traps = null) {
  const site =
    traps?.sites && siteId !== TRAP_SITE_NONE
      ? traps.sites.find((s) => s.id === siteId) ?? null
      : null;
  const kind = site && site.code === code ? site.operand_kind : defaultOperandKind(code);
  const siteDetail = site && site.code === code ? site.detail ?? "" : "";
  const detail = formatTrapDetail(kind, val0, val1, code, siteDetail);
  const name = trapName(code);
  let out = `trap [${code}] ${name}: ${detail}`;
  if (site && (site.file || site.function || site.expr)) {
    out += "\n  at ";
    if (site.file) {
      out += site.file;
      if (site.line > 0) out += `:${site.line}:${site.col}`;
    } else {
      out += "<unknown>";
    }
    if (site.function) out += ` in ${site.function}`;
    if (site.expr) out += ` (${site.expr})`;
  }
  const frames = [];
  if (callStack.length > 0) {
    out += "\n  stack:";
    for (let i = 0; i < callStack.length; i++) {
      const [funcId, callerSiteId] = callStack[i];
      const fe = traps?.funcs?.find((f) => f.id === funcId) ?? null;
      const fname = fe?.name || (i === 0 && site?.function ? site.function : "<unknown>");
      let file = "";
      let line = 0;
      let col = 0;
      if (i === 0 && site?.file) {
        file = site.file;
        line = site.line;
        col = site.col;
      } else if (callerSiteId !== TRAP_SITE_NONE) {
        const cs = traps?.sites?.find((s) => s.id === callerSiteId) ?? null;
        if (cs?.file) {
          file = cs.file;
          line = cs.line;
          col = cs.col;
        } else if (fe?.file) {
          file = fe.file;
          line = fe.line;
          col = fe.col;
        }
      } else if (fe?.file) {
        file = fe.file;
        line = fe.line;
        col = fe.col;
      }
      frames.push({ function: fname, file, line, col });
      out += `\n    ${i}: ${fname}`;
      if (file) {
        out += line > 0 ? ` (${file}:${line}:${col})` : ` (${file})`;
      }
    }
  }
  return { report: out, detail, site, frames };
}

/** Error thrown when a Slime WebAssembly module traps via host import. */
export class SlimeTrapError extends WebAssembly.RuntimeError {
  constructor(code, message = "", loc = "", extra = null) {
    const name = trapName(code);
    const detail = [name, message, loc].filter(Boolean).join(": ");
    super(extra?.report ?? `Slime trap [${code}] ${detail}`);
    this.name = "SlimeTrapError";
    this.code = code;
    this.trapKind = name;
    this.loc = loc;
    this.report = extra?.report ?? null;
    this.detail = extra?.detail ?? message;
    this.siteId = extra?.siteId ?? TRAP_SITE_NONE;
    this.val0 = extra?.val0 ?? 0n;
    this.val1 = extra?.val1 ?? 0n;
    this.file = extra?.site?.file ?? "";
    this.line = extra?.site?.line ?? 0;
    this.col = extra?.site?.col ?? 0;
    this.function = extra?.site?.function ?? "";
    this.exprLabel = extra?.site?.expr ?? "";
    this.stackFrames = extra?.frames ?? [];
  }
}

// wasm-ld exports a data symbol as an immutable Global containing its
// *address*. Read the cell from the current buffer, even after memory.grow.
function invoke(exports, memory, name, args, traps = null) {
  const fn = exports[name];
  if (typeof fn !== "function") throw new Error(`Export "${name}" is not a callable function`);
  const cell = exports.__slime_trap_code;
  if (!(cell instanceof WebAssembly.Global) || !memory) return fn(...args);
  const offset = cell.value >>> 0;
  if (offset + 4 > memory.buffer.byteLength) return fn(...args);
  const siteCell = exports.__slime_trap_site_id;
  const val0Cell = exports.__slime_trap_val0;
  const val1Cell = exports.__slime_trap_val1;
  const depthCell = exports.__slime_frame_depth;
  const funcsCell = exports.__slime_frame_funcs;
  const sitesCell = exports.__slime_frame_sites;
  const initDv = new DataView(memory.buffer);
  initDv.setUint32(offset, 0, true);
  if (siteCell instanceof WebAssembly.Global && (siteCell.value >>> 0) + 4 <= memory.buffer.byteLength) {
    initDv.setUint32(siteCell.value >>> 0, TRAP_SITE_NONE, true);
  }
  if (depthCell instanceof WebAssembly.Global && (depthCell.value >>> 0) + 4 <= memory.buffer.byteLength) {
    initDv.setUint32(depthCell.value >>> 0, 0, true);
  }
  try {
    return fn(...args);
  } catch (error) {
    if (error instanceof WebAssembly.RuntimeError && !(error instanceof SlimeTrapError)) {
      const dv = new DataView(memory.buffer);
      const code = dv.getUint32(offset, true);
      if (code !== 0) {
        let trap;
        if (siteCell instanceof WebAssembly.Global && (siteCell.value >>> 0) + 4 <= memory.buffer.byteLength) {
          const siteId = dv.getUint32(siteCell.value >>> 0, true);
          const val0 =
            val0Cell instanceof WebAssembly.Global && (val0Cell.value >>> 0) + 8 <= memory.buffer.byteLength
              ? dv.getBigUint64(val0Cell.value >>> 0, true)
              : 0n;
          const val1 =
            val1Cell instanceof WebAssembly.Global && (val1Cell.value >>> 0) + 8 <= memory.buffer.byteLength
              ? dv.getBigUint64(val1Cell.value >>> 0, true)
              : 0n;
          const callStack = [];
          if (
            depthCell instanceof WebAssembly.Global &&
            funcsCell instanceof WebAssembly.Global &&
            sitesCell instanceof WebAssembly.Global
          ) {
            const dOff = depthCell.value >>> 0;
            const fOff = funcsCell.value >>> 0;
            const sOff = sitesCell.value >>> 0;
            if (dOff + 4 <= memory.buffer.byteLength) {
              const depth = Math.min(dv.getUint32(dOff, true), 512);
              for (let slot = depth - 1; slot >= 0; slot--) {
                const fid = fOff + slot * 4 + 4 <= memory.buffer.byteLength ? dv.getUint32(fOff + slot * 4, true) : 0;
                const csite =
                  slot + 1 < depth && sOff + slot * 4 + 4 <= memory.buffer.byteLength
                    ? dv.getUint32(sOff + slot * 4, true)
                    : TRAP_SITE_NONE;
                callStack.push([fid, csite]);
              }
            }
          }
          const formatted = formatTrapReport(code, siteId, val0, val1, callStack, traps);
          const loc = formatted.site?.file
            ? `${formatted.site.file}:${formatted.site.line}:${formatted.site.col}`
            : name;
          trap = new SlimeTrapError(code, formatted.detail, loc, {
            ...formatted,
            siteId,
            val0,
            val1,
          });
        } else {
          trap = new SlimeTrapError(code, "", name);
        }
        trap.cause = error;
        throw trap;
      }
    }
    throw error;
  }
}

const textDecoder = new TextDecoder("utf-8");
const textEncoder = new TextEncoder();

function isPowerOfTwo(n) {
  if (!Number.isSafeInteger(n) || n <= 0) return false;
  let x = n;
  while (x % 2 === 0) x /= 2;
  return x === 1;
}

function validateAlign(align) {
  if (align === 1) return 1;
  if (align > 0x80000000 || !isPowerOfTwo(align)) {
    throw new SlimeTrapError(SLIME_TRAP.ALIGNMENT, `invalid alignment ${align} (must be power of two)`);
  }
  return align;
}

/**
 * Align `value` up to a power-of-two `align` using exact safe-integer math
 * (avoids signed 32-bit truncation for offsets >= 0x80000000).
 */
export function alignUp(value, align = 8) {
  if (!Number.isSafeInteger(value) || value < 0) {
    throw new SlimeTrapError(SLIME_TRAP.OOM, `invalid alignment input offset ${value}`);
  }
  const effAlign = validateAlign(align);
  if (effAlign <= 1) return value;
  const rem = value % effAlign;
  const aligned = rem === 0 ? value : value + (effAlign - rem);
  if (!Number.isSafeInteger(aligned)) {
    throw new SlimeTrapError(SLIME_TRAP.OOM, `alignment overflow for ${value} (align ${effAlign})`);
  }
  return aligned;
}

/**
 * Measure raw and gzipped byte sizes of a `.wasm` binary.
 * Uses `node:zlib` in Node.js and `CompressionStream("gzip")` in browsers.
 */
export async function measureWasmBytes(bytes, level = 9) {
  const raw = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  let gzipBytes = null;

  if (typeof process !== "undefined" && process.versions?.node) {
    const { gzipSync } = await import("node:zlib");
    gzipBytes = gzipSync(raw, { level }).byteLength;
  } else if (typeof CompressionStream === "function") {
    const stream = new Blob([raw]).stream().pipeThrough(new CompressionStream("gzip"));
    const buf = await new Response(stream).arrayBuffer();
    gzipBytes = buf.byteLength;
  }

  return {
    rawBytes: raw.byteLength,
    gzipBytes,
    rawKb: raw.byteLength / 1024,
    gzipKb: gzipBytes === null ? null : gzipBytes / 1024,
  };
}

/**
 * Read a WebAssembly Global or numeric export value as a JS number.
 */
function readExportNumber(val) {
  if (typeof val === "number") return val;
  if (typeof val === "bigint") return Number(val);
  if (val && typeof val.value === "number") return val.value;
  if (val && typeof val.value === "bigint") return Number(val.value);
  return undefined;
}

/**
 * Host-side bump/slab allocator backed by a module's exported linear memory.
 * If the `.wasm` module exports `__slime_bump_alloc` / `__slime_bump_reset`
 * those are delegated to directly; otherwise this manages the region starting
 * at `__slime_heap_base` / `__heap_base` (or end of initial static pages).
 */
export class SlimeLinearMemory {
  #liveSlabs = new Map();
  #freeLists = new Map();
  #lastBuffer = null;
  #generation = 0;
  #u8 = null;
  #i32 = null;
  #u32 = null;
  #f32 = null;
  #f64 = null;
  #view = null;

  /**
   * @param {WebAssembly.Memory} memory
   * @param {Record<string, unknown>} exports
   * @param {{ initialHeapOffset?: number, growable?: boolean }} [options]
   */
  constructor(memory, exports = {}, options = {}) {
    this.memory = memory;
    this.exports = exports;
    this.growable = options.growable ?? true;
    this.#lastBuffer = memory.buffer;

    const heapBase =
      readExportNumber(options.initialHeapOffset) ??
      readExportNumber(exports.__slime_heap_base) ??
      readExportNumber(exports.__heap_base) ??
      memory.buffer.byteLength;

    this.heapBase = alignUp(heapBase, 16);
    this.bumpCursor = this.heapBase;
    this.highWater = this.heapBase;
  }

  #syncBuffer() {
    const current = this.memory.buffer;
    if (this.#lastBuffer !== current) {
      this.#lastBuffer = current;
      this.#generation += 1;
      this.#u8 = null;
      this.#i32 = null;
      this.#u32 = null;
      this.#f32 = null;
      this.#f64 = null;
      this.#view = null;
    }
    return current;
  }

  /** Monotonic counter incremented whenever `memory.grow` replaces the backing `ArrayBuffer`. */
  get generation() {
    this.#syncBuffer();
    return this.#generation;
  }

  get buffer() {
    return this.#syncBuffer();
  }

  get byteLength() {
    return this.#syncBuffer().byteLength;
  }

  get u8() {
    const buf = this.#syncBuffer();
    if (!this.#u8) this.#u8 = new Uint8Array(buf);
    return this.#u8;
  }

  get i32() {
    const buf = this.#syncBuffer();
    if (!this.#i32) this.#i32 = new Int32Array(buf);
    return this.#i32;
  }

  get u32() {
    const buf = this.#syncBuffer();
    if (!this.#u32) this.#u32 = new Uint32Array(buf);
    return this.#u32;
  }

  get f32() {
    const buf = this.#syncBuffer();
    if (!this.#f32) this.#f32 = new Float32Array(buf);
    return this.#f32;
  }

  get f64() {
    const buf = this.#syncBuffer();
    if (!this.#f64) this.#f64 = new Float64Array(buf);
    return this.#f64;
  }

  get view() {
    const buf = this.#syncBuffer();
    if (!this.#view) this.#view = new DataView(buf);
    return this.#view;
  }

  /** Explicitly grow linear memory by `pages` 64 KiB pages and invalidate cached views. */
  grow(pages) {
    if (!Number.isSafeInteger(pages) || pages < 0) {
      throw new SlimeTrapError(SLIME_TRAP.OOM, `invalid grow page count ${pages}`);
    }
    if (pages === 0) return this.byteLength / 65536;
    if (!this.growable) {
      throw new SlimeTrapError(SLIME_TRAP.OOM, "linear memory growth disabled");
    }
    const prev = this.memory.grow(pages);
    this.#syncBuffer();
    return prev;
  }

  ensureCapacity(endOffset) {
    const current = this.#syncBuffer().byteLength;
    if (endOffset <= current) return;
    if (!this.growable) {
      throw new SlimeTrapError(SLIME_TRAP.OOM, `linear memory limit ${current} < ${endOffset}`);
    }
    const pageSize = 65536;
    const neededPages = Math.ceil((endOffset - current) / pageSize);
    const prev = this.memory.grow(neededPages);
    if (prev < 0) {
      throw new SlimeTrapError(SLIME_TRAP.OOM, `failed to grow memory by ${neededPages} pages`);
    }
    this.#syncBuffer();
  }

  /**
   * Allocate `size` bytes aligned to `align` (power of two).
   * Delegates to wasm export `__slime_bump_alloc(size, align)` when present.
   */
  alloc(size, align = 8) {
    if (!Number.isSafeInteger(size) || size < 0 || size > 0xffffffff) {
      throw new SlimeTrapError(SLIME_TRAP.OOM, `invalid allocation size ${size}`);
    }
    const effAlign = validateAlign(align);
    if (typeof this.exports.__slime_bump_alloc === "function") {
      const ptr = invoke(this.exports, this.memory, "__slime_bump_alloc", [size, effAlign]) >>> 0;
      if (ptr === 0 && size > 0) {
        throw new SlimeTrapError(SLIME_TRAP.OOM, `module bump alloc returned null for ${size} bytes`);
      }
      this.checkRange(ptr, size);
      if (ptr % effAlign !== 0) throw new SlimeTrapError(SLIME_TRAP.ALIGNMENT);
      this.highWater = Math.max(this.highWater, ptr + size);
      return ptr;
    }
    const start = alignUp(this.bumpCursor, effAlign);
    const end = start + size;
    if (!Number.isSafeInteger(end)) {
      throw new SlimeTrapError(SLIME_TRAP.OOM, `allocation overflow for ${size} bytes`);
    }
    this.ensureCapacity(end);
    this.bumpCursor = end;
    if (end > this.highWater) this.highWater = end;
    return start;
  }

  /**
   * Reset the bump allocator back to `mark` (defaults to `heapBase`).
   */
  reset(mark = this.heapBase) {
    if (this.#liveSlabs.size) {
      throw new SlimeTrapError(SLIME_TRAP.BOUNDS, "cannot reset with live slabs");
    }
    if (typeof this.exports.__slime_bump_reset === "function") {
      this.#freeLists.clear();
      this.exports.__slime_bump_reset(mark);
      return;
    }
    if (typeof this.exports.__slime_bump_alloc === "function") {
      throw new SlimeTrapError(SLIME_TRAP.BOUNDS, "shared heap cannot be reset by the host");
    }
    if (!Number.isSafeInteger(mark) || mark < this.heapBase || mark > this.bumpCursor) {
      throw new SlimeTrapError(SLIME_TRAP.BOUNDS, `invalid bump reset mark ${mark}`);
    }
    this.#freeLists.clear();
    this.bumpCursor = mark;
  }

  #slabSizeClass(size, align) {
    if (!Number.isSafeInteger(size) || size < 0 || size > 0xffffffff) {
      throw new SlimeTrapError(SLIME_TRAP.OOM, `invalid slab allocation size ${size}`);
    }
    const effAlign = validateAlign(align);
    const MAX_WASM_MEM = 0x100000000; // 4 GiB wasm32 linear memory ceiling
    let sizeClass = Math.max(8, effAlign);
    if (size > MAX_WASM_MEM || sizeClass > MAX_WASM_MEM) {
      throw new SlimeTrapError(SLIME_TRAP.OOM, `slab size ${size} exceeds wasm32 address space`);
    }
    while (sizeClass < size) {
      sizeClass *= 2;
      if (sizeClass > MAX_WASM_MEM) {
        throw new SlimeTrapError(SLIME_TRAP.OOM, `slab size class overflow for ${size}`);
      }
    }
    return sizeClass;
  }

  /**
   * Allocate a fixed-size slab block (rounded up to power-of-two >= 8 bytes).
   * Useful for host-staged scratch buffers reused across frames.
   */
  slabAlloc(size, align = 8) {
    const effAlign = validateAlign(align);
    if (!Number.isSafeInteger(size) || size < 0 || size > 0xffffffff) {
      throw new SlimeTrapError(SLIME_TRAP.OOM, `invalid slab allocation size ${size}`);
    }
    if (typeof this.exports.__slime_slab_alloc === "function") {
      const ptr = Number(this.exports.__slime_slab_alloc(size, effAlign));
      if (ptr === 0 && size > 0) {
        throw new SlimeTrapError(SLIME_TRAP.OOM, `module slab alloc returned null for ${size} bytes`);
      }
      return ptr;
    }
    const sizeClass = this.#slabSizeClass(size, effAlign);
    const alignment = Math.max(8, effAlign);
    const key = `${sizeClass}/${alignment}`;
    const ptr = this.#freeLists.get(key)?.pop() ?? this.alloc(sizeClass, alignment);
    this.#liveSlabs.set(ptr, key);
    return ptr;
  }

  /**
   * Return a block allocated with `slabAlloc` back to its size-class freelist.
   * When delegated to a wasm module export, calls `__slime_slab_free(ptr, size)`
   * (matching the 2-argument `slime_free(ptr, size)` contract in `slime_rt.h`).
   */
  slabFree(ptr, size, align = 8) {
    if (ptr === 0) return;
    if (!Number.isSafeInteger(size) || size < 0 || size > 0xffffffff) {
      throw new SlimeTrapError(SLIME_TRAP.OOM, `invalid slab free size ${size}`);
    }
    if (typeof this.exports.__slime_slab_free === "function") {
      this.exports.__slime_slab_free(ptr, size);
      return;
    }
    const sizeClass = this.#slabSizeClass(size, align);
    const key = `${sizeClass}/${Math.max(8, align)}`;
    if (this.#liveSlabs.get(ptr) !== key) {
      throw new SlimeTrapError(SLIME_TRAP.BOUNDS, "invalid slab free");
    }
    this.#liveSlabs.delete(ptr);
    let list = this.#freeLists.get(key);
    if (!list) {
      list = [];
      this.#freeLists.set(key, list);
    }
    list.push(ptr);
  }

  checkRange(offset, byteLength) {
    if (
      !Number.isSafeInteger(offset) ||
      !Number.isSafeInteger(byteLength) ||
      offset < 0 ||
      byteLength < 0 ||
      offset + byteLength > this.memory.buffer.byteLength
    ) {
      throw new SlimeTrapError(
        SLIME_TRAP.BOUNDS,
        `memory access [${offset}, ${offset + byteLength}) out of bounds (${this.memory.buffer.byteLength})`
      );
    }
  }

  readBytes(offset, length) {
    this.checkRange(offset, length);
    return new Uint8Array(this.memory.buffer, offset, length).slice();
  }

  writeBytes(offset, data) {
    if (ArrayBuffer.isView(data) && data.buffer.detached) {
      throw new TypeError("writeBytes source buffer is detached");
    }
    const src = data instanceof Uint8Array ? data : new Uint8Array(data);
    this.checkRange(offset, src.byteLength);
    new Uint8Array(this.memory.buffer, offset, src.byteLength).set(src);
    return src.byteLength;
  }

  readUtf8(offset, length) {
    this.checkRange(offset, length);
    return textDecoder.decode(new Uint8Array(this.memory.buffer, offset, length));
  }

  readCString(offset, maxLen = 4096) {
    const bytes = new Uint8Array(this.memory.buffer);
    if (offset < 0 || offset >= bytes.length) {
      throw new SlimeTrapError(SLIME_TRAP.BOUNDS, `cstr offset ${offset} out of bounds`);
    }
    const endLimit = Math.min(bytes.length, offset + maxLen);
    let end = offset;
    while (end < endLimit && bytes[end] !== 0) end++;
    return textDecoder.decode(bytes.subarray(offset, end));
  }

  writeUtf8(str, { nullTerminate = false, align = 1 } = {}) {
    const encoded = textEncoder.encode(str);
    const total = encoded.byteLength + (nullTerminate ? 1 : 0);
    const ptr = this.alloc(total, align);
    const dst = new Uint8Array(this.memory.buffer, ptr, total);
    dst.set(encoded);
    if (nullTerminate) dst[encoded.byteLength] = 0;
    return { ptr, len: encoded.byteLength, byteLength: total };
  }

  /**
   * Read typed elements from linear memory as a copied JS array.
   * Supported types: `u8`, `i8`, `u16`, `i16`, `u32`, `i32`, `f32`, `f64`, `i64`, `u64`.
   */
  readTyped(offset, count, type = "u8") {
    const dv = this.view;
    const out = new Array(count);
    switch (type) {
      case "u8":
        this.checkRange(offset, count);
        for (let i = 0; i < count; i++) out[i] = dv.getUint8(offset + i);
        return out;
      case "i8":
        this.checkRange(offset, count);
        for (let i = 0; i < count; i++) out[i] = dv.getInt8(offset + i);
        return out;
      case "u16":
        this.checkRange(offset, count * 2);
        for (let i = 0; i < count; i++) out[i] = dv.getUint16(offset + i * 2, true);
        return out;
      case "i16":
        this.checkRange(offset, count * 2);
        for (let i = 0; i < count; i++) out[i] = dv.getInt16(offset + i * 2, true);
        return out;
      case "u32":
        this.checkRange(offset, count * 4);
        for (let i = 0; i < count; i++) out[i] = dv.getUint32(offset + i * 4, true);
        return out;
      case "i32":
        this.checkRange(offset, count * 4);
        for (let i = 0; i < count; i++) out[i] = dv.getInt32(offset + i * 4, true);
        return out;
      case "f32":
        this.checkRange(offset, count * 4);
        for (let i = 0; i < count; i++) out[i] = dv.getFloat32(offset + i * 4, true);
        return out;
      case "f64":
        this.checkRange(offset, count * 8);
        for (let i = 0; i < count; i++) out[i] = dv.getFloat64(offset + i * 8, true);
        return out;
      case "i64":
        this.checkRange(offset, count * 8);
        for (let i = 0; i < count; i++) out[i] = dv.getBigInt64(offset + i * 8, true);
        return out;
      case "u64":
        this.checkRange(offset, count * 8);
        for (let i = 0; i < count; i++) out[i] = dv.getBigUint64(offset + i * 8, true);
        return out;
      default:
        throw new Error(`Unsupported memory read type: ${type}`);
    }
  }

  /**
   * Zero-copy typed-array view into a SoA column slice in linear memory.
   * Note: views become detached after `memory.grow()`.
   */
  columnView(offset, count, type = "f32") {
    const buf = this.#syncBuffer();
    const checkAlign = (align) => {
      if (offset % align !== 0) {
        throw new SlimeTrapError(
          SLIME_TRAP.ALIGNMENT,
          `columnView(${type}) offset ${offset} is not ${align}-byte aligned`
        );
      }
    };
    switch (type) {
      case "u8":
        this.checkRange(offset, count);
        return new Uint8Array(buf, offset, count);
      case "i8":
        this.checkRange(offset, count);
        return new Int8Array(buf, offset, count);
      case "u16":
        checkAlign(2);
        this.checkRange(offset, count * 2);
        return new Uint16Array(buf, offset, count);
      case "i16":
        checkAlign(2);
        this.checkRange(offset, count * 2);
        return new Int16Array(buf, offset, count);
      case "i32":
        checkAlign(4);
        this.checkRange(offset, count * 4);
        return new Int32Array(buf, offset, count);
      case "u32":
        checkAlign(4);
        this.checkRange(offset, count * 4);
        return new Uint32Array(buf, offset, count);
      case "f32":
        checkAlign(4);
        this.checkRange(offset, count * 4);
        return new Float32Array(buf, offset, count);
      case "f64":
        checkAlign(8);
        this.checkRange(offset, count * 8);
        return new Float64Array(buf, offset, count);
      case "i64":
        checkAlign(8);
        this.checkRange(offset, count * 8);
        return new BigInt64Array(buf, offset, count);
      case "u64":
        checkAlign(8);
        this.checkRange(offset, count * 8);
        return new BigUint64Array(buf, offset, count);
      default:
        throw new Error(`Unsupported columnView type: ${type}`);
    }
  }

  /**
   * Auto-refreshing typed-array view handle that transparently rebuilds its
   * backing view whenever `memory.grow` replaces `memory.buffer`.
   */
  liveView(offset, count, type = "f32") {
    let cached = this.columnView(offset, count, type);
    let gen = this.#generation;
    const self = this;
    const refresh = () => {
      const currentGen = self.generation;
      if (currentGen !== gen || cached.buffer.detached) {
        cached = self.columnView(offset, count, type);
        gen = currentGen;
      }
      return cached;
    };
    return {
      offset,
      count,
      type,
      get generation() {
        refresh();
        return gen;
      },
      get isDetached() {
        return cached.buffer.detached === true;
      },
      get byteOffset() {
        return refresh().byteOffset;
      },
      get view() {
        return refresh();
      },
      get length() {
        return count;
      },
      get byteLength() {
        return refresh().byteLength;
      },
      read(index) {
        return refresh()[index];
      },
      write(index, value) {
        refresh()[index] = value;
      },
      subarray(start, end) {
        return refresh().subarray(start, end);
      },
      snapshot() {
        return refresh().slice();
      },
      toArray() {
        return Array.from(refresh());
      },
    };
  }
}

/**
 * Create the minimal freestanding `slime` import namespace expected by
 * Slime WebAssembly modules that opt into traps, logging, or timing.
 */
export function createSlimeImports(getMemory, options = {}) {
  const onLog = options.onLog ?? ((msg) => console.log(msg));
  let printBuf = "";
  const onPrint =
    options.onPrint ??
    ((chunk) => {
      if (typeof process !== "undefined" && process.stdout?.write) {
        process.stdout.write(chunk);
        return;
      }
      printBuf += chunk;
      let nl = printBuf.indexOf("\n");
      while (nl !== -1) {
        console.log(printBuf.slice(0, nl));
        printBuf = printBuf.slice(nl + 1);
        nl = printBuf.indexOf("\n");
      }
    });
  const onTrap =
    options.onTrap ??
    ((err) => {
      throw err;
    });
  const nowFn =
    options.now ??
    (() => (typeof performance !== "undefined" ? performance.now() : Date.now()));

  const readMsg = (ptr, len) => {
    const mem = getMemory();
    if (!mem) return "";
    if (!Number.isSafeInteger(len) || len < 0) {
      throw new SlimeTrapError(SLIME_TRAP.BOUNDS, `invalid message length ${len}`);
    }
    if (len === 0) return "";
    return mem.readUtf8(ptr >>> 0, len);
  };

  const slime = {
    trap(code) {
      onTrap(new SlimeTrapError(code | 0));
    },
    panic(code, ptr, len) {
      const msg = readMsg(ptr, len);
      onTrap(new SlimeTrapError(code | 0, msg));
    },
    assert_fail(ptr, len, line) {
      const msg = readMsg(ptr, len);
      onTrap(new SlimeTrapError(SLIME_TRAP.ASSERT, msg, line ? `line ${line}` : ""));
    },
    abort() {
      onTrap(new SlimeTrapError(SLIME_TRAP.PANIC, "abort"));
    },
    log_utf8(ptr, len) {
      onLog(readMsg(ptr, len));
    },
    log_i32(value) {
      onLog(String(value | 0));
    },
    log_f32(value) {
      onLog(String(value));
    },
    log_f64(value) {
      onLog(String(value));
    },
    now_ms() {
      return nowFn();
    },
    ...(options.extraSlimeImports ?? {}),
  };

  return {
    slime,
    env: {
      __slime_trap: slime.trap,
      __slime_panic: slime.panic,
      __slime_print_str(ptr, len) {
        onPrint(readMsg(ptr, len));
      },
      abort: slime.abort,
      ...(options.extraEnvImports ?? {}),
    },
    ...(options.extraImports ?? {}),
  };
}

/**
 * Bootstrap a Canvas + WebGPU context and register shader/render hooks.
 * Safely degrades with structured diagnostics when running headless (e.g. Node).
 */
export async function bootstrapWebGPU(canvas, options = {}) {
  const result = {
    canvas: canvas ?? null,
    context: null,
    adapter: null,
    device: null,
    format: null,
    shaders: new Map(),
    supported: false,
    reason: null,
  };

  if (typeof navigator === "undefined" || !navigator.gpu) {
    result.reason = "WebGPU unavailable in current environment";
    return result;
  }

  const adapter = await navigator.gpu.requestAdapter(options.adapterOptions);
  if (!adapter) {
    result.reason = "No WebGPU adapter found";
    return result;
  }

  const device = await adapter.requestDevice(options.deviceDescriptor);
  if (options.onUncapturedError) {
    device.addEventListener("uncapturederror", options.onUncapturedError);
  }

  result.adapter = adapter;
  result.device = device;
  result.supported = true;

  if (canvas && typeof canvas.getContext === "function") {
    const context = canvas.getContext("webgpu");
    if (context) {
      const format = options.format ?? navigator.gpu.getPreferredCanvasFormat();
      context.configure({
        device,
        format,
        alphaMode: options.alphaMode ?? "opaque",
      });
      result.context = context;
      result.format = format;
    }
  }

  /**
   * Register and compile a WGSL shader module emitted by Slime/Naga.
   */
  result.registerShader = (label, wgslSource) => {
    const shaderModule = device.createShaderModule({ label, code: wgslSource });
    result.shaders.set(label, shaderModule);
    return shaderModule;
  };

  /**
   * Upload a linear-memory SoA column range into a GPU buffer.
   */
  result.uploadColumn = (gpuBuffer, dstOffset, mem, srcOffset, byteLength) => {
    mem.checkRange(srcOffset, byteLength);
    device.queue.writeBuffer(gpuBuffer, dstOffset, mem.buffer, srcOffset, byteLength);
  };

  return result;
}

/**
 * Instantiate a Slime `.wasm` module from bytes, ArrayBuffer, or Response.
 */
export async function loadSlimeWasm(source, options = {}) {
  const loadMode = options.loadMode ?? "auto";
  if (!["auto", "streaming", "buffered"].includes(loadMode)) {
    throw new RangeError("Expected loadMode auto, streaming or buffered");
  }
  const maxBytes = options.maxDownloadBytes ?? Number.MAX_SAFE_INTEGER;
  if (!Number.isSafeInteger(maxBytes) || maxBytes < 0) {
    throw new RangeError("Expected nonnegative safe integer maxDownloadBytes");
  }
  const checkBytes = (n) => {
    if (n > maxBytes) {
      throw Object.assign(
        new RangeError(`Wasm download ${n} exceeds limit ${maxBytes}`),
        { code: "SLIME_COMPUTE_BUDGET", resource: "Wasm download", requiredBytes: n, limitBytes: maxBytes }
      );
    }
  };
  const startMs = typeof performance !== "undefined" ? performance.now() : Date.now();
  let rawBytes = null;
  let module = null;
  let downloadBytes = 0;
  let transferMode = "memory";
  let streaming = false;
  if (source instanceof WebAssembly.Module) {
    if (loadMode === "streaming") {
      throw new Error("Streaming Wasm compilation requires an HTTP(S) application/wasm Response");
    }
    module = source;
    transferMode = "module";
  } else if (source instanceof Uint8Array) {
    if (loadMode === "streaming") {
      throw new Error("Streaming Wasm compilation requires an HTTP(S) application/wasm Response");
    }
    if (source.buffer.detached) throw new TypeError("Wasm source buffer is detached");
    rawBytes = source;
    downloadBytes = rawBytes.byteLength;
    checkBytes(downloadBytes);
  } else if (source instanceof ArrayBuffer) {
    if (loadMode === "streaming") {
      throw new Error("Streaming Wasm compilation requires an HTTP(S) application/wasm Response");
    }
    if (source.detached) throw new TypeError("Wasm source buffer is detached");
    rawBytes = new Uint8Array(source);
    downloadBytes = rawBytes.byteLength;
    checkBytes(downloadBytes);
  } else if (typeof Response !== "undefined" && source instanceof Response) {
    if (!source.ok) throw new Error(`Wasm download returned ${source.status}`);
    const ct = String(source.headers?.get?.("content-type") ?? "").toLowerCase().split(";")[0].trim();
    const canStream =
      loadMode !== "buffered" &&
      Boolean(source.body) &&
      typeof WebAssembly.compileStreaming === "function" &&
      !String(source.url ?? "").startsWith("file:") &&
      ct === "application/wasm";
    if (canStream) {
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
      rawBytes = new Uint8Array(await source.arrayBuffer());
      downloadBytes = rawBytes.byteLength;
      checkBytes(downloadBytes);
      transferMode = "buffered";
    }
  } else {
    throw new TypeError("loadSlimeWasm expects Uint8Array, ArrayBuffer, Response, or Module");
  }

  /** @type {SlimeLinearMemory | null} */
  let memoryHelper = null;
  const externalMemory = options.memory ?? null;

  const imports = createSlimeImports(() => memoryHelper, options);
  if (externalMemory) {
    imports.env.memory = externalMemory;
  }

  if (!module) module = await WebAssembly.compile(rawBytes);
  const compileMs = (typeof performance !== "undefined" ? performance.now() : Date.now()) - startMs;
  const loadStats = Object.freeze({ downloadBytes, transferMode, streaming, compileMs });
  // Only supply imports declared by the module so standalone modules link cleanly.
  const requiredImports = WebAssembly.Module.imports(module);
  const filteredImports = {};
  for (const imp of requiredImports) {
    const ns = imports[imp.module];
    if (!ns || !(imp.name in ns)) {
      if (imp.kind === "memory" && imp.module === "env" && imp.name === "memory") {
        const mem = new WebAssembly.Memory({
          initial: options.initialPages ?? 1,
          maximum: options.maximumPages,
        });
        imports.env.memory = mem;
      } else {
        continue;
      }
    }
    if (!filteredImports[imp.module]) filteredImports[imp.module] = {};
    filteredImports[imp.module][imp.name] = imports[imp.module][imp.name];
  }

  const instance = await WebAssembly.instantiate(module, filteredImports);
  const exports = instance.exports;
  const wasmMemory =
    exports.memory instanceof WebAssembly.Memory
      ? exports.memory
      : externalMemory ?? imports.env.memory ?? null;

  if (wasmMemory) {
    memoryHelper = new SlimeLinearMemory(wasmMemory, exports, {
      initialHeapOffset: options.initialHeapOffset,
      growable: options.growable ?? true,
    });
  }

  const exportList = Object.entries(exports).map(([name, val]) => ({
    name,
    kind:
      typeof val === "function"
        ? "function"
        : val instanceof WebAssembly.Memory
          ? "memory"
          : val instanceof WebAssembly.Table
            ? "table"
            : val instanceof WebAssembly.Global
              ? "global"
              : typeof val,
  }));

  const traps = options.traps ?? null;
  return {
    module,
    instance,
    exports,
    memory: memoryHelper,
    rawBytes,
    traps,
    loadStats,
    listExports: () => exportList,
    measure: (level = 9) => {
      if (!rawBytes) {
        return Promise.resolve({
          rawBytes: downloadBytes,
          gzipBytes: null,
          rawKb: downloadBytes / 1024,
          gzipKb: null,
        });
      }
      return measureWasmBytes(rawBytes, level);
    },
    call(name, ...args) {
      return invoke(exports, wasmMemory, name, args, traps);
    },
    callIsolated(name, args = [], opts = {}) {
      const taskId = opts.taskId ?? 0;
      const cleanups = opts.cleanups ?? [];
      const heldLocks = opts.heldLocks ?? [];
      const spGlobal = exports.__stack_pointer;
      const savedSp = spGlobal instanceof WebAssembly.Global && spGlobal.mutable ? spGlobal.value : null;
      const depthGlobal = exports.__slime_frame_depth;
      const savedDepth =
        wasmMemory &&
        depthGlobal instanceof WebAssembly.Global &&
        (depthGlobal.value >>> 0) + 4 <= wasmMemory.buffer.byteLength
          ? new DataView(wasmMemory.buffer).getUint32(depthGlobal.value >>> 0, true)
          : 0;
      const resetState = () => {
        if (savedSp !== null) spGlobal.value = savedSp;
        if (wasmMemory) {
          const dv = new DataView(wasmMemory.buffer);
          const tc = exports.__slime_trap_code;
          if (tc instanceof WebAssembly.Global && (tc.value >>> 0) + 4 <= wasmMemory.buffer.byteLength) {
            dv.setUint32(tc.value >>> 0, 0, true);
          }
          const sc = exports.__slime_trap_site_id;
          if (sc instanceof WebAssembly.Global && (sc.value >>> 0) + 4 <= wasmMemory.buffer.byteLength) {
            dv.setUint32(sc.value >>> 0, TRAP_SITE_NONE, true);
          }
          if (
            depthGlobal instanceof WebAssembly.Global &&
            (depthGlobal.value >>> 0) + 4 <= wasmMemory.buffer.byteLength
          ) {
            dv.setUint32(depthGlobal.value >>> 0, savedDepth, true);
          }
        }
      };
      const toErr = (e) => ({
        taskId,
        code: e instanceof SlimeTrapError ? e.code : 5,
        trapKind: e instanceof SlimeTrapError ? e.trapKind : "PANIC",
        file: e instanceof SlimeTrapError ? e.file : "",
        line: e instanceof SlimeTrapError ? e.line : 0,
        col: e instanceof SlimeTrapError ? e.col : 0,
        function: e instanceof SlimeTrapError ? e.function : name,
        detail: e instanceof SlimeTrapError ? e.detail : String(e?.message ?? e),
        stackFrames: e instanceof SlimeTrapError ? e.stackFrames : [],
      });

      let value;
      let primary = null;
      try {
        value = invoke(exports, wasmMemory, name, args, traps);
      } catch (e) {
        resetState();
        primary = toErr(e);
      }

      let cleanupRan = 0;
      let cleanupTrap = null;
      for (let i = cleanups.length - 1; i >= 0; i--) {
        cleanupRan += 1;
        const c = cleanups[i];
        try {
          if (typeof c === "function") c();
          else invoke(exports, wasmMemory, c.name, c.args ?? [], traps);
        } catch (ce) {
          resetState();
          if (!cleanupTrap) {
            cleanupTrap = { ...toErr(ce), remainingCleanupsRan: i };
          }
          if (!primary) primary = toErr(ce);
        }
      }

      const poisonedLocks = [];
      if (primary) {
        for (let i = heldLocks.length - 1; i >= 0; i--) {
          const lk = heldLocks[i];
          const lockId = typeof lk === "number" ? lk : lk.id;
          poisonedLocks.push(lockId);
          if (
            lk &&
            typeof lk === "object" &&
            (typeof lk.ptr === "number" || typeof lk.ptr === "bigint") &&
            wasmMemory
          ) {
            const validPtr =
              typeof lk.ptr === "bigint"
                ? lk.ptr > 0n && lk.ptr <= 0xffffffffn
                : Number.isSafeInteger(lk.ptr) && lk.ptr > 0 && lk.ptr <= 0xffffffff;
            if (validPtr) {
              const off = Number(lk.ptr);
              if (off + 32 <= wasmMemory.buffer.byteLength) {
                const dv = new DataView(wasmMemory.buffer);
                dv.setBigUint64(off + 8, 0n, true);
                dv.setBigUint64(off + 16, BigInt(primary.code || 5), true);
                const meta = (BigInt(taskId >>> 0) << 32n) | BigInt(primary.line >>> 0);
                dv.setBigUint64(off + 24, meta, true);
              }
            }
          }
          if (opts.onPoisonLock) opts.onPoisonLock(lockId, primary);
        }
        return {
          ok: false,
          error: { ...primary, cleanupRan, cleanupTrap, poisonedLocks },
        };
      }
      return { ok: true, value, cleanupRan };
    },
    /**
     * Attach Canvas/WebGPU bootstrap hooks and start a requestAnimationFrame loop.
     */
    async mountWebGPU(canvas, gpuOptions = {}) {
      const gpu = await bootstrapWebGPU(canvas, gpuOptions);
      let rafId = 0;
      let running = false;
      let tick = 0;

      const stepName = gpuOptions.stepExport ?? "slime_step";
      const renderName = gpuOptions.renderExport ?? "slime_render";
      const stepFn = typeof exports[stepName] === "function" ? exports[stepName] : null;
      const renderFn = typeof exports[renderName] === "function" ? exports[renderName] : null;

      const frame = (ts) => {
        if (!running) return;
        if (stepFn) invoke(exports, wasmMemory, stepName, [tick, ts], traps);
        if (renderFn) invoke(exports, wasmMemory, renderName, [tick, ts], traps);
        if (gpuOptions.onFrame) gpuOptions.onFrame({ tick, ts, gpu, host: this });
        tick += 1;
        if (typeof requestAnimationFrame === "function") {
          rafId = requestAnimationFrame(frame);
        }
      };

      return {
        gpu,
        start() {
          if (running) return;
          running = true;
          if (typeof requestAnimationFrame === "function") {
            rafId = requestAnimationFrame(frame);
          }
        },
        stop() {
          running = false;
          if (rafId && typeof cancelAnimationFrame === "function") {
            cancelAnimationFrame(rafId);
          }
        },
      };
    },
  };
}
