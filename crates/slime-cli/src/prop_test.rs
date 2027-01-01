//! Property-based `forall` test execution, MIR edge-coverage scheduling,
//! structured counterexample shrinking, and `slime keep --replay <token>`.

use std::fs;
use std::path::Path;

use slime_diagnostics::FileId;
use slime_diagnostics::SourceMap;
use slime_mir::{ForallParam, ForallType, Module as MirModule, Type as MirType};
use slime_replay::{
    decode_replay_token, encode_replay_token, render_regression_test_typed, shrink_args,
    BranchEdge, CoverageScheduler, PropType, PropValue, PropVariantDef, ReplayToken, ShrinkConfig,
    REPLAY_TOKEN_VERSION,
};
use slime_syntax::ast::ItemKind;
use slime_syntax::parse_with_edition;
use slime_vm::{ColumnsInstance, TableInstance, Value, VmImage, VmError};

use crate::commands::{format_located_trap, json_escape, read_source, TestCaps};

/// Outcome of executing a single `forall` property test in `slime-vm`.
pub(crate) struct ForallTestOutcome {
    pub(crate) cases_run: usize,
    pub(crate) edges_covered: usize,
    pub(crate) error: Option<String>,
    pub(crate) replay_token: Option<String>,
    pub(crate) original_args: Option<String>,
    pub(crate) shrunk_args: Option<String>,
    pub(crate) shrink_steps: usize,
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

/// Converts a `PropValue` into a `slime-vm` `Value` matching the exact lowered
/// MIR representation (`String` and `Copy` `Vec<T>` as `TableInstance`,
/// non-`Copy` `Vec<T>` as `ColumnsInstance`, fixed arrays as `Value::Array`).
fn prop_to_vm_value(
    val: &PropValue,
    mir_ty: &MirType,
    module: &MirModule,
) -> Result<Value, String> {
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
                let v = prop_to_vm_value(item, &tt.elem_ty, module)?;
                tbl.insert(v)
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
            let cols = module.soa_columns_for(&tt.elem_ty);
            let mut col_inst = ColumnsInstance::new(sid, cols, items.len() as u32);
            for item in items {
                let v = prop_to_vm_value(item, &tt.elem_ty, module)?;
                col_inst
                    .push(v)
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

struct EvalFailure {
    identity: String,
    message: String,
}

#[derive(Clone, Copy)]
struct CaseSettings {
    max_steps: u64,
    allow_clock: bool,
}

fn eval_case(
    image: &VmImage,
    sources: &SourceMap,
    fid: slime_mir::FuncId,
    param_mir_tys: &[MirType],
    args: &[PropValue],
    trace_edges: bool,
    settings: CaseSettings,
) -> (Option<EvalFailure>, Vec<BranchEdge>) {
    let mir = image.module();
    let mut vm_args = Vec::with_capacity(args.len());
    for (val, mir_ty) in args.iter().zip(param_mir_tys) {
        match prop_to_vm_value(val, mir_ty, mir) {
            Ok(v) => vm_args.push(v),
            Err(e) => {
                return (
                    Some(EvalFailure {
                        identity: format!("conv:{e}"),
                        message: e,
                    }),
                    Vec::new(),
                );
            }
        }
    }
    let mut vm = image.instantiate();
    vm.config.max_steps = settings.max_steps;
    if trace_edges {
        vm.set_edge_tracing(true);
    }
    let mut caps = TestCaps {
        replay: slime_replay::ReplayCapabilityProvider::from_image(image),
        host: crate::cap_providers::HostCapabilities::test_providers(settings.allow_clock),
    };
    let err = match vm.call(fid, vm_args, &mut caps, None) {
        Ok(_) => None,
        Err(VmError::Trap {
            code,
            message,
            span,
        }) => {
            let loc = slime_diagnostics::Span::new(FileId(span.file), span.start, span.end);
            let identity = match sources.locate(loc) {
                Some((src, start, _)) => format!("trap:{code:?}:{}:{start}", src.name()),
                None => format!("trap:{code:?}:{message}"),
            };
            Some(EvalFailure {
                identity,
                message: format_located_trap(sources, span, code, &message),
            })
        }
        Err(e) => {
            let msg = e.to_string();
            let head = msg.split(':').next().unwrap_or(&msg).to_owned();
            Some(EvalFailure {
                identity: format!("vm:{head}"),
                message: msg,
            })
        }
    };
    let edges = if trace_edges {
        vm.take_edge_trace()
            .into_iter()
            .map(|e| BranchEdge::from_mir(e.func, e.from, e.to))
            .collect()
    } else {
        Vec::new()
    };
    (err, edges)
}

fn format_prop_args(params: &[ForallParam], args: &[PropValue]) -> String {
    params
        .iter()
        .zip(args)
        .map(|(p, v)| format!("{} = {v:?}", p.name))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Runs a `forall` property test in `slime-vm` with coverage-guided seeded
/// generation and automatic shrinking on failure.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_forall_test(
    image: &VmImage,
    sources: &SourceMap,
    file_path: &str,
    test_name: &str,
    fn_name: &str,
    params: &[ForallParam],
    fuzz_cases: usize,
    seed: u64,
    max_steps: u64,
    allow_clock: bool,
) -> ForallTestOutcome {
    let settings = CaseSettings { max_steps, allow_clock };
    let Some(func) = image.module().func_by_name(fn_name) else {
        return ForallTestOutcome {
            cases_run: 0,
            edges_covered: 0,
            error: Some(format!("missing test function `{fn_name}`")),
            replay_token: None,
            original_args: None,
            shrunk_args: None,
            shrink_steps: 0,
        };
    };
    let param_mir_tys: Vec<MirType> = func
        .locals
        .iter()
        .take(func.param_count)
        .map(|l| l.ty.clone())
        .collect();
    let prop_types: Vec<PropType> = params.iter().map(|p| forall_ty_to_prop(&p.ty)).collect();
    let mut scheduler = CoverageScheduler::new(seed);
    let max_len = 24usize;

    for case_idx in 0..fuzz_cases {
        let (case_seed, args) = scheduler.next_input(&prop_types, max_len);
        let (err_opt, edges) = eval_case(image, sources, func.id, &param_mir_tys, &args, true, settings);
        scheduler.record_execution(case_seed, args.clone(), &edges);

        if let Some(first_err) = err_opt {
            let target_id = first_err.identity;
            let mut last_err = first_err.message;
            let shrunk = shrink_args(&args, ShrinkConfig::deterministic(4096), |cand| {
                let (e, _) = eval_case(image, sources, func.id, &param_mir_tys, cand, false, settings);
                // Preserve diagnostic/trap identity and source site while shrinking.
                if let Some(fail) = e.filter(|f| f.identity == target_id) {
                    last_err = fail.message;
                    true
                } else {
                    false
                }
            });
            let token = ReplayToken {
                version: REPLAY_TOKEN_VERSION,
                seed,
                case_index: case_idx as u64,
                module_path: file_path.to_owned(),
                test_name: test_name.to_owned(),
                args: shrunk.minimized.clone(),
            };
            let encoded = encode_replay_token(&token).ok();
            let orig_str = format_prop_args(params, &shrunk.original);
            let min_str = format_prop_args(params, &shrunk.minimized);
            let detail = match &encoded {
                Some(tok) => format!(
                    "{last_err} | counterexample: ({min_str}) [shrunk from ({orig_str}) in {} steps] | replay: {tok}",
                    shrunk.steps
                ),
                None => format!(
                    "{last_err} | counterexample: ({min_str}) [shrunk from ({orig_str}) in {} steps]",
                    shrunk.steps
                ),
            };
            return ForallTestOutcome {
                cases_run: case_idx + 1,
                edges_covered: scheduler.coverage().edge_count(),
                error: Some(detail),
                replay_token: encoded,
                original_args: Some(orig_str),
                shrunk_args: Some(min_str),
                shrink_steps: shrunk.steps,
            };
        }
    }

    ForallTestOutcome {
        cases_run: fuzz_cases,
        edges_covered: scheduler.coverage().edge_count(),
        error: None,
        replay_token: None,
        original_args: None,
        shrunk_args: None,
        shrink_steps: 0,
    }
}

pub(crate) fn forall_outcome_json_fields(o: &ForallTestOutcome) -> String {
    let tok = o
        .replay_token
        .as_deref()
        .map(|s| format!("\"{}\"", json_escape(s)))
        .unwrap_or_else(|| "null".to_owned());
    let orig = o
        .original_args
        .as_deref()
        .map(|s| format!("\"{}\"", json_escape(s)))
        .unwrap_or_else(|| "null".to_owned());
    let shrunk = o
        .shrunk_args
        .as_deref()
        .map(|s| format!("\"{}\"", json_escape(s)))
        .unwrap_or_else(|| "null".to_owned());
    format!(
        ",\"forall\":true,\"cases\":{},\"edges\":{},\"shrink_steps\":{},\"counterexample\":{shrunk},\"original\":{orig},\"replay_token\":{tok}",
        o.cases_run, o.edges_covered, o.shrink_steps
    )
}

/// `slime keep --replay <token> [--file <path>] [--name <test_name>] [--out <path> | --stdout]`
pub(crate) fn cmd_keep_replay(
    token_str: &str,
    file_override: Option<&str>,
    name_override: Option<&str>,
    out_path: Option<&str>,
) -> Result<i32, String> {
    let token = decode_replay_token(token_str).map_err(|e| format!("invalid replay token: {e}"))?;
    let source_path = file_override.unwrap_or(&token.module_path);
    let (param_names, param_types, body_src) = load_test_template(source_path, &token.test_name)?;
    let name_refs: Vec<&str> = param_names.iter().map(String::as_str).collect();
    let type_refs: Vec<&str> = param_types.iter().map(String::as_str).collect();
    let rendered =
        render_regression_test_typed(&token, &name_refs, &type_refs, name_override, &body_src);

    if let Some(dest) = out_path {
        if let Some(parent) = Path::new(dest).parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed creating parent dir for `{dest}`: {e}"))?;
            }
        }
        fs::write(dest, &rendered).map_err(|e| format!("failed writing `{dest}`: {e}"))?;
    } else {
        print!("{rendered}");
    }
    Ok(0)
}

fn load_test_template(
    path: &str,
    test_name: &str,
) -> Result<(Vec<String>, Vec<String>, String), String> {
    let candidate_files: Vec<String> = if let Some(pkg_dir) = crate::commands::resolve_package_dir(path)
    {
        let manifest_path = pkg_dir.join("slime.toml");
        let manifest = slime_pkg::Manifest::load(&manifest_path)
            .map_err(|e| format!("failed loading `{}`: {e}", manifest_path.display()))?;
        let mut files = Vec::new();
        if let Some(lib) = manifest.lib {
            files.push(pkg_dir.join(lib.path).to_string_lossy().into_owned());
        } else {
            for fallback in ["lib.slime", "src/lib.slime", "main.slime", "src/main.slime"] {
                let p = pkg_dir.join(fallback);
                if p.is_file() {
                    files.push(p.to_string_lossy().into_owned());
                }
            }
        }
        for bin in manifest.bins {
            let s = pkg_dir.join(bin.path).to_string_lossy().into_owned();
            if !files.contains(&s) {
                files.push(s);
            }
        }
        for test in manifest.tests {
            let s = pkg_dir.join(test.path).to_string_lossy().into_owned();
            if !files.contains(&s) {
                files.push(s);
            }
        }
        let src_dir = pkg_dir.join("src");
        if let Ok(entries) = fs::read_dir(&src_dir) {
            for ent in entries.flatten() {
                let p = ent.path();
                if p.extension().and_then(|s| s.to_str()) == Some("slime") {
                    let s = p.to_string_lossy().into_owned();
                    if !files.contains(&s) {
                        files.push(s);
                    }
                }
            }
        }
        files
    } else {
        vec![path.to_owned()]
    };

    for file in candidate_files {
        let src = read_source(&file)?;
        let edition = slime_pkg::Manifest::source_edition(Path::new(&file))?;
        let parsed = parse_with_edition(FileId(0), &src, edition);
        for item in &parsed.module.items {
            if let ItemKind::Test(t) = &item.kind {
                if t.name == test_name {
                    let pnames: Vec<String> = t.params.iter().map(|p| p.name.name.clone()).collect();
                    let ptypes: Vec<String> = t
                        .params
                        .iter()
                        .map(|p| {
                            src.get(p.ty.span.start as usize..p.ty.span.end as usize)
                                .unwrap_or("")
                                .trim()
                                .to_owned()
                        })
                        .collect();
                    let raw_block = src
                        .get(t.body.span.start as usize..t.body.span.end as usize)
                        .unwrap_or("{}");
                    let inner = raw_block
                        .strip_prefix('{')
                        .and_then(|s| s.strip_suffix('}'))
                        .unwrap_or(raw_block);
                    let dedented = dedent_block(inner);
                    return Ok((pnames, ptypes, dedented));
                }
            }
        }
    }

    Err(format!(
        "test `{test_name}` not found in `{path}` (pass `--file <path>` if moved)"
    ))
}

fn dedent_block(raw: &str) -> String {
    let lines: Vec<&str> = raw.lines().collect();
    let min_indent = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.bytes().take_while(|&b| b == b' ').count())
        .min()
        .unwrap_or(0);
    let mut out = Vec::new();
    for line in lines {
        if line.trim().is_empty() {
            out.push(String::new());
        } else {
            out.push(line.get(min_indent..).unwrap_or(line).to_owned());
        }
    }
    out.join("\n").trim().to_owned()
}
