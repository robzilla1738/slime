//! C++17/20 header importer (`clang++ -std=c++17 -Xclang -ast-dump=json`) and
//! one-step dual-side bridge generator.
//!
//! Imports C++ classes, methods, template instantiations, `noexcept` vs throwing
//! exception annotations, and standard container views (`std::string`,
//! `std::string_view`, `std::vector<T>`, `std::span<T>`) with zero-copy view
//! lowering across an `extern "C"` exception-contained shim.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::bind::{parse_json, BindError, Json};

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
    /// Class or specialization name (e.g. `"Box<int>"`).
    pub name: String,
    /// True for `ClassTemplateSpecializationDecl`.
    pub is_template_inst: bool,
    /// Public non-copy/non-move constructors extracted from the declaration.
    pub ctors: Vec<CppMethod>,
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

fn loc_file(node: &Json) -> Option<&str> {
    let loc = node.get("loc")?;
    loc.get("file")
        .and_then(Json::as_str)
        .or_else(|| loc.get("expansionLoc").and_then(|e| e.get("file")).and_then(Json::as_str))
        .or_else(|| loc.get("spellingLoc").and_then(|s| s.get("file")).and_then(Json::as_str))
}

fn node_is_noexcept(node: &Json, qt: &str) -> bool {
    let tail = qt.rfind(')').map_or("", |i| &qt[i + 1..]);
    if tail.split_whitespace().any(|t| t == "noexcept" || t.starts_with("noexcept(")) {
        return true;
    }
    node.get("exceptionSpec")
        .and_then(|es| es.get("kind").and_then(Json::as_str))
        .is_some_and(|k| k.contains("Noexcept"))
}

struct CppWalkState<'a> {
    target_key: &'a Path,
    last_file: Option<String>,
    seen_classes: BTreeSet<String>,
    seen_funcs: BTreeSet<String>,
    classes: Vec<CppClass>,
    functions: Vec<CppMethod>,
}

impl CppWalkState<'_> {
    fn walk(&mut self, node: &Json, in_template: bool, cur_class: Option<usize>) {
        if let Some(f) = loc_file(node) {
            self.last_file = Some(f.to_owned());
        }
        let in_target = self
            .last_file
            .as_deref()
            .is_some_and(|f| cpp_header_matches(f, self.target_key));
        let kind = node.get("kind").and_then(Json::as_str).unwrap_or("");
        if node.get("isImplicit").and_then(Json::as_bool).unwrap_or(false) {
            return;
        }

        match kind {
            "ClassTemplateDecl" | "FunctionTemplateDecl" => {
                if let Some(inner) = node.get("inner").and_then(Json::as_array) {
                    for child in inner {
                        let ckind = child.get("kind").and_then(Json::as_str).unwrap_or("");
                        self.walk(child, ckind != "ClassTemplateSpecializationDecl", cur_class);
                    }
                }
                return;
            }
            "CXXRecordDecl" | "ClassTemplateSpecializationDecl" => {
                let raw_name = node.get("name").and_then(Json::as_str).unwrap_or("");
                let name = if kind == "ClassTemplateSpecializationDecl" {
                    format_template_spec_name(raw_name, node)
                } else {
                    raw_name.to_owned()
                };
                let has_def = node
                    .get("completeDefinition")
                    .and_then(Json::as_bool)
                    .unwrap_or(false)
                    || node.get("inner").is_some();
                let mut next_class = None;
                if in_target
                    && !in_template
                    && has_def
                    && !raw_name.is_empty()
                    && !raw_name.starts_with('_')
                    && self.seen_classes.insert(name.clone())
                {
                    self.classes.push(CppClass {
                        name,
                        is_template_inst: kind == "ClassTemplateSpecializationDecl",
                        ctors: Vec::new(),
                        methods: Vec::new(),
                    });
                    next_class = Some(self.classes.len() - 1);
                }
                if let Some(inner) = node.get("inner").and_then(Json::as_array) {
                    for child in inner {
                        self.walk(child, in_template, next_class);
                    }
                }
                return;
            }
            "CXXConstructorDecl" => {
                if in_target && !in_template {
                    if let Some(ci) = cur_class {
                        let access = node.get("access").and_then(Json::as_str).unwrap_or("public");
                        let deleted = node.get("explicitlyDeleted").and_then(Json::as_bool).unwrap_or(false);
                        if access == "public" && !deleted {
                            let qt = node
                                .get("type")
                                .and_then(|t| t.get("qualType"))
                                .and_then(Json::as_str)
                                .unwrap_or("");
                            let (_, params, _) = split_cpp_fn_sig(qt);
                            let base_name = self.classes[ci]
                                .name
                                .split('<')
                                .next()
                                .unwrap_or(&self.classes[ci].name);
                            if !is_copy_or_move_ctor(&params, &self.classes[ci].name, base_name) {
                                self.classes[ci].ctors.push(CppMethod {
                                    name: "new".to_owned(),
                                    ret_type: "void *".to_owned(),
                                    params,
                                    is_noexcept: node_is_noexcept(node, qt),
                                    is_const: false,
                                });
                            }
                        }
                    }
                }
                return;
            }
            "CXXMethodDecl" => {
                if in_target && !in_template {
                    if let Some(ci) = cur_class {
                        let access = node.get("access").and_then(Json::as_str).unwrap_or("public");
                        let name = node.get("name").and_then(Json::as_str).unwrap_or("");
                        let cls_base = self.classes[ci]
                            .name
                            .split('<')
                            .next()
                            .unwrap_or(&self.classes[ci].name);
                        if access == "public"
                            && !name.is_empty()
                            && !name.starts_with('_')
                            && !name.starts_with('~')
                            && !name.starts_with("operator")
                            && name != self.classes[ci].name
                            && name != cls_base
                        {
                            let qt = node
                                .get("type")
                                .and_then(|t| t.get("qualType"))
                                .and_then(Json::as_str)
                                .unwrap_or("");
                            let (ret_type, params, is_const) = split_cpp_fn_sig(qt);
                            self.classes[ci].methods.push(CppMethod {
                                name: name.to_owned(),
                                ret_type,
                                params,
                                is_noexcept: node_is_noexcept(node, qt),
                                is_const,
                            });
                        }
                    }
                }
                return;
            }
            "FunctionDecl" => {
                if in_target && !in_template && cur_class.is_none() {
                    let name = node.get("name").and_then(Json::as_str).unwrap_or("");
                    if !name.is_empty()
                        && !name.starts_with('_')
                        && !name.starts_with("operator")
                        && self.seen_funcs.insert(name.to_owned())
                    {
                        let qt = node
                            .get("type")
                            .and_then(|t| t.get("qualType"))
                            .and_then(Json::as_str)
                            .unwrap_or("");
                        let (ret_type, params, is_const) = split_cpp_fn_sig(qt);
                        self.functions.push(CppMethod {
                            name: name.to_owned(),
                            ret_type,
                            params,
                            is_noexcept: node_is_noexcept(node, qt),
                            is_const,
                        });
                    }
                }
                return;
            }
            _ => {}
        }

        if let Some(inner) = node.get("inner").and_then(Json::as_array) {
            for child in inner {
                self.walk(child, in_template, cur_class);
            }
        }
    }
}

/// Parses `clang++ -ast-dump=json` output strictly for classes, template instantiations,
/// methods, functions, `noexcept`, and standard container view parameters.
pub fn parse_cpp_ast_summary(
    ast_json: &str,
    header_path: &Path,
    package_name: &str,
    std_ver: &str,
) -> Result<CppBoundHeader, BindError> {
    let root = parse_json(ast_json).map_err(BindError::InvalidAstJson)?;
    let target_key = fs::canonicalize(header_path).unwrap_or_else(|_| header_path.to_path_buf());
    let mut state = CppWalkState {
        target_key: &target_key,
        last_file: None,
        seen_classes: BTreeSet::new(),
        seen_funcs: BTreeSet::new(),
        classes: Vec::new(),
        functions: Vec::new(),
    };
    state.walk(&root, false, None);
    let classes = state.classes;
    let functions = state.functions;

    let header_file = header_path.to_string_lossy();
    let pkg = sanitize_cpp_ident(package_name);
    let uses_span = classes
        .iter()
        .flat_map(|c| c.ctors.iter().chain(c.methods.iter()))
        .chain(functions.iter())
        .flat_map(|m| m.params.iter())
        .any(|p| matches!(classify_cpp_param(&p.qual_type), CppParamLowering::Span { .. }));
    let mut shim = String::new();
    let _ = writeln!(shim, "// Generated exception-safe C++ -> C shim for `{package_name}`.");
    let _ = writeln!(shim, "#include \"{header_file}\"");
    shim.push_str("#include \"slime_abi_v1.h\"\n#include <cstddef>\n#include <cstdint>\n#include <stdexcept>\n#include <string_view>\n#include <vector>\n");
    if uses_span {
        shim.push_str("#if __cplusplus >= 202002L\n#include <span>\n#endif\n");
    }
    shim.push('\n');
    shim.push_str("extern \"C\" {\n");
    for cls in &classes {
        let cname = sanitize_cpp_ident(&cls.name);
        let _ = writeln!(shim, "// class `{}` (template_inst={})", cls.name, cls.is_template_inst);
        for (ci, ctor) in cls.ctors.iter().enumerate() {
            let sym = ctor_symbol(&pkg, &cname, ci);
            let c_args = build_shim_params(&ctor.params, None);
            let call_args = build_shim_call_args(&ctor.params);
            emit_ctor_shim(&mut shim, &sym, &c_args, &cls.name, &call_args, ctor.is_noexcept);
        }
        let _ = writeln!(shim, "void slime_{pkg}_{cname}_destroy(void *ptr) noexcept {{ delete static_cast<{} *>(ptr); }}", cls.name);
        for m in &cls.methods {
            let mname = sanitize_cpp_ident(&m.name);
            let sym = format!("slime_{pkg}_{cname}_{mname}");
            let self_param = if m.is_const { Some("const void *self") } else { Some("void *self") };
            let self_cast = if m.is_const {
                format!("static_cast<const {} *>(self)", cls.name)
            } else {
                format!("static_cast<{} *>(self)", cls.name)
            };
            let ret_scalar = cpp_scalar_pair(&m.ret_type).filter(|(c, _)| *c != "void");
            let c_args = build_shim_params(&m.params, self_param);
            let call_args = build_shim_call_args(&m.params);
            let call_expr = format!("{self_cast}->{}({call_args})", m.name);
            emit_shim_wrapper(&mut shim, &sym, &c_args, &m.ret_type, &call_expr, m.is_noexcept, ret_scalar.map(|(c, _)| c));
        }
    }
    for f in &functions {
        let fname = sanitize_cpp_ident(&f.name);
        let sym = format!("slime_{pkg}_{fname}");
        let ret_scalar = cpp_scalar_pair(&f.ret_type).filter(|(c, _)| *c != "void");
        let c_args = build_shim_params(&f.params, None);
        let call_args = build_shim_call_args(&f.params);
        let call_expr = format!("{}({call_args})", f.name);
        emit_shim_wrapper(&mut shim, &sym, &c_args, &f.ret_type, &call_expr, f.is_noexcept, ret_scalar.map(|(c, _)| c));
    }
    shim.push_str("} // extern \"C\"\n");

    let mut slime = String::new();
    let _ = writeln!(slime, "// Generated Slime facade for C++ header `{header_file}`.");
    for cls in &classes {
        let safe_name = sanitize_cpp_ident(&cls.name);
        let _ = writeln!(slime, "pub struct {safe_name}Handle {{ _opaque: u8 }}");
    }
    slime.push_str("\nextern \"c\" {\n");
    for cls in &classes {
        let cname = sanitize_cpp_ident(&cls.name);
        for (ci, ctor) in cls.ctors.iter().enumerate() {
            let sym = ctor_symbol(&pkg, &cname, ci);
            let zc = ctor.params.iter().filter(|p| p.zero_copy_view).count();
            let params_slime = build_slime_params(&ctor.params, None, None);
            let _ = writeln!(slime, "    // ctor noexcept={}, zero_copy_views={zc}", ctor.is_noexcept);
            let _ = writeln!(slime, "    pub fn {sym}({params_slime}) -> MutPtr<{cname}Handle>");
        }
        let _ = writeln!(slime, "    pub fn slime_{pkg}_{cname}_destroy(ptr: MutPtr<{cname}Handle>)");
        for m in &cls.methods {
            let mname = sanitize_cpp_ident(&m.name);
            let zc = m.params.iter().filter(|p| p.zero_copy_view).count();
            // Slime does not implicitly coerce MutPtr<T> -> Ptr<T>, so keep opaque
            // handle self parameters as MutPtr while C++ shim enforces constness.
            let self_slime = format!("self_ptr: MutPtr<{cname}Handle>");
            let ret_slime = cpp_scalar_pair(&m.ret_type).filter(|(c, _)| *c != "void").map(|(_, s)| s);
            let params_slime = build_slime_params(&m.params, Some(&self_slime), ret_slime);
            let _ = writeln!(slime, "    // const={}, noexcept={}, zero_copy_views={zc}", m.is_const, m.is_noexcept);
            let _ = writeln!(slime, "    pub fn slime_{pkg}_{cname}_{mname}({params_slime}) -> i32");
        }
    }
    for f in &functions {
        let fname = sanitize_cpp_ident(&f.name);
        let zc = f.params.iter().filter(|p| p.zero_copy_view).count();
        let ret_slime = cpp_scalar_pair(&f.ret_type).filter(|(c, _)| *c != "void").map(|(_, s)| s);
        let params_slime = build_slime_params(&f.params, None, ret_slime);
        let _ = writeln!(slime, "    // noexcept={}, zero_copy_views={zc}", f.is_noexcept);
        let _ = writeln!(slime, "    pub fn slime_{pkg}_{fname}({params_slime}) -> i32");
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

fn cpp_scalar_pair(ty: &str) -> Option<(&'static str, &'static str)> {
    let t = ty.trim();
    let t = t.strip_prefix("const ").unwrap_or(t).trim();
    let t = t.strip_suffix(" const").unwrap_or(t).trim();
    let t = t.strip_prefix("std::").unwrap_or(t).trim();
    Some(match t {
        "void" => ("void", ""),
        "bool" => ("bool", "bool"),
        "char" | "int8_t" => ("int8_t", "i8"),
        "unsigned char" | "uint8_t" => ("uint8_t", "u8"),
        "short" | "int16_t" => ("int16_t", "i16"),
        "unsigned short" | "uint16_t" => ("uint16_t", "u16"),
        "int" | "int32_t" => ("int32_t", "i32"),
        "unsigned int" | "uint32_t" => ("uint32_t", "u32"),
        "long" => ("long", "isize"),
        "unsigned long" => ("unsigned long", "usize"),
        "long long" | "int64_t" => ("int64_t", "i64"),
        "unsigned long long" | "uint64_t" => ("uint64_t", "u64"),
        "size_t" => ("size_t", "usize"),
        "float" => ("float", "f32"),
        "double" => ("double", "f64"),
        _ => return None,
    })
}

enum CppParamLowering {
    Scalar { c_ty: &'static str, slime_ty: &'static str },
    StringView,
    ConstVector { elem_c_ty: &'static str, elem_slime_ty: &'static str },
    Span { elem_c_ty: &'static str, elem_slime_ty: &'static str, is_mut: bool },
    RefOrPtr { base_ty: String, is_ptr: bool, is_mut: bool },
}

fn strip_const_qual(ty: &str) -> (&str, bool) {
    let t = ty.trim();
    if let Some(rest) = t.strip_prefix("const ") {
        return (rest.trim(), true);
    }
    if let Some(rest) = t.strip_suffix(" const") {
        return (rest.trim(), true);
    }
    (t, false)
}

fn parse_template_first_arg<'a>(ty: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = ty.strip_prefix(prefix)?.strip_prefix('<')?;
    let end = rest.rfind('>')?;
    split_top_level_commas(&rest[..end]).into_iter().next()
}

fn classify_cpp_param(qual_type: &str) -> CppParamLowering {
    let trimmed = qual_type.trim();
    if let Some((c_ty, slime_ty)) = cpp_scalar_pair(trimmed) {
        if c_ty != "void" {
            return CppParamLowering::Scalar { c_ty, slime_ty };
        }
    }
    if trimmed.contains("string_view") {
        return CppParamLowering::StringView;
    }
    if let Some(inner_ref) = trimmed.strip_suffix('&').filter(|s| !s.ends_with('&')) {
        let (base, is_const) = strip_const_qual(inner_ref);
        if is_const {
            let elem = parse_template_first_arg(base, "std::vector")
                .or_else(|| parse_template_first_arg(base, "vector"));
            if let Some((elem_c_ty, elem_slime_ty)) = elem.and_then(cpp_scalar_pair).filter(|(c, _)| *c != "void") {
                return CppParamLowering::ConstVector { elem_c_ty, elem_slime_ty };
            }
        }
    }
    let (span_base, _) = strip_const_qual(trimmed);
    if let Some(elem_raw) = parse_template_first_arg(span_base, "std::span")
        .or_else(|| parse_template_first_arg(span_base, "span"))
    {
        let (elem_ty, elem_const) = strip_const_qual(elem_raw);
        if let Some((elem_c_ty, elem_slime_ty)) = cpp_scalar_pair(elem_ty).filter(|(c, _)| *c != "void") {
            return CppParamLowering::Span {
                elem_c_ty,
                elem_slime_ty,
                is_mut: !elem_const,
            };
        }
    }
    let is_ref = trimmed.ends_with('&') && !trimmed.ends_with("&&");
    let is_ptr = trimmed.ends_with('*');
    let inner = trimmed
        .trim_end_matches('&')
        .trim_end_matches('*')
        .trim();
    let (base, is_const) = strip_const_qual(inner);
    CppParamLowering::RefOrPtr {
        base_ty: base.to_owned(),
        is_ptr,
        is_mut: !is_const && (is_ref || is_ptr),
    }
}

fn build_shim_params(params: &[CppParam], self_param: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(s) = self_param {
        parts.push(s.to_owned());
    }
    for p in params {
        match classify_cpp_param(&p.qual_type) {
            CppParamLowering::Scalar { c_ty, .. } => {
                parts.push(format!("{c_ty} {}", p.name));
            }
            CppParamLowering::StringView => {
                parts.push(format!("const char *{}_ptr, size_t {}_len", p.name, p.name));
            }
            CppParamLowering::ConstVector { elem_c_ty, .. } => {
                parts.push(format!("const {elem_c_ty} *{}_ptr, size_t {}_len", p.name, p.name));
            }
            CppParamLowering::Span { elem_c_ty, is_mut, .. } => {
                let q = if is_mut { "" } else { "const " };
                parts.push(format!("{q}{elem_c_ty} *{}_ptr, size_t {}_len", p.name, p.name));
            }
            CppParamLowering::RefOrPtr { is_mut: true, .. } => {
                parts.push(format!("void *{}", p.name));
            }
            CppParamLowering::RefOrPtr { is_mut: false, .. } => {
                parts.push(format!("const void *{}", p.name));
            }
        }
    }
    parts.join(", ")
}

fn build_slime_params(
    params: &[CppParam],
    self_param: Option<&str>,
    ret_slime: Option<&'static str>,
) -> String {
    let mut parts = Vec::new();
    if let Some(s) = self_param {
        parts.push(s.to_owned());
    }
    for p in params {
        match classify_cpp_param(&p.qual_type) {
            CppParamLowering::Scalar { slime_ty, .. } => {
                parts.push(format!("{}: {slime_ty}", p.name));
            }
            CppParamLowering::StringView => {
                parts.push(format!("{}_ptr: Ptr<u8>, {}_len: usize", p.name, p.name));
            }
            CppParamLowering::ConstVector { elem_slime_ty, .. } => {
                parts.push(format!("{}_ptr: Ptr<{elem_slime_ty}>, {}_len: usize", p.name, p.name));
            }
            CppParamLowering::Span { elem_slime_ty, is_mut, .. } => {
                let ptr_ty = if is_mut { "MutPtr" } else { "Ptr" };
                parts.push(format!("{}_ptr: {ptr_ty}<{elem_slime_ty}>, {}_len: usize", p.name, p.name));
            }
            CppParamLowering::RefOrPtr { base_ty, is_mut: true, .. } => {
                let s = cpp_scalar_pair(&base_ty)
                    .filter(|(c, _)| *c != "void")
                    .map_or("u8", |(_, st)| st);
                parts.push(format!("{}: MutPtr<{s}>", p.name));
            }
            CppParamLowering::RefOrPtr { base_ty, is_mut: false, .. } => {
                let s = cpp_scalar_pair(&base_ty)
                    .filter(|(c, _)| *c != "void")
                    .map_or("u8", |(_, st)| st);
                parts.push(format!("{}: Ptr<{s}>", p.name));
            }
        }
    }
    if let Some(ret_ty) = ret_slime {
        parts.push(format!("out_val: MutPtr<{ret_ty}>"));
    }
    parts.join(", ")
}

fn build_shim_call_args(params: &[CppParam]) -> String {
    params
        .iter()
        .map(|p| match classify_cpp_param(&p.qual_type) {
            CppParamLowering::Scalar { .. } => p.name.clone(),
            CppParamLowering::StringView => {
                format!("({}_ptr ? std::string_view({}_ptr, {}_len) : std::string_view{{}})", p.name, p.name, p.name)
            }
            CppParamLowering::ConstVector { elem_c_ty, .. } => {
                format!(
                    "({}_ptr && {}_len ? std::vector<{elem_c_ty}>({}_ptr, {}_ptr + {}_len) : std::vector<{elem_c_ty}>{{}})",
                    p.name, p.name, p.name, p.name, p.name
                )
            }
            CppParamLowering::Span { elem_c_ty, is_mut, .. } => {
                let q = if is_mut { "" } else { "const " };
                format!(
                    "({}_ptr ? std::span<{q}{elem_c_ty}>({}_ptr, {}_len) : std::span<{q}{elem_c_ty}>{{}})",
                    p.name, p.name, p.name
                )
            }
            CppParamLowering::RefOrPtr { base_ty, is_ptr, is_mut } => {
                let ptr_ty = if is_mut {
                    format!("{base_ty} *")
                } else {
                    format!("const {base_ty} *")
                };
                if is_ptr {
                    format!("static_cast<{ptr_ty}>({})", p.name)
                } else {
                    format!("*static_cast<{ptr_ty}>({})", p.name)
                }
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn ctor_symbol(pkg: &str, cname: &str, idx: usize) -> String {
    if idx == 0 {
        format!("slime_{pkg}_{cname}_new")
    } else {
        format!("slime_{pkg}_{cname}_new_{idx}")
    }
}

fn emit_ctor_shim(
    out: &mut String,
    sym: &str,
    c_args: &str,
    cls_name: &str,
    call_args: &str,
    is_noexcept: bool,
) {
    let _ = writeln!(out, "void *{sym}({c_args}) noexcept {{");
    let body = format!("return new {cls_name}({call_args});");
    if is_noexcept {
        let _ = writeln!(out, "    {body}");
    } else {
        let _ = writeln!(out, "    try {{ {body} }} catch (...) {{ return nullptr; }}");
    }
    out.push_str("}\n");
}

fn format_template_spec_name(raw_name: &str, node: &Json) -> String {
    let mut args = Vec::new();
    if let Some(inner) = node.get("inner").and_then(Json::as_array) {
        for child in inner {
            if child.get("kind").and_then(Json::as_str) != Some("TemplateArgument") {
                continue;
            }
            if let Some(qt) = child.get("type").and_then(|t| t.get("qualType")).and_then(Json::as_str) {
                args.push(qt.to_owned());
            } else if let Some(val) = child.get("value").and_then(Json::as_str) {
                args.push(val.to_owned());
            } else if let Some(val) = child.get("integral").and_then(Json::as_str) {
                args.push(val.to_owned());
            }
        }
    }
    if args.is_empty() {
        raw_name.to_owned()
    } else {
        format!("{raw_name}<{}>", args.join(", "))
    }
}

fn is_copy_or_move_ctor(params: &[CppParam], full_name: &str, base_name: &str) -> bool {
    if params.len() != 1 {
        return false;
    }
    let qt = params[0].qual_type.trim();
    if !(qt.ends_with('&') || qt.ends_with("&&")) {
        return false;
    }
    let inner = qt.trim_end_matches('&').trim();
    let (base, _) = strip_const_qual(inner);
    base == full_name || base == base_name
}

fn emit_shim_wrapper(
    out: &mut String,
    sym: &str,
    c_args: &str,
    ret_ty: &str,
    call_expr: &str,
    is_noexcept: bool,
    ret_c_scalar: Option<&'static str>,
) {
    let sep = if c_args.is_empty() { "" } else { ", " };
    let ret_out = match ret_c_scalar {
        Some(c_ty) => format!("{sep}{c_ty} *out_val"),
        None => String::new(),
    };
    let _ = writeln!(out, "int32_t {sym}({c_args}{ret_out}) noexcept {{");
    let body = if ret_c_scalar.is_some() {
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
    let Some(open) = qt.find('(') else {
        return (qt.to_owned(), Vec::new(), false);
    };
    let ret = qt[..open].trim().to_owned();
    let close = qt.rfind(')').unwrap_or(qt.len());
    let tail = &qt[close + 1..];
    let is_const = tail.split_whitespace().any(|t| t == "const");
    let arg_str = qt[open + 1..close].trim();
    let mut params = Vec::new();
    if !arg_str.is_empty() && arg_str != "void" {
        for (i, part) in split_top_level_commas(arg_str).into_iter().enumerate() {
            let zc = !matches!(classify_cpp_param(part), CppParamLowering::ConstVector { .. })
                && is_zero_copy_cpp_container(part);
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
    let mut out = String::with_capacity(s.len());
    let mut prev_us = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
            prev_us = false;
        } else if !prev_us && !out.is_empty() {
            out.push('_');
            prev_us = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        "CppType".to_owned()
    } else {
        out
    }
}
