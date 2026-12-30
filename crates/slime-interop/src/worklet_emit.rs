//! Zero-allocation WebAudio `AudioWorkletProcessor` ES module and TypeScript
//! declaration emitters backed by a lock-free `SharedArrayBuffer` SPSC event ring.

use std::fmt::Write as _;

use crate::abi::{to_pascal_case, AbiError, AbiType, ExportModule};
use crate::audio_abi::{
    AudioContract, AudioParamKind, AudioStructLayout, DSP_CMD_ALL_NOTES_OFF, DSP_CMD_NOTE_OFF,
    DSP_CMD_NOTE_ON, DSP_CMD_SET_PARAM,
};
use crate::slime_wasm::{self, Passing};

/// Byte length of the cache-line-padded SPSC ring header (16 x `i32` control words).
pub const SPSC_HEADER_BYTES: usize = 64;

/// Generated artifacts for `slime build --lib --target web-worklet`.
#[derive(Debug, Clone)]
pub struct WorkletFiles {
    /// Self-contained ES module registering `AudioWorkletProcessor` (no `TextEncoder` dependency).
    pub processor_mjs: String,
    /// TypeScript declarations with exact byte-offset parity for `@copy` structs and SPSC ring API.
    pub declarations_dts: String,
}

/// Emits the zero-allocation `AudioWorkletProcessor` ES module and matching `.d.ts` declarations.
pub fn emit_worklet_cartridge(
    export: &ExportModule,
    contract: &AudioContract,
    passing: impl Fn(&str, usize) -> Passing,
) -> Result<WorkletFiles, AbiError> {
    let mut widened = export.clone();
    for s in &mut widened.structs {
        for f in &mut s.fields {
            slime_wasm::widen(&mut f.ty);
        }
    }
    for e in &mut widened.enums {
        for v in &mut e.variants {
            if let Some(t) = &mut v.payload {
                slime_wasm::widen(t);
            }
        }
    }
    for f in &mut widened.functions {
        slime_wasm::widen(&mut f.ret);
        for p in &mut f.params {
            slime_wasm::widen(&mut p.ty);
        }
    }

    let processor_mjs = emit_processor_mjs(&widened, contract, &passing);
    let declarations_dts = emit_worklet_dts(contract);
    Ok(WorkletFiles {
        processor_mjs,
        declarations_dts,
    })
}

fn emit_processor_mjs(
    export: &ExportModule,
    contract: &AudioContract,
    passing: &dyn Fn(&str, usize) -> Passing,
) -> String {
    let mod_pascal = to_pascal_case(&contract.module_name);
    let processor_name = format!("{}-processor", contract.module_name.replace('_', "-"));
    let state_size = align_up(contract.state.byte_size.max(4), 16);
    let params_size = align_up(contract.params_struct.byte_size.max(4), 16);
    let cmd_byte_size = contract.cmd.as_ref().map_or(16, |c| c.byte_size.max(4));
    let cmd_stride = align_up(cmd_byte_size, 8);
    let cmd_words = cmd_stride / 4;

    let params_mode = passing(&contract.process_fn, 1);
    let out_start = if contract.has_inputs { 5 } else { 3 };
    let in_left_mode = contract.has_inputs.then(|| passing(&contract.process_fn, 3));
    let in_right_mode = contract.has_inputs.then(|| passing(&contract.process_fn, 4));
    let left_mode = passing(&contract.process_fn, out_start);
    let right_mode = passing(&contract.process_fn, out_start + 1);

    let process_params_args = build_struct_args(
        export,
        &contract.params_struct.name,
        "this._paramsPtr",
        params_mode,
    );
    let in_args = if contract.has_inputs {
        let il = if in_left_mode == Some(Passing::Value) {
            "this._inLeftPtr, frames"
        } else {
            "this._inLeftDescPtr"
        };
        let ir = if in_right_mode == Some(Passing::Value) {
            "this._inRightPtr, frames"
        } else {
            "this._inRightDescPtr"
        };
        format!("{il}, {ir}, ")
    } else {
        String::new()
    };
    let left_arg = if left_mode == Passing::Value {
        "this._leftPtr, frames".to_owned()
    } else {
        "this._leftDescPtr".to_owned()
    };
    let right_arg = if right_mode == Passing::Value {
        "this._rightPtr, frames".to_owned()
    } else {
        "this._rightDescPtr".to_owned()
    };

    let event_call = if let (Some(ref ev_fn), Some(ref cmd)) = (&contract.event_fn, &contract.cmd) {
        let cmd_mode = passing(ev_fn, 1);
        let cmd_args = build_struct_args(export, &cmd.name, "this._cmdPtr", cmd_mode);
        format!("this._fnEvent(this._statePtr, {cmd_args}, this._sr);")
    } else {
        String::new()
    };

    let mut set_param_cases = String::new();
    for p in &contract.params {
        let idx_expr = match p.kind {
            AudioParamKind::F32 => format!("(this._paramsPtr + {}) >>> 2", p.byte_offset),
            AudioParamKind::F64 => format!("(this._paramsPtr + {}) >>> 3", p.byte_offset),
            AudioParamKind::I32 | AudioParamKind::U32 => {
                format!("(this._paramsPtr + {}) >>> 2", p.byte_offset)
            }
            AudioParamKind::Bool => format!("this._paramsPtr + {}", p.byte_offset),
        };
        let min_expr = if contract.has_min_params {
            read_param_expr("this._minParamsPtr", p)
        } else {
            format!("{}", p.kind.fallback_min())
        };
        let max_expr = if contract.has_max_params {
            read_param_expr("this._maxParamsPtr", p)
        } else {
            format!("{}", p.kind.fallback_max())
        };
        let write_stmt = match p.kind {
            AudioParamKind::F32 => format!("this._f32[{idx_expr}] = v;"),
            AudioParamKind::F64 => format!("this._f64[{idx_expr}] = v;"),
            AudioParamKind::I32 => format!("this._i32[{idx_expr}] = Math.trunc(v) | 0;"),
            AudioParamKind::U32 => format!("this._u32[{idx_expr}] = Math.trunc(v) >>> 0;"),
            AudioParamKind::Bool => format!("this._u8[{idx_expr}] = v >= 0.5 ? 1 : 0;"),
        };
        let _ = writeln!(
            set_param_cases,
            "      case {}:\n        if (v < {min_expr}) v = {min_expr};\n        else if (v > {max_expr}) v = {max_expr};\n        {write_stmt}\n        break;",
            p.id
        );
    }

    let (cmd_kind_off, cmd_key_off, cmd_vel_off) = detect_cmd_field_offsets(contract);
    let init_defaults_code = emit_init_params_calls(export, contract);
    let init_state_code = if contract.has_init {
        "    if (this._fnInit) this._fnInit(this._statePtr, this._sr);"
    } else {
        "    this._u8.fill(0, this._statePtr, this._statePtr + STATE_BYTES);"
    };

    let mut out = String::with_capacity(8192);
    let _ = writeln!(
        out,
        "// Generated by slime-interop (`--target web-worklet`) for `{}` — do not edit manually.",
        contract.module_name
    );
    let _ = writeln!(out, "// Self-contained zero-allocation AudioWorkletProcessor.");
    let _ = writeln!(out);
    let _ = writeln!(out, "export const PROCESSOR_NAME = \"{processor_name}\";");
    let _ = writeln!(out, "export const HAS_AUDIO_INPUTS = {};", contract.has_inputs);
    let _ = writeln!(out, "export const SPSC_HEADER_BYTES = {SPSC_HEADER_BYTES};");
    let _ = writeln!(out, "export const SPSC_MAGIC = 0x534C5247;");
    let _ = writeln!(out, "export const SPSC_VERSION = 1;");
    let _ = writeln!(out, "export const CTRL_MAGIC = 0;");
    let _ = writeln!(out, "export const CTRL_VERSION = 1;");
    let _ = writeln!(out, "export const CTRL_CAPACITY = 2;");
    let _ = writeln!(out, "export const CTRL_STRIDE = 3;");
    let _ = writeln!(out, "export const CTRL_HEAD = 4;");
    let _ = writeln!(out, "export const CTRL_TAIL = 8;");
    let _ = writeln!(out, "export const CTRL_DROPPED = 12;");
    let _ = writeln!(out, "export const CTRL_BLOCKS = 13;");
    let _ = writeln!(out, "export const CTRL_COMMANDS = 14;");
    let _ = writeln!(out, "export const CTRL_FAULT = 15;");
    let _ = writeln!(out, "export const DSP_CMD_KIND = Object.freeze({{ NOTE_ON: {DSP_CMD_NOTE_ON}, NOTE_OFF: {DSP_CMD_NOTE_OFF}, SET_PARAM: {DSP_CMD_SET_PARAM}, ALL_NOTES_OFF: {DSP_CMD_ALL_NOTES_OFF} }});");
    let _ = writeln!(out, "const STATE_BYTES = {state_size};");
    let _ = writeln!(out, "const PARAMS_BYTES = {params_size};");
    let _ = writeln!(out, "const CMD_STRIDE = {cmd_stride};");
    let _ = writeln!(out, "const CMD_WORDS = {cmd_words};");
    let _ = writeln!(out, "const DEFAULT_MAX_FRAMES = 256;");
    let _ = writeln!(out);
    for s in &contract.structs {
        emit_layout_const_js(&mut out, s);
    }
    let _ = writeln!(out, "export const AUDIO_PARAMS = Object.freeze([");
    for p in &contract.params {
        let _ = writeln!(
            out,
            "  Object.freeze({{ id: {}, name: \"{}\", type: \"{}\", offset: {}, size: {}, stepped: {} }}),",
            p.id,
            escape_js(&p.name),
            p.kind.as_str(),
            p.byte_offset,
            p.byte_size,
            p.kind.is_stepped()
        );
    }
    let _ = writeln!(out, "]);");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "const _BaseProcessor = typeof globalThis.AudioWorkletProcessor === \"function\" ? globalThis.AudioWorkletProcessor : class {{ constructor() {{ this.port = null; }} }};"
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "function _align16(n) {{ return (n + 15) & ~15; }}");
    let _ = writeln!(out);
    let _ = writeln!(out, "export class Slime{mod_pascal}Processor extends _BaseProcessor {{");
    let _ = writeln!(out, "  constructor(options) {{");
    let _ = writeln!(out, "    super(options);");
    let _ = writeln!(out, "    const po = options && options.processorOptions ? options.processorOptions : {{}};");
    let _ = writeln!(out, "    const wasmSource = po.wasmModule || po.wasmBytes;");
    let _ = writeln!(out, "    if (!wasmSource) throw new Error(\"Slime{mod_pascal}Processor requires processorOptions.wasmModule or wasmBytes\");");
    let _ = writeln!(out, "    const module = wasmSource instanceof WebAssembly.Module ? wasmSource : new WebAssembly.Module(wasmSource);");
    let _ = writeln!(out, "    this._ctrl = null;");
    let _ = writeln!(out, "    this._ringU32 = null;");
    let _ = writeln!(out, "    this._ringCap = 0;");
    let _ = writeln!(out, "    this._ringMask = 0;");
    let _ = writeln!(out, "    this._ringStrideWords = CMD_WORDS;");
    let _ = writeln!(out, "    if (po.ringBuffer !== undefined && po.ringBuffer !== null) {{");
    let _ = writeln!(out, "      if (!(po.ringBuffer instanceof SharedArrayBuffer) || po.ringBuffer.byteLength < SPSC_HEADER_BYTES) {{");
    let _ = writeln!(out, "        throw new RangeError(\"ringBuffer must be a SharedArrayBuffer of at least \" + SPSC_HEADER_BYTES + \" bytes\");");
    let _ = writeln!(out, "      }}");
    let _ = writeln!(out, "      const ctrl = new Int32Array(po.ringBuffer, 0, 16);");
    let _ = writeln!(out, "      const magic = Atomics.load(ctrl, CTRL_MAGIC);");
    let _ = writeln!(out, "      const version = Atomics.load(ctrl, CTRL_VERSION);");
    let _ = writeln!(out, "      const cap = Atomics.load(ctrl, CTRL_CAPACITY);");
    let _ = writeln!(out, "      const stride = Atomics.load(ctrl, CTRL_STRIDE);");
    let _ = writeln!(out, "      if (magic !== SPSC_MAGIC) throw new Error(\"Invalid SPSC ring magic: \" + magic);");
    let _ = writeln!(out, "      if (version !== SPSC_VERSION) throw new Error(\"Unsupported SPSC ring version: \" + version);");
    let _ = writeln!(out, "      if (cap <= 0 || (cap & (cap - 1)) !== 0) throw new RangeError(\"SPSC ring capacity must be a positive power of two, got \" + cap);");
    let _ = writeln!(out, "      if (stride < CMD_STRIDE || (stride & 3) !== 0) throw new RangeError(\"SPSC ring strideBytes must be >= \" + CMD_STRIDE + \" and 4-byte aligned, got \" + stride);");
    let _ = writeln!(out, "      const requiredBytes = SPSC_HEADER_BYTES + cap * stride;");
    let _ = writeln!(out, "      if (po.ringBuffer.byteLength < requiredBytes) throw new RangeError(\"SPSC ring buffer too small: need \" + requiredBytes + \" bytes\");");
    let _ = writeln!(out, "      this._ctrl = ctrl;");
    let _ = writeln!(out, "      this._ringU32 = new Uint32Array(po.ringBuffer);");
    let _ = writeln!(out, "      this._ringCap = cap;");
    let _ = writeln!(out, "      this._ringMask = cap - 1;");
    let _ = writeln!(out, "      this._ringStrideWords = stride >>> 2;");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "    this._ringDataWords = SPSC_HEADER_BYTES >>> 2;");
    let _ = writeln!(out, "    const rawMaxFrames = (po.maxBlockFrames === undefined || po.maxBlockFrames === null) ? DEFAULT_MAX_FRAMES : po.maxBlockFrames;");
    let _ = writeln!(out, "    if (!Number.isInteger(rawMaxFrames) || rawMaxFrames <= 0 || rawMaxFrames > 65536) throw new RangeError(\"maxBlockFrames out of range: \" + rawMaxFrames);");
    let _ = writeln!(out, "    this._maxFrames = rawMaxFrames;");
    let _ = writeln!(out, "    const rawSr = (po.sampleRate === undefined || po.sampleRate === null) ? (typeof globalThis.sampleRate === \"number\" ? globalThis.sampleRate : 48000) : po.sampleRate;");
    let _ = writeln!(out, "    if (typeof rawSr !== \"number\" || !Number.isFinite(rawSr) || rawSr <= 0) throw new RangeError(\"sampleRate must be positive and finite\");");
    let _ = writeln!(out, "    this._sr = rawSr;");
    let _ = writeln!(out, "    this._faultCode = 0;");
    let _ = writeln!(out, "    this._lastFrames = -1;");
    let _ = writeln!(out, "    const self = this;");
    let _ = writeln!(out, "    const trap = (code) => {{");
    let _ = writeln!(out, "      const c = code | 0;");
    let _ = writeln!(out, "      self._faultCode = c;");
    let _ = writeln!(out, "      if (self._ctrl) Atomics.store(self._ctrl, CTRL_FAULT, c);");
    let _ = writeln!(out, "      throw new WebAssembly.RuntimeError(\"slime trap \" + c);");
    let _ = writeln!(out, "    }};");
    let _ = writeln!(out, "    let importedMem = null;");
    let _ = writeln!(out, "    const imports = {{}};");
    let _ = writeln!(out, "    const req = WebAssembly.Module.imports(module);");
    let _ = writeln!(out, "    for (let i = 0; i < req.length; i++) {{");
    let _ = writeln!(out, "      const imp = req[i];");
    let _ = writeln!(out, "      if (!imports[imp.module]) imports[imp.module] = {{}};");
    let _ = writeln!(out, "      if (imp.kind === \"memory\") {{");
    let _ = writeln!(out, "        importedMem = new WebAssembly.Memory({{ initial: 4 }});");
    let _ = writeln!(out, "        imports[imp.module][imp.name] = importedMem;");
    let _ = writeln!(out, "      }} else if (imp.kind === \"function\") {{");
    let _ = writeln!(out, "        imports[imp.module][imp.name] = trap;");
    let _ = writeln!(out, "      }}");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "    const inst = new WebAssembly.Instance(module, imports);");
    let _ = writeln!(out, "    const ex = inst.exports;");
    let _ = writeln!(out, "    const mem = ex.memory instanceof WebAssembly.Memory ? ex.memory : importedMem;");
    let _ = writeln!(out, "    if (!mem) throw new Error(\"Slime worklet WASM module exports no linear memory\");");
    let _ = writeln!(out, "    this._memory = mem;");
    let _ = writeln!(out, "    const rawBase = ex.__slime_heap_base ? Number(ex.__slime_heap_base.value) : (ex.__heap_base ? Number(ex.__heap_base.value) : mem.buffer.byteLength);");
    let _ = writeln!(out, "    let cur = _align16(rawBase);");
    let _ = writeln!(out, "    this._statePtr = cur; cur += STATE_BYTES;");
    let _ = writeln!(out, "    this._paramsPtr = cur; cur += PARAMS_BYTES;");
    let _ = writeln!(out, "    this._minParamsPtr = cur; cur += PARAMS_BYTES;");
    let _ = writeln!(out, "    this._maxParamsPtr = cur; cur += PARAMS_BYTES;");
    let _ = writeln!(out, "    this._cmdPtr = cur; cur += CMD_STRIDE;");
    let _ = writeln!(out, "    this._leftDescPtr = cur; cur += 16;");
    let _ = writeln!(out, "    this._rightDescPtr = cur; cur += 16;");
    let _ = writeln!(out, "    this._leftPtr = cur; cur += _align16(this._maxFrames * 4);");
    let _ = writeln!(out, "    this._rightPtr = cur; cur += _align16(this._maxFrames * 4);");
    if contract.has_inputs {
        let _ = writeln!(out, "    this._inLeftDescPtr = cur; cur += 16;");
        let _ = writeln!(out, "    this._inRightDescPtr = cur; cur += 16;");
        let _ = writeln!(out, "    this._inLeftPtr = cur; cur += _align16(this._maxFrames * 4);");
        let _ = writeln!(out, "    this._inRightPtr = cur; cur += _align16(this._maxFrames * 4);");
    }
    let _ = writeln!(out, "    const needBytes = _align16(cur);");
    let _ = writeln!(out, "    if (needBytes > mem.buffer.byteLength) {{");
    let _ = writeln!(out, "      mem.grow(Math.ceil((needBytes - mem.buffer.byteLength) / 65536));");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "    this._u8 = new Uint8Array(mem.buffer);");
    let _ = writeln!(out, "    this._i32 = new Int32Array(mem.buffer);");
    let _ = writeln!(out, "    this._u32 = new Uint32Array(mem.buffer);");
    let _ = writeln!(out, "    this._f32 = new Float32Array(mem.buffer);");
    let _ = writeln!(out, "    this._f64 = new Float64Array(mem.buffer);");
    let _ = writeln!(out, "    this._dv = new DataView(mem.buffer);");
    let _ = writeln!(out, "    this._trapCell = ex.__slime_trap_code instanceof WebAssembly.Global ? (ex.__slime_trap_code.value >>> 0) : -1;");
    let _ = writeln!(out, "    this._fnProcess = ex.dsp_process;");
    let _ = writeln!(out, "    this._fnInit = typeof ex.dsp_init === \"function\" ? ex.dsp_init : null;");
    let _ = writeln!(out, "    this._fnEvent = typeof ex.dsp_event === \"function\" ? ex.dsp_event : null;");
    let _ = writeln!(out, "    this._leftBaseIdx = this._leftPtr >>> 2;");
    let _ = writeln!(out, "    this._rightBaseIdx = this._rightPtr >>> 2;");
    let _ = writeln!(out, "    this._leftDescPtrIdx = this._leftDescPtr >>> 2;");
    let _ = writeln!(out, "    this._leftDescLenIdx = (this._leftDescPtr + 4) >>> 2;");
    let _ = writeln!(out, "    this._rightDescPtrIdx = this._rightDescPtr >>> 2;");
    let _ = writeln!(out, "    this._rightDescLenIdx = (this._rightDescPtr + 4) >>> 2;");
    let _ = writeln!(out, "    this._cmdWordIdx = this._cmdPtr >>> 2;");
    let _ = writeln!(out, "    this._u32[this._leftDescPtrIdx] = this._leftPtr;");
    let _ = writeln!(out, "    this._u32[this._rightDescPtrIdx] = this._rightPtr;");
    let _ = writeln!(out, "    this._u32[this._leftDescLenIdx] = 0;");
    let _ = writeln!(out, "    this._u32[this._rightDescLenIdx] = 0;");
    if contract.has_inputs {
        let _ = writeln!(out, "    this._inLeftBaseIdx = this._inLeftPtr >>> 2;");
        let _ = writeln!(out, "    this._inRightBaseIdx = this._inRightPtr >>> 2;");
        let _ = writeln!(out, "    this._inLeftDescPtrIdx = this._inLeftDescPtr >>> 2;");
        let _ = writeln!(out, "    this._inLeftDescLenIdx = (this._inLeftDescPtr + 4) >>> 2;");
        let _ = writeln!(out, "    this._inRightDescPtrIdx = this._inRightDescPtr >>> 2;");
        let _ = writeln!(out, "    this._inRightDescLenIdx = (this._inRightDescPtr + 4) >>> 2;");
        let _ = writeln!(out, "    this._u32[this._inLeftDescPtrIdx] = this._inLeftPtr;");
        let _ = writeln!(out, "    this._u32[this._inRightDescPtrIdx] = this._inRightPtr;");
        let _ = writeln!(out, "    this._u32[this._inLeftDescLenIdx] = 0;");
        let _ = writeln!(out, "    this._u32[this._inRightDescLenIdx] = 0;");
    }
    let _ = writeln!(out, "    this._u8.fill(0, this._paramsPtr, this._paramsPtr + PARAMS_BYTES * 3);");
    out.push_str(&init_defaults_code);
    let _ = writeln!(out, "{init_state_code}");
    let _ = writeln!(out, "  }}");
    let _ = writeln!(out);
    let _ = writeln!(out, "  _applyParam(id, rawValue) {{");
    let _ = writeln!(out, "    let v = rawValue;");
    let _ = writeln!(out, "    if (!Number.isFinite(v)) return;");
    let _ = writeln!(out, "    switch (id >>> 0) {{");
    out.push_str(&set_param_cases);
    let _ = writeln!(out, "      default: break;");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "  }}");
    let _ = writeln!(out);
    let inputs_param = if contract.has_inputs { "inputs" } else { "_inputs" };
    let _ = writeln!(out, "  process({inputs_param}, outputs, _parameters) {{");
    let _ = writeln!(out, "    if (this._faultCode !== 0) return false;");
    let _ = writeln!(out, "    const outBus = outputs && outputs.length > 0 ? outputs[0] : null;");
    let _ = writeln!(out, "    if (!outBus || outBus.length === 0) return true;");
    let _ = writeln!(out, "    const outL = outBus[0];");
    let _ = writeln!(out, "    const outR = outBus.length > 1 ? outBus[1] : null;");
    let _ = writeln!(out, "    const frames = outL instanceof Float32Array ? (outL.length | 0) : 0;");
    let _ = writeln!(out, "    const badBuf = frames <= 0 || frames > this._maxFrames || (outR !== null && (!(outR instanceof Float32Array) || outR.length !== frames || outL === outR || (outL.buffer === outR.buffer && outL.byteOffset < outR.byteOffset + outR.byteLength && outR.byteOffset < outL.byteOffset + outL.byteLength)));");
    let _ = writeln!(out, "    if (badBuf) {{ this._faultCode = 10; if (this._ctrl) Atomics.store(this._ctrl, CTRL_FAULT, 10); return false; }}");
    let _ = writeln!(out);
    let _ = writeln!(out, "    // Drain lock-free SPSC ring (acquire head/tail, release head).");
    let _ = writeln!(out, "    const ctrl = this._ctrl;");
    let _ = writeln!(out, "    if (ctrl && this._ringCap > 0) {{");
    let _ = writeln!(out, "      let head = Atomics.load(ctrl, CTRL_HEAD) >>> 0;");
    let _ = writeln!(out, "      const tail = Atomics.load(ctrl, CTRL_TAIL) >>> 0;");
    let _ = writeln!(out, "      const pending = (tail - head) >>> 0;");
    let _ = writeln!(out, "      if (pending > this._ringCap) {{ this._faultCode = 3; Atomics.store(ctrl, CTRL_FAULT, 3); return false; }}");
    let _ = writeln!(out, "      let consumed = 0;");
    let _ = writeln!(out, "      let drained = 0;");
    let _ = writeln!(out, "      while (head !== tail && drained < this._ringCap) {{");
    let _ = writeln!(out, "        drained += 1;");
    let _ = writeln!(out, "        const slotWord = this._ringDataWords + (head & this._ringMask) * this._ringStrideWords;");
    let _ = writeln!(out, "        for (let w = 0; w < CMD_WORDS; w++) {{");
    let _ = writeln!(out, "          this._u32[this._cmdWordIdx + w] = this._ringU32[slotWord + w];");
    let _ = writeln!(out, "        }}");
    if let (Some(koff), Some(key_off), Some(vel_off)) = (cmd_kind_off, cmd_key_off, cmd_vel_off) {
        let _ = writeln!(out, "        const kind = this._u32[(this._cmdPtr + {koff}) >>> 2];");
        let _ = writeln!(out, "        if (kind === {DSP_CMD_SET_PARAM}) {{");
        let _ = writeln!(out, "          this._applyParam(this._u32[(this._cmdPtr + {key_off}) >>> 2], this._f32[(this._cmdPtr + {vel_off}) >>> 2]);");
        let _ = writeln!(out, "        }}");
    }
    if !event_call.is_empty() {
        let _ = writeln!(out, "        if (this._trapCell >= 0) this._u32[this._trapCell >>> 2] = 0;");
        let _ = writeln!(out, "        try {{ {event_call} }} catch (_err) {{");
        let _ = writeln!(out, "          const tc = this._trapCell >= 0 ? (this._u32[this._trapCell >>> 2] >>> 0) : 0;");
        let _ = writeln!(out, "          this._faultCode = tc !== 0 ? tc : (this._faultCode !== 0 ? this._faultCode : 5);");
        let _ = writeln!(out, "          Atomics.store(ctrl, CTRL_FAULT, this._faultCode);");
        let _ = writeln!(out, "          return false;");
        let _ = writeln!(out, "        }}");
    }
    let _ = writeln!(out, "        head = (head + 1) >>> 0;");
    let _ = writeln!(out, "        consumed += 1;");
    let _ = writeln!(out, "      }}");
    let _ = writeln!(out, "      if (consumed > 0) {{");
    let _ = writeln!(out, "        Atomics.store(ctrl, CTRL_HEAD, head | 0);");
    let _ = writeln!(out, "        Atomics.add(ctrl, CTRL_COMMANDS, consumed);");
    let _ = writeln!(out, "      }}");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out);
    let _ = writeln!(out, "    if (frames !== this._lastFrames) {{");
    let _ = writeln!(out, "      this._u32[this._leftDescLenIdx] = frames;");
    let _ = writeln!(out, "      this._u32[this._rightDescLenIdx] = frames;");
    if contract.has_inputs {
        let _ = writeln!(out, "      this._u32[this._inLeftDescLenIdx] = frames;");
        let _ = writeln!(out, "      this._u32[this._inRightDescLenIdx] = frames;");
    }
    let _ = writeln!(out, "      this._lastFrames = frames;");
    let _ = writeln!(out, "    }}");
    if contract.has_inputs {
        let _ = writeln!(out, "    const inBus = inputs && inputs.length > 0 ? inputs[0] : null;");
        let _ = writeln!(out, "    const inL = inBus && inBus.length > 0 ? inBus[0] : null;");
        let _ = writeln!(out, "    const inR = inBus && inBus.length > 1 ? inBus[1] : inL;");
        let _ = writeln!(out, "    if ((inL !== null && inL !== undefined && !(inL instanceof Float32Array)) || (inR !== null && inR !== undefined && !(inR instanceof Float32Array))) {{");
        let _ = writeln!(out, "      this._faultCode = 10; if (ctrl) Atomics.store(ctrl, CTRL_FAULT, 10); return false;");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "    const ilBase = this._inLeftBaseIdx;");
        let _ = writeln!(out, "    const irBase = this._inRightBaseIdx;");
        let _ = writeln!(out, "    const lenL = inL ? (inL.length < frames ? inL.length : frames) : 0;");
        let _ = writeln!(out, "    const lenR = inR ? (inR.length < frames ? inR.length : frames) : 0;");
        let _ = writeln!(out, "    for (let i = 0; i < lenL; i++) this._f32[ilBase + i] = inL[i];");
        let _ = writeln!(out, "    for (let i = lenL; i < frames; i++) this._f32[ilBase + i] = 0;");
        let _ = writeln!(out, "    for (let i = 0; i < lenR; i++) this._f32[irBase + i] = inR[i];");
        let _ = writeln!(out, "    for (let i = lenR; i < frames; i++) this._f32[irBase + i] = 0;");
    }
    let _ = writeln!(out, "    if (this._trapCell >= 0) this._u32[this._trapCell >>> 2] = 0;");
    let _ = writeln!(out, "    try {{");
    let _ = writeln!(out, "      this._fnProcess(this._statePtr, {process_params_args}, this._sr, {in_args}{left_arg}, {right_arg});");
    let _ = writeln!(out, "    }} catch (_err) {{");
    let _ = writeln!(out, "      const tc = this._trapCell >= 0 ? (this._u32[this._trapCell >>> 2] >>> 0) : 0;");
    let _ = writeln!(out, "      this._faultCode = tc !== 0 ? tc : (this._faultCode !== 0 ? this._faultCode : 5);");
    let _ = writeln!(out, "      if (ctrl) Atomics.store(ctrl, CTRL_FAULT, this._faultCode);");
    let _ = writeln!(out, "      return false;");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "    const lBase = this._leftBaseIdx;");
    let _ = writeln!(out, "    const rBase = this._rightBaseIdx;");
    let _ = writeln!(out, "    if (outR) {{");
    let _ = writeln!(out, "      for (let i = 0; i < frames; i++) {{");
    let _ = writeln!(out, "        outL[i] = this._f32[lBase + i];");
    let _ = writeln!(out, "        outR[i] = this._f32[rBase + i];");
    let _ = writeln!(out, "      }}");
    let _ = writeln!(out, "    }} else {{");
    let _ = writeln!(out, "      for (let i = 0; i < frames; i++) {{");
    let _ = writeln!(out, "        outL[i] = this._f32[lBase + i];");
    let _ = writeln!(out, "      }}");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "    if (ctrl) Atomics.add(ctrl, CTRL_BLOCKS, 1);");
    let _ = writeln!(out, "    return true;");
    let _ = writeln!(out, "  }}");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
    let _ = writeln!(out, "if (typeof globalThis.registerProcessor === \"function\") {{");
    let _ = writeln!(out, "  globalThis.registerProcessor(PROCESSOR_NAME, Slime{mod_pascal}Processor);");
    let _ = writeln!(out, "}}");
    out
}

fn emit_init_params_calls(export: &ExportModule, contract: &AudioContract) -> String {
    let mut out = String::new();
    let call_for = |out: &mut String, present: bool, sym: &str, dst: &str| {
        if !present {
            return;
        }
        let mut lanes = Vec::new();
        if let Some((idx, _)) = export
            .structs
            .iter()
            .enumerate()
            .find(|(_, s)| s.name == contract.params_struct.name)
        {
            slime_wasm::lanes(export, &AbiType::Struct(crate::abi::StructId(idx)), 0, &mut lanes);
        }
        if let [(off, acc)] = lanes.as_slice() {
            let _ = writeln!(
                out,
                "    if (typeof ex.{sym} === \"function\") this._dv.set{acc}({dst} + {off}, ex.{sym}(), true);"
            );
        } else {
            let _ = writeln!(out, "    if (typeof ex.{sym} === \"function\") ex.{sym}({dst});");
        }
    };
    call_for(&mut out, contract.has_default_params, "dsp_default_params", "this._paramsPtr");
    call_for(&mut out, contract.has_min_params, "dsp_min_params", "this._minParamsPtr");
    call_for(&mut out, contract.has_max_params, "dsp_max_params", "this._maxParamsPtr");
    if !contract.has_default_params {
        for p in &contract.params {
            let v = p.kind.fallback_default();
            let stmt = match p.kind {
                AudioParamKind::F32 => format!("this._f32[(this._paramsPtr + {}) >>> 2] = {v};", p.byte_offset),
                AudioParamKind::F64 => format!("this._f64[(this._paramsPtr + {}) >>> 3] = {v};", p.byte_offset),
                AudioParamKind::I32 => format!("this._i32[(this._paramsPtr + {}) >>> 2] = {};", p.byte_offset, v as i32),
                AudioParamKind::U32 => format!("this._u32[(this._paramsPtr + {}) >>> 2] = {};", p.byte_offset, v as u32),
                AudioParamKind::Bool => format!("this._u8[this._paramsPtr + {}] = 0;", p.byte_offset),
            };
            let _ = writeln!(out, "    {stmt}");
        }
    }
    out
}

fn read_param_expr(base: &str, p: &crate::audio_abi::AudioParamSpec) -> String {
    match p.kind {
        AudioParamKind::F32 => format!("this._f32[({base} + {}) >>> 2]", p.byte_offset),
        AudioParamKind::F64 => format!("this._f64[({base} + {}) >>> 3]", p.byte_offset),
        AudioParamKind::I32 => format!("this._i32[({base} + {}) >>> 2]", p.byte_offset),
        AudioParamKind::U32 => format!("this._u32[({base} + {}) >>> 2]", p.byte_offset),
        AudioParamKind::Bool => format!("this._u8[{base} + {}]", p.byte_offset),
    }
}

fn detect_cmd_field_offsets(contract: &AudioContract) -> (Option<usize>, Option<usize>, Option<usize>) {
    let Some(ref cmd) = contract.cmd else {
        // Effects without `dsp_event` still receive canonical 16-byte `SET_PARAM` ring commands.
        return (Some(0), Some(8), Some(12));
    };
    let find = |name: &str, want: AudioParamKind| {
        cmd.fields
            .iter()
            .find(|f| f.name == name && f.scalar_kind == Some(want))
            .map(|f| f.offset)
    };
    (
        find("kind", AudioParamKind::U32),
        find("key", AudioParamKind::U32),
        find("velocity", AudioParamKind::F32),
    )
}

fn build_struct_args(export: &ExportModule, struct_name: &str, ptr_expr: &str, mode: Passing) -> String {
    if mode != Passing::Value {
        return ptr_expr.to_owned();
    }
    let Some((idx, _)) = export.structs.iter().enumerate().find(|(_, s)| s.name == struct_name) else {
        return ptr_expr.to_owned();
    };
    let mut lanes = Vec::new();
    slime_wasm::lanes(export, &AbiType::Struct(crate::abi::StructId(idx)), 0, &mut lanes);
    if lanes.is_empty() {
        return ptr_expr.to_owned();
    }
    lanes
        .into_iter()
        .map(|(off, acc)| format!("this._dv.get{acc}({ptr_expr} + {off}, true)"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn emit_layout_const_js(out: &mut String, s: &AudioStructLayout) {
    let const_name = format!("{}_LAYOUT", to_screaming_snake(&s.name));
    let _ = writeln!(out, "export const {const_name} = Object.freeze({{");
    let _ = writeln!(out, "  name: \"{}\",", escape_js(&s.name));
    let _ = writeln!(out, "  byteLength: {},", s.byte_size);
    let _ = writeln!(out, "  align: {},", s.align);
    let _ = writeln!(out, "  offsets: Object.freeze({{");
    for f in &s.fields {
        let _ = writeln!(out, "    {}: {},", f.name, f.offset);
    }
    let _ = writeln!(out, "  }}),");
    let _ = writeln!(out, "  sizes: Object.freeze({{");
    for f in &s.fields {
        let _ = writeln!(out, "    {}: {},", f.name, f.size);
    }
    let _ = writeln!(out, "  }}),");
    let _ = writeln!(out, "}});");
    let _ = writeln!(out);
}

fn emit_worklet_dts(contract: &AudioContract) -> String {
    let mod_pascal = to_pascal_case(&contract.module_name);
    let mut out = String::with_capacity(4096);
    let _ = writeln!(
        out,
        "// Generated by slime-interop (`--target web-worklet`) for `{}` — do not edit manually.",
        contract.module_name
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "export declare const PROCESSOR_NAME: string;");
    let _ = writeln!(out, "export declare const HAS_AUDIO_INPUTS: {};", contract.has_inputs);
    let _ = writeln!(out, "export declare const SPSC_HEADER_BYTES: {SPSC_HEADER_BYTES};");
    let _ = writeln!(out, "export declare const SPSC_MAGIC: 0x534C5247;");
    let _ = writeln!(out, "export declare const SPSC_VERSION: 1;");
    let _ = writeln!(out, "export declare const DSP_CMD_KIND: {{");
    let _ = writeln!(out, "  readonly NOTE_ON: {DSP_CMD_NOTE_ON};");
    let _ = writeln!(out, "  readonly NOTE_OFF: {DSP_CMD_NOTE_OFF};");
    let _ = writeln!(out, "  readonly SET_PARAM: {DSP_CMD_SET_PARAM};");
    let _ = writeln!(out, "  readonly ALL_NOTES_OFF: {DSP_CMD_ALL_NOTES_OFF};");
    let _ = writeln!(out, "}};");
    let _ = writeln!(out);
    let _ = writeln!(out, "export interface StructFieldOffsets {{");
    let _ = writeln!(out, "  readonly [field: string]: number;");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
    for s in &contract.structs {
        let const_name = format!("{}_LAYOUT", to_screaming_snake(&s.name));
        let _ = writeln!(out, "export declare const {const_name}: {{");
        let _ = writeln!(out, "  readonly name: \"{}\";", s.name);
        let _ = writeln!(out, "  readonly byteLength: {};", s.byte_size);
        let _ = writeln!(out, "  readonly align: {};", s.align);
        let _ = writeln!(out, "  readonly offsets: {{");
        for f in &s.fields {
            let _ = writeln!(out, "    readonly {}: {};", f.name, f.offset);
        }
        let _ = writeln!(out, "  }};");
        let _ = writeln!(out, "  readonly sizes: {{");
        for f in &s.fields {
            let _ = writeln!(out, "    readonly {}: {};", f.name, f.size);
        }
        let _ = writeln!(out, "  }};");
        let _ = writeln!(out, "}};");
        let _ = writeln!(out, "export interface {} {{", s.name);
        for f in &s.fields {
            let ts_ty = match f.scalar_kind {
                Some(AudioParamKind::Bool) => "boolean",
                Some(_) => "number",
                None => "number | number[]",
            };
            let _ = writeln!(out, "  {}: {ts_ty};", f.name);
        }
        let _ = writeln!(out, "}}");
        let _ = writeln!(out);
    }
    let _ = writeln!(out, "export interface AudioParamDescriptor {{");
    let _ = writeln!(out, "  readonly id: number;");
    let _ = writeln!(out, "  readonly name: string;");
    let _ = writeln!(out, "  readonly type: \"f32\" | \"f64\" | \"i32\" | \"u32\" | \"bool\";");
    let _ = writeln!(out, "  readonly offset: number;");
    let _ = writeln!(out, "  readonly size: number;");
    let _ = writeln!(out, "  readonly stepped: boolean;");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "export declare const AUDIO_PARAMS: readonly AudioParamDescriptor[];");
    let _ = writeln!(out);
    let _ = writeln!(out, "export interface SpscRingOptions {{");
    let _ = writeln!(out, "  capacity?: number;");
    let _ = writeln!(out, "  strideBytes?: number;");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "export interface SlimeSpscRing {{");
    let _ = writeln!(out, "  readonly buffer: SharedArrayBuffer;");
    let _ = writeln!(out, "  readonly capacity: number;");
    let _ = writeln!(out, "  readonly strideBytes: number;");
    let _ = writeln!(out, "  readonly dropped: number;");
    let _ = writeln!(out, "  readonly blocks: number;");
    let _ = writeln!(out, "  readonly commandsConsumed: number;");
    let _ = writeln!(out, "  readonly faultCode: number;");
    let _ = writeln!(out, "  pushBytes(bytes: Uint8Array): boolean;");
    let _ = writeln!(out, "  pushCommand(kind: number, channel: number, key: number, velocity: number): boolean;");
    let _ = writeln!(out, "  noteOn(channel: number, key: number, velocity: number): boolean;");
    let _ = writeln!(out, "  noteOff(channel: number, key: number): boolean;");
    let _ = writeln!(out, "  setParam(paramId: number, value: number): boolean;");
    let _ = writeln!(out, "  allNotesOff(): boolean;");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "export interface {mod_pascal}WorkletOptions {{");
    let _ = writeln!(out, "  wasmModule?: WebAssembly.Module;");
    let _ = writeln!(out, "  wasmBytes?: ArrayBuffer | Uint8Array;");
    let _ = writeln!(out, "  ringBuffer?: SharedArrayBuffer;");
    let _ = writeln!(out, "  maxBlockFrames?: number;");
    let _ = writeln!(out, "  sampleRate?: number;");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "export declare class Slime{mod_pascal}Processor {{");
    let _ = writeln!(out, "  constructor(options: {{ processorOptions: {mod_pascal}WorkletOptions }});");
    let _ = writeln!(out, "  process(inputs: Float32Array[][], outputs: Float32Array[][], parameters: Record<string, Float32Array>): boolean;");
    let _ = writeln!(out, "}}");
    out
}

fn to_screaming_snake(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (i, ch) in name.chars().enumerate() {
        if ch.is_ascii_uppercase() && i > 0 {
            let prev = name.as_bytes()[i - 1];
            if prev.is_ascii_lowercase() || prev.is_ascii_digit() {
                out.push('_');
            }
        }
        out.push(ch.to_ascii_uppercase());
    }
    out
}

fn align_up(n: usize, align: usize) -> usize {
    n.div_ceil(align) * align
}

fn escape_js(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}
