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
    /// Confine `clang++` bindgen subprocesses with OS network/write sandboxing (defaults to `true`
    /// on macOS via `sandbox-exec`; on Linux uses `slime-bindgen-sandbox` via
    /// `SLIME_BINDGEN_SANDBOX` or sibling `bin/slime-bindgen-sandbox`, failing closed if absent).
    pub sandbox_bindgen: bool,
}

impl CppBindOptions {
    /// Creates default C++17 header binding options.
    pub fn new(header: impl Into<PathBuf>, package_name: impl Into<String>) -> Self {
        Self {
            header: header.into(),
            package_name: package_name.into(),
            include_dirs: Vec::new(),
            std: "c++17".to_owned(),
            sandbox_bindgen: cfg!(target_os = "macos"),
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
    /// True when declared `static` on a class or struct.
    pub is_static: bool,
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

fn is_allowed_cpp_std(std_ver: &str) -> bool {
    matches!(
        std_ver,
        "c++11" | "c++14" | "c++17" | "c++20" | "c++23"
            | "gnu++11" | "gnu++14" | "gnu++17" | "gnu++20" | "gnu++23"
    )
}

/// Invokes `clang++ -Xclang -ast-dump=json -fsyntax-only` and produces a
/// C++ ↔ Slime zero-copy view bridge plus one-step build script.
pub fn bind_cpp_header(opts: &CppBindOptions) -> Result<CppBoundHeader, BindError> {
    if !is_allowed_cpp_std(&opts.std) {
        return Err(BindError::Io(format!("unsupported C++ standard `{}`", opts.std)));
    }
    let mut cmd = crate::compiler::command("clang++").map_err(BindError::ToolIo)?;
    cmd.arg(format!("-std={}", opts.std));
    if cfg!(target_os = "macos") && Path::new(cmd.get_program()).is_relative() {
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
    let sandbox_paths = crate::c_sandbox::BindgenSandboxPaths::for_header(
        &opts.header,
        &opts.include_dirs,
        None,
        None,
    );
    let output = crate::c_sandbox::run_confined_command(&mut cmd, opts.sandbox_bindgen, &sandbox_paths)
        .map_err(BindError::ToolIo)?;
    if !output.status.success() {
        return Err(BindError::ClangFailed(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    let json = String::from_utf8(output.stdout).map_err(|e| BindError::InvalidAstJson(e.to_string()))?;
    // The build script runs from the generated package, not the caller's cwd.
    let header = std::path::absolute(&opts.header).map_err(|e| BindError::ToolIo(e.to_string()))?;
    let includes = opts.include_dirs.iter().map(std::path::absolute)
        .collect::<Result<Vec<_>, _>>().map_err(|e| BindError::ToolIo(e.to_string()))?;
    parse_with_compiler(&json, &header, &opts.package_name, &opts.std,
        Path::new(cmd.get_program()).is_absolute(), &includes)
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
    ns_stack: Vec<String>,
    seen_classes: BTreeSet<String>,
    seen_funcs: BTreeSet<(String, String)>,
    classes: Vec<CppClass>,
    functions: Vec<CppMethod>,
}

impl CppWalkState<'_> {
    fn qualify(&self, name: &str) -> String {
        if self.ns_stack.is_empty() {
            name.to_owned()
        } else {
            format!("{}::{name}", self.ns_stack.join("::"))
        }
    }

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
            "NamespaceDecl" => {
                let name = node.get("name").and_then(Json::as_str).unwrap_or("");
                let pushed = !name.is_empty();
                if pushed {
                    self.ns_stack.push(name.to_owned());
                }
                if let Some(inner) = node.get("inner").and_then(Json::as_array) {
                    for child in inner {
                        self.walk(child, in_template, cur_class);
                    }
                }
                if pushed {
                    self.ns_stack.pop();
                }
                return;
            }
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
                let qual_raw = self.qualify(raw_name);
                let name = if kind == "ClassTemplateSpecializationDecl" {
                    format_template_spec_name(&qual_raw, node)
                } else {
                    qual_raw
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
                            let full_name = &self.classes[ci].name;
                            let base_name = full_name.split('<').next().unwrap_or(full_name);
                            let short_name = base_name.rsplit("::").next().unwrap_or(base_name);
                            if !is_copy_or_move_ctor(&params, full_name, base_name, short_name) {
                                self.classes[ci].ctors.push(CppMethod {
                                    name: "new".to_owned(),
                                    ret_type: "void *".to_owned(),
                                    params,
                                    is_noexcept: node_is_noexcept(node, qt),
                                    is_const: false,
                                    is_static: false,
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
                        let deleted = node.get("explicitlyDeleted").and_then(Json::as_bool).unwrap_or(false);
                        let name = node.get("name").and_then(Json::as_str).unwrap_or("");
                        let cls_base = self.classes[ci]
                            .name
                            .split('<')
                            .next()
                            .unwrap_or(&self.classes[ci].name);
                        let cls_short = cls_base.rsplit("::").next().unwrap_or(cls_base);
                        if access == "public"
                            && !deleted
                            && !name.is_empty()
                            && !name.starts_with('_')
                            && !name.starts_with('~')
                            && !name.starts_with("operator")
                            && name != self.classes[ci].name
                            && name != cls_base
                            && name != cls_short
                        {
                            let qt = node
                                .get("type")
                                .and_then(|t| t.get("qualType"))
                                .and_then(Json::as_str)
                                .unwrap_or("");
                            let (ret_type, params, is_const) = split_cpp_fn_sig(qt);
                            let is_static = node.get("storageClass").and_then(Json::as_str) == Some("static");
                            self.classes[ci].methods.push(CppMethod {
                                name: name.to_owned(),
                                ret_type,
                                params,
                                is_noexcept: node_is_noexcept(node, qt),
                                is_const,
                                is_static,
                            });
                        }
                    }
                }
                return;
            }
            "FunctionDecl" => {
                if in_target && !in_template && cur_class.is_none() {
                    let raw_name = node.get("name").and_then(Json::as_str).unwrap_or("");
                    let deleted = node.get("explicitlyDeleted").and_then(Json::as_bool).unwrap_or(false);
                    if !deleted && !raw_name.is_empty() && !raw_name.starts_with('_') && !raw_name.starts_with("operator") {
                        let name = self.qualify(raw_name);
                        let qt = node
                            .get("type")
                            .and_then(|t| t.get("qualType"))
                            .and_then(Json::as_str)
                            .unwrap_or("");
                        if self.seen_funcs.insert((name.clone(), qt.to_owned())) {
                            let (ret_type, params, is_const) = split_cpp_fn_sig(qt);
                            self.functions.push(CppMethod {
                                name,
                                ret_type,
                                params,
                                is_noexcept: node_is_noexcept(node, qt),
                                is_const,
                                is_static: false,
                            });
                        }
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
    parse_with_compiler(ast_json, header_path, package_name, std_ver, false, &[])
}

fn parse_with_compiler(
    ast_json: &str,
    header_path: &Path,
    package_name: &str,
    std_ver: &str,
    bundled: bool,
    includes: &[PathBuf],
) -> Result<CppBoundHeader, BindError> {
    let root = parse_json(ast_json).map_err(BindError::InvalidAstJson)?;
    let target_key = fs::canonicalize(header_path).unwrap_or_else(|_| header_path.to_path_buf());
    let mut state = CppWalkState {
        target_key: &target_key,
        last_file: None,
        ns_stack: Vec::new(),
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
        .any(|m| {
            m.params
                .iter()
                .any(|p| matches!(classify_cpp_param(&p.qual_type), CppParamLowering::Span { .. }))
                || matches!(classify_cpp_ret(&m.ret_type), CppRetLowering::Span { .. })
        });
    let uses_vec = classes
        .iter()
        .flat_map(|c| c.ctors.iter().chain(c.methods.iter()))
        .chain(functions.iter())
        .flat_map(|m| m.params.iter())
        .any(|p| matches!(classify_cpp_param(&p.qual_type), CppParamLowering::ConstVector { .. }));
    let uses_str = classes
        .iter()
        .flat_map(|c| c.ctors.iter().chain(c.methods.iter()))
        .chain(functions.iter())
        .flat_map(|m| m.params.iter())
        .any(|p| matches!(classify_cpp_param(&p.qual_type), CppParamLowering::ConstString));
    let mut shim = String::new();
    let _ = writeln!(shim, "// Generated exception-safe C++ -> C shim for `{package_name}`.");
    let _ = writeln!(shim, "#include \"{header_file}\"");
    shim.push_str("#include \"slime_abi_v1.h\"\n#include <cstddef>\n#include <cstdint>\n#include <stdexcept>\n#include <string_view>\n#include <vector>\n");
    if uses_str {
        shim.push_str("#include <string>\n");
    }
    if uses_span {
        shim.push_str("#if __cplusplus >= 202002L\n#include <span>\n#endif\n");
    }
    if uses_str {
        shim.push_str(
            "\nstatic std::string slime_cpp_str_from_slice(const char *ptr, size_t len) {\n\
             \x20   if (!ptr || len == 0) return {};\n\
             \x20   std::string s;\n\
             \x20   if (len > s.max_size()) throw std::length_error(\"string slice exceeds max_size\");\n\
             \x20   s.assign(ptr, len);\n\
             \x20   return s;\n\
             }\n",
        );
    }
    if uses_vec {
        shim.push_str(
            "\ntemplate <typename T>\n\
             static std::vector<T> slime_cpp_vec_from_slice(const T *ptr, size_t len) {\n\
             \x20   if (!ptr || len == 0) return {};\n\
             \x20   std::vector<T> v;\n\
             \x20   if (len > v.max_size()) throw std::length_error(\"slice exceeds vector max_size\");\n\
             \x20   v.assign(ptr, ptr + len);\n\
             \x20   return v;\n\
             }\n",
        );
    }
    shim.push('\n');
    shim.push_str("extern \"C\" {\n");
    let mut used_c_syms = BTreeSet::new();
    for cls in &classes {
        let cname = sanitize_cpp_ident(&cls.name);
        let _ = writeln!(shim, "// class `{}` (template_inst={})", cls.name, cls.is_template_inst);
        for ctor in &cls.ctors {
            let sym = alloc_unique_symbol(&format!("slime_{pkg}_{cname}_new"), &mut used_c_syms);
            let c_args = build_shim_params(&ctor.params, None);
            let call_args = build_shim_call_args(&ctor.params);
            let guards = build_shim_guards(&ctor.params, false, "return nullptr;");
            emit_ctor_shim(&mut shim, &sym, &c_args, &cls.name, &call_args, &guards);
        }
        let dtor_sym = alloc_unique_symbol(&format!("slime_{pkg}_{cname}_destroy"), &mut used_c_syms);
        let _ = writeln!(shim, "void {dtor_sym}(void *ptr) noexcept {{ delete static_cast<{} *>(ptr); }}", cls.name);
        for m in &cls.methods {
            let mname = sanitize_cpp_ident(&m.name);
            let sym = alloc_unique_symbol(&format!("slime_{pkg}_{cname}_{mname}"), &mut used_c_syms);
            let ret_lowering = classify_cpp_ret(&m.ret_type);
            let (c_args, call_expr, check_self) = if m.is_static {
                let c_args = build_shim_params(&m.params, None);
                let call_args = build_shim_call_args(&m.params);
                (c_args, format!("{}::{}({call_args})", cls.name, m.name), false)
            } else {
                let self_param = if m.is_const { Some("const void *self") } else { Some("void *self") };
                let self_cast = if m.is_const {
                    format!("static_cast<const {} *>(self)", cls.name)
                } else {
                    format!("static_cast<{} *>(self)", cls.name)
                };
                let c_args = build_shim_params(&m.params, self_param);
                let call_args = build_shim_call_args(&m.params);
                (c_args, format!("{self_cast}->{}({call_args})", m.name), true)
            };
            let guards = build_shim_guards(&m.params, check_self, "return SLIME_ABI_ERR_NULL_PTR;");
            let force_try = params_may_throw(&m.params);
            emit_shim_wrapper(&mut shim, &sym, &c_args, &call_expr, m.is_noexcept && !force_try, &ret_lowering, &guards);
        }
    }
    for f in &functions {
        let fname = sanitize_cpp_ident(&f.name);
        let sym = alloc_unique_symbol(&format!("slime_{pkg}_{fname}"), &mut used_c_syms);
        let ret_lowering = classify_cpp_ret(&f.ret_type);
        let c_args = build_shim_params(&f.params, None);
        let call_args = build_shim_call_args(&f.params);
        let call_expr = format!("{}({call_args})", f.name);
        let guards = build_shim_guards(&f.params, false, "return SLIME_ABI_ERR_NULL_PTR;");
        let force_try = params_may_throw(&f.params);
        emit_shim_wrapper(&mut shim, &sym, &c_args, &call_expr, f.is_noexcept && !force_try, &ret_lowering, &guards);
    }
    shim.push_str("} // extern \"C\"\n");

    let mut slime = String::new();
    let _ = writeln!(slime, "// Generated Slime facade for C++ header `{header_file}`.");
    for cls in &classes {
        let safe_name = sanitize_cpp_ident(&cls.name);
        let _ = writeln!(slime, "pub struct {safe_name}Handle {{ _opaque: u8 }}");
    }
    slime.push_str("\nextern \"c\" {\n");
    let mut used_slime_syms = BTreeSet::new();
    for cls in &classes {
        let cname = sanitize_cpp_ident(&cls.name);
        for ctor in &cls.ctors {
            let sym = alloc_unique_symbol(&format!("slime_{pkg}_{cname}_new"), &mut used_slime_syms);
            let zc = ctor.params.iter().filter(|p| p.zero_copy_view).count();
            let params_slime = build_slime_params(&ctor.params, None, &CppRetLowering::Void);
            let _ = writeln!(slime, "    // ctor noexcept={}, zero_copy_views={zc}", ctor.is_noexcept);
            let _ = writeln!(slime, "    pub fn {sym}({params_slime}) -> MutPtr<{cname}Handle>");
        }
        let dtor_sym = alloc_unique_symbol(&format!("slime_{pkg}_{cname}_destroy"), &mut used_slime_syms);
        let _ = writeln!(slime, "    pub fn {dtor_sym}(ptr: MutPtr<{cname}Handle>)");
        for m in &cls.methods {
            let mname = sanitize_cpp_ident(&m.name);
            let sym = alloc_unique_symbol(&format!("slime_{pkg}_{cname}_{mname}"), &mut used_slime_syms);
            let zc = m.params.iter().filter(|p| p.zero_copy_view).count();
            let ret_lowering = classify_cpp_ret(&m.ret_type);
            let (params_slime, static_note) = if m.is_static {
                (build_slime_params(&m.params, None, &ret_lowering), "static=true, ")
            } else {
                // Slime does not implicitly coerce MutPtr<T> -> Ptr<T>, so keep opaque
                // handle self parameters as MutPtr while C++ shim enforces constness.
                let self_slime = format!("self_ptr: MutPtr<{cname}Handle>");
                (build_slime_params(&m.params, Some(&self_slime), &ret_lowering), "")
            };
            let _ = writeln!(slime, "    // {static_note}const={}, noexcept={}, zero_copy_views={zc}", m.is_const, m.is_noexcept);
            let _ = writeln!(slime, "    pub fn {sym}({params_slime}) -> i32");
        }
    }
    for f in &functions {
        let fname = sanitize_cpp_ident(&f.name);
        let sym = alloc_unique_symbol(&format!("slime_{pkg}_{fname}"), &mut used_slime_syms);
        let zc = f.params.iter().filter(|p| p.zero_copy_view).count();
        let ret_lowering = classify_cpp_ret(&f.ret_type);
        let params_slime = build_slime_params(&f.params, None, &ret_lowering);
        let _ = writeln!(slime, "    // noexcept={}, zero_copy_views={zc}", f.is_noexcept);
        let _ = writeln!(slime, "    pub fn {sym}({params_slime}) -> i32");
    }
    slime.push_str("}\n");

    let sh_quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let shim_cpp = sh_quote(&format!("{package_name}_shim.cpp"));
    let shim_obj = sh_quote(&format!("{package_name}_shim.o"));
    let lib_out = sh_quote(&format!("lib{package_name}."));
    let compiler = if bundled {
        r#"driver="${SLIME_CC:-slime-cc}"
abi="$("$driver" --abi-dir)"
cc=("$driver" clang)
cxx=("$driver" clang++)"#
    } else {
        "abi=.\ncc=(clang)\ncxx=(clang++)"
    };
    let flags = includes.iter().map(|d| format!(" -I {}", sh_quote(&d.to_string_lossy()))).collect::<String>();
    let std = sh_quote(std_ver);
    let build_script_sh = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
# One-step dual-side C++ + Slime ABI v1 build for {pkg}.
case "$OSTYPE" in
  darwin*) platform=Darwin ;;
  *) platform="$(uname -s)" ;;
esac
case "$platform" in
  Darwin) EXT=dylib ;;
  MINGW*|MSYS*|CYGWIN*) EXT=dll ;;
  *) EXT=so ;;
esac
{compiler}
"${{cxx[@]}}" -std={std} -O2 -Wall -Wextra -Werror -fPIC -I "$abi"{flags} -c {shim_cpp} -o {shim_obj}
"${{cc[@]}}" -std=c11 -O2 -Wall -Wextra -Werror -fPIC -c "$abi/slime_abi_v1.c" -o slime_abi_v1.o
"${{cxx[@]}}" -std={std} -O2 -shared {shim_obj} slime_abi_v1.o -o {lib_out}"$EXT"
"#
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
        "char" => ("char", "i8"),
        "signed char" | "int8_t" => ("int8_t", "i8"),
        "unsigned char" | "uint8_t" => ("uint8_t", "u8"),
        "short" | "int16_t" => ("int16_t", "i16"),
        "unsigned short" | "uint16_t" => ("uint16_t", "u16"),
        "int" | "int32_t" => ("int32_t", "i32"),
        "unsigned int" | "uint32_t" => ("uint32_t", "u32"),
        "long" => ("long", "isize"),
        "unsigned long" => ("unsigned long", "usize"),
        "long long" => ("long long", "i64"),
        "int64_t" => ("int64_t", "i64"),
        "unsigned long long" => ("unsigned long long", "u64"),
        "uint64_t" => ("uint64_t", "u64"),
        "size_t" => ("size_t", "usize"),
        "float" => ("float", "f32"),
        "double" => ("double", "f64"),
        _ => return None,
    })
}

enum CppParamLowering {
    Scalar { c_ty: &'static str, slime_ty: &'static str },
    StringView,
    ConstString,
    ConstVector { elem_c_ty: &'static str, elem_slime_ty: &'static str },
    Span { elem_c_ty: &'static str, elem_slime_ty: &'static str, is_mut: bool, extent: Option<String> },
    RefOrPtr { base_ty: String, is_ptr: bool, is_mut: bool },
}

enum CppRetLowering {
    Void,
    Scalar { c_ty: &'static str, slime_ty: &'static str },
    StringView,
    Span { elem_c_ty: &'static str, elem_slime_ty: &'static str, is_mut: bool },
    Other,
}

fn is_std_string_value(ty: &str) -> bool {
    let (base, _) = strip_const_qual(ty);
    matches!(
        base,
        "std::string" | "string" | "std::basic_string<char>" | "basic_string<char>"
    ) || base.starts_with("std::basic_string<char,")
        || base.starts_with("basic_string<char,")
}

fn classify_cpp_ret(ret_ty: &str) -> CppRetLowering {
    let trimmed = ret_ty.trim();
    if let Some((c_ty, slime_ty)) = cpp_scalar_pair(trimmed) {
        return if c_ty == "void" {
            CppRetLowering::Void
        } else {
            CppRetLowering::Scalar { c_ty, slime_ty }
        };
    }
    if is_string_view_value(trimmed) {
        return CppRetLowering::StringView;
    }
    let (span_base, _) = strip_const_qual(trimmed);
    if let Some((elem_raw, _)) = parse_span_args(span_base) {
        let (elem_ty, elem_const) = strip_const_qual(elem_raw);
        if let Some((elem_c_ty, elem_slime_ty)) =
            cpp_scalar_pair(elem_ty).filter(|(c, _)| *c != "void")
        {
            return CppRetLowering::Span {
                elem_c_ty,
                elem_slime_ty,
                is_mut: !elem_const,
            };
        }
    }
    CppRetLowering::Other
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

fn is_string_view_value(ty: &str) -> bool {
    let (base, _) = strip_const_qual(ty);
    matches!(
        base,
        "std::string_view" | "string_view" | "std::basic_string_view<char>" | "basic_string_view<char>"
    ) || base.starts_with("std::basic_string_view<char,")
        || base.starts_with("basic_string_view<char,")
}

fn is_string_view_param(ty: &str) -> bool {
    let t = ty.trim();
    if is_string_view_value(t) {
        return true;
    }
    if let Some(inner_ref) = t.strip_suffix('&').filter(|s| !s.ends_with('&')) {
        let (base, is_const) = strip_const_qual(inner_ref);
        return is_const && is_string_view_value(base);
    }
    false
}

fn parse_template_first_arg<'a>(ty: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = ty.strip_prefix(prefix)?.strip_prefix('<')?;
    let inner = rest.strip_suffix('>')?;
    split_top_level_commas(inner).into_iter().next()
}

fn parse_span_args(ty: &str) -> Option<(&str, Option<String>)> {
    let rest = ty.strip_prefix("std::span<").or_else(|| ty.strip_prefix("span<"))?;
    let inner = rest.strip_suffix('>')?;
    let args = split_top_level_commas(inner);
    match args.as_slice() {
        [elem] => Some((elem, None)),
        [elem, ext] if *ext == "std::dynamic_extent" || *ext == "dynamic_extent" => Some((elem, None)),
        [elem, ext] if ext.chars().all(|c| c.is_ascii_digit()) => Some((elem, Some((*ext).to_owned()))),
        _ => None,
    }
}

fn classify_cpp_param(qual_type: &str) -> CppParamLowering {
    let trimmed = qual_type.trim();
    if let Some((c_ty, slime_ty)) = cpp_scalar_pair(trimmed) {
        if c_ty != "void" {
            return CppParamLowering::Scalar { c_ty, slime_ty };
        }
    }
    if is_string_view_param(trimmed) {
        return CppParamLowering::StringView;
    }
    if let Some(inner_ref) = trimmed.strip_suffix('&').filter(|s| !s.ends_with('&')) {
        let (base, is_const) = strip_const_qual(inner_ref);
        if is_const {
            if is_std_string_value(base) {
                return CppParamLowering::ConstString;
            }
            let elem = parse_template_first_arg(base, "std::vector")
                .or_else(|| parse_template_first_arg(base, "vector"));
            if let Some((elem_c_ty, elem_slime_ty)) = elem.and_then(cpp_scalar_pair).filter(|(c, _)| *c != "void") {
                return CppParamLowering::ConstVector { elem_c_ty, elem_slime_ty };
            }
        }
    }
    let (span_base, _) = strip_const_qual(trimmed);
    if let Some((elem_raw, extent)) = parse_span_args(span_base) {
        let (elem_ty, elem_const) = strip_const_qual(elem_raw);
        if let Some((elem_c_ty, elem_slime_ty)) = cpp_scalar_pair(elem_ty).filter(|(c, _)| *c != "void") {
            return CppParamLowering::Span {
                elem_c_ty,
                elem_slime_ty,
                is_mut: !elem_const,
                extent,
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

fn params_may_throw(params: &[CppParam]) -> bool {
    params.iter().any(|p| {
        matches!(
            classify_cpp_param(&p.qual_type),
            CppParamLowering::ConstVector { .. } | CppParamLowering::ConstString
        )
    })
}

fn build_shim_guards(params: &[CppParam], check_self: bool, null_ret: &str) -> Vec<String> {
    let mut guards = Vec::new();
    if check_self {
        guards.push(format!("if (!self) {null_ret}"));
    }
    for p in params {
        match classify_cpp_param(&p.qual_type) {
            CppParamLowering::RefOrPtr { is_ptr: false, .. } => {
                guards.push(format!("if (!{}) {null_ret}", p.name));
            }
            CppParamLowering::Span { extent: Some(ext), .. } => {
                let err_ret = if null_ret.contains("nullptr") {
                    "return nullptr;"
                } else {
                    "return SLIME_ABI_ERR_INVALID_ARG;"
                };
                guards.push(format!(
                    "if ({}_len != {ext}u) {err_ret} if ({ext}u > 0u && !{}_ptr) {null_ret}",
                    p.name, p.name
                ));
            }
            _ => {}
        }
    }
    guards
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
            CppParamLowering::StringView | CppParamLowering::ConstString => {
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
    ret: &CppRetLowering,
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
            CppParamLowering::StringView | CppParamLowering::ConstString => {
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
    match ret {
        CppRetLowering::Scalar { slime_ty, .. } => parts.push(format!("out_val: MutPtr<{slime_ty}>")),
        CppRetLowering::StringView => {
            parts.push("out_ptr: MutPtr<Ptr<u8>>".to_owned());
            parts.push("out_len: MutPtr<usize>".to_owned());
        }
        CppRetLowering::Span { elem_slime_ty, is_mut, .. } => {
            let inner = if *is_mut { "MutPtr" } else { "Ptr" };
            parts.push(format!("out_ptr: MutPtr<{inner}<{elem_slime_ty}>>"));
            parts.push("out_len: MutPtr<usize>".to_owned());
        }
        CppRetLowering::Void | CppRetLowering::Other => {}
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
            CppParamLowering::ConstString => {
                format!("slime_cpp_str_from_slice({}_ptr, {}_len)", p.name, p.name)
            }
            CppParamLowering::ConstVector { elem_c_ty, .. } => {
                format!("slime_cpp_vec_from_slice<{elem_c_ty}>({}_ptr, {}_len)", p.name, p.name)
            }
            CppParamLowering::Span { elem_c_ty, is_mut, extent: Some(ext), .. } => {
                let q = if is_mut { "" } else { "const " };
                format!("std::span<{q}{elem_c_ty}, {ext}>({}_ptr, {ext}u)", p.name)
            }
            CppParamLowering::Span { elem_c_ty, is_mut, extent: None, .. } => {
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

fn alloc_unique_symbol(base: &str, used: &mut BTreeSet<String>) -> String {
    if used.insert(base.to_owned()) {
        return base.to_owned();
    }
    let mut idx = 1usize;
    loop {
        let cand = format!("{base}_{idx}");
        if used.insert(cand.clone()) {
            return cand;
        }
        idx += 1;
    }
}

fn emit_ctor_shim(
    out: &mut String,
    sym: &str,
    c_args: &str,
    cls_name: &str,
    call_args: &str,
    guards: &[String],
) {
    let _ = writeln!(out, "void *{sym}({c_args}) noexcept {{");
    for g in guards {
        let _ = writeln!(out, "    {g}");
    }
    let _ = writeln!(out, "    try {{ return new {cls_name}({call_args}); }} catch (...) {{ return nullptr; }}");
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
            } else if let Some(val) = child.get("value").and_then(Json::as_num) {
                args.push(val.to_owned());
            } else if let Some(val) = child.get("integral").and_then(Json::as_str) {
                args.push(val.to_owned());
            } else if let Some(val) = child.get("integral").and_then(Json::as_num) {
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

fn is_copy_or_move_ctor(params: &[CppParam], full_name: &str, base_name: &str, short_name: &str) -> bool {
    if params.len() != 1 {
        return false;
    }
    let qt = params[0].qual_type.trim();
    if !(qt.ends_with('&') || qt.ends_with("&&")) {
        return false;
    }
    let inner = qt.trim_end_matches('&').trim();
    let (base, _) = strip_const_qual(inner);
    base == full_name || base == base_name || base == short_name
}

#[allow(clippy::too_many_arguments)]
fn emit_shim_wrapper(
    out: &mut String,
    sym: &str,
    c_args: &str,
    call_expr: &str,
    is_noexcept: bool,
    ret: &CppRetLowering,
    guards: &[String],
) {
    let sep = if c_args.is_empty() { "" } else { ", " };
    let ret_out = match ret {
        CppRetLowering::Scalar { c_ty, .. } => format!("{sep}{c_ty} *out_val"),
        CppRetLowering::StringView => format!("{sep}const char **out_ptr, size_t *out_len"),
        CppRetLowering::Span { elem_c_ty, is_mut, .. } => {
            let q = if *is_mut { "" } else { "const " };
            format!("{sep}{q}{elem_c_ty} **out_ptr, size_t *out_len")
        }
        CppRetLowering::Void | CppRetLowering::Other => String::new(),
    };
    let _ = writeln!(out, "int32_t {sym}({c_args}{ret_out}) noexcept {{");
    let guard_prefix = guards.join(" ");
    let guard_sep = if guard_prefix.is_empty() { "" } else { " " };
    let body = match ret {
        CppRetLowering::Scalar { .. } => {
            format!("{guard_prefix}{guard_sep}if (!out_val) return SLIME_ABI_ERR_NULL_PTR; *out_val = {call_expr}; return SLIME_ABI_OK;")
        }
        CppRetLowering::StringView | CppRetLowering::Span { .. } => {
            format!("{guard_prefix}{guard_sep}if (!out_ptr || !out_len) return SLIME_ABI_ERR_NULL_PTR; auto _sv = {call_expr}; *out_ptr = _sv.data(); *out_len = _sv.size(); return SLIME_ABI_OK;")
        }
        CppRetLowering::Void => {
            format!("{guard_prefix}{guard_sep}{call_expr}; return SLIME_ABI_OK;")
        }
        CppRetLowering::Other => {
            format!("{guard_prefix}{guard_sep}(void)({call_expr}); return SLIME_ABI_OK;")
        }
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
            let zc = matches!(
                classify_cpp_param(part),
                CppParamLowering::StringView | CppParamLowering::Span { .. }
            ) || is_zero_copy_cpp_container(part);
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
    if is_string_view_param(t) {
        return true;
    }
    let (base, _) = strip_const_qual(t);
    if parse_span_args(base).is_some() {
        return true;
    }
    if t.contains("SliceView") || t.contains("MutSliceView") {
        return true;
    }
    if let Some(inner) = t.strip_suffix('&').or_else(|| t.strip_suffix('*')) {
        let (inner_base, is_const) = strip_const_qual(inner);
        if is_std_string_value(inner_base) {
            return !is_const && t.ends_with('&') && !t.ends_with("&&");
        }
        if !is_const
            && t.ends_with('&')
            && !t.ends_with("&&")
            && (inner_base.starts_with("std::vector<") || inner_base.starts_with("vector<"))
        {
            return true;
        }
    }
    false
}

fn sanitize_cpp_ident(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_us = false;
    let mut chars = s.chars().peekable();
    let push_tok = |tok: &str, out: &mut String, prev_us: &mut bool| {
        if !out.is_empty() && !*prev_us {
            out.push('_');
        }
        out.push_str(tok);
        out.push('_');
        *prev_us = true;
    };
    while let Some(c) = chars.next() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
            prev_us = false;
        } else if c == '*' {
            push_tok("ptr", &mut out, &mut prev_us);
        } else if c == '&' {
            if chars.peek() == Some(&'&') {
                chars.next();
                push_tok("rref", &mut out, &mut prev_us);
            } else {
                push_tok("ref", &mut out, &mut prev_us);
            }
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
