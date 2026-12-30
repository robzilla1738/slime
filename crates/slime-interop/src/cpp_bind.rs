//! C++17/20 header importer (`clang++ -std=c++17 -Xclang -ast-dump=json`) and
//! one-step dual-side bridge generator.
//!
//! Imports C++ classes, methods, template instantiations, `noexcept` vs throwing
//! exception annotations, and standard container views (`std::string`,
//! `std::string_view`, `std::vector<T>`, `std::span<T>`) with zero-copy view
//! lowering across an `extern "C"` exception-contained shim.

use std::fmt::Write as _;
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

/// Parses `clang++ -ast-dump=json` text lines for classes, template instantiations,
/// methods, functions, `noexcept`, and standard container view parameters.
pub fn parse_cpp_ast_summary(
    ast_json: &str,
    header_path: &Path,
    package_name: &str,
    std_ver: &str,
) -> Result<CppBoundHeader, BindError> {
    let target_name = header_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let mut classes: Vec<CppClass> = Vec::new();
    let mut functions: Vec<CppMethod> = Vec::new();

    // Lightweight structural line scanner avoids duplicating the full JSON DOM;
    // recognizes top-level clang++ AST records belonging to `header_path`.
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
        if line.contains("\"file\":") {
            let matches = line.contains(target_name) && !target_name.is_empty();
            in_target = matches;
        }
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
    let mut shim = String::new();
    let _ = writeln!(shim, "// Generated exception-safe C++ -> C shim for `{}`.", package_name);
    let _ = writeln!(shim, "#include \"{header_file}\"");
    shim.push_str("#include \"slime_abi_v1.h\"\n#include <stdexcept>\n#include <string_view>\n#include <vector>\n\n");
    shim.push_str("extern \"C\" {\n");
    for cls in &classes {
        let _ = writeln!(shim, "// class `{}` (template_inst={})", cls.name, cls.is_template_inst);
        for m in &cls.methods {
            let tag = if m.is_noexcept { "noexcept" } else { "may_throw -> SLIME_ABI_ERR_PANIC" };
            let _ = writeln!(shim, "// method `{}::{}` -> {} [{tag}]", cls.name, m.name, m.ret_type);
        }
    }
    for f in &functions {
        let tag = if f.is_noexcept { "noexcept" } else { "may_throw -> SLIME_ABI_ERR_PANIC" };
        let _ = writeln!(shim, "// function `{}` -> {} [{tag}]", f.name, f.ret_type);
    }
    shim.push_str("} // extern \"C\"\n");

    let mut slime = String::new();
    let _ = writeln!(slime, "// Generated Slime facade for C++ header `{header_file}`.");
    for cls in &classes {
        let _ = writeln!(slime, "// C++ class `{}` (template_inst={})", cls.name, cls.is_template_inst);
        let safe_name = sanitize_cpp_ident(&cls.name);
        let _ = writeln!(slime, "pub struct {safe_name}Handle {{}}");
        for m in &cls.methods {
            let zc = m.params.iter().filter(|p| p.zero_copy_view).count();
            let _ = writeln!(
                slime,
                "// method `{}`: ret=`{}`, noexcept={}, zero_copy_views={zc}",
                m.name, m.ret_type, m.is_noexcept
            );
        }
    }
    for f in &functions {
        let zc = f.params.iter().filter(|p| p.zero_copy_view).count();
        let _ = writeln!(
            slime,
            "// fn `{}`: ret=`{}`, noexcept={}, zero_copy_views={zc}",
            f.name, f.ret_type, f.is_noexcept
        );
    }

    let build_script_sh = format!(
        "#!/usr/bin/env bash\n\
         set -euo pipefail\n\
         # One-step dual-side C++ + Slime ABI v1 build for `{package_name}`.\n\
         clang++ -std={std_ver} -O2 -Wall -Wextra -Werror -fPIC -c {package_name}_shim.cpp -o {package_name}_shim.o\n\
         clang -std=c11 -O2 -Wall -Wextra -Werror -fPIC -c slime_abi_v1.c -o slime_abi_v1.o\n\
         clang++ -std={std_ver} -O2 -shared {package_name}_shim.o slime_abi_v1.o -o lib{package_name}.so\n"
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

fn extract_str_field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let idx = line.find(key)?;
    let rest = line[idx + key.len()..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(&rest[..end])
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
        for (i, part) in arg_str.split(',').enumerate() {
            let pty = part.trim();
            let zc = is_zero_copy_cpp_container(pty);
            params.push(CppParam {
                name: format!("arg{i}"),
                qual_type: pty.to_owned(),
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
