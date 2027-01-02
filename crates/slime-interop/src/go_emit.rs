//! Typed Go cgo cartridge emitter (`go.mod`, `<mod>.go`).
//!
//! Shares large slices zero-copy via `unsafe.SliceData`, bridges `context.Context`
//! cancellation, protects callbacks via a mutex-guarded handle registry, enforces
//! `runtime.LockOSThread` affinity, and pairs `Close()` with `runtime.SetFinalizer`.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use crate::abi::{to_pascal_case, AbiError, AbiType, ExportModule};
use crate::c_emit::validate_c_names;

/// Options for [`emit_go_package`].
#[derive(Debug, Clone)]
pub struct GoEmitOptions {
    /// Go module path written to `go.mod` (e.g. `"example.com/slime/bufproc"`).
    pub go_module: String,
    /// Native library base name linked via `-l<lib>`.
    pub lib_name: String,
    /// Go language version string.
    pub go_version: String,
}

impl Default for GoEmitOptions {
    fn default() -> Self {
        Self {
            go_module: "slime.local/generated".to_owned(),
            lib_name: String::new(),
            go_version: "1.22".to_owned(),
        }
    }
}

/// Files comprising an installable Go cgo package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoPackageFiles {
    /// `go.mod` manifest.
    pub go_mod: String,
    /// `<mod>.go` cgo wrapper source.
    pub go_src: String,
}

fn is_go_slice_scalar(ty: &AbiType) -> bool {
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
            | AbiType::Isize
            | AbiType::Usize
            | AbiType::F32
            | AbiType::F64
    )
}

fn go_type_contains(module: &ExportModule, ty: &AbiType, pred: &impl Fn(&AbiType) -> bool) -> bool {
    if pred(ty) {
        return true;
    }
    match ty {
        AbiType::Struct(id) => module.structs[id.0].fields.iter().any(|f| go_type_contains(module, &f.ty, pred)),
        AbiType::Enum(id) => module.enums[id.0]
            .variants
            .iter()
            .filter_map(|v| v.payload.as_ref())
            .any(|p| go_type_contains(module, p, pred)),
        AbiType::Array(inner, _) | AbiType::Option(inner) => go_type_contains(module, inner, pred),
        AbiType::Tuple(elems) => elems.iter().any(|e| go_type_contains(module, e, pred)),
        AbiType::Result { ok, err } => go_type_contains(module, ok, pred) || go_type_contains(module, err, pred),
        _ => false,
    }
}

fn validate_go_type(module: &ExportModule, ty: &AbiType) -> Result<(), AbiError> {
    fn check(module: &ExportModule, ty: &AbiType, visiting: &mut Vec<(u8, usize)>) -> Result<(), AbiError> {
        match ty {
            AbiType::Void
            | AbiType::Bool
            | AbiType::I8
            | AbiType::U8
            | AbiType::I16
            | AbiType::U16
            | AbiType::I32
            | AbiType::U32
            | AbiType::I64
            | AbiType::U64
            | AbiType::Isize
            | AbiType::Usize
            | AbiType::F32
            | AbiType::F64
            | AbiType::Vec2
            | AbiType::Vec3
            | AbiType::Vec4
            | AbiType::Mat4
            | AbiType::Handle(_)
            | AbiType::CallerBuffer
            | AbiType::OwnedBuffer
            | AbiType::AbiError
            | AbiType::Str => Ok(()),
            AbiType::Array(elem, len) => {
                if u64::try_from(*len).unwrap_or(u64::MAX) > u64::from(u32::MAX) {
                    return Err(AbiError::InvalidSliceElement {
                        detail: format!("Go cgo emitter array length {len} exceeds u32::MAX"),
                    });
                }
                check(module, elem, visiting)
            }
            AbiType::Enum(id) => {
                if module.enums[id.0].is_unit_only() {
                    return Ok(());
                }
                if visiting.contains(&(1, id.0)) {
                    return Err(AbiError::CyclicType { name: module.enums[id.0].name.clone() });
                }
                visiting.push((1, id.0));
                for v in &module.enums[id.0].variants {
                    if let Some(p) = &v.payload {
                        check(module, p, visiting)?;
                    }
                }
                visiting.pop();
                Ok(())
            }
            AbiType::Struct(id) => {
                if visiting.contains(&(0, id.0)) {
                    return Err(AbiError::CyclicType { name: module.structs[id.0].name.clone() });
                }
                visiting.push((0, id.0));
                for f in &module.structs[id.0].fields {
                    check(module, &f.ty, visiting)?;
                }
                visiting.pop();
                Ok(())
            }
            AbiType::Slice { elem, .. } => {
                if is_go_slice_scalar(elem) {
                    Ok(())
                } else {
                    Err(AbiError::InvalidSliceElement {
                        detail: format!("Go cgo emitter does not yet support non-scalar Slice element {elem:?}"),
                    })
                }
            }
            AbiType::Option(inner) => {
                if matches!(inner.as_ref(), AbiType::Void) {
                    return Err(AbiError::InvalidSliceElement {
                        detail: "Go cgo emitter does not support Option<Void>".to_owned(),
                    });
                }
                check(module, inner, visiting)
            }
            AbiType::Tuple(elems) => {
                if elems.is_empty() {
                    return Err(AbiError::InvalidSliceElement {
                        detail: "Go cgo emitter does not support empty Tuple".to_owned(),
                    });
                }
                for e in elems {
                    check(module, e, visiting)?;
                }
                Ok(())
            }
            AbiType::Result { ok, err } => {
                check(module, ok, visiting)?;
                check(module, err, visiting)
            }
            AbiType::Callback { params, ret, .. } => {
                for p in params {
                    check(module, p, visiting)?;
                }
                check(module, ret, visiting)
            }
            AbiType::AsyncCompletion { result } => check(module, result, visiting),
        }
    }
    check(module, ty, &mut Vec::new())
}

fn go_needs_unsafe(module: &ExportModule) -> bool {
    fn scan(module: &ExportModule, ty: &AbiType) -> bool {
        match ty {
            AbiType::Slice { .. }
            | AbiType::Str
            | AbiType::Callback { .. }
            | AbiType::AsyncCompletion { .. }
            | AbiType::CallerBuffer
            | AbiType::OwnedBuffer
            | AbiType::AbiError => true,
            AbiType::Struct(id) => module.structs[id.0].fields.iter().any(|f| scan(module, &f.ty)),
            AbiType::Enum(id) => module.enums[id.0]
                .variants
                .iter()
                .filter_map(|v| v.payload.as_ref())
                .any(|p| scan(module, p)),
            AbiType::Array(inner, _) | AbiType::Option(inner) => scan(module, inner),
            AbiType::Tuple(elems) => elems.iter().any(|e| scan(module, e)),
            AbiType::Result { ok, err } => scan(module, ok) || scan(module, err),
            _ => false,
        }
    }
    module
        .functions
        .iter()
        .any(|f| f.params.iter().any(|p| scan(module, &p.ty)) || scan(module, &f.ret))
}

fn go_c_type_name(module: &ExportModule, ty: &AbiType) -> String {
    match ty {
        AbiType::Void => "void".to_owned(),
        AbiType::Bool | AbiType::U8 => "uint8_t".to_owned(),
        AbiType::I8 => "int8_t".to_owned(),
        AbiType::I16 => "int16_t".to_owned(),
        AbiType::U16 => "uint16_t".to_owned(),
        AbiType::I32 => "int32_t".to_owned(),
        AbiType::U32 => "uint32_t".to_owned(),
        AbiType::I64 => "int64_t".to_owned(),
        AbiType::U64 => "uint64_t".to_owned(),
        AbiType::Isize => "ptrdiff_t".to_owned(),
        AbiType::Usize => "size_t".to_owned(),
        AbiType::F32 => "float".to_owned(),
        AbiType::F64 => "double".to_owned(),
        AbiType::Vec2 => "SlimeVec2".to_owned(),
        AbiType::Vec3 => "SlimeVec3".to_owned(),
        AbiType::Vec4 => "SlimeVec4".to_owned(),
        AbiType::Mat4 => "SlimeMat4".to_owned(),
        AbiType::Str => "SlimeStr".to_owned(),
        AbiType::CallerBuffer => "SlimeCallerBuffer".to_owned(),
        AbiType::OwnedBuffer => "SlimeOwnedBuffer".to_owned(),
        AbiType::AbiError => "SlimeAbiError".to_owned(),
        AbiType::Struct(id) => module.structs[id.0].name.clone(),
        AbiType::Enum(id) => module.enums[id.0].name.clone(),
        AbiType::Handle(id) => module.handles[id.0].name.clone(),
        _ => format!("Slime{}", module.mangle_type_name(ty)),
    }
}

fn emit_go_c_union_helpers(module: &ExportModule, cgo: &mut String) {
    for e in &module.enums {
        if e.is_unit_only() {
            continue;
        }
        let ename = &e.name;
        for v in &e.variants {
            if let Some(p) = &v.payload {
                let p_c = go_c_type_name(module, p);
                let _ = writeln!(
                    cgo,
                    "static inline void slime_go_set_{ename}_{}({ename} *dst, {p_c} val) {{ dst->tag = {ename}_{}; dst->payload.{} = val; }}\n\
                     static inline {p_c} slime_go_get_{ename}_{}({ename} src) {{ return src.payload.{}; }}",
                    v.name, v.name, v.name, v.name, v.name
                );
            }
        }
    }
    for ty in module.collect_helper_types() {
        if let AbiType::Result { ok, err } = &ty {
            let rname = format!("Slime{}", module.mangle_type_name(&ty));
            if !matches!(ok.as_ref(), AbiType::Void) {
                let ok_c = go_c_type_name(module, ok);
                let _ = writeln!(
                    cgo,
                    "static inline void slime_go_set_{rname}_ok({rname} *dst, {ok_c} val) {{ dst->is_ok = 1u; dst->payload.ok = val; }}\n\
                     static inline {ok_c} slime_go_get_{rname}_ok({rname} src) {{ return src.payload.ok; }}"
                );
            }
            if !matches!(err.as_ref(), AbiType::Void) {
                let err_c = go_c_type_name(module, err);
                let _ = writeln!(
                    cgo,
                    "static inline void slime_go_set_{rname}_err({rname} *dst, {err_c} val) {{ dst->is_ok = 0u; dst->payload.err = val; }}\n\
                     static inline {err_c} slime_go_get_{rname}_err({rname} src) {{ return src.payload.err; }}"
                );
            }
        }
    }
}

fn is_direct_go_cast(ty: &AbiType) -> bool {
    matches!(
        ty,
        AbiType::Bool | AbiType::I8 | AbiType::U8 | AbiType::I16 | AbiType::U16
            | AbiType::I32 | AbiType::U32 | AbiType::I64 | AbiType::U64
            | AbiType::Isize | AbiType::Usize | AbiType::F32 | AbiType::F64
    )
}

fn go_is_composite(module: &ExportModule, ty: &AbiType) -> bool {
    match ty {
        AbiType::Struct(_)
        | AbiType::Tuple(_)
        | AbiType::Option(_)
        | AbiType::Result { .. }
        | AbiType::Callback { .. }
        | AbiType::AsyncCompletion { .. }
        | AbiType::Array(_, _) => true,
        AbiType::Enum(id) => !module.enums[id.0].is_unit_only(),
        _ => false,
    }
}

fn go_struct_field_to_c(
    module: &ExportModule,
    ty: &AbiType,
    vexpr: &str,
    out_expr: &str,
    ind: &str,
    out: &mut String,
) {
    if let AbiType::Array(elem, len) = ty {
        let idx = format!("_i{}", ind.len());
        let _ = writeln!(out, "{ind}for {idx} := 0; {idx} < {len}; {idx}++ {{");
        let sub = format!("{ind}    ");
        go_struct_field_to_c(module, elem, &format!("{vexpr}[{idx}]"), &format!("{out_expr}[{idx}]"), &sub, out);
        let _ = writeln!(out, "{ind}}}");
        return;
    }
    let _ = writeln!(out, "{ind}{out_expr} = {}", go_expr_to_c(module, ty, vexpr));
}

fn go_struct_field_from_c(
    module: &ExportModule,
    ty: &AbiType,
    cexpr: &str,
    out_expr: &str,
    ind: &str,
    out: &mut String,
) {
    if let AbiType::Array(elem, len) = ty {
        let idx = format!("_i{}", ind.len());
        let _ = writeln!(out, "{ind}for {idx} := 0; {idx} < {len}; {idx}++ {{");
        let sub = format!("{ind}    ");
        go_struct_field_from_c(module, elem, &format!("{cexpr}[{idx}]"), &format!("{out_expr}[{idx}]"), &sub, out);
        let _ = writeln!(out, "{ind}}}");
        return;
    }
    let _ = writeln!(out, "{ind}{out_expr} = {}", go_expr_from_c(module, ty, cexpr));
}

fn emit_go_type_defs_and_conv(
    module: &ExportModule,
    ty: &AbiType,
    emitted: &mut BTreeSet<String>,
    out: &mut String,
) {
    let type_needs_tmp = go_type_contains(module, ty, &|t| matches!(t, AbiType::Str | AbiType::Slice { .. }));
    let tmp_param = if type_needs_tmp { ", _tmps *[]unsafe.Pointer, _wbs *[]func()" } else { "" };
    match ty {
        AbiType::Array(elem, len) => {
            let name = format!("Slime{}", module.mangle_type_name(ty));
            if !emitted.insert(format!("H:{name}")) {
                return;
            }
            emit_go_type_defs_and_conv(module, elem, emitted, out);
            let gt = go_type(module, ty);
            let _ = writeln!(out, "func toC_{name}(v {gt}{tmp_param}) C.{name} {{\n    var out C.{name}");
            let _ = writeln!(out, "    for _i := 0; _i < {len}; _i++ {{\n        out.data[_i] = {}\n    }}\n    return out\n}}\n", go_expr_to_c(module, elem, "v[_i]"));
            let _ = writeln!(out, "func fromC_{name}(c C.{name}) {gt} {{\n    var out {gt}");
            let _ = writeln!(out, "    for _i := 0; _i < {len}; _i++ {{\n        out[_i] = {}\n    }}\n    return out\n}}\n", go_expr_from_c(module, elem, "c.data[_i]"));
        }
        AbiType::Struct(id) => {
            let s = &module.structs[id.0];
            if !emitted.insert(format!("S:{}", s.name)) {
                return;
            }
            for f in &s.fields {
                emit_go_type_defs_and_conv(module, &f.ty, emitted, out);
            }
            let sname = &s.name;
            let _ = writeln!(out, "type {sname} struct {{");
            for f in &s.fields {
                let _ = writeln!(out, "    {} {}", to_pascal_case(&f.name), go_type(module, &f.ty));
            }
            out.push_str("}\n\n");
            let _ = writeln!(out, "func toC_{sname}(v {sname}{tmp_param}) C.{sname} {{\n    var out C.{sname}");
            for f in &s.fields {
                let gf = to_pascal_case(&f.name);
                go_struct_field_to_c(module, &f.ty, &format!("v.{gf}"), &format!("out.{}", f.name), "    ", out);
            }
            out.push_str("    return out\n}\n\n");
            let _ = writeln!(out, "func fromC_{sname}(c C.{sname}) {sname} {{\n    var out {sname}");
            for f in &s.fields {
                let gf = to_pascal_case(&f.name);
                go_struct_field_from_c(module, &f.ty, &format!("c.{}", f.name), &format!("out.{gf}"), "    ", out);
            }
            out.push_str("    return out\n}\n\n");
        }
        AbiType::Enum(id) => {
            let e = &module.enums[id.0];
            if e.is_unit_only() || !emitted.insert(format!("E:{}", e.name)) {
                return;
            }
            for v in &e.variants {
                if let Some(p) = &v.payload {
                    emit_go_type_defs_and_conv(module, p, emitted, out);
                }
            }
            let ename = &e.name;
            out.push_str("const (\n");
            for v in &e.variants {
                let _ = writeln!(out, "    {ename}{} int32 = {}", to_pascal_case(&v.name), v.tag);
            }
            out.push_str(")\n\n");
            let _ = writeln!(out, "type {ename} struct {{\n    Tag int32");
            for v in &e.variants {
                if let Some(p) = &v.payload {
                    let _ = writeln!(out, "    {} {}", to_pascal_case(&v.name), go_type(module, p));
                }
            }
            out.push_str("}\n\n");
            let _ = writeln!(out, "func toC_{ename}(v {ename}{tmp_param}) C.{ename} {{\n    var out C.{ename}\n    out.tag = C.int32_t(v.Tag)\n    switch v.Tag {{");
            for v in &e.variants {
                if let Some(p) = &v.payload {
                    let _ = writeln!(out, "    case {}:\n        C.slime_go_set_{ename}_{}(&out, {})", v.tag, v.name, go_expr_to_c(module, p, &format!("v.{}", to_pascal_case(&v.name))));
                } else {
                    let _ = writeln!(out, "    case {}:", v.tag);
                }
            }
            out.push_str("    default:\n        panic(\"slime: invalid enum tag\")\n    }\n    return out\n}\n\n");
            let _ = writeln!(out, "func fromC_{ename}(c C.{ename}) {ename} {{\n    out := {ename}{{Tag: int32(c.tag)}}\n    switch out.Tag {{");
            for v in &e.variants {
                if let Some(p) = &v.payload {
                    let _ = writeln!(out, "    case {}:\n        out.{} = {}", v.tag, to_pascal_case(&v.name), go_expr_from_c(module, p, &format!("C.slime_go_get_{ename}_{}(c)", v.name)));
                } else {
                    let _ = writeln!(out, "    case {}:", v.tag);
                }
            }
            out.push_str("    default:\n        panic(\"slime: invalid enum tag\")\n    }\n    return out\n}\n\n");
        }
        AbiType::Tuple(elems) => {
            let name = format!("Slime{}", module.mangle_type_name(ty));
            if !emitted.insert(format!("H:{name}")) {
                return;
            }
            for e in elems {
                emit_go_type_defs_and_conv(module, e, emitted, out);
            }
            let _ = writeln!(out, "type {name} struct {{");
            for (i, e) in elems.iter().enumerate() {
                let _ = writeln!(out, "    F{i} {}", go_type(module, e));
            }
            out.push_str("}\n\n");
            let _ = writeln!(out, "func toC_{name}(v {name}{tmp_param}) C.{name} {{\n    var out C.{name}");
            for (i, e) in elems.iter().enumerate() {
                let _ = writeln!(out, "    out._{i} = {}", go_expr_to_c(module, e, &format!("v.F{i}")));
            }
            out.push_str("    return out\n}\n\n");
            let _ = writeln!(out, "func fromC_{name}(c C.{name}) {name} {{\n    return {name}{{");
            for (i, e) in elems.iter().enumerate() {
                let _ = writeln!(out, "        F{i}: {},", go_expr_from_c(module, e, &format!("c._{i}")));
            }
            out.push_str("    }\n}\n\n");
        }
        AbiType::Option(inner) => {
            let name = format!("Slime{}", module.mangle_type_name(ty));
            if !emitted.insert(format!("H:{name}")) {
                return;
            }
            emit_go_type_defs_and_conv(module, inner, emitted, out);
            let _ = writeln!(out, "type {name} struct {{\n    IsSome bool\n    Value {}\n}}\n", go_type(module, inner));
            let _ = writeln!(
                out,
                "func toC_{name}(v {name}{tmp_param}) C.{name} {{\n    var out C.{name}\n    if v.IsSome {{ out.is_some = 1; out.value = {} }}\n    return out\n}}\n",
                go_expr_to_c(module, inner, "v.Value")
            );
            let _ = writeln!(
                out,
                "func fromC_{name}(c C.{name}) {name} {{\n    out := {name}{{IsSome: c.is_some != 0}}\n    if out.IsSome {{ out.Value = {} }}\n    return out\n}}\n",
                go_expr_from_c(module, inner, "c.value")
            );
        }
        AbiType::Result { ok, err } => {
            let name = format!("Slime{}", module.mangle_type_name(ty));
            if !emitted.insert(format!("H:{name}")) {
                return;
            }
            emit_go_type_defs_and_conv(module, ok, emitted, out);
            emit_go_type_defs_and_conv(module, err, emitted, out);
            let has_ok = !matches!(ok.as_ref(), AbiType::Void);
            let has_err = !matches!(err.as_ref(), AbiType::Void);
            let _ = writeln!(out, "type {name} struct {{\n    IsOk bool");
            if has_ok {
                let _ = writeln!(out, "    Ok {}", go_type(module, ok));
            }
            if has_err {
                let _ = writeln!(out, "    Err {}", go_type(module, err));
            }
            out.push_str("}\n\n");
            let _ = writeln!(out, "func toC_{name}(v {name}{tmp_param}) C.{name} {{\n    var out C.{name}\n    if v.IsOk {{\n        out.is_ok = 1");
            if has_ok {
                let _ = writeln!(out, "        C.slime_go_set_{name}_ok(&out, {})", go_expr_to_c(module, ok, "v.Ok"));
            }
            out.push_str("    } else {\n");
            if has_err {
                let _ = writeln!(out, "        C.slime_go_set_{name}_err(&out, {})", go_expr_to_c(module, err, "v.Err"));
            }
            out.push_str("    }\n    return out\n}\n\n");
            let _ = writeln!(out, "func fromC_{name}(c C.{name}) {name} {{\n    out := {name}{{IsOk: c.is_ok != 0}}");
            if has_ok {
                let _ = writeln!(out, "    if out.IsOk {{ out.Ok = {} }}", go_expr_from_c(module, ok, &format!("C.slime_go_get_{name}_ok(c)")));
            }
            if has_err {
                let _ = writeln!(out, "    if !out.IsOk {{ out.Err = {} }}", go_expr_from_c(module, err, &format!("C.slime_go_get_{name}_err(c)")));
            }
            out.push_str("    return out\n}\n\n");
        }
        AbiType::Callback { .. } => {
            let name = format!("Slime{}", module.mangle_type_name(ty));
            if !emitted.insert(format!("H:{name}")) {
                return;
            }
            let _ = writeln!(out, "type {name} struct {{ Fn unsafe.Pointer; UserData unsafe.Pointer; DropCtx unsafe.Pointer; Flags uint32; Reserved uint32 }}\n");
            let _ = writeln!(
                out,
                "func toC_{name}(v {name}{tmp_param}) C.{name} {{\n    var out C.{name}\n    out.fn = (C.{name}_Fn)(v.Fn)\n    out.user_data = v.UserData\n    out.drop_ctx = (*[0]byte)(v.DropCtx)\n    out.flags = C.uint32_t(v.Flags)\n    out.reserved = C.uint32_t(v.Reserved)\n    return out\n}}\n\
                 func fromC_{name}(c C.{name}) {name} {{\n    return {name}{{Fn: unsafe.Pointer(c.fn), UserData: c.user_data, DropCtx: unsafe.Pointer(c.drop_ctx), Flags: uint32(c.flags), Reserved: uint32(c.reserved)}}\n}}\n"
            );
        }
        AbiType::AsyncCompletion { .. } => {
            let name = format!("Slime{}", module.mangle_type_name(ty));
            if !emitted.insert(format!("H:{name}")) {
                return;
            }
            let _ = writeln!(out, "type {name} struct {{ OnComplete unsafe.Pointer; UserData unsafe.Pointer; DropCtx unsafe.Pointer; Cancel unsafe.Pointer; State uint32; Reserved uint32 }}\n");
            let _ = writeln!(
                out,
                "func toC_{name}(v {name}{tmp_param}) C.{name} {{\n    var out C.{name}\n    out.on_complete = (C.{name}_Fn)(v.OnComplete)\n    out.user_data = v.UserData\n    out.drop_ctx = (*[0]byte)(v.DropCtx)\n    out.cancel = (*C.SlimeCancelToken)(v.Cancel)\n    out.state = C.uint32_t(v.State)\n    out.reserved = C.uint32_t(v.Reserved)\n    return out\n}}\n\
                 func fromC_{name}(c C.{name}) {name} {{\n    return {name}{{OnComplete: unsafe.Pointer(c.on_complete), UserData: c.user_data, DropCtx: unsafe.Pointer(c.drop_ctx), Cancel: unsafe.Pointer(c.cancel), State: uint32(c.state), Reserved: uint32(c.reserved)}}\n}}\n"
            );
        }
        _ => {}
    }
}

fn go_expr_to_c(module: &ExportModule, ty: &AbiType, expr: &str) -> String {
    let tmp_arg = if go_type_contains(module, ty, &|t| matches!(t, AbiType::Str | AbiType::Slice { .. })) {
        ", _tmps, _wbs"
    } else {
        ""
    };
    match ty {
        AbiType::Bool => format!("func() C.uint8_t {{ if {expr} {{ return 1 }}; return 0 }}()"),
        AbiType::Str => format!("slimeGoStrToC({expr}, _tmps)"),
        AbiType::Slice { elem, mutable } => {
            let sname = format!("C.Slime{}", module.mangle_type_name(ty));
            let c_elem = go_c_elem(elem);
            let go_elem = go_type(module, elem);
            let wb = if *mutable { "true" } else { "false" };
            format!(
                "func() {sname} {{ _v := {expr}; var _out {sname}; if len(_v) > 0 {{ _esz := unsafe.Sizeof(_v[0]); if uint64(len(_v)) > uint64(0x7fffffff) / uint64(_esz) {{ panic(\"slime slice byte length overflow\") }}; _n := C.size_t(len(_v)) * C.size_t(_esz); _p := C.malloc(_n); if _p == nil {{ panic(\"slime cgo malloc failed\") }}; C.memcpy(_p, unsafe.Pointer(unsafe.SliceData(_v)), _n); *_tmps = append(*_tmps, _p); if {wb} {{ _dst := _v; _src := _p; _nb := int(_n); *_wbs = append(*_wbs, func() {{ copy(unsafe.Slice((*byte)(unsafe.Pointer(unsafe.SliceData(_dst))), _nb), unsafe.Slice((*byte)(_src), _nb)) }}) }}; _out.ptr = (*C.{c_elem})(_p); _out.len = C.size_t(len(_v)); _ = (*{go_elem})(nil) }}; return _out }}()"
            )
        }
        AbiType::Struct(id) => format!("toC_{}({expr}{tmp_arg})", module.structs[id.0].name),
        AbiType::Enum(id) if module.enums[id.0].is_unit_only() => format!("C.int32_t({expr})"),
        AbiType::Enum(id) => format!("toC_{}({expr}{tmp_arg})", module.enums[id.0].name),
        AbiType::Array(_, _)
        | AbiType::Tuple(_)
        | AbiType::Option(_)
        | AbiType::Result { .. }
        | AbiType::Callback { .. }
        | AbiType::AsyncCompletion { .. } => {
            format!("toC_Slime{}({expr}{tmp_arg})", module.mangle_type_name(ty))
        }
        AbiType::Handle(_) => format!("{expr}.raw"),
        AbiType::Vec2 | AbiType::Vec3 | AbiType::Vec4 | AbiType::Mat4
        | AbiType::CallerBuffer | AbiType::OwnedBuffer | AbiType::AbiError => expr.to_owned(),
        _ if is_direct_go_cast(ty) => format!("{}({expr})", go_c_type(ty)),
        _ => format!("*(*C.{})(unsafe.Pointer(&{expr}))", go_c_type_name(module, ty)),
    }
}

fn go_expr_from_c(module: &ExportModule, ty: &AbiType, expr: &str) -> String {
    match ty {
        AbiType::Bool => format!("({expr}) != 0"),
        AbiType::Str => format!("slimeGoStrFromC({expr})"),
        AbiType::Slice { elem, .. } => {
            let gt = go_type(module, elem);
            format!(
                "func() []{gt} {{ _s := {expr}; if _s.ptr == nil || _s.len == 0 {{ return nil }}; if uint64(_s.len) > 0x7fffffff {{ panic(\"slime slice length exceeds cgo limit\") }}; return unsafe.Slice((*{gt})(unsafe.Pointer(_s.ptr)), int(_s.len)) }}()"
            )
        }
        AbiType::Struct(id) => format!("fromC_{}({expr})", module.structs[id.0].name),
        AbiType::Enum(id) if module.enums[id.0].is_unit_only() => format!("int32({expr})"),
        AbiType::Enum(id) => format!("fromC_{}({expr})", module.enums[id.0].name),
        AbiType::Array(_, _)
        | AbiType::Tuple(_)
        | AbiType::Option(_)
        | AbiType::Result { .. }
        | AbiType::Callback { .. }
        | AbiType::AsyncCompletion { .. } => {
            format!("fromC_Slime{}({expr})", module.mangle_type_name(ty))
        }
        AbiType::Handle(id) => format!("new{}({expr})", module.handles[id.0].name),
        AbiType::Vec2 | AbiType::Vec3 | AbiType::Vec4 | AbiType::Mat4
        | AbiType::CallerBuffer | AbiType::OwnedBuffer | AbiType::AbiError => expr.to_owned(),
        _ if is_direct_go_cast(ty) => format!("{}({expr})", go_type(module, ty)),
        _ => format!("*(*{})(unsafe.Pointer(&{expr}))", go_type(module, ty)),
    }
}

fn go_needs_c_tmp(module: &ExportModule) -> bool {
    module.functions.iter().any(|f| {
        f.params.iter().any(|p| {
            go_is_composite(module, &p.ty)
                && go_type_contains(module, &p.ty, &|t| matches!(t, AbiType::Str | AbiType::Slice { .. }))
        })
    })
}

fn go_needs_str_from_c(module: &ExportModule) -> bool {
    module.functions.iter().any(|f| {
        go_type_contains(module, &f.ret, &|t| matches!(t, AbiType::Str))
            || f.params.iter().any(|p| go_type_contains(module, &p.ty, &|t| matches!(t, AbiType::Str)))
    })
        || module.structs.iter().any(|s| s.fields.iter().any(|f| go_type_contains(module, &f.ty, &|t| matches!(t, AbiType::Str))))
        || module.enums.iter().any(|e| e.variants.iter().filter_map(|v| v.payload.as_ref()).any(|p| go_type_contains(module, p, &|t| matches!(t, AbiType::Str))))
}

fn go_ident(raw: &str) -> String {
    if matches!(
        raw,
        "break" | "case" | "chan" | "const" | "continue" | "default" | "defer" | "else"
            | "fallthrough" | "for" | "func" | "go" | "goto" | "if" | "import" | "interface"
            | "map" | "package" | "range" | "return" | "select" | "struct" | "switch" | "type"
            | "var"
    ) {
        format!("{raw}_")
    } else {
        raw.to_owned()
    }
}

/// Emits a typed Go cgo package with zero-copy slice pointers and lifecycle guards.
pub fn emit_go_package(
    module: &ExportModule,
    options: &GoEmitOptions,
) -> Result<GoPackageFiles, AbiError> {
    module.validate()?;
    validate_c_names(module)?;
    for s in &module.structs {
        for f in &s.fields {
            validate_go_type(module, &f.ty)?;
        }
    }
    for e in &module.enums {
        for v in &e.variants {
            if let Some(p) = &v.payload {
                validate_go_type(module, p)?;
            }
        }
    }
    for f in &module.functions {
        for p in &f.params {
            validate_go_type(module, &p.ty)?;
        }
        validate_go_type(module, &f.ret)?;
    }

    let pkg = module.name.replace('-', "_");
    let lib = if options.lib_name.is_empty() {
        module.name.as_str()
    } else {
        options.lib_name.as_str()
    };

    let needs_tmp = go_needs_c_tmp(module);
    let needs_str_from_c = go_needs_str_from_c(module);
    let go_mod = format!("module {}\n\ngo {}\n", options.go_module, options.go_version);

    let mut go = String::with_capacity(6144);
    let _ = writeln!(go, "// Generated by slime-interop for module `{}` — do not edit.", module.name);
    let _ = writeln!(go, "package {pkg}\n");
    let _ = writeln!(go, "/*");
    let _ = writeln!(go, "#cgo LDFLAGS: -L. -l{lib}");
    if needs_tmp {
        go.push_str("#include <stdlib.h>\n#include <string.h>\n");
    }
    let _ = writeln!(go, "#include \"{}.h\"", module.name);
    emit_go_c_union_helpers(module, &mut go);
    let _ = writeln!(go, "*/");
    let uses_unsafe = go_needs_unsafe(module);
    let unsafe_import = if uses_unsafe { "    \"unsafe\"\n" } else { "" };
    let _ = writeln!(
        go,
        "import \"C\"\n\n\
         import (\n\
         \x20   \"context\"\n\
         \x20   \"errors\"\n\
         \x20   \"runtime\"\n\
         \x20   \"sync\"\n\
         \x20   \"sync/atomic\"\n\
         {unsafe_import}\
         )\n"
    );
    go.push_str(
        "type CancelToken struct {\n\
         \x20   cancelled atomic.Uint32\n\
         }\n\n\
         func (t *CancelToken) Cancel() { t.cancelled.Store(1) }\n\
         func (t *CancelToken) IsCancelled() bool { return t.cancelled.Load() != 0 }\n\
         func NewCancelTokenFromContext(ctx context.Context) (*CancelToken, func()) {\n\
         \x20   tok := &CancelToken{}\n\
         \x20   stop := context.AfterFunc(ctx, tok.Cancel)\n\
         \x20   return tok, func() { stop() }\n\
         }\n\n\
         type RetainedBuffer struct {\n\
         \x20   active    atomic.Bool\n\
         \x20   keep      any\n\
         \x20   onRelease func()\n\
         \x20   mu        sync.Mutex\n\
         }\n\n\
         func RetainBuffer[T any](buf []T, onRelease func()) *RetainedBuffer {\n\
         \x20   r := &RetainedBuffer{keep: buf, onRelease: onRelease}\n\
         \x20   r.active.Store(true)\n\
         \x20   return r\n\
         }\n\n\
         func (r *RetainedBuffer) Active() bool { return r.active.Load() }\n\
         func (r *RetainedBuffer) Release() {\n\
         \x20   r.mu.Lock()\n\
         \x20   if !r.active.CompareAndSwap(true, false) { r.mu.Unlock(); return }\n\
         \x20   cb := r.onRelease\n\
         \x20   r.onRelease = nil\n\
         \x20   r.keep = nil\n\
         \x20   r.mu.Unlock()\n\
         \x20   if cb != nil { cb() }\n\
         }\n\n\
         type ThreadAffinity struct {\n\
         \x20   locked atomic.Bool\n\
         }\n\n\
         func NewThreadAffinity() *ThreadAffinity {\n\
         \x20   runtime.LockOSThread()\n\
         \x20   a := &ThreadAffinity{}\n\
         \x20   a.locked.Store(true)\n\
         \x20   return a\n\
         }\n\n\
         func (a *ThreadAffinity) Release() {\n\
         \x20   if a.locked.CompareAndSwap(true, false) { runtime.UnlockOSThread() }\n\
         }\n\n\
         var ErrDisposed = errors.New(\"slime handle already closed\")\n\n\
         type CallbackRegistry struct {\n\
         \x20   mu   sync.Mutex\n\
         \x20   next uint64\n\
         \x20   live map[uint64]any\n\
         }\n\n\
         func NewCallbackRegistry() *CallbackRegistry {\n\
         \x20   return &CallbackRegistry{next: 1, live: make(map[uint64]any)}\n\
         }\n\n\
         func (r *CallbackRegistry) Register(fn any) uint64 {\n\
         \x20   r.mu.Lock(); defer r.mu.Unlock()\n\
         \x20   id := r.next; r.next++\n\
         \x20   r.live[id] = fn\n\
         \x20   return id\n\
         }\n\n\
         func (r *CallbackRegistry) Release(id uint64) {\n\
         \x20   r.mu.Lock(); delete(r.live, id); r.mu.Unlock()\n\
         }\n\n",
    );

    for e in &module.enums {
        if e.is_unit_only() {
            go.push_str("const (\n");
            for v in &e.variants {
                let _ = writeln!(go, "    {}{} int32 = {}", e.name, to_pascal_case(&v.name), v.tag);
            }
            go.push_str(")\n\n");
        }
    }

    if needs_tmp {
        go.push_str(
            "func slimeGoStrToC(s string, tmps *[]unsafe.Pointer) C.SlimeStr {\n\
             \x20   var out C.SlimeStr\n\
             \x20   if len(s) == 0 { return out }\n\
             \x20   p := C.malloc(C.size_t(len(s)))\n\
             \x20   if p == nil { panic(\"slime cgo malloc failed\") }\n\
             \x20   C.memcpy(p, unsafe.Pointer(unsafe.StringData(s)), C.size_t(len(s)))\n\
             \x20   *tmps = append(*tmps, p)\n\
             \x20   out.ptr = (*C.char)(p)\n\
             \x20   out.len = C.size_t(len(s))\n\
             \x20   return out\n\
             }\n\n",
        );
    }
    if needs_str_from_c {
        go.push_str(
            "func slimeGoStrFromC(s C.SlimeStr) string {\n\
             \x20   if s.ptr == nil || s.len == 0 { return \"\" }\n\
             \x20   if uint64(s.len) > 0x7fffffff { panic(\"slime string length exceeds cgo limit\") }\n\
             \x20   return C.GoStringN(s.ptr, C.int(s.len))\n\
             }\n\n",
        );
    }
    let mut emitted_types = BTreeSet::new();
    for i in 0..module.structs.len() {
        emit_go_type_defs_and_conv(module, &AbiType::Struct(crate::abi::StructId(i)), &mut emitted_types, &mut go);
    }
    for (i, e) in module.enums.iter().enumerate() {
        if !e.is_unit_only() {
            emit_go_type_defs_and_conv(module, &AbiType::Enum(crate::abi::EnumId(i)), &mut emitted_types, &mut go);
        }
    }
    for ty in module.collect_helper_types() {
        emit_go_type_defs_and_conv(module, &ty, &mut emitted_types, &mut go);
    }
    for f in &module.functions {
        for p in &f.params {
            if matches!(p.ty, AbiType::Array(_, _)) {
                emit_go_type_defs_and_conv(module, &p.ty, &mut emitted_types, &mut go);
            }
        }
        if matches!(f.ret, AbiType::Array(_, _)) {
            emit_go_type_defs_and_conv(module, &f.ret, &mut emitted_types, &mut go);
        }
    }

    for h in &module.handles {
        let _ = writeln!(go, "type {} struct {{", h.name);
        let _ = writeln!(go, "    raw    C.{}", h.name);
        go.push_str("    closed atomic.Bool\n}\n\n");
        let _ = writeln!(go, "func new{}(raw C.{}) *{} {{", h.name, h.name, h.name);
        let _ = writeln!(go, "    h := &{}{{raw: raw}}", h.name);
        let _ = writeln!(go, "    runtime.SetFinalizer(h, func(x *{}) {{ x.Close() }})", h.name);
        go.push_str("    return h\n}\n\n");
        let _ = writeln!(go, "func (h *{}) Close() error {{", h.name);
        go.push_str("    if h.closed.CompareAndSwap(false, true) {\n");
        go.push_str("        runtime.SetFinalizer(h, nil)\n");
        let _ = writeln!(go, "        C.{}(h.raw)", h.destroy_symbol);
        go.push_str("    }\n    return nil\n}\n\n");
    }

    for f in &module.functions {
        let gname = to_pascal_case(&f.name);
        let params: Vec<String> = f
            .params
            .iter()
            .map(|p| format!("{} {}", go_ident(&p.name), go_type(module, &p.ty)))
            .collect();
        let ret = if matches!(f.ret, AbiType::Void) {
            String::new()
        } else {
            format!(" {}", go_type(module, &f.ret))
        };
        let _ = writeln!(go, "func {gname}({}){ret} {{", params.join(", "));
        let fn_uses_tmp = needs_tmp
            && f.params.iter().any(|p| {
                go_is_composite(module, &p.ty)
                    && go_type_contains(module, &p.ty, &|t| matches!(t, AbiType::Str | AbiType::Slice { .. }))
            });
        if fn_uses_tmp {
            go.push_str("    var _tmpBufs []unsafe.Pointer\n    var _wbFns []func()\n    _tmps := &_tmpBufs\n    _wbs := &_wbFns\n    defer func() { for _, _p := range _tmpBufs { C.free(_p) } }()\n");
        }
        let mut call_args = Vec::new();
        let mut keep_alive = Vec::new();
        for p in &f.params {
            let pname = go_ident(&p.name);
            match &p.ty {
                AbiType::Slice { elem, mutable: _ } => {
                    let sname = format!("C.Slime{}", module.mangle_type_name(&p.ty));
                    let c_elem = go_c_elem(elem);
                    let ptr_cast = format!("(*C.{c_elem})(unsafe.Pointer(unsafe.SliceData({pname})))");
                    let _ = writeln!(go, "    var _s_{pname} {sname}");
                    let _ = writeln!(go, "    if len({pname}) > 0 {{ _s_{pname}.ptr = {ptr_cast}; _s_{pname}.len = C.size_t(len({pname})) }}");
                    keep_alive.push(pname.clone());
                    call_args.push(format!("_s_{pname}"));
                }
                AbiType::Str => {
                    let _ = writeln!(go, "    _b_{pname} := []byte({pname})");
                    let _ = writeln!(go, "    var _st_{pname} C.SlimeStr");
                    let _ = writeln!(go, "    if len(_b_{pname}) > 0 {{ _st_{pname}.ptr = (*C.char)(unsafe.Pointer(unsafe.SliceData(_b_{pname}))); _st_{pname}.len = C.size_t(len(_b_{pname})) }}");
                    keep_alive.push(format!("_b_{pname}"));
                    call_args.push(format!("_st_{pname}"));
                }
                AbiType::Handle(_) => call_args.push(format!("{pname}.raw")),
                AbiType::Array(_, _)
                | AbiType::Struct(_)
                | AbiType::Enum(_)
                | AbiType::Tuple(_)
                | AbiType::Option(_)
                | AbiType::Result { .. }
                | AbiType::Callback { .. }
                | AbiType::AsyncCompletion { .. } => {
                    call_args.push(go_expr_to_c(module, &p.ty, &pname));
                }
                AbiType::Bool => call_args.push(go_expr_to_c(module, &p.ty, &pname)),
                _ => call_args.push(format!("{}({pname})", go_c_type(&p.ty))),
            }
        }
        let call = format!("C.{}({})", f.export_symbol, call_args.join(", "));
        if matches!(f.ret, AbiType::Void) {
            let _ = writeln!(go, "    {call}");
            if fn_uses_tmp {
                go.push_str("    for _, _wb := range _wbFns { _wb() }\n");
            }
            for k in &keep_alive {
                let _ = writeln!(go, "    runtime.KeepAlive({k})");
            }
        } else {
            let _ = writeln!(go, "    _ret := {call}");
            if fn_uses_tmp {
                go.push_str("    for _, _wb := range _wbFns { _wb() }\n");
            }
            for k in &keep_alive {
                let _ = writeln!(go, "    runtime.KeepAlive({k})");
            }
            let _ = writeln!(go, "    return {}", go_expr_from_c(module, &f.ret, "_ret"));
        }
        go.push_str("}\n\n");
    }

    Ok(GoPackageFiles { go_mod, go_src: go })
}

fn go_type(module: &ExportModule, ty: &AbiType) -> String {
    match ty {
        AbiType::Void => String::new(),
        AbiType::Bool => "bool".to_owned(),
        AbiType::I8 => "int8".to_owned(),
        AbiType::U8 => "uint8".to_owned(),
        AbiType::I16 => "int16".to_owned(),
        AbiType::U16 => "uint16".to_owned(),
        AbiType::I32 => "int32".to_owned(),
        AbiType::U32 => "uint32".to_owned(),
        AbiType::Enum(id) if module.enums[id.0].is_unit_only() => "int32".to_owned(),
        AbiType::Enum(id) => module.enums[id.0].name.clone(),
        AbiType::Tuple(_)
        | AbiType::Option(_)
        | AbiType::Result { .. }
        | AbiType::Callback { .. }
        | AbiType::AsyncCompletion { .. } => format!("Slime{}", module.mangle_type_name(ty)),
        AbiType::I64 => "int64".to_owned(),
        AbiType::U64 => "uint64".to_owned(),
        AbiType::Isize => "int".to_owned(),
        AbiType::Usize => "uint".to_owned(),
        AbiType::F32 => "float32".to_owned(),
        AbiType::F64 => "float64".to_owned(),
        AbiType::Str => "string".to_owned(),
        AbiType::Vec2 => "C.SlimeVec2".to_owned(),
        AbiType::Vec3 => "C.SlimeVec3".to_owned(),
        AbiType::Vec4 => "C.SlimeVec4".to_owned(),
        AbiType::Mat4 => "C.SlimeMat4".to_owned(),
        AbiType::CallerBuffer => "C.SlimeCallerBuffer".to_owned(),
        AbiType::OwnedBuffer => "C.SlimeOwnedBuffer".to_owned(),
        AbiType::AbiError => "C.SlimeAbiError".to_owned(),
        AbiType::Slice { elem, .. } => format!("[]{}", go_type(module, elem)),
        AbiType::Array(elem, len) => format!("[{len}]{}", go_type(module, elem)),
        AbiType::Struct(id) => module.structs[id.0].name.clone(),
        AbiType::Handle(id) => format!("*{}", module.handles[id.0].name),
    }
}

fn go_c_type(ty: &AbiType) -> &'static str {
    match ty {
        AbiType::Bool | AbiType::U8 => "C.uint8_t",
        AbiType::I8 => "C.int8_t",
        AbiType::I16 => "C.int16_t",
        AbiType::U16 => "C.uint16_t",
        AbiType::I32 => "C.int32_t",
        AbiType::U32 | AbiType::Enum(_) => "C.uint32_t",
        AbiType::I64 => "C.int64_t",
        AbiType::U64 => "C.uint64_t",
        AbiType::Isize => "C.ptrdiff_t",
        AbiType::Usize => "C.size_t",
        AbiType::F32 => "C.float",
        AbiType::F64 => "C.double",
        _ => "C.uintptr_t",
    }
}

fn go_c_elem(ty: &AbiType) -> &'static str {
    match ty {
        AbiType::U8 | AbiType::Bool => "uint8_t",
        AbiType::I8 => "int8_t",
        AbiType::I16 => "int16_t",
        AbiType::U16 => "uint16_t",
        AbiType::I32 => "int32_t",
        AbiType::U32 => "uint32_t",
        AbiType::I64 => "int64_t",
        AbiType::U64 => "uint64_t",
        AbiType::Isize => "ptrdiff_t",
        AbiType::Usize => "size_t",
        AbiType::F32 => "float",
        AbiType::F64 => "double",
        _ => "uint8_t",
    }
}
