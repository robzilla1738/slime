//! C++17/20 header importer (`clang++ -std=c++17 -Xclang -ast-dump=json`) and
//! one-step dual-side bridge generator.
//!
//! Imports C++ classes, methods, template instantiations, `noexcept` vs throwing
//! exception annotations, and standard container views (`std::string`,
//! `std::string_view`, `std::vector<T>`, `std::span<T>`) with zero-copy view
//! lowering across an `extern "C"` exception-contained shim.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::bind::BindError;

/// Options for [`bind_cpp_header`].
#[derive(Clone, Debug)]
pub struct CppBindOptions {
    /// Path to the C++ header to import.
    pub header: PathBuf,
    /// Logical package/module name.
    pub package_name: String,
    /// Extra `-I` include directories passed to `clang++`.
    pub include_dirs: Vec<PathBuf>,
    /// C++ standard flag (default `"c++17"`).
    pub std: String,
}

impl CppBindOptions {
    /// Creates default C++17 header binding options.
    pub fn new(header: impl Into<PathBuf>, package_name: impl Into<String>) -> Self {
        Self {
            header: header.into(),
            package_name: package_name.into(),
            include_dirs: Vec::new(),
            std: "c++17".to_owned(),
        }
    }
}

/// Extracted C++ parameter metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CppParam {
    /// Parameter name.
    pub name: String,
    /// Original C++ qualified type string.
    pub qual_type: String,
    /// True when lowered as a zero-copy view (`string_view`, `vector&`, `span`, etc.).
    pub zero_copy_view: bool,
}

/// Extracted C++ method metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CppMethod {
    /// Method name.
    pub name: String,
    /// Return type string.
    pub ret_type: String,
    /// Parameters.
    pub params: Vec<CppParam>,
    /// True when declared `noexcept`.
    pub is_noexcept: bool,
    /// True when `const`-qualified.
    pub is_const: bool,
}

/// Extracted C++ class or template specialization metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CppClass {
    /// Class or specialization name.
    pub name: String,
    /// True for `ClassTemplateSpecializationDecl`.
    pub is_template_inst: bool,
    /// Public methods extracted from the declaration.
    pub methods: Vec<CppMethod>,
}

/// Result of importing a C++ header.
#[derive(Clone, Debug)]
pub struct CppBoundHeader {
    /// Source header path string.
    pub source_header: String,
    /// Package name.
    pub package_name: String,
    /// Discovered classes and template instantiations.
    pub classes: Vec<CppClass>,
    /// Discovered top-level functions.
    pub functions: Vec<CppMethod>,
    /// Generated exception-safe `extern "C"` C++ shim source.
    pub c_shim_cpp: String,
    /// Generated Slime FFI surface.
    pub slime_source: String,
    /// Generated one-step shell build script compiling both sides.
    pub build_script_sh: String,
}

/// Invokes `clang++ -Xclang -ast-dump=json -fsyntax-only` and produces a
/// C++ ↔ Slime zero-copy view bridge plus one-step build script.
pub fn bind_cpp_header(opts: &CppBindOptions) -> Result<CppBoundHeader, BindError> {
    let mut cmd = Command::new("clang++");
    cmd.arg(format!("-std={}", opts.std));
    if cfg!(target_os = "macos") {
        if let Ok(o) = Command::new("xcrun").arg("--show-sdk-path").output() {
            if o.status.success() {
                let sdk = String::from_utf8_lossy(&o.stdout).trim().to_owned();
                if !sdk.is_empty() {
                    cmd.arg("-isysroot").arg(sdk);
                }
            }
        }
    }
    for dir in &opts.include_dirs {
        cmd.arg("-I").arg(dir);
    }
    cmd.args(["-Xclang", "-ast-dump=json", "-fsyntax-only"])
        .arg(&opts.header);
    let output = cmd.output().map_err(|e| BindError::ToolIo(e.to_string()))?;
    if !output.status.success() {
        return Err(BindError::ClangFailed(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    let json = String::from_utf8(output.stdout).map_err(|e| BindError::InvalidAstJson(e.to_string()))?;
    parse_cpp_ast_summary(&json, &opts.header, &opts.package_name, &opts.std)
}

fn cpp_header_matches(file: &str, target: &Path) -> bool {
    let cand = Path::new(file);
    let cand_has_dir = cand
        .parent()
        .is_some_and(|p| !p.as_os_str().is_empty() && p != Path::new("."));
    let target_has_dir = target
        .parent()
        .is_some_and(|p| !p.as_os_str().is_empty() && p != Path::new("."));
    if !cand_has_dir && !target_has_dir {
        return cand.file_name() == target.file_name();
    }
    if cand == target {
        return true;
    }
    if let Ok(canon) = fs::canonicalize(cand) {
        if canon == target {
            return true;
        }
    }
    false
}

/// Parses `clang++ -ast-dump=json` output strictly for classes, template instantiations,
/// methods, functions, `noexcept`, and standard container view parameters.
pub fn parse_cpp_ast_summary(
    ast_json: &str,
    header_path: &Path,
    package_name: &str,
    std_ver: &str,
) -> Result<CppBoundHeader, BindError> {
    crate::bind::validate_json(ast_json).map_err(BindError::InvalidAstJson)?;
    let target_key = fs::canonicalize(header_path).unwrap_or_else(|_| header_path.to_path_buf());
    let mut classes: Vec<CppClass> = Vec::new();
    let mut functions: Vec<CppMethod> = Vec::new();

    let mut in_target = false;
    let mut cur_class: Option<usize> = None;
    let mut pending_kind: Option<String> = None;
    let mut pending_name: Option<String> = None;
    let mut pending_qual: Option<String> = None;
    let mut pending_noexcept = false;
    let mut pending_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut class_depth = 0usize;

    let flush_pending = |pending_kind: &mut Option<String>,
                         pending_name: &mut Option<String>,
                         pending_qual: &mut Option<String>,
                         pending_noexcept: &mut bool,
                         in_target: bool,
                         cur_class: &mut Option<usize>,
                         pending_depth: usize,
                         class_depth: &mut usize,
                         classes: &mut Vec<CppClass>,
                         functions: &mut Vec<CppMethod>| {
        let Some(kind) = pending_kind.take() else {
            return;
        };
        let name = pending_name.take().unwrap_or_default();
        let qt = pending_qual.take().unwrap_or_default();
        let ne = *pending_noexcept;
        *pending_noexcept = false;
        if !in_target || name.is_empty() || name.starts_with('_') {
            return;
        }
        match kind.as_str() {
            "CXXRecordDecl" | "ClassTemplateSpecializationDecl" => {
                classes.push(CppClass {
                    name,
                    is_template_inst: kind == "ClassTemplateSpecializationDecl",
                    methods: Vec::new(),
                });
                *cur_class = Some(classes.len() - 1);
                *class_depth = pending_depth;
            }
            "CXXMethodDecl" | "FunctionDecl" => {
                let (ret_type, params, is_const) = split_cpp_fn_sig(&qt);
                let method = CppMethod {
                    name,
                    ret_type,
                    params,
                    is_noexcept: ne,
                    is_const,
                };
                if kind == "CXXMethodDecl" {
                    if let Some(ci) = *cur_class {
                        classes[ci].methods.push(method);
                    }
                } else {
                    functions.push(method);
                }
            }
            _ => {}
        }
    };

    for raw_line in ast_json.lines() {
        let line = raw_line.trim();
        if let Some(k) = extract_str_field(line, "\"kind\":") {
            if matches!(
                k,
                "CXXRecordDecl" | "ClassTemplateSpecializationDecl" | "CXXMethodDecl" | "FunctionDecl"
            ) {
                flush_pending(
                    &mut pending_kind,
                    &mut pending_name,
                    &mut pending_qual,
                    &mut pending_noexcept,
                    in_target,
                    &mut cur_class,
                    pending_depth,
                    &mut class_depth,
                    &mut classes,
                    &mut functions,
                );
                pending_kind = Some(k.to_owned());
                pending_depth = brace_depth;
            }
        }
        if let Some(f) = extract_str_field(line, "\"file\":") {
            in_target = cpp_header_matches(f, &target_key);
        }
        if pending_kind.is_some() {
            if pending_name.is_none() {
                if let Some(n) = extract_str_field(line, "\"name\":") {
                    pending_name = Some(n.to_owned());
                }
            }
            if pending_qual.is_none() {
                if let Some(q) = extract_str_field(line, "\"qualType\":") {
                    pending_qual = Some(q.to_owned());
                }
            }
            if line.contains("noexcept") {
                pending_noexcept = true;
            }
        }
        for ch in line.bytes() {
            if ch == b'{' {
                brace_depth += 1;
            } else if ch == b'}' {
                brace_depth = brace_depth.saturating_sub(1);
                if cur_class.is_some() && brace_depth < class_depth {
                    flush_pending(
                        &mut pending_kind,
                        &mut pending_name,
                        &mut pending_qual,
                        &mut pending_noexcept,
                        in_target,
                        &mut cur_class,
                        pending_depth,
                        &mut class_depth,
                        &mut classes,
                        &mut functions,
                    );
                    cur_class = None;
                }
            }
        }
    }
    flush_pending(
        &mut pending_kind,
        &mut pending_name,
        &mut pending_qual,
        &mut pending_noexcept,
        in_target,
        &mut cur_class,
        pending_depth,
        &mut class_depth,
        &mut classes,
        &mut functions,
    );

    let header_file = header_path.to_string_lossy();
    let pkg = sanitize_cpp_ident(package_name);
    let mut shim = String::new();
    let _ = writeln!(shim, "// Generated exception-safe C++ -> C shim for `{package_name}`.");
    let _ = writeln!(shim, "#include \"{header_file}\"");
    shim.push_str("#include \"slime_abi_v1.h\"\n#include <cstddef>\n#include <cstdint>\n#include <stdexcept>\n#include <string_view>\n#include <vector>\n\n");
    shim.push_str("extern \"C\" {\n");
    for cls in &classes {
        let cname = sanitize_cpp_ident(&cls.name);
        let _ = writeln!(shim, "// class `{}` (template_inst={})", cls.name, cls.is_template_inst);
        let _ = writeln!(shim, "void slime_{pkg}_{cname}_destroy(void *ptr) noexcept {{ delete static_cast<{} *>(ptr); }}", cls.name);
        for m in &cls.methods {
            let mname = sanitize_cpp_ident(&m.name);
            let sym = format!("slime_{pkg}_{cname}_{mname}");
            let is_scalar = is_c_scalar(&m.ret_type);
            let c_args = build_shim_params(&m.params, Some("void *self"));
            let call_args = build_shim_call_args(&m.params);
            let call_expr = format!("static_cast<{} *>(self)->{}({call_args})", cls.name, m.name);
            emit_shim_wrapper(&mut shim, &sym, &c_args, &m.ret_type, &call_expr, m.is_noexcept, is_scalar);
        }
    }
    for f in &functions {
        let fname = sanitize_cpp_ident(&f.name);
        let sym = format!("slime_{pkg}_{fname}");
        let is_scalar = is_c_scalar(&f.ret_type);
        let c_args = build_shim_params(&f.params, None);
        let call_args = build_shim_call_args(&f.params);
        let call_expr = format!("{}({call_args})", f.name);
        emit_shim_wrapper(&mut shim, &sym, &c_args, &f.ret_type, &call_expr, f.is_noexcept, is_scalar);
    }
    shim.push_str("} // extern \"C\"\n");

    let mut slime = String::new();
    let _ = writeln!(slime, "// Generated Slime facade for C++ header `{header_file}`.");
    for cls in &classes {
        let safe_name = sanitize_cpp_ident(&cls.name);
        let _ = writeln!(slime, "pub struct {safe_name}Handle {{}}");
    }
    slime.push_str("\nextern \"c\" {\n");
    for cls in &classes {
        let cname = sanitize_cpp_ident(&cls.name);
        let _ = writeln!(slime, "    pub fn slime_{pkg}_{cname}_destroy(ptr: MutPtr<{cname}Handle>)");
        for m in &cls.methods {
            let mname = sanitize_cpp_ident(&m.name);
            let zc = m.params.iter().filter(|p| p.zero_copy_view).count();
            let _ = writeln!(slime, "    // noexcept={}, zero_copy_views={zc}", m.is_noexcept);
            let _ = writeln!(slime, "    pub fn slime_{pkg}_{cname}_{mname}(self_ptr: MutPtr<{cname}Handle>) -> i32");
        }
    }
    for f in &functions {
        let fname = sanitize_cpp_ident(&f.name);
        let zc = f.params.iter().filter(|p| p.zero_copy_view).count();
        let _ = writeln!(slime, "    // noexcept={}, zero_copy_views={zc}", f.is_noexcept);
        let _ = writeln!(slime, "    pub fn slime_{pkg}_{fname}() -> i32");
    }
    slime.push_str("}\n");

    let build_script_sh = format!(
        "#!/usr/bin/env bash\n\
         set -euo pipefail\n\
         # One-step dual-side C++ + Slime ABI v1 build for `{package_name}`.\n\
         case \"$(uname -s)\" in\n\
           Darwin) EXT=dylib ;;\n\
           MINGW*|MSYS*|CYGWIN*) EXT=dll ;;\n\
           *) EXT=so ;;\n\
         esac\n\
         clang++ -std={std_ver} -O2 -Wall -Wextra -Werror -fPIC -c {package_name}_shim.cpp -o {package_name}_shim.o\n\
         clang -std=c11 -O2 -Wall -Wextra -Werror -fPIC -c slime_abi_v1.c -o slime_abi_v1.o\n\
         clang++ -std={std_ver} -O2 -shared {package_name}_shim.o slime_abi_v1.o -o lib{package_name}.$EXT\n"
    );

    Ok(CppBoundHeader {
        source_header: header_file.to_string(),
        package_name: package_name.to_owned(),
        classes,
        functions,
        c_shim_cpp: shim,
        slime_source: slime,
        build_script_sh,
    })
}

fn is_c_scalar(ty: &str) -> bool {
    matches!(
        ty.trim(),
        "void" | "bool" | "char" | "short" | "int" | "long" | "float" | "double"
            | "int8_t" | "uint8_t" | "int16_t" | "uint16_t" | "int32_t" | "uint32_t"
            | "int64_t" | "uint64_t" | "size_t"
    )
}

fn build_shim_params(params: &[CppParam], self_param: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(s) = self_param {
        parts.push(s.to_owned());
    }
    for p in params {
        if is_c_scalar(&p.qual_type) {
            parts.push(format!("{} {}", p.qual_type, p.name));
        } else if p.qual_type.contains("string_view") {
            parts.push(format!("const char *{}_ptr, size_t {}_len", p.name, p.name));
        } else {
            parts.push(format!("const void *{}", p.name));
        }
    }
    parts.join(", ")
}

fn build_shim_call_args(params: &[CppParam]) -> String {
    params
        .iter()
        .map(|p| {
            if is_c_scalar(&p.qual_type) {
                p.name.clone()
            } else if p.qual_type.contains("string_view") {
                format!("std::string_view({}_ptr, {}_len)", p.name, p.name)
            } else {
                let base = p.qual_type.trim_end_matches('&').trim();
                let base = base.strip_prefix("const ").unwrap_or(base).trim();
                format!("*static_cast<const {base} *>({})", p.name)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn emit_shim_wrapper(
    out: &mut String,
    sym: &str,
    c_args: &str,
    ret_ty: &str,
    call_expr: &str,
    is_noexcept: bool,
    is_scalar: bool,
) {
    let ret_out = if is_scalar && ret_ty.trim() != "void" {
        format!(", {ret_ty} *out_val")
    } else {
        String::new()
    };
    let _ = writeln!(out, "int32_t {sym}({c_args}{ret_out}) noexcept {{");
    let body = if is_scalar && ret_ty.trim() != "void" {
        format!("if (!out_val) return SLIME_ABI_ERR_NULL_PTR; *out_val = {call_expr}; return SLIME_ABI_OK;")
    } else if ret_ty.trim() == "void" {
        format!("{call_expr}; return SLIME_ABI_OK;")
    } else {
        format!("(void)({call_expr}); return SLIME_ABI_OK;")
    };
    if is_noexcept {
        let _ = writeln!(out, "    {body}");
    } else {
        let _ = writeln!(out, "    try {{ {body} }} catch (...) {{ return SLIME_ABI_ERR_PANIC; }}");
    }
    out.push_str("}\n");
}

fn extract_str_field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let idx = line.find(key)?;
    let rest = line[idx + key.len()..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(&rest[..end])
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut angle = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '<' => angle += 1,
            '>' => angle = angle.saturating_sub(1),
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            '[' => bracket += 1,
            ']' => bracket = bracket.saturating_sub(1),
            ',' if angle == 0 && paren == 0 && bracket == 0 => {
                parts.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn split_cpp_fn_sig(qt: &str) -> (String, Vec<CppParam>, bool) {
    let is_const = qt.trim_end().ends_with("const");
    let Some(open) = qt.find('(') else {
        return (qt.to_owned(), Vec::new(), is_const);
    };
    let ret = qt[..open].trim().to_owned();
    let close = qt.rfind(')').unwrap_or(qt.len());
    let arg_str = qt[open + 1..close].trim();
    let mut params = Vec::new();
    if !arg_str.is_empty() && arg_str != "void" {
        for (i, part) in split_top_level_commas(arg_str).into_iter().enumerate() {
            let zc = is_zero_copy_cpp_container(part);
            params.push(CppParam {
                name: format!("arg{i}"),
                qual_type: part.to_owned(),
                zero_copy_view: zc,
            });
        }
    }
    (ret, params, is_const)
}

/// Returns true when a C++ parameter type lowers cleanly to a zero-copy borrowed view.
pub fn is_zero_copy_cpp_container(qual_type: &str) -> bool {
    let t = qual_type.trim();
    t.contains("string_view")
        || t.contains("std::span")
        || t.contains("SliceView")
        || t.contains("MutSliceView")
        || (t.contains("std::string") && (t.contains('&') || t.contains('*')))
        || (t.contains("std::vector") && (t.contains('&') || t.contains('*')))
}

fn sanitize_cpp_ident(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if out.is_empty() {
        "CppType".to_owned()
    } else {
        out
    }
}
