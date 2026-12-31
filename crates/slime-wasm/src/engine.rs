//! Pure in-memory Slime compiler, MIR inspector, VM executor, Naga shader emitter,
//! standard-library provider, and WASM byte analyzer.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use slime_check::{check_module_for_target_with_edition, PointerWidth};
use slime_diagnostics::{
    render_diagnostics_human, render_diagnostics_json, ColorMode, Diagnostic, FileId, RenderConfig,
    SourceMap, Span,
};
use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_hir::{lower_scoped_module, HirModule, ModuleId};
use slime_interop::parse_wasm_size;
use slime_lower::{lower_to_gpu, lower_to_mir_with_profile, verify_mir, BuildProfile};
use slime_mir::{ForallParam, ForallType, Module as MirModule, Type as MirType};
use slime_replay::{
    encode_replay_token, BranchEdge, CoverageScheduler, PropType, PropValue, PropVariantDef,
    ReplayToken, REPLAY_TOKEN_VERSION,
};
use slime_stdlib::{get_module as get_std_module, StdLayer, ALL_MODULES as STD_MODULES};
use slime_syntax::{format_source, Edition};
use slime_vm::{ColumnsInstance, TableInstance, TaskSchedule, Value, Vm, VmConfig, VmError};

use crate::json::{parse_json, write_json_str, write_opt_str, JsonValue};
use crate::mir_format::{fmt_type, format_module as format_mir_module};
use crate::vfs::{load_project, VirtualProject};

const DEFAULT_MAX_STEPS: u64 = 2_000_000;
const HARD_MAX_STEPS: u64 = 20_000_000;

pub(crate) struct Request {
    pub(crate) source: String,
    pub(crate) file: String,
    pub(crate) files: BTreeMap<String, String>,
    pub(crate) entry: String,
    pub(crate) args: Vec<JsonValue>,
    pub(crate) budget: u64,
    pub(crate) fuzz_cases: usize,
    pub(crate) seed: Option<u64>,
    pub(crate) pointer_width: PointerWidth,
    pub(crate) edition: Edition,
}

pub(crate) fn parse_request(req_json: &str) -> Result<Request, String> {
    request_from_fields(&request_fields(req_json)?)
}

pub(crate) type RequestFields = BTreeMap<String, JsonValue>;

pub(crate) fn request_fields(json: &str) -> Result<RequestFields, String> {
    match parse_json(json)? {
        JsonValue::Object(obj) => Ok(obj),
        _ => Err("request must be a JSON object".to_owned()),
    }
}

pub(crate) fn request_from_fields(obj: &RequestFields) -> Result<Request, String> {
    let source = obj
        .get("source")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| "missing string field `source`".to_owned())?
        .to_owned();
    let file = obj
        .get("file")
        .and_then(JsonValue::as_str)
        .unwrap_or("main.slime")
        .to_owned();
    let mut files = BTreeMap::new();
    if let Some(files_map) = obj.get("files").and_then(JsonValue::as_object) {
        for (k, v) in files_map {
            if let Some(src) = v.as_str() {
                files.insert(k.clone(), src.to_owned());
            }
        }
    }
    let entry = obj
        .get("entry")
        .and_then(JsonValue::as_str)
        .unwrap_or("main")
        .to_owned();
    let args = obj
        .get("args")
        .and_then(JsonValue::as_array)
        .map_or_else(Vec::new, |slice| slice.to_vec());
    let budget = match obj.get("budget") {
        None | Some(JsonValue::Null) => DEFAULT_MAX_STEPS,
        Some(v) => v
            .as_u64()
            .ok_or_else(|| "field `budget` must be a non-negative integer".to_owned())?
            .clamp(1, HARD_MAX_STEPS),
    };
    let fuzz_cases = match obj.get("fuzz_cases") {
        None | Some(JsonValue::Null) => 64usize,
        Some(v) => v
            .as_u64()
            .ok_or_else(|| "field `fuzz_cases` must be a non-negative integer".to_owned())?
            .clamp(1, 4096) as usize,
    };
    let seed = match obj.get("seed") {
        None | Some(JsonValue::Null) => None,
        Some(v) => Some(
            v.as_u64()
                .ok_or_else(|| "field `seed` must be a non-negative integer".to_owned())?,
        ),
    };
    let pointer_width = match obj.get("pointer_width").and_then(JsonValue::as_u64) {
        Some(64) => PointerWidth::W64,
        _ => PointerWidth::W32,
    };
    let edition = match obj.get("edition") {
        None | Some(JsonValue::Null) => Edition::V05,
        Some(v) => match v.as_str() {
            Some("0.5") => Edition::V05,
            Some("0.4") => Edition::V04,
            Some(other) => {
                return Err(format!(
                    "unsupported edition `{other}` (expected `0.4` or `0.5`)"
                ));
            }
            None => return Err("field `edition` must be a string (`0.4` or `0.5`)".to_owned()),
        },
    };
    Ok(Request {
        source,
        file,
        files,
        entry,
        args,
        budget,
        fuzz_cases,
        seed,
        pointer_width,
        edition,
    })
}

pub(crate) fn error_response(message: &str) -> (bool, String) {
    let mut out = String::from("{\"ok\":false,\"error\":");
    write_json_str(&mut out, message);
    out.push_str(",\"diagnostics\":[],\"human\":");
    write_json_str(&mut out, message);
    out.push('}');
    (false, out)
}

pub(crate) fn diags_payload(sources: &SourceMap, diagnostics: &[Diagnostic]) -> (String, String, usize, usize) {
    let json = render_diagnostics_json(diagnostics, sources);
    let human = render_diagnostics_human(
        diagnostics,
        sources,
        RenderConfig {
            color: ColorMode::Never,
            tab_width: 4,
        },
    );
    let errors = diagnostics.iter().filter(|d| d.is_error()).count();
    let warnings = diagnostics.len().saturating_sub(errors);
    (json, human, errors, warnings)
}

pub(crate) struct CheckedUnit {
    pub(crate) project: VirtualProject,
    pub(crate) hir: HirModule,
    pub(crate) check: slime_check::CheckResult,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

fn compile_checked(req: &Request) -> Result<CheckedUnit, (SourceMap, Vec<Diagnostic>)> {
    let project = load_project(&req.file, &req.source, &req.files, req.edition)?;
    let hir = lower_scoped_module(
        ModuleId(0),
        &project.module,
        req.pointer_width,
        &project.scopes,
    );
    let mut diagnostics = hir.diagnostics.clone().into_vec();
    if diagnostics.iter().any(Diagnostic::is_error) {
        return Err((project.sources, diagnostics));
    }
    let check = check_module_for_target_with_edition(&hir, req.pointer_width, req.edition);
    diagnostics.extend(check.diagnostics.clone().into_vec());
    if diagnostics.iter().any(Diagnostic::is_error) {
        return Err((project.sources, diagnostics));
    }
    Ok(CheckedUnit {
        project,
        hir,
        check,
        diagnostics,
    })
}

pub(crate) fn compile_verified_mir(
    req: &Request,
    profile: BuildProfile,
) -> Result<(CheckedUnit, MirModule), (SourceMap, Vec<Diagnostic>)> {
    let mut unit = compile_checked(req)?;
    let stem = req.file.trim_end_matches(".slime");
    let mut mir = match lower_to_mir_with_profile(stem, &unit.hir, &unit.check, profile) {
        Ok(m) => m,
        Err(errs) => {
            unit.diagnostics.extend(errs);
            return Err((unit.project.sources, unit.diagnostics));
        }
    };
    if let Err(errs) = verify_mir(&mut mir) {
        unit.diagnostics.extend(errs);
        return Err((unit.project.sources, unit.diagnostics));
    }
    Ok((unit, mir))
}

fn fail_with_diags(sources: &SourceMap, diagnostics: &[Diagnostic]) -> (bool, String) {
    let (diags_json, human, errors, warnings) = diags_payload(sources, diagnostics);
    let mut out = String::new();
    let _ = write!(
        out,
        "{{\"ok\":false,\"diagnostics\":{diags_json},\"human\":"
    );
    write_json_str(&mut out, &human);
    let _ = write!(out, ",\"stats\":{{\"errors\":{errors},\"warnings\":{warnings}}}}}");
    (false, out)
}

/// Parses, resolves, type-checks, lowers to MIR, and runs ownership/exclusivity/`@no_alloc`/`@gpu` verification.
pub fn check_json(req_json: &str) -> (bool, String) {
    let req = match parse_request(req_json) {
        Ok(r) => r,
        Err(msg) => return error_response(&msg),
    };
    let (unit, mir) = match compile_verified_mir(&req, BuildProfile::Dev) {
        Ok(ok) => ok,
        Err((sources, diags)) => return fail_with_diags(&sources, &diags),
    };
    let (diags_json, human, errors, warnings) =
        diags_payload(&unit.project.sources, &unit.diagnostics);
    let gpu_entries = mir.functions.iter().filter(|f| f.gpu_stage.is_some()).count();
    let user_fns = mir
        .functions
        .iter()
        .filter(|f| !f.name.starts_with("__"))
        .count();

    let mut fns_json = String::from("[");
    let mut first = true;
    for f in &mir.functions {
        if f.name.starts_with("__") {
            continue;
        }
        if !first {
            fns_json.push(',');
        }
        first = false;
        fns_json.push_str("{\"name\":");
        write_json_str(&mut fns_json, &f.name);
        let _ = write!(
            fns_json,
            ",\"params\":{},\"is_pub\":{},\"is_no_alloc\":{},\"ret_type\":",
            f.param_count, f.is_pub, f.is_no_alloc
        );
        write_json_str(&mut fns_json, &fmt_type(&mir, &f.ret_ty));
        let _ = write!(fns_json, ",\"gpu_stage\":");
        let stage = f.gpu_stage.map(|s| format!("{s:?}").to_lowercase());
        write_opt_str(&mut fns_json, stage.as_deref());
        fns_json.push('}');
    }
    fns_json.push(']');

    let mut out = String::new();
    let _ = write!(out, "{{\"ok\":true,\"diagnostics\":{diags_json},\"human\":");
    write_json_str(&mut out, &human);
    let _ = write!(
        out,
        ",\"stats\":{{\"fns\":{user_fns},\"structs\":{},\"enums\":{},\"tables\":{},\"tests\":{},\"gpu_entries\":{gpu_entries},\"errors\":{errors},\"warnings\":{warnings}}},\"functions\":{fns_json}}}",
        mir.structs.len(),
        mir.enums.len(),
        mir.table_types.len(),
        unit.project.test_names.len()
    );
    (true, out)
}

/// Executes an entry function in `slime-vm` with deterministic fuel budget and returns value + telemetry.
pub fn run_json(req_json: &str) -> (bool, String) {
    let req = match parse_request(req_json) {
        Ok(r) => r,
        Err(msg) => return error_response(&msg),
    };
    let (unit, mir) = match compile_verified_mir(&req, BuildProfile::Dev) {
        Ok(ok) => ok,
        Err((sources, diags)) => return fail_with_diags(&sources, &diags),
    };
    let Some(func) = mir.func_by_name(&req.entry) else {
        let available: Vec<&str> = mir
            .functions
            .iter()
            .filter(|f| !f.name.starts_with("__"))
            .map(|f| f.name.as_str())
            .collect();
        return error_response(&format!(
            "function `{}` not found (available: {})",
            req.entry,
            available.join(", ")
        ));
    };
    let expected_params: Vec<MirType> = func
        .locals
        .iter()
        .take(func.param_count)
        .map(|l| l.ty.clone())
        .collect();
    if req.args.len() != expected_params.len() {
        return error_response(&format!(
            "function `{}` expects {} arg(s), got {}",
            req.entry,
            expected_params.len(),
            req.args.len()
        ));
    }
    let mut parsed_args = Vec::with_capacity(expected_params.len());
    for (idx, (raw, ty)) in req.args.iter().zip(expected_params.iter()).enumerate() {
        match parse_vm_arg(raw, ty) {
            Ok(v) => parsed_args.push(v),
            Err(msg) => return error_response(&format!("arg {idx}: {msg}")),
        }
    }
    let ret_ty_name = fmt_type(&mir, &func.ret_ty);
    let mut vm = Vm::with_config(
        &mir,
        VmConfig {
            max_steps: req.budget,
            max_call_depth: 256,
        },
    );
    let result = match req.seed {
        Some(seed) => {
            let mut schedule = TaskSchedule::seeded(seed);
            vm.call_scheduled(&req.entry, parsed_args, &mut schedule)
        }
        None => vm.call_by_name(&req.entry, parsed_args),
    };
    let printed = vm.take_stdout();
    let (diags_json, human, _, _) = diags_payload(&unit.project.sources, &unit.diagnostics);

    let mut out = String::new();
    match result {
        Ok(val) => {
            let formatted = format_value(&mir, &val);
            let value_json = value_to_json(&mir, &val);
            let _ = write!(out, "{{\"ok\":true,\"entry\":");
            write_json_str(&mut out, &req.entry);
            out.push_str(",\"value\":");
            write_json_str(&mut out, &formatted);
            out.push_str(",\"stdout\":");
            write_json_str(&mut out, &printed);
            let _ = write!(out, ",\"value_json\":{value_json},\"value_type\":");
            write_json_str(&mut out, &ret_ty_name);
            let _ = write!(
                out,
                ",\"steps\":{},\"max_steps\":{},\"alloc_count\":{},\"free_count\":{},\"drop_count\":{},\"tick\":{},\"trap\":null,\"diagnostics\":{diags_json},\"human\":",
                vm.steps, req.budget, vm.alloc_count, vm.free_count, vm.drop_count, vm.tick
            );
            write_json_str(&mut out, &human);
            out.push('}');
            (true, out)
        }
        Err(err) => {
            let (code, message, line, col) = match &err {
                VmError::Trap {
                    code,
                    message,
                    span,
                } => {
                    let located = unit
                        .project
                        .sources
                        .locate(Span::new(FileId(span.file), span.start, span.end));
                    let (l, c) = located.map_or((None, None), |(_, s, _)| (Some(s.line), Some(s.column)));
                    (code.as_str(), message.as_str(), l, c)
                }
                VmError::Runtime(msg) => ("RUNTIME", msg.as_str(), None, None),
            };
            let _ = write!(out, "{{\"ok\":false,\"entry\":");
            write_json_str(&mut out, &req.entry);
            out.push_str(",\"stdout\":");
            write_json_str(&mut out, &printed);
            let _ = write!(
                out,
                ",\"value\":null,\"value_json\":null,\"value_type\":null,\"steps\":{},\"max_steps\":{},\"alloc_count\":{},\"free_count\":{},\"drop_count\":{},\"tick\":{},\"trap\":{{\"code\":",
                vm.steps, req.budget, vm.alloc_count, vm.free_count, vm.drop_count, vm.tick
            );
            write_json_str(&mut out, code);
            out.push_str(",\"message\":");
            write_json_str(&mut out, message);
            out.push_str(",\"line\":");
            match line {
                Some(l) => {
                    let _ = write!(out, "{l}");
                }
                None => out.push_str("null"),
            }
            out.push_str(",\"col\":");
            match col {
                Some(c) => {
                    let _ = write!(out, "{c}");
                }
                None => out.push_str("null"),
            }
            let _ = write!(out, "}},\"diagnostics\":{diags_json},\"human\":");
            write_json_str(&mut out, &format!("{code}: {message}"));
            out.push('}');
            (false, out)
        }
    }
}

/// Lowers and verifies MIR and returns a formatted text dump plus structural counts.
pub fn inspect_mir_json(req_json: &str) -> (bool, String) {
    let req = match parse_request(req_json) {
        Ok(r) => r,
        Err(msg) => return error_response(&msg),
    };
    let (unit, mir) = match compile_verified_mir(&req, BuildProfile::Dev) {
        Ok(ok) => ok,
        Err((sources, diags)) => return fail_with_diags(&sources, &diags),
    };
    let text = format_mir_module(&mir);
    let blocks: usize = mir.functions.iter().map(|f| f.blocks.len()).sum();
    let statements: usize = mir
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .map(|b| b.stmts.len())
        .sum();
    let (diags_json, human, _, _) = diags_payload(&unit.project.sources, &unit.diagnostics);

    let mut out = String::from("{\"ok\":true,\"mir\":");
    write_json_str(&mut out, &text);
    let _ = write!(
        out,
        ",\"stats\":{{\"functions\":{},\"structs\":{},\"enums\":{},\"tables\":{},\"globals\":{},\"blocks\":{blocks},\"statements\":{statements}}},\"diagnostics\":{diags_json},\"human\":",
        mir.functions.len(),
        mir.structs.len(),
        mir.enums.len(),
        mir.table_types.len(),
        mir.globals.len()
    );
    write_json_str(&mut out, &human);
    out.push('}');
    (true, out)
}

/// Compiles `@gpu` entry points through `slime-gpu` + Naga validation and emits WGSL, MSL, HLSL, and pruned-column metadata.
pub fn emit_shaders_json(req_json: &str) -> (bool, String) {
    let req = match parse_request(req_json) {
        Ok(r) => r,
        Err(msg) => return error_response(&msg),
    };
    let unit = match compile_checked(&req) {
        Ok(ok) => ok,
        Err((sources, diags)) => return fail_with_diags(&sources, &diags),
    };
    let stem = req.file.trim_end_matches(".slime");
    let gpu_mod = match lower_to_gpu(stem, &unit.hir, &unit.check) {
        Ok(g) => g,
        Err(diags) => return fail_with_diags(&unit.project.sources, &diags),
    };
    if gpu_mod.functions.iter().all(|f| f.stage.is_none()) {
        let mut out = String::from("{\"ok\":true,\"has_shaders\":false,\"module_name\":");
        write_json_str(&mut out, stem);
        out.push_str(",\"wgsl\":\"\",\"msl\":\"\",\"hlsl\":\"\",\"spirv_bytes\":0,\"manifest\":null,\"pruned_columns\":[],\"active_vertex_row_bytes\":0,\"total_vertex_row_bytes\":0,\"diagnostics\":[],\"human\":\"No @gpu entry points in this module.\"}");
        return (true, out);
    }
    let bundle = match compile_gpu_module(&gpu_mod, &BackendLimits::default(), &CompileOptions::default()) {
        Ok(b) => b,
        Err(err) => {
            return error_response(&format!("GPU shader validation failed: {err}"));
        }
    };
    let total_vertex_row_bytes: u32 = bundle
        .manifest
        .vertex_columns
        .iter()
        .map(|v| v.stride_bytes)
        .sum();
    let active_vertex_row_bytes = bundle.manifest.active_vertex_row_bytes();
    let mut pruned = String::from("[");
    let mut first = true;
    for col in bundle.manifest.vertex_columns.iter().filter(|v| !v.active) {
        if !first {
            pruned.push(',');
        }
        first = false;
        pruned.push_str("{\"table\":");
        write_json_str(&mut pruned, &col.table_name);
        pruned.push_str(",\"column\":");
        write_json_str(&mut pruned, &col.column_name);
        let _ = write!(pruned, ",\"stride_bytes\":{}}}", col.stride_bytes);
    }
    pruned.push(']');

    let (diags_json, human, _, _) = diags_payload(&unit.project.sources, &unit.diagnostics);
    let mut out = String::from("{\"ok\":true,\"has_shaders\":true,\"module_name\":");
    write_json_str(&mut out, stem);
    out.push_str(",\"wgsl\":");
    write_json_str(&mut out, &bundle.shaders.wgsl);
    out.push_str(",\"msl\":");
    write_json_str(&mut out, &bundle.shaders.msl);
    out.push_str(",\"hlsl\":");
    write_json_str(&mut out, &bundle.shaders.hlsl);
    let _ = write!(
        out,
        ",\"spirv_bytes\":{},\"manifest\":{},\"pruned_columns\":{pruned},\"active_vertex_row_bytes\":{active_vertex_row_bytes},\"total_vertex_row_bytes\":{total_vertex_row_bytes},\"diagnostics\":{diags_json},\"human\":",
        bundle.shaders.spirv_words.len() * 4,
        bundle.manifest.to_json()
    );
    write_json_str(&mut out, &human);
    out.push('}');
    (true, out)
}

fn forall_ty_to_prop(ty: &ForallType) -> PropType {
    match ty {
        ForallType::Unit => PropType::Unit,
        ForallType::Bool => PropType::Bool,
        ForallType::I8 => PropType::I8,
        ForallType::I16 => PropType::I16,
        ForallType::I32 => PropType::I32,
        ForallType::I64 => PropType::I64,
        ForallType::Isize => PropType::Isize,
        ForallType::U8 => PropType::U8,
        ForallType::U16 => PropType::U16,
        ForallType::U32 => PropType::U32,
        ForallType::U64 => PropType::U64,
        ForallType::Usize => PropType::Usize,
        ForallType::F32 => PropType::F32,
        ForallType::F64 => PropType::F64,
        ForallType::String => PropType::String,
        ForallType::Vec(elem) => PropType::Vec(Box::new(forall_ty_to_prop(elem))),
        ForallType::Array(elem, len) => PropType::Array(Box::new(forall_ty_to_prop(elem)), *len),
        ForallType::Struct {
            name,
            is_copy,
            fields,
        } => PropType::Struct {
            name: name.clone(),
            is_copy: *is_copy,
            fields: fields
                .iter()
                .map(|(n, ft)| (n.clone(), forall_ty_to_prop(ft)))
                .collect(),
        },
        ForallType::Enum { name, variants } => PropType::Enum {
            name: name.clone(),
            variants: variants
                .iter()
                .map(|v| PropVariantDef {
                    name: v.name.clone(),
                    payload: v.payload.iter().map(forall_ty_to_prop).collect(),
                })
                .collect(),
        },
    }
}

fn prop_to_vm_value(val: &PropValue, mir_ty: &MirType, module: &MirModule) -> Result<Value, String> {
    match (val, mir_ty) {
        (PropValue::Unit, MirType::Unit) => Ok(Value::Unit),
        (PropValue::Bool(b), MirType::Bool) => Ok(Value::Bool(*b)),
        (PropValue::I8(v), MirType::I32) => Ok(Value::I32(i32::from(*v))),
        (PropValue::I16(v), MirType::I32) => Ok(Value::I32(i32::from(*v))),
        (PropValue::I32(v), MirType::I32) => Ok(Value::I32(*v)),
        (PropValue::I64(v), MirType::I64) => Ok(Value::I64(*v)),
        (PropValue::Isize(v), MirType::I64) => Ok(Value::I64(*v)),
        (PropValue::Isize(v), MirType::I32) => i32::try_from(*v)
            .map(Value::I32)
            .map_err(|_| format!("isize value {v} out of 32-bit range")),
        (PropValue::U8(v), MirType::U32) => Ok(Value::U32(u32::from(*v))),
        (PropValue::U16(v), MirType::U32) => Ok(Value::U32(u32::from(*v))),
        (PropValue::U32(v), MirType::U32) => Ok(Value::U32(*v)),
        (PropValue::U64(v), MirType::U64) => Ok(Value::U64(*v)),
        (PropValue::Usize(v), MirType::U64) => Ok(Value::U64(*v)),
        (PropValue::Usize(v), MirType::U32) => u32::try_from(*v)
            .map(Value::U32)
            .map_err(|_| format!("usize value {v} out of 32-bit range")),
        (PropValue::F32(v), MirType::F32) => Ok(Value::F32(*v)),
        (PropValue::F64(v), MirType::F64) => Ok(Value::F64(*v)),
        (PropValue::String(s), MirType::Table(etid)) => {
            let mut tbl = TableInstance::new(
                etid.0,
                None,
                vec![("value".into(), MirType::U32)],
                s.len() as u32,
            );
            for b in s.bytes() {
                tbl.insert(Value::U32(u32::from(b)))
                    .map_err(|tc| format!("failed building String value: {tc:?}"))?;
            }
            Ok(Value::Table(tbl))
        }
        (PropValue::Vec(items), MirType::Table(etid)) => {
            let tt = module
                .table_types
                .get(etid.index())
                .ok_or_else(|| format!("invalid table type id {etid:?}"))?;
            let sid = match tt.elem_ty {
                MirType::Struct(sid) if tt.buffer.is_none() => Some(sid),
                _ => None,
            };
            let cols = if tt.buffer.is_some() {
                vec![("value".into(), tt.elem_ty.clone())]
            } else {
                module.soa_columns_for(&tt.elem_ty)
            };
            let mut tbl = TableInstance::new(etid.0, sid, cols, items.len() as u32);
            for item in items {
                tbl.insert(prop_to_vm_value(item, &tt.elem_ty, module)?)
                    .map_err(|tc| format!("failed building Vec value: {tc:?}"))?;
            }
            Ok(Value::Table(tbl))
        }
        (PropValue::Vec(items), MirType::Columns(etid)) => {
            let tt = module
                .table_types
                .get(etid.index())
                .ok_or_else(|| format!("invalid columns type id {etid:?}"))?;
            let sid = match tt.elem_ty {
                MirType::Struct(sid) => Some(sid),
                _ => None,
            };
            let mut col_inst =
                ColumnsInstance::new(sid, module.soa_columns_for(&tt.elem_ty), items.len() as u32);
            for item in items {
                col_inst
                    .push(prop_to_vm_value(item, &tt.elem_ty, module)?)
                    .map_err(|tc| format!("failed building Vec value: {tc:?}"))?;
            }
            Ok(Value::Columns(col_inst))
        }
        (PropValue::Array(items), MirType::Array(elem_ty, _)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(prop_to_vm_value(item, elem_ty, module)?);
            }
            Ok(Value::Array(out))
        }
        (PropValue::Struct { name, fields }, MirType::Struct(sid)) => {
            let def = module
                .structs
                .get(sid.index())
                .ok_or_else(|| format!("invalid struct id {sid:?}"))?;
            if def.name != *name || def.fields.len() != fields.len() {
                return Err(format!("struct `{name}` does not match MIR `{}`", def.name));
            }
            let mut out = Vec::with_capacity(fields.len());
            for (df, (_, fv)) in def.fields.iter().zip(fields) {
                out.push(prop_to_vm_value(fv, &df.ty, module)?);
            }
            Ok(Value::Struct {
                id: *sid,
                fields: out,
            })
        }
        (
            PropValue::Enum {
                name,
                variant_index,
                payload,
                ..
            },
            MirType::Enum(eid),
        ) => {
            let def = module
                .enums
                .get(eid.index())
                .ok_or_else(|| format!("invalid enum id {eid:?}"))?;
            let vdef = def
                .variants
                .get(*variant_index as usize)
                .ok_or_else(|| format!("enum `{name}` variant {variant_index} out of range"))?;
            if vdef.payload.len() != payload.len() {
                return Err(format!("enum `{name}` variant payload count mismatch"));
            }
            let mut out = Vec::with_capacity(payload.len());
            for (ft, pv) in vdef.payload.iter().zip(payload) {
                out.push(prop_to_vm_value(pv, ft, module)?);
            }
            Ok(Value::Enum {
                id: *eid,
                variant: *variant_index,
                payload: out,
            })
        }
        (v, ty) => Err(format!("cannot convert prop value {v:?} to MIR type {ty:?}")),
    }
}

fn format_vm_test_error(sources: &SourceMap, err: &VmError) -> String {
    match err {
        VmError::Trap {
            code,
            message,
            span,
        } => {
            let loc = sources.locate(Span::new(FileId(span.file), span.start, span.end));
            match loc {
                Some((src, start, _)) => format!("{}:{start}: {}: {message}", src.name(), code.as_str()),
                None => err.to_string(),
            }
        }
        _ => err.to_string(),
    }
}

struct ForallRun {
    ok: bool,
    steps: u64,
    alloc_count: u64,
    cases_run: usize,
    edges_covered: usize,
    counterexample: Option<String>,
    replay_token: Option<String>,
    error: Option<String>,
}

fn run_forall_in_browser(
    req: &Request,
    mir: &MirModule,
    sources: &SourceMap,
    test_name: &str,
    fn_name: &str,
    params: &[ForallParam],
) -> ForallRun {
    let Some(func) = mir.func_by_name(fn_name) else {
        return ForallRun {
            ok: false,
            steps: 0,
            alloc_count: 0,
            cases_run: 0,
            edges_covered: 0,
            counterexample: None,
            replay_token: None,
            error: Some(format!("missing test function `{fn_name}`")),
        };
    };
    let param_mir_tys: Vec<MirType> = func
        .locals
        .iter()
        .take(func.param_count)
        .map(|l| l.ty.clone())
        .collect();
    let prop_types: Vec<PropType> = params.iter().map(|p| forall_ty_to_prop(&p.ty)).collect();
    // Use CoverageScheduler + encode_replay_token only (never shrink_args, which calls Instant::now).
    let seed = req.seed.unwrap_or(0);
    let mut scheduler = CoverageScheduler::new(seed);
    let mut total_steps = 0u64;
    let mut total_allocs = 0u64;
    let per_case_budget = req.budget.max(1);

    for case_idx in 0..req.fuzz_cases {
        let (case_seed, args) = scheduler.next_input(&prop_types, 24);
        let mut vm_args = Vec::with_capacity(args.len());
        for (val, mir_ty) in args.iter().zip(&param_mir_tys) {
            match prop_to_vm_value(val, mir_ty, mir) {
                Ok(v) => vm_args.push(v),
                Err(msg) => {
                    return ForallRun {
                        ok: false,
                        steps: total_steps,
                        alloc_count: total_allocs,
                        cases_run: case_idx + 1,
                        edges_covered: scheduler.coverage().edge_count(),
                        counterexample: None,
                        replay_token: None,
                        error: Some(msg),
                    };
                }
            }
        }
        let mut vm = Vm::with_config(
            mir,
            VmConfig {
                max_steps: per_case_budget,
                max_call_depth: 256,
            },
        );
        vm.set_edge_tracing(true);
        let res = vm.call_by_name(fn_name, vm_args);
        total_steps = total_steps.saturating_add(vm.steps);
        total_allocs = total_allocs.saturating_add(vm.alloc_count);
        let edges: Vec<BranchEdge> = vm
            .take_edge_trace()
            .into_iter()
            .map(|e| BranchEdge::from_mir(e.func, e.from, e.to))
            .collect();
        scheduler.record_execution(case_seed, args.clone(), &edges);

        if let Err(err) = res {
            let msg = format_vm_test_error(sources, &err);
            let args_str = params
                .iter()
                .zip(&args)
                .map(|(p, v)| format!("{} = {v:?}", p.name))
                .collect::<Vec<_>>()
                .join(", ");
            let token = ReplayToken {
                version: REPLAY_TOKEN_VERSION,
                seed,
                case_index: case_idx as u64,
                module_path: req.file.clone(),
                test_name: test_name.to_owned(),
                args,
            };
            let encoded = encode_replay_token(&token).ok();
            let detail = match &encoded {
                Some(tok) => format!("{msg} | counterexample: ({args_str}) | replay: {tok}"),
                None => format!("{msg} | counterexample: ({args_str})"),
            };
            return ForallRun {
                ok: false,
                steps: total_steps,
                alloc_count: total_allocs,
                cases_run: case_idx + 1,
                edges_covered: scheduler.coverage().edge_count(),
                counterexample: Some(args_str),
                replay_token: encoded,
                error: Some(detail),
            };
        }
    }

    ForallRun {
        ok: true,
        steps: total_steps,
        alloc_count: total_allocs,
        cases_run: req.fuzz_cases,
        edges_covered: scheduler.coverage().edge_count(),
        counterexample: None,
        replay_token: None,
        error: None,
    }
}

/// Executes every `test "..." { ... }` and `test "..." (forall ...) { ... }` block in `slime-vm` with deterministic fuel budget.
pub fn run_tests_json(req_json: &str) -> (bool, String) {
    let req = match parse_request(req_json) {
        Ok(r) => r,
        Err(msg) => return error_response(&msg),
    };
    let (unit, mir) = match compile_verified_mir(&req, BuildProfile::Dev) {
        Ok(ok) => ok,
        Err((sources, diags)) => return fail_with_diags(&sources, &diags),
    };
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut results = String::from("[");
    let mut first = true;
    for f in &mir.functions {
        if !f.name.starts_with("__test_") {
            continue;
        }
        let idx = f
            .name
            .strip_prefix("__test_")
            .and_then(|s| s.split('_').next())
            .and_then(|n| n.parse::<usize>().ok());
        let label = idx
            .and_then(|i| unit.project.test_names.get(i).cloned())
            .unwrap_or_else(|| f.name.clone());
        let (ok, steps, alloc_count, err_msg, extra_json) =
            if let Some(params) = mir.forall_tests.get(&f.name) {
                let outcome = run_forall_in_browser(
                    &req,
                    &mir,
                    &unit.project.sources,
                    &label,
                    &f.name,
                    params,
                );
                let mut extra = String::new();
                let _ = write!(
                    extra,
                    ",\"forall\":true,\"cases\":{},\"edges\":{},\"counterexample\":",
                    outcome.cases_run, outcome.edges_covered
                );
                write_opt_str(&mut extra, outcome.counterexample.as_deref());
                extra.push_str(",\"replay_token\":");
                write_opt_str(&mut extra, outcome.replay_token.as_deref());
                (
                    outcome.ok,
                    outcome.steps,
                    outcome.alloc_count,
                    outcome.error,
                    extra,
                )
            } else {
                let mut vm = Vm::with_config(
                    &mir,
                    VmConfig {
                        max_steps: req.budget,
                        max_call_depth: 256,
                    },
                );
                let releases = mir.release_tests.get(&f.name)
                    .map(|text| slime_replay::releases::ReleaseGuard::decode(text)).transpose();
                let result = releases.map_err(VmError::Runtime).and_then(|guard| {
                    if guard.is_some() {
                        vm.trace_collections();
                    }
                    let value = match mir.provider_tests.get(&f.name) {
                        Some(_) if mir.contains_secrets || !mir.extern_fns.is_empty() || mir.functions.iter().any(|f| f.is_fast_math) =>
                            Err(VmError::Runtime("clock fixture requires deterministic code without secrets or foreign calls".into())),
                        Some(text) => slime_replay::clock::ClockTape::decode(text)
                            .and_then(|tape| tape.execute(&mut vm, &f.name, Vec::new(), None))
                            .unwrap_or_else(|msg| Err(VmError::Runtime(msg))),
                        None => vm.call_by_name(&f.name, Vec::new()),
                    }?;
                    if let Some(guard) = guard {
                        guard.check(vm.collection_releases()).map_err(VmError::Runtime)?;
                    }
                    Ok(value)
                });
                match result {
                    Ok(_) => (true, vm.steps, vm.alloc_count, None, String::new()),
                    Err(err) => (
                        false,
                        vm.steps,
                        vm.alloc_count,
                        Some(format_vm_test_error(&unit.project.sources, &err)),
                        String::new(),
                    ),
                }
            };
        if ok {
            passed += 1;
        } else {
            failed += 1;
        }
        if !first {
            results.push(',');
        }
        first = false;
        results.push_str("{\"name\":");
        write_json_str(&mut results, &label);
        results.push_str(",\"fn_name\":");
        write_json_str(&mut results, &f.name);
        let _ = write!(
            results,
            ",\"passed\":{ok},\"steps\":{steps},\"alloc_count\":{alloc_count},\"error\":"
        );
        write_opt_str(&mut results, err_msg.as_deref());
        results.push_str(&extra_json);
        results.push('}');
    }
    results.push(']');

    let (diags_json, human, _, _) = diags_payload(&unit.project.sources, &unit.diagnostics);
    let all_ok = failed == 0;
    let mut out = String::new();
    let _ = write!(
        out,
        "{{\"ok\":{all_ok},\"passed\":{passed},\"failed\":{failed},\"tests\":{results},\"diagnostics\":{diags_json},\"human\":"
    );
    write_json_str(&mut out, &human);
    out.push('}');
    (all_ok, out)
}

/// Formats Slime source canonically using `slime-syntax`.
pub fn format_json(req_json: &str) -> (bool, String) {
    let req = match parse_request(req_json) {
        Ok(r) => r,
        Err(msg) => return error_response(&msg),
    };
    let mut sources = SourceMap::new();
    sources.add_file(&req.file, &req.source);
    match format_source(&req.source) {
        Ok(formatted) => {
            let mut out = String::from("{\"ok\":true,\"formatted\":");
            write_json_str(&mut out, &formatted);
            out.push_str(",\"diagnostics\":[]}");
            (true, out)
        }
        Err(diags) => fail_with_diags(&sources, diags.as_slice()),
    }
}

/// Lists embedded `slime-stdlib` modules available to the browser virtual filesystem.
pub fn list_std_json() -> String {
    let mut out = String::from("[");
    for (i, m) in STD_MODULES.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let layer = match m.layer {
            StdLayer::Freestanding => "freestanding",
            StdLayer::Collections => "collections",
            StdLayer::TextData => "text_data",
            StdLayer::Domain => "domain",
            StdLayer::Simulation => "simulation",
            StdLayer::Network => "network",
            StdLayer::Storage => "storage",
            StdLayer::App => "app",
        };
        out.push_str("{\"name\":");
        write_json_str(&mut out, m.name);
        out.push_str(",\"path\":");
        write_json_str(&mut out, m.path);
        out.push_str(",\"layer\":");
        write_json_str(&mut out, layer);
        let _ = write!(out, ",\"bytes\":{}}}", m.raw_len());
    }
    out.push(']');
    out
}

/// Reads an embedded `slime-stdlib` module source by name (e.g. `"math"`).
pub fn read_std_json(name: &str) -> (bool, String) {
    let Some(m) = get_std_module(name.trim()) else {
        return error_response(&format!("unknown std module `{name}`"));
    };
    let mut out = String::from("{\"ok\":true,\"name\":");
    write_json_str(&mut out, m.name);
    out.push_str(",\"path\":");
    write_json_str(&mut out, m.path);
    out.push_str(",\"source\":");
    write_json_str(&mut out, m.source());
    out.push('}');
    (true, out)
}

/// Analyzes raw `.wasm` bytes using `slime-interop`'s section and gzip-9 size analyzer.
pub fn inspect_wasm_bytes_json(bytes: &[u8]) -> (bool, String) {
    let report = match parse_wasm_size(bytes) {
        Ok(r) => r,
        Err(err) => return error_response(&format!("invalid WASM binary: {err}")),
    };
    let mut sections = String::from("[");
    for (i, s) in report.sections.iter().enumerate() {
        if i > 0 {
            sections.push(',');
        }
        sections.push_str("{\"id\":");
        let _ = write!(sections, "{},\"name\":", s.id);
        write_json_str(&mut sections, &s.name);
        let _ = write!(
            sections,
            ",\"payload_bytes\":{},\"total_bytes\":{}}}",
            s.payload_bytes, s.total_bytes
        );
    }
    sections.push(']');

    let mut funcs = String::from("[");
    for (i, f) in report.functions.iter().take(24).enumerate() {
        if i > 0 {
            funcs.push(',');
        }
        let _ = write!(funcs, "{{\"index\":{},\"name\":", f.func_index);
        write_opt_str(&mut funcs, f.name.as_deref());
        let _ = write!(funcs, ",\"bytes\":{}}}", f.total_bytes);
    }
    funcs.push(']');

    let mut out = String::new();
    let _ = write!(
        out,
        "{{\"ok\":true,\"raw_bytes\":{},\"gzip_bytes\":{},\"imported_funcs\":{},\"defined_funcs\":{},\"code_bytes\":{},\"data_bytes\":{},\"custom_bytes\":{},\"sections\":{sections},\"top_functions\":{funcs}}}",
        report.raw_bytes,
        report.gzip_bytes,
        report.imported_funcs,
        report.defined_funcs,
        report.code_bytes,
        report.data_bytes,
        report.custom_bytes
    );
    (true, out)
}

pub(crate) fn parse_vm_arg(raw: &JsonValue, expected: &MirType) -> Result<Value, String> {
    if let Some(spec) = raw.as_str() {
        let Some((ty_name, val_str)) = spec.split_once(':') else {
            return Err(format!("expected `type:value`, got `{spec}`"));
        };
        return match ty_name {
            "bool" => val_str.parse::<bool>().map(Value::Bool).map_err(|_| "invalid bool".into()),
            "i32" => val_str.parse::<i32>().map(Value::I32).map_err(|_| "invalid i32".into()),
            "i64" => val_str.parse::<i64>().map(Value::I64).map_err(|_| "invalid i64".into()),
            "u32" => val_str.parse::<u32>().map(Value::U32).map_err(|_| "invalid u32".into()),
            "u64" => val_str.parse::<u64>().map(Value::U64).map_err(|_| "invalid u64".into()),
            "f32" => val_str.parse::<f32>().map(Value::F32).map_err(|_| "invalid f32".into()),
            "f64" => val_str.parse::<f64>().map(Value::F64).map_err(|_| "invalid f64".into()),
            other => Err(format!("unsupported arg type `{other}`")),
        };
    }
    match expected {
        MirType::Bool => raw.as_bool().map(Value::Bool).ok_or_else(|| "expected bool".into()),
        MirType::I32 => checked_int_arg(raw, i32::MIN as f64, i32::MAX as f64, "i32").map(|n| Value::I32(n as i32)),
        MirType::I64 => checked_int_arg(raw, i64::MIN as f64, i64::MAX as f64, "i64").map(|n| Value::I64(n as i64)),
        MirType::U32 => checked_int_arg(raw, 0.0, u32::MAX as f64, "u32").map(|n| Value::U32(n as u32)),
        MirType::U64 => checked_int_arg(raw, 0.0, u64::MAX as f64, "u64").map(|n| Value::U64(n as u64)),
        MirType::F32 => raw.as_f64().map(|n| Value::F32(n as f32)).ok_or_else(|| "expected number".into()),
        MirType::F64 => raw.as_f64().map(Value::F64).ok_or_else(|| "expected number".into()),
        MirType::Vec2 => parse_vec(raw, 2).map(|v| Value::Vec2([v[0], v[1]])),
        MirType::Vec3 => parse_vec(raw, 3).map(|v| Value::Vec3([v[0], v[1], v[2]])),
        MirType::Vec4 => parse_vec(raw, 4).map(|v| Value::Vec4([v[0], v[1], v[2], v[3]])),
        _ => Err("unsupported complex argument type for browser run".into()),
    }
}

fn checked_int_arg(raw: &JsonValue, min: f64, max: f64, ty: &str) -> Result<f64, String> {
    let n = raw
        .as_f64()
        .ok_or_else(|| format!("expected integer for `{ty}`"))?;
    if n.fract() != 0.0 || n < min || n > max {
        return Err(format!("value `{n}` is not a valid `{ty}` integer"));
    }
    Ok(n)
}

fn parse_vec(raw: &JsonValue, len: usize) -> Result<Vec<f32>, String> {
    let arr = raw.as_array().ok_or_else(|| format!("expected array of {len} numbers"))?;
    if arr.len() != len {
        return Err(format!("expected {len} components, got {}", arr.len()));
    }
    arr.iter()
        .map(|v| v.as_f64().map(|n| n as f32).ok_or_else(|| "expected number".into()))
        .collect()
}

pub(crate) fn format_value(module: &MirModule, val: &Value) -> String {
    match val {
        Value::Unit => "()".to_owned(),
        Value::Bool(v) => v.to_string(),
        Value::I32(v) => v.to_string(),
        Value::I64(v) => v.to_string(),
        Value::U32(v) => v.to_string(),
        Value::U64(v) => v.to_string(),
        Value::F32(v) => format!("{v}"),
        Value::F64(v) => format!("{v}"),
        Value::Vec2(v) => format!("vec2({}, {})", v[0], v[1]),
        Value::Vec3(v) => format!("vec3({}, {}, {})", v[0], v[1], v[2]),
        Value::Vec4(v) => format!("vec4({}, {}, {}, {})", v[0], v[1], v[2], v[3]),
        Value::Mat4(_) => "mat4(...)".to_owned(),
        Value::Struct { id, fields } => {
            let def = module.structs.get(id.index());
            let name = def.map_or("Struct", |s| s.name.as_str());
            let inner: Vec<String> = fields
                .iter()
                .enumerate()
                .map(|(i, fv)| {
                    let fname = def
                        .and_then(|s| s.fields.get(i))
                        .map_or("?", |f| f.name.as_str());
                    format!("{fname}: {}", format_value(module, fv))
                })
                .collect();
            format!("{name} {{ {} }}", inner.join(", "))
        }
        Value::Enum {
            id,
            variant,
            payload,
        } => {
            let vname = module
                .enums
                .get(id.index())
                .and_then(|e| e.variants.get(*variant as usize))
                .map_or("?", |v| v.name.as_str());
            if payload.is_empty() {
                format!(".{vname}")
            } else {
                let inner: Vec<String> = payload.iter().map(|v| format_value(module, v)).collect();
                format!(".{vname}({})", inner.join(", "))
            }
        }
        Value::Tuple(elems) => {
            let inner: Vec<String> = elems.iter().map(|v| format_value(module, v)).collect();
            format!("({})", inner.join(", "))
        }
        Value::Array(elems) => {
            if elems.len() > 16 {
                format!("[{} items]", elems.len())
            } else {
                let inner: Vec<String> = elems.iter().map(|v| format_value(module, v)).collect();
                format!("[{}]", inner.join(", "))
            }
        }
        Value::Table(tbl) => format!("table({} rows)", tbl.columns.first().map_or(0, |c| c.len())),
        other => format!("{other:?}"),
    }
}

fn value_to_json(module: &MirModule, val: &Value) -> String {
    match val {
        Value::Unit => "null".to_owned(),
        Value::Bool(v) => v.to_string(),
        Value::I32(v) => v.to_string(),
        Value::I64(v) => format!("\"{v}\""),
        Value::U32(v) => v.to_string(),
        Value::U64(v) => format!("\"{v}\""),
        Value::F32(v) => fmt_f32_json(*v),
        Value::F64(v) => {
            if v.is_finite() {
                format!("{v}")
            } else {
                "null".to_owned()
            }
        }
        Value::Vec2(v) => format!("[{},{}]", fmt_f32_json(v[0]), fmt_f32_json(v[1])),
        Value::Vec3(v) => format!(
            "[{},{},{}]",
            fmt_f32_json(v[0]),
            fmt_f32_json(v[1]),
            fmt_f32_json(v[2])
        ),
        Value::Vec4(v) => format!(
            "[{},{},{},{}]",
            fmt_f32_json(v[0]),
            fmt_f32_json(v[1]),
            fmt_f32_json(v[2]),
            fmt_f32_json(v[3])
        ),
        Value::Mat4(v) => {
            let parts: Vec<String> = v.iter().map(|x| fmt_f32_json(*x)).collect();
            format!("[{}]", parts.join(","))
        }
        Value::Array(elems) | Value::Tuple(elems) => {
            let parts: Vec<String> = elems.iter().map(|v| value_to_json(module, v)).collect();
            format!("[{}]", parts.join(","))
        }
        Value::Struct { id, fields } => {
            let def = module.structs.get(id.index());
            let mut out = String::from("{");
            for (i, fv) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let fname = def
                    .and_then(|s| s.fields.get(i))
                    .map_or("field", |f| f.name.as_str());
                write_json_str(&mut out, fname);
                out.push(':');
                out.push_str(&value_to_json(module, fv));
            }
            out.push('}');
            out
        }
        Value::Enum {
            id,
            variant,
            payload,
        } => {
            let vname = module
                .enums
                .get(id.index())
                .and_then(|e| e.variants.get(*variant as usize))
                .map_or("?", |v| v.name.as_str());
            let mut out = String::from("{\"variant\":");
            write_json_str(&mut out, vname);
            out.push_str(",\"payload\":[");
            for (i, pv) in payload.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&value_to_json(module, pv));
            }
            out.push_str("]}");
            out
        }
        other => {
            let mut out = String::new();
            write_json_str(&mut out, &format_value(module, other));
            out
        }
    }
}

fn fmt_f32_json(v: f32) -> String {
    if v.is_finite() {
        format!("{v}")
    } else {
        "null".to_owned()
    }
}

/// Returns the shared schema-v1 JSON explanation for a compiler error code (or `--list`).
pub fn explain_json(query: &str) -> (bool, String) {
    let trimmed = query.trim();
    if trimmed == "--list" || trimmed.is_empty() {
        return (true, slime_diagnostics::render_explain_list_json());
    }
    if let Some(entry) = slime_diagnostics::find_error_explanation(trimmed) {
        return (true, slime_diagnostics::render_error_explanation_json(entry));
    }
    if let Some(topic) = slime_diagnostics::find_topic_explanation(trimmed) {
        return (true, slime_diagnostics::render_topic_explanation_json(topic));
    }
    error_response(&format!(
        "unknown error code or topic `{trimmed}` (pass a code such as `E0404`, a topic such as `ownership`, or `--list`)"
    ))
}
