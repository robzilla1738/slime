//! Generates and validates a versioned [`AppDescriptor`] connecting checked Slime
//! application roots, `@export` symbols, `@gpu` shader entry points, and SoA vertex columns
//! to native and browser hosts (Ticket 04).

use std::collections::BTreeSet;
use std::fmt::Write as _;

use slime_check::CheckResult;
use slime_diagnostics::Diagnostic;
use slime_gpu::{GpuModule, GpuStage};
use slime_hir::HirModule;
use slime_interop::{AbiType, ExportModule};

use crate::BuildProfile;

/// Current binary/JSON ABI version for [`AppDescriptor`].
pub const APP_DESCRIPTOR_ABI_VERSION: u32 = 1;

/// Observable state accessor declared in an [`AppDescriptor`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObserveExport {
    /// Logical observation name (e.g. `ship_x`, `score`).
    pub name: String,
    /// Actual exported WASM/C symbol name.
    pub export_symbol: String,
    /// Scalar return type label (e.g. `f32`, `u32`, `i32`).
    pub ret_ty: String,
}

/// SoA vertex column descriptor exposed to hosts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SoaColumnDesc {
    /// Owning table/struct name.
    pub table_name: String,
    /// Column field name.
    pub column_name: String,
    /// Shader `@location(N)` binding if active (`None` when pruned).
    pub vertex_location: Option<u32>,
    /// Whether the column is actually read by the vertex shader.
    pub active: bool,
}

/// Input parameter descriptor for the `step` entry point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputFieldDesc {
    /// Parameter name.
    pub name: String,
    /// Canonical ABI type label.
    pub ty: String,
}

/// Machine-readable application host contract generated from checked Slime code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppDescriptor {
    /// Schema/ABI version (always [`APP_DESCRIPTOR_ABI_VERSION`]).
    pub abi_version: u32,
    /// Application logical name.
    pub app_name: String,
    /// Build profile (`dev` or `release`).
    pub profile: BuildProfile,
    /// Exported initialization symbol (`slime_app_init` / `init` / `launch`).
    pub init_export: String,
    /// Exported fixed-step update symbol (`slime_app_step` / `@step`).
    pub step_export: String,
    /// Exported teardown symbol (`slime_app_dispose` / `dispose`).
    pub dispose_export: String,
    /// Exported observable state readers.
    pub observe_exports: Vec<ObserveExport>,
    /// Optional exported render-instance buffer pointer symbol.
    pub render_buffer_export: Option<String>,
    /// Optional exported render-instance count symbol.
    pub render_count_export: Option<String>,
    /// Optional vertex shader entry-point name.
    pub vertex_shader_entry: Option<String>,
    /// Optional fragment shader entry-point name.
    pub fragment_shader_entry: Option<String>,
    /// SoA vertex-buffer column metadata.
    pub soa_columns: Vec<SoaColumnDesc>,
    /// Ordered input parameters accepted by `step_export`.
    pub input_layout: Vec<InputFieldDesc>,
}

impl AppDescriptor {
    /// Serializes this descriptor as strict RFC 8259 JSON (zero external deps).
    pub fn to_json(&self) -> String {
        let mut out = String::from("{");
        let _ = write!(out, "\"abi_version\":{},", self.abi_version);
        let _ = write!(out, "\"app_name\":{},", json_str(&self.app_name));
        let _ = write!(out, "\"profile\":{},", json_str(self.profile.as_str()));
        let _ = write!(out, "\"init_export\":{},", json_str(&self.init_export));
        let _ = write!(out, "\"step_export\":{},", json_str(&self.step_export));
        let _ = write!(out, "\"dispose_export\":{},", json_str(&self.dispose_export));

        out.push_str("\"observe_exports\":[");
        for (i, obs) in self.observe_exports.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "{{\"name\":{},\"export_symbol\":{},\"ret_ty\":{}}}",
                json_str(&obs.name),
                json_str(&obs.export_symbol),
                json_str(&obs.ret_ty)
            );
        }
        out.push_str("],");

        let _ = write!(
            out,
            "\"render_buffer_export\":{},",
            json_opt_str(self.render_buffer_export.as_deref())
        );
        let _ = write!(
            out,
            "\"render_count_export\":{},",
            json_opt_str(self.render_count_export.as_deref())
        );
        let _ = write!(
            out,
            "\"vertex_shader_entry\":{},",
            json_opt_str(self.vertex_shader_entry.as_deref())
        );
        let _ = write!(
            out,
            "\"fragment_shader_entry\":{},",
            json_opt_str(self.fragment_shader_entry.as_deref())
        );

        out.push_str("\"soa_columns\":[");
        for (i, col) in self.soa_columns.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let loc = match col.vertex_location {
                Some(l) => l.to_string(),
                None => "null".to_owned(),
            };
            let _ = write!(
                out,
                "{{\"table_name\":{},\"column_name\":{},\"vertex_location\":{},\"active\":{}}}",
                json_str(&col.table_name),
                json_str(&col.column_name),
                loc,
                if col.active { "true" } else { "false" }
            );
        }
        out.push_str("],");

        out.push_str("\"input_layout\":[");
        for (i, inp) in self.input_layout.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "{{\"name\":{},\"ty\":{}}}",
                json_str(&inp.name),
                json_str(&inp.ty)
            );
        }
        out.push_str("]}");
        out
    }

    /// Returns every WASM/C export symbol that a host requires at startup.
    pub fn required_exports(&self) -> Vec<&str> {
        let mut req = vec![
            self.init_export.as_str(),
            self.step_export.as_str(),
            self.dispose_export.as_str(),
        ];
        if let Some(ref b) = self.render_buffer_export {
            req.push(b.as_str());
        }
        if let Some(ref c) = self.render_count_export {
            req.push(c.as_str());
        }
        for obs in &self.observe_exports {
            req.push(obs.export_symbol.as_str());
        }
        req
    }
}

/// Validates that a final linked `.wasm` export table satisfies every export declared in
/// `descriptor`, returning a descriptive error message per missing binding.
pub fn validate_against_wasm_exports(
    descriptor: &AppDescriptor,
    actual_exports: &[String],
) -> Result<(), Vec<String>> {
    let present: BTreeSet<&str> = actual_exports.iter().map(String::as_str).collect();
    let mut missing = Vec::new();
    for sym in descriptor.required_exports() {
        if !present.contains(sym) {
            missing.push(format!(
                "missing required app export `{sym}` declared in AppDescriptor for `{}`",
                descriptor.app_name
            ));
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(missing)
    }
}

/// Generates and validates an [`AppDescriptor`] from checked HIR, optional [`GpuModule`],
/// and [`ExportModule`]. Fails loudly on missing mandatory app roots or ambiguous candidates.
pub fn generate_app_descriptor(
    app_name: &str,
    hir: &HirModule,
    _check: &CheckResult,
    gpu: Option<&GpuModule>,
    interop: &ExportModule,
    profile: BuildProfile,
) -> Result<AppDescriptor, Vec<Diagnostic>> {
    let mut diagnostics = Vec::new();

    let init_fn = select_single_export(
        interop,
        "init",
        &["slime_app_init", "app_init", "slime_init", "init"],
        &mut diagnostics,
    );
    let step_fn = select_step_export(hir, interop, &mut diagnostics);
    let dispose_fn = select_single_export(
        interop,
        "dispose",
        &["slime_app_dispose", "app_dispose", "slime_dispose", "dispose"],
        &mut diagnostics,
    );

    let render_buffer_export = interop
        .functions
        .iter()
        .find(|f| {
            matches!(
                f.export_symbol.as_str(),
                "slime_app_render_ptr" | "app_render_ptr" | "render_ptr"
            )
        })
        .map(|f| f.export_symbol.clone());
    let render_count_export = interop
        .functions
        .iter()
        .find(|f| {
            matches!(
                f.export_symbol.as_str(),
                "slime_app_render_count" | "app_render_count" | "render_count"
            )
        })
        .map(|f| f.export_symbol.clone());

    let mut vertex_shader_entry = None;
    let mut fragment_shader_entry = None;
    let mut soa_columns = Vec::new();
    if let Some(g) = gpu {
        let verts: Vec<&str> = g
            .functions
            .iter()
            .filter(|f| f.stage == Some(GpuStage::Vertex))
            .map(|f| f.name.as_str())
            .collect();
        if verts.len() > 1 {
            diagnostics.push(
                Diagnostic::error(format!(
                    "ambiguous `@gpu(vertex)` entry points for `{app_name}`: {}",
                    verts.join(", ")
                ))
                .with_code("E0621"),
            );
        } else if let Some(&v) = verts.first() {
            vertex_shader_entry = Some(v.to_owned());
        }

        let frags: Vec<&str> = g
            .functions
            .iter()
            .filter(|f| f.stage == Some(GpuStage::Fragment))
            .map(|f| f.name.as_str())
            .collect();
        if frags.len() > 1 {
            diagnostics.push(
                Diagnostic::error(format!(
                    "ambiguous `@gpu(fragment)` entry points for `{app_name}`: {}",
                    frags.join(", ")
                ))
                .with_code("E0621"),
            );
        } else if let Some(&fr) = frags.first() {
            fragment_shader_entry = Some(fr.to_owned());
        }

        for col in &g.soa_vertex_columns {
            soa_columns.push(SoaColumnDesc {
                table_name: col.table_name.clone(),
                column_name: col.column_name.clone(),
                vertex_location: col.vertex_location,
                active: col.referenced,
            });
        }
    }

    let Some(init_export) = init_fn.map(|f| f.export_symbol.clone()) else {
        return Err(diagnostics);
    };
    let Some(step_func) = step_fn else {
        return Err(diagnostics);
    };
    let Some(dispose_export) = dispose_fn.map(|f| f.export_symbol.clone()) else {
        return Err(diagnostics);
    };

    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    let input_layout = step_func
        .params
        .iter()
        .map(|p| InputFieldDesc {
            name: p.name.clone(),
            ty: abi_type_label(&p.ty),
        })
        .collect();

    let reserved: BTreeSet<&str> = [
        Some(init_export.as_str()),
        Some(step_func.export_symbol.as_str()),
        Some(dispose_export.as_str()),
        render_buffer_export.as_deref(),
        render_count_export.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect();

    let mut observe_exports = Vec::new();
    for f in &interop.functions {
        if reserved.contains(f.export_symbol.as_str()) {
            continue;
        }
        if f.params.is_empty() && is_scalar_abi(&f.ret) {
            let short = f
                .export_symbol
                .strip_prefix("slime_app_")
                .unwrap_or(&f.name)
                .to_owned();
            observe_exports.push(ObserveExport {
                name: short,
                export_symbol: f.export_symbol.clone(),
                ret_ty: abi_type_label(&f.ret),
            });
        }
    }

    Ok(AppDescriptor {
        abi_version: APP_DESCRIPTOR_ABI_VERSION,
        app_name: app_name.to_owned(),
        profile,
        init_export,
        step_export: step_func.export_symbol.clone(),
        dispose_export,
        observe_exports,
        render_buffer_export,
        render_count_export,
        vertex_shader_entry,
        fragment_shader_entry,
        soa_columns,
        input_layout,
    })
}

fn select_single_export<'a>(
    interop: &'a ExportModule,
    role: &str,
    candidates: &[&str],
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<&'a slime_interop::AbiFunc> {
    let matches: Vec<&slime_interop::AbiFunc> = interop
        .functions
        .iter()
        .filter(|f| {
            candidates.contains(&f.export_symbol.as_str())
                || candidates.contains(&f.name.as_str())
        })
        .collect();
    match matches.len() {
        1 => Some(matches[0]),
        0 => {
            diagnostics.push(
                Diagnostic::error(format!(
                    "missing mandatory app `{role}` export (expected one of: {})",
                    candidates.join(", ")
                ))
                .with_code("E0620"),
            );
            None
        }
        _ => {
            let names: Vec<&str> = matches.iter().map(|f| f.export_symbol.as_str()).collect();
            diagnostics.push(
                Diagnostic::error(format!(
                    "ambiguous app `{role}` exports: {}",
                    names.join(", ")
                ))
                .with_code("E0621"),
            );
            None
        }
    }
}

fn select_step_export<'a>(
    hir: &HirModule,
    interop: &'a ExportModule,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<&'a slime_interop::AbiFunc> {
    let explicit: Vec<&slime_interop::AbiFunc> = interop
        .functions
        .iter()
        .filter(|f| {
            matches!(
                f.export_symbol.as_str(),
                "slime_app_step" | "app_step" | "slime_step" | "step"
            ) || matches!(
                f.name.as_str(),
                "slime_app_step" | "app_step" | "slime_step" | "step"
            )
        })
        .collect();
    if explicit.len() == 1 {
        return Some(explicit[0]);
    }
    if explicit.len() > 1 {
        let names: Vec<&str> = explicit.iter().map(|f| f.export_symbol.as_str()).collect();
        diagnostics.push(
            Diagnostic::error(format!("ambiguous app `step` exports: {}", names.join(", ")))
                .with_code("E0621"),
        );
        return None;
    }

    // Fall back to `@step` annotated exported function if unambiguous.
    let step_hir_names: BTreeSet<&str> = hir
        .fns
        .values()
        .filter(|f| f.attrs.is_step)
        .map(|f| f.name.as_str())
        .collect();
    let by_attr: Vec<&slime_interop::AbiFunc> = interop
        .functions
        .iter()
        .filter(|f| step_hir_names.contains(f.name.as_str()))
        .collect();
    match by_attr.len() {
        1 => Some(by_attr[0]),
        0 => {
            diagnostics.push(
                Diagnostic::error(
                    "missing mandatory app `step` export (expected `slime_app_step` or exported `@step` function)",
                )
                .with_code("E0620"),
            );
            None
        }
        _ => {
            let names: Vec<&str> = by_attr.iter().map(|f| f.export_symbol.as_str()).collect();
            diagnostics.push(
                Diagnostic::error(format!("ambiguous `@step` exports: {}", names.join(", ")))
                    .with_code("E0621"),
            );
            None
        }
    }
}

fn is_scalar_abi(ty: &AbiType) -> bool {
    matches!(
        ty,
        AbiType::Bool
            | AbiType::I8
            | AbiType::U8
            | AbiType::I16
            | AbiType::U16
            | AbiType::I32
            | AbiType::U32
            | AbiType::I64
            | AbiType::U64
            | AbiType::Isize | AbiType::Usize
            | AbiType::F32
            | AbiType::F64
    )
}

fn abi_type_label(ty: &AbiType) -> String {
    match ty {
        AbiType::Void => "void".to_owned(),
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
        AbiType::Str => "str".to_owned(),
        AbiType::Vec2 => "vec2".to_owned(),
        AbiType::Vec3 => "vec3".to_owned(),
        AbiType::Vec4 => "vec4".to_owned(),
        AbiType::Mat4 => "mat4".to_owned(),
        AbiType::Struct(id) => format!("struct_{}", id.0),
        AbiType::Enum(id) => format!("enum_{}", id.0),
        AbiType::Handle(id) => format!("handle_{}", id.0),
        AbiType::Array(elem, n) => format!("[{}; {n}]", abi_type_label(elem)),
        AbiType::Tuple(ts) => {
            let parts: Vec<String> = ts.iter().map(abi_type_label).collect();
            format!("({})", parts.join(","))
        }
        AbiType::Slice { elem, mutable } => {
            if *mutable {
                format!("mut [{}]", abi_type_label(elem))
            } else {
                format!("[{}]", abi_type_label(elem))
            }
        }
        AbiType::Option(t) => format!("Option<{}>", abi_type_label(t)),
        AbiType::Result { ok, err } => {
            format!("Result<{}, {}>", abi_type_label(ok), abi_type_label(err))
        }
        AbiType::Callback { params, ret, .. } => {
            let parts: Vec<String> = params.iter().map(abi_type_label).collect();
            format!("callback({}) -> {}", parts.join(","), abi_type_label(ret))
        }
        AbiType::AsyncCompletion { result } => {
            format!("AsyncCompletion<{}>", abi_type_label(result))
        }
        AbiType::CallerBuffer => "CallerBuffer".to_owned(),
        AbiType::OwnedBuffer => "OwnedBuffer".to_owned(),
        AbiType::AbiError => "AbiError".to_owned(),
    }
}

fn json_opt_str(s: Option<&str>) -> String {
    match s {
        Some(v) => json_str(v),
        None => "null".to_owned(),
    }
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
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
    out.push('"');
    out
}
