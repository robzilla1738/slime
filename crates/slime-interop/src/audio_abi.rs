//! Shared audio cartridge ABI contract, `@no_alloc` enforcement, and JSON manifest
//! emission for browser `AudioWorklet` (`web-worklet`) and native `CLAP 1.2` (`clap`) targets.

use std::fmt::{self, Write as _};

use slime_mir::no_alloc::{allocation_paths, check_real_time_roots};
use slime_mir::Module as MirModule;

use crate::abi::{AbiError, AbiStruct, AbiType, ExportModule, LayoutContext, StructId, TargetAbi};
use crate::slime_wasm;

/// Version of the Slime Audio Cartridge ABI contract.
pub const AUDIO_ABI_VERSION: u32 = 1;

/// Canonical command kind discriminants understood by worklet and CLAP adapters.
pub const DSP_CMD_NOTE_ON: u32 = 0;
/// Note-off / release voice command discriminant.
pub const DSP_CMD_NOTE_OFF: u32 = 1;
/// Scalar parameter update command discriminant (`key = param_id`, `velocity = value`).
pub const DSP_CMD_SET_PARAM: u32 = 2;
/// Silence / release all voices command discriminant.
pub const DSP_CMD_ALL_NOTES_OFF: u32 = 3;

/// Scalar representation of a parameter field inside the exported parameter struct.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioParamKind {
    /// 32-bit IEEE float.
    F32,
    /// 64-bit IEEE float.
    F64,
    /// Signed 32-bit integer (stepped).
    I32,
    /// Unsigned 32-bit integer (stepped).
    U32,
    /// 1-byte boolean (stepped `0..=1`).
    Bool,
}

impl AudioParamKind {
    /// Stable lowercase type label emitted in JSON manifests.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::F32 => "f32",
            Self::F64 => "f64",
            Self::I32 => "i32",
            Self::U32 => "u32",
            Self::Bool => "bool",
        }
    }

    /// True for integer or boolean parameters mapped as `CLAP_PARAM_IS_STEPPED`.
    pub fn is_stepped(self) -> bool {
        matches!(self, Self::I32 | Self::U32 | Self::Bool)
    }

    /// Default lower bound when `dsp_min_params` is not exported.
    pub fn fallback_min(self) -> f64 {
        0.0
    }

    /// Default upper bound when `dsp_max_params` is not exported.
    pub fn fallback_max(self) -> f64 {
        match self {
            Self::F32 | Self::F64 | Self::Bool => 1.0,
            Self::I32 | Self::U32 => 127.0,
        }
    }

    /// Default initial value when `dsp_default_params` is not exported.
    pub fn fallback_default(self) -> f64 {
        match self {
            Self::F32 | Self::F64 => 0.5,
            Self::I32 | Self::U32 | Self::Bool => 0.0,
        }
    }
}

/// Exact byte offset and size of one field inside an exported `@copy` struct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioFieldLayout {
    /// Field identifier.
    pub name: String,
    /// Byte offset from the start of the struct.
    pub offset: usize,
    /// Field byte size.
    pub size: usize,
    /// Field byte alignment.
    pub align: usize,
    /// Field type name for diagnostics and `.d.ts` output.
    pub ty_name: String,
    /// Optional JS typed-array accessor when scalar (`Uint32`, `Int32`, `Float32`, etc.).
    pub scalar_kind: Option<AudioParamKind>,
}

/// Exact size, alignment, and field byte offsets for an exported `@copy` struct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioStructLayout {
    /// Struct name.
    pub name: String,
    /// Total struct size in bytes (including trailing alignment padding).
    pub byte_size: usize,
    /// Required byte alignment.
    pub align: usize,
    /// Ordered field layout entries.
    pub fields: Vec<AudioFieldLayout>,
}

/// One automatable DSP parameter extracted from the exported parameter struct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioParamSpec {
    /// Stable 0-based CLAP / ring parameter identifier.
    pub id: u32,
    /// Parameter field name.
    pub name: String,
    /// Byte offset inside the parameter struct for `target`.
    pub byte_offset: usize,
    /// Byte size of the parameter field.
    pub byte_size: usize,
    /// Scalar representation.
    pub kind: AudioParamKind,
    /// Optional doc comment from the Slime source struct field.
    pub doc: Option<String>,
}

/// Complete validated contract for a Slime audio cartridge (`web-worklet` or `clap`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioContract {
    /// Module / stem name.
    pub module_name: String,
    /// Layout of the mutable DSP state struct (`dsp_process` param 0).
    pub state: AudioStructLayout,
    /// Layout of the DSP parameters struct (`dsp_process` param 1).
    pub params_struct: AudioStructLayout,
    /// Layout of the event command struct (`dsp_event` param 1).
    pub cmd: Option<AudioStructLayout>,
    /// True when `dsp_process` takes stereo immutable input slices (`in_left`, `in_right`) before outputs.
    pub has_inputs: bool,
    /// All `@copy` struct layouts in the export module with exact byte offsets.
    pub structs: Vec<AudioStructLayout>,
    /// Automatable parameters extracted from `params_struct`.
    pub params: Vec<AudioParamSpec>,
    /// Whether `dsp_init(sample_rate: f32) -> State` is exported.
    pub has_init: bool,
    /// Whether `dsp_event(mut state: State, cmd: Cmd, sample_rate: f32)` is exported.
    pub has_event: bool,
    /// Whether `dsp_default_params() -> Params` is exported.
    pub has_default_params: bool,
    /// Whether `dsp_min_params() -> Params` is exported.
    pub has_min_params: bool,
    /// Whether `dsp_max_params() -> Params` is exported.
    pub has_max_params: bool,
    /// Symbol name of `dsp_process`.
    pub process_symbol: String,
    /// Internal Slime function name of `dsp_process`.
    pub process_fn: String,
    /// Internal Slime function name of `dsp_init`, if present.
    pub init_fn: Option<String>,
    /// Internal Slime function name of `dsp_event`, if present.
    pub event_fn: Option<String>,
    /// Internal Slime function name of `dsp_default_params`, if present.
    pub default_params_fn: Option<String>,
    /// Internal Slime function name of `dsp_min_params`, if present.
    pub min_params_fn: Option<String>,
    /// Internal Slime function name of `dsp_max_params`, if present.
    pub max_params_fn: Option<String>,
}

/// Errors produced when validating a Slime module as an audio cartridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioAbiError {
    /// Underlying ABI validation failed.
    Abi(AbiError),
    /// One or more exported functions are not proven `@no_alloc`.
    NotNoAlloc(Vec<String>),
    /// Missing or malformed canonical DSP entry point.
    Contract(String),
}

impl fmt::Display for AudioAbiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Abi(e) => write!(f, "{e}"),
            Self::NotNoAlloc(msgs) => {
                for (i, msg) in msgs.iter().enumerate() {
                    if i > 0 {
                        writeln!(f)?;
                    }
                    write!(f, "{msg}")?;
                }
                Ok(())
            }
            Self::Contract(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for AudioAbiError {}

impl From<AbiError> for AudioAbiError {
    fn from(err: AbiError) -> Self {
        Self::Abi(err)
    }
}

/// Rejects any audio cartridge whose exported functions are missing `@no_alloc`
/// or transitively reach an allocation site or unprovable indirect call.
pub fn verify_audio_no_alloc(export: &ExportModule, mir: &MirModule) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    for f in &export.functions {
        let Some(mfn) = mir.func_by_name(&f.name) else {
            errors.push(format!(
                "audio cartridge export `{}` (`{}`) is missing from verified MIR",
                f.export_symbol, f.name
            ));
            continue;
        };
        if !mfn.is_no_alloc && !mfn.is_real_time && mfn.gpu_stage.is_none() {
            errors.push(format!(
                "audio cartridge entry `{}` must be proven `@no_alloc` (add `@no_alloc` annotation)",
                f.export_symbol
            ));
        }
        let mut saw_alloc = false;
        for path in allocation_paths(mir, mfn) {
            saw_alloc = true;
            let chain = path
                .hops
                .iter()
                .map(|(id, _)| mir.functions[id.index()].name.as_str())
                .collect::<Vec<_>>()
                .join(" -> ");
            errors.push(format!(
                "audio cartridge entry `{}` is not `@no_alloc`: reaches `{}` via {chain}",
                f.export_symbol, path.kind
            ));
        }
        if let Err(rt_diags) = check_real_time_roots(mir, &[mfn.id]) {
            for diag in rt_diags {
                if saw_alloc && diag.code == "E_ALLOC_IN_REAL_TIME" {
                    continue;
                }
                errors.push(format!(
                    "audio cartridge entry `{}` is not `@no_alloc`/real-time safe [{}]: {}",
                    f.export_symbol, diag.code, diag.message
                ));
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Validates the audio cartridge contract and extracts exact struct/parameter layouts.
///
/// For `TargetAbi::WASM32`, layouts follow Slime's `slime_wasm` rules; for native targets,
/// layouts match `LayoutContext` (and C `_Static_assert`s verify parity at compile time).
pub fn extract_audio_contract(
    export: &ExportModule,
    mir: &MirModule,
    target: TargetAbi,
) -> Result<AudioContract, AudioAbiError> {
    export.validate()?;
    verify_audio_no_alloc(export, mir).map_err(AudioAbiError::NotNoAlloc)?;

    let find_export = |sym: &str| export.functions.iter().find(|f| f.export_symbol == sym);
    let process = find_export("dsp_process").ok_or_else(|| {
        AudioAbiError::Contract(
            "audio cartridge requires `@no_alloc @export(\"dsp_process\") pub fn process(mut state: State, params: Params, sample_rate: f32, mut left: [f32], mut right: [f32])`".to_owned(),
        )
    })?;
    let has_inputs = match process.params.len() {
        5 => false,
        7 => true,
        n => {
            return Err(AudioAbiError::Contract(format!(
                "`dsp_process` must take 5 parameters (synth: mut state, params, sample_rate, mut left, mut right) or 7 parameters (effect: mut state, params, sample_rate, in_left, in_right, mut out_left, mut out_right), found {n}"
            )));
        }
    };
    let state_id = match process.params[0].ty {
        AbiType::Struct(id) => id,
        _ => {
            return Err(AudioAbiError::Contract(
                "`dsp_process` param 0 (`state`) must be a `@copy` struct".to_owned(),
            ));
        }
    };
    let params_id = match process.params[1].ty {
        AbiType::Struct(id) => id,
        _ => {
            return Err(AudioAbiError::Contract(
                "`dsp_process` param 1 (`params`) must be a `@copy` struct".to_owned(),
            ));
        }
    };
    if process.params[2].ty != AbiType::F32 {
        return Err(AudioAbiError::Contract(
            "`dsp_process` param 2 (`sample_rate`) must be `f32`".to_owned(),
        ));
    }
    if has_inputs {
        for (idx, label) in [(3, "in_left"), (4, "in_right")] {
            match &process.params[idx].ty {
                AbiType::Slice { elem, mutable: false } if **elem == AbiType::F32 => {}
                _ => {
                    return Err(AudioAbiError::Contract(format!(
                        "`dsp_process` param {idx} (`{label}`) must be immutable `[f32]`"
                    )));
                }
            }
        }
    }
    let out_start = if has_inputs { 5 } else { 3 };
    for (idx, label) in [(out_start, "left"), (out_start + 1, "right")] {
        match &process.params[idx].ty {
            AbiType::Slice { elem, mutable: true } if **elem == AbiType::F32 => {}
            _ => {
                return Err(AudioAbiError::Contract(format!(
                    "`dsp_process` param {idx} (`{label}`) must be mutable `[f32]`"
                )));
            }
        }
    }
    if process.ret != AbiType::Void {
        return Err(AudioAbiError::Contract(
            "`dsp_process` must return unit (`()`).".to_owned(),
        ));
    }

    let process_mir = mir.func_by_name(&process.name).ok_or_else(|| {
        AudioAbiError::Contract(format!("missing lowered MIR for `{}`", process.name))
    })?;
    if !matches!(process_mir.param_locals()[0].ty, slime_mir::Type::Ref { mutable: true, .. }) {
        return Err(AudioAbiError::Contract(
            "`dsp_process` param 0 (`state`) must be passed `mut`".to_owned(),
        ));
    }

    let init = find_export("dsp_init");
    if let Some(f) = init {
        if f.params.len() != 1 || f.params[0].ty != AbiType::F32 || f.ret != AbiType::Struct(state_id) {
            return Err(AudioAbiError::Contract(
                "`dsp_init` must have signature `(sample_rate: f32) -> State`".to_owned(),
            ));
        }
    }

    let check_params_fn = |sym: &str| -> Result<Option<String>, AudioAbiError> {
        let Some(f) = find_export(sym) else {
            return Ok(None);
        };
        if !f.params.is_empty() || f.ret != AbiType::Struct(params_id) {
            return Err(AudioAbiError::Contract(format!(
                "`{sym}` must have signature `() -> {}`",
                export.structs[params_id.0].name
            )));
        }
        Ok(Some(f.name.clone()))
    };
    let default_params_fn = check_params_fn("dsp_default_params")?;
    let min_params_fn = check_params_fn("dsp_min_params")?;
    let max_params_fn = check_params_fn("dsp_max_params")?;

    let event = find_export("dsp_event");
    let cmd_id = if let Some(f) = event {
        if f.params.len() != 3
            || f.params[0].ty != AbiType::Struct(state_id)
            || f.params[2].ty != AbiType::F32
            || f.ret != AbiType::Void
        {
            return Err(AudioAbiError::Contract(
                "`dsp_event` must have signature `(mut state: State, cmd: Cmd, sample_rate: f32)`".to_owned(),
            ));
        }
        let cid = match f.params[1].ty {
            AbiType::Struct(id) => id,
            _ => {
                return Err(AudioAbiError::Contract(
                    "`dsp_event` param 1 (`cmd`) must be a `@copy` struct".to_owned(),
                ));
            }
        };
        let event_mir = mir.func_by_name(&f.name).ok_or_else(|| {
            AudioAbiError::Contract(format!("missing lowered MIR for `{}`", f.name))
        })?;
        if !matches!(event_mir.param_locals()[0].ty, slime_mir::Type::Ref { mutable: true, .. }) {
            return Err(AudioAbiError::Contract(
                "`dsp_event` param 0 (`state`) must be passed `mut`".to_owned(),
            ));
        }
        Some(cid)
    } else {
        None
    };

    let structs: Vec<AudioStructLayout> = (0..export.structs.len())
        .map(|i| compute_struct_layout(export, StructId(i), target))
        .collect();
    for s in &structs {
        validate_struct_layout(s)?;
    }
    let state = structs[state_id.0].clone();
    let params_struct = structs[params_id.0].clone();
    let cmd = cmd_id.map(|id| structs[id.0].clone());

    let params = extract_params(&export.structs[params_id.0], &params_struct)?;

    Ok(AudioContract {
        module_name: export.name.clone(),
        state,
        params_struct,
        cmd,
        has_inputs,
        structs,
        params,
        has_init: init.is_some(),
        has_event: event.is_some(),
        has_default_params: default_params_fn.is_some(),
        has_min_params: min_params_fn.is_some(),
        has_max_params: max_params_fn.is_some(),
        process_symbol: process.export_symbol.clone(),
        process_fn: process.name.clone(),
        init_fn: init.map(|f| f.name.clone()),
        event_fn: event.map(|f| f.name.clone()),
        default_params_fn,
        min_params_fn,
        max_params_fn,
    })
}

fn compute_struct_layout(export: &ExportModule, id: StructId, target: TargetAbi) -> AudioStructLayout {
    let s = &export.structs[id.0];
    let use_wasm = target.ptr_bytes == TargetAbi::WASM32.ptr_bytes;
    let layout = if use_wasm {
        let mut widened = export.clone();
        for st in &mut widened.structs {
            for f in &mut st.fields {
                slime_wasm::widen(&mut f.ty);
            }
        }
        slime_wasm::layout(&widened, &AbiType::Struct(id))
    } else {
        LayoutContext {
            module: export,
            handles: &[],
        }
        .of(&AbiType::Struct(id), target)
    };
    let fields = s
        .fields
        .iter()
        .zip(layout.fields.iter())
        .map(|(f, fl)| AudioFieldLayout {
            name: f.name.clone(),
            offset: fl.offset,
            size: fl.size,
            align: fl.align,
            ty_name: format_ty_name(export, &f.ty),
            scalar_kind: param_kind_for(&f.ty),
        })
        .collect();
    AudioStructLayout {
        name: s.name.clone(),
        byte_size: layout.size,
        align: layout.align,
        fields,
    }
}

fn validate_struct_layout(s: &AudioStructLayout) -> Result<(), AudioAbiError> {
    if s.align == 0 || !s.align.is_power_of_two() {
        return Err(AudioAbiError::Contract(format!(
            "audio layout `{}` has invalid alignment {}",
            s.name, s.align
        )));
    }
    if s.byte_size % s.align != 0 {
        return Err(AudioAbiError::Contract(format!(
            "audio layout `{}` size {} is not a multiple of alignment {}",
            s.name, s.byte_size, s.align
        )));
    }
    let mut prev_end = 0usize;
    for f in &s.fields {
        if f.align == 0 || !f.align.is_power_of_two() || f.offset % f.align != 0 {
            return Err(AudioAbiError::Contract(format!(
                "audio field `{}.{}` has misaligned offset {} for align {}",
                s.name, f.name, f.offset, f.align
            )));
        }
        let Some(end) = f.offset.checked_add(f.size) else {
            return Err(AudioAbiError::Contract(format!(
                "audio field `{}.{}` overflows layout size",
                s.name, f.name
            )));
        };
        if f.offset < prev_end || end > s.byte_size {
            return Err(AudioAbiError::Contract(format!(
                "audio field `{}.{}` [{}, {}) overlaps previous field or exceeds struct size {}",
                s.name, f.name, f.offset, end, s.byte_size
            )));
        }
        prev_end = end;
    }
    Ok(())
}

fn extract_params(
    def: &AbiStruct,
    layout: &AudioStructLayout,
) -> Result<Vec<AudioParamSpec>, AudioAbiError> {
    let mut params = Vec::with_capacity(def.fields.len());
    for (idx, (field, fl)) in def.fields.iter().zip(layout.fields.iter()).enumerate() {
        let kind = param_kind_for(&field.ty).ok_or_else(|| {
            AudioAbiError::Contract(format!(
                "parameter field `{}.{}` has unsupported type `{:?}` (expected f32|f64|i32|u32|bool)",
                def.name, field.name, field.ty
            ))
        })?;
        params.push(AudioParamSpec {
            id: idx as u32,
            name: field.name.clone(),
            byte_offset: fl.offset,
            byte_size: fl.size,
            kind,
            doc: field.doc.clone(),
        });
    }
    Ok(params)
}

fn param_kind_for(ty: &AbiType) -> Option<AudioParamKind> {
    match ty {
        AbiType::F32 => Some(AudioParamKind::F32),
        AbiType::F64 => Some(AudioParamKind::F64),
        AbiType::I32 => Some(AudioParamKind::I32),
        AbiType::U32 => Some(AudioParamKind::U32),
        AbiType::Bool => Some(AudioParamKind::Bool),
        _ => None,
    }
}

fn format_ty_name(export: &ExportModule, ty: &AbiType) -> String {
    match ty {
        AbiType::Bool => "bool".to_owned(),
        AbiType::I8 => "i8".to_owned(),
        AbiType::U8 => "u8".to_owned(),
        AbiType::I16 => "i16".to_owned(),
        AbiType::U16 => "u16".to_owned(),
        AbiType::I32 => "i32".to_owned(),
        AbiType::U32 => "u32".to_owned(),
        AbiType::I64 => "i64".to_owned(),
        AbiType::U64 => "u64".to_owned(),
        AbiType::Isize => "isize".to_owned(),
        AbiType::Usize => "usize".to_owned(),
        AbiType::F32 => "f32".to_owned(),
        AbiType::F64 => "f64".to_owned(),
        AbiType::Vec2 => "vec2".to_owned(),
        AbiType::Vec3 => "vec3".to_owned(),
        AbiType::Vec4 => "vec4".to_owned(),
        AbiType::Mat4 => "mat4".to_owned(),
        AbiType::Struct(id) => export.structs[id.0].name.clone(),
        AbiType::Enum(id) => export.enums[id.0].name.clone(),
        AbiType::Array(inner, n) => format!("[{}; {n}]", format_ty_name(export, inner)),
        other => format!("{other:?}"),
    }
}

/// Emits a deterministic JSON manifest describing an audio cartridge bundle.
pub fn emit_audio_manifest_json(
    contract: &AudioContract,
    target_name: &str,
    simd128: bool,
    plugin_id: Option<&str>,
) -> String {
    let mut out = String::with_capacity(2048);
    let _ = write!(
        out,
        "{{\"abi_version\":{AUDIO_ABI_VERSION},\"module\":\"{}\",\"target\":\"{}\",\"no_alloc_verified\":true,\"simd128\":{simd128}",
        json_escape(&contract.module_name),
        json_escape(target_name),
    );
    if contract.has_inputs {
        out.push_str(",\"audio_inputs\":true");
    }
    if let Some(id) = plugin_id {
        let _ = write!(out, ",\"plugin_id\":\"{}\"", json_escape(id));
    }
    let _ = write!(
        out,
        ",\"entries\":{{\"process\":\"{}\",\"init\":{},\"event\":{},\"default_params\":{},\"min_params\":{},\"max_params\":{}}}",
        json_escape(&contract.process_symbol),
        opt_json_str(contract.has_init.then_some("dsp_init")),
        opt_json_str(contract.has_event.then_some("dsp_event")),
        opt_json_str(contract.has_default_params.then_some("dsp_default_params")),
        opt_json_str(contract.has_min_params.then_some("dsp_min_params")),
        opt_json_str(contract.has_max_params.then_some("dsp_max_params")),
    );
    out.push_str(",\"state\":");
    write_struct_json(&mut out, &contract.state);
    out.push_str(",\"params_struct\":");
    write_struct_json(&mut out, &contract.params_struct);
    out.push_str(",\"cmd\":");
    match &contract.cmd {
        Some(cmd) => write_struct_json(&mut out, cmd),
        None => out.push_str("null"),
    }
    out.push_str(",\"params\":[");
    for (i, p) in contract.params.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"id\":{},\"name\":\"{}\",\"type\":\"{}\",\"offset\":{},\"size\":{},\"stepped\":{}}}",
            p.id,
            json_escape(&p.name),
            p.kind.as_str(),
            p.byte_offset,
            p.byte_size,
            p.kind.is_stepped()
        );
    }
    out.push_str("],\"structs\":[");
    for (i, s) in contract.structs.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_struct_json(&mut out, s);
    }
    out.push_str("]}");
    out
}

fn write_struct_json(out: &mut String, s: &AudioStructLayout) {
    let _ = write!(
        out,
        "{{\"name\":\"{}\",\"byte_size\":{},\"align\":{},\"fields\":[",
        json_escape(&s.name),
        s.byte_size,
        s.align
    );
    for (i, f) in s.fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"name\":\"{}\",\"type\":\"{}\",\"offset\":{},\"size\":{},\"align\":{}}}",
            json_escape(&f.name),
            json_escape(&f.ty_name),
            f.offset,
            f.size,
            f.align
        );
    }
    out.push_str("]}");
}

fn opt_json_str(v: Option<&str>) -> String {
    match v {
        Some(s) => format!("\"{}\"", json_escape(s)),
        None => "null".to_owned(),
    }
}

pub(crate) fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}
