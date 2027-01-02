//! C11 header ingestion engine powering `slime bind <header.h> --out <pkg>`.
//!
//! Invokes `clang -Xclang -ast-dump=json -fsyntax-only` (and `-dM -E` for simple
//! numeric macro constants), parses the AST JSON in pure safe Rust, computes
//! C11 struct layouts, detects `@linear` lifecycle handle pairs, classifies
//! `.slimerun` replay fidelity, and emits a valid `trusted = true` Slime package.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::{self, Write as _};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::abi::TargetAbi;
use crate::audit::{
    build_audit_report, AuditFidelity, AuditPackage, AuditParam, AuditReport, AuditSymbol,
    PointerKind,
};

/// Errors produced during C11 header ingestion or package emission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindError {
    /// Failed to invoke `clang` or another host tool.
    ToolIo(String),
    /// `clang` exited non-zero while parsing the header.
    ClangFailed(String),
    /// Malformed or unexpected JSON emitted by `clang -ast-dump=json`.
    InvalidAstJson(String),
    /// Invalid output path or filesystem write failure.
    Io(String),
}

impl fmt::Display for BindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BindError::ToolIo(msg) => write!(f, "failed to run clang: {msg}"),
            BindError::ClangFailed(msg) => write!(f, "clang header parse failed: {msg}"),
            BindError::InvalidAstJson(msg) => write!(f, "invalid clang AST JSON: {msg}"),
            BindError::Io(msg) => write!(f, "bind I/O error: {msg}"),
        }
    }
}

impl std::error::Error for BindError {}

/// Configuration for `slime bind <header.h> --out <pkg>`.
#[derive(Clone, Debug)]
pub struct BindOptions {
    /// Path to the C11 header file.
    pub header: PathBuf,
    /// Slime package name emitted in `slime.toml`.
    pub package_name: String,
    /// Output package directory.
    pub out_dir: PathBuf,
    /// Extra `-I` include directories passed to `clang`.
    pub include_dirs: Vec<PathBuf>,
    /// Extra `-D` macro definitions passed to `clang`.
    pub defines: Vec<String>,
    /// Optional `--target=<triple>` override for cross-platform layout calculation.
    pub target_triple: Option<String>,
    /// Optional `-isysroot <path>` override (auto-detected on macOS when omitted).
    pub sysroot: Option<PathBuf>,
    /// Target pointer/alignment model used for C11 struct layout calculation.
    pub target_abi: TargetAbi,
    /// Optional native link library name (e.g., `"sqlite3"`, `"z"`, `"SDL3"`).
    pub link_lib: Option<String>,
    /// Include declarations originating in transitively included system headers.
    pub allow_system_decls: bool,
    /// Include sibling headers directly included by an umbrella header (e.g. `SDL3/SDL.h`
    /// -> `SDL3/SDL_*.h`, or macOS `stdio.h` -> `_stdio.h`) without pulling unrelated
    /// subdirectory or transitive system headers.
    pub include_umbrella_siblings: bool,
    /// Emit `src/raw.slime` plus safe `pub fn` wrapper functions in `src/lib.slime`
    /// so untrusted consumers using `allow_trusted = true` never touch `Ptr<T>`/`MutPtr<T>`.
    pub emit_safe_wrappers: bool,
    /// Optional fixed-arity C11 trampoline specifications emitted for variadic declarations.
    pub variadic_trampolines: Vec<VariadicWrapperSpec>,
    /// Confine `clang` bindgen subprocesses with OS network/write sandboxing (defaults to `true`
    /// on macOS via `sandbox-exec`; on Linux uses `slime-bindgen-sandbox` via
    /// `SLIME_BINDGEN_SANDBOX` or sibling `bin/slime-bindgen-sandbox`, failing closed if absent).
    pub sandbox_bindgen: bool,
}

impl BindOptions {
    /// Creates default binding options for a C11 header targeting LP64 native ABI.
    pub fn new(
        header: impl Into<PathBuf>,
        package_name: impl Into<String>,
        out_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            header: header.into(),
            package_name: package_name.into(),
            out_dir: out_dir.into(),
            include_dirs: Vec::new(),
            defines: Vec::new(),
            target_triple: None,
            sysroot: None,
            target_abi: TargetAbi::NATIVE64,
            link_lib: None,
            allow_system_decls: false,
            include_umbrella_siblings: false,
            emit_safe_wrappers: false,
            variadic_trampolines: Vec::new(),
            sandbox_bindgen: cfg!(target_os = "macos"),
        }
    }
}

/// Parsed C11 type mapped onto Slime's FFI type system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CType {
    /// C `void`.
    Void,
    /// C `_Bool` / `bool`.
    Bool,
    /// Signed 8-bit integer (`signed char`, `int8_t`).
    I8,
    /// Signed 16-bit integer (`short`, `int16_t`).
    I16,
    /// Signed 32-bit integer (`int`, `int32_t`).
    I32,
    /// Signed 64-bit integer (`long long`, `int64_t`).
    I64,
    /// C plain `char` (maps to Slime `u8`, preserves `char` in generated C trampolines).
    Char,
    /// Unsigned 8-bit integer (`unsigned char`, `uint8_t`).
    U8,
    /// Unsigned 16-bit integer (`unsigned short`, `uint16_t`).
    U16,
    /// Unsigned 32-bit integer (`unsigned int`, `uint32_t`).
    U32,
    /// Unsigned 64-bit integer (`unsigned long long`, `uint64_t`).
    U64,
    /// Pointer-sized signed integer (`ssize_t`, `ptrdiff_t`, `intptr_t`).
    ISize,
    /// Pointer-sized unsigned integer (`size_t`, `uintptr_t`).
    USize,
    /// IEEE-754 `float`.
    F32,
    /// IEEE-754 `double`.
    F64,
    /// Named struct, enum, or typedef identifier.
    Named(String),
    /// Raw pointer (`const T*` -> `Ptr<T>`, `T*` -> `MutPtr<T>`).
    Ptr {
        /// True when the pointee is `const`-qualified.
        const_pointee: bool,
        /// Pointee type.
        pointee: Box<CType>,
    },
    /// Fixed-size C array (`T[N]`).
    Array {
        /// Element type.
        elem: Box<CType>,
        /// Element count.
        len: u64,
    },
    /// C function pointer callback (emitted as raw `Ptr<u8>` with signature note).
    FnPtr {
        /// Original C signature string.
        signature: String,
    },
    /// Unsupported scalar or aggregate type (e.g. `long double`, `__int128`).
    Unsupported(String),
}

impl CType {
    /// Renders this type in Slime FFI syntax.
    pub fn to_slime(&self) -> String {
        match self {
            CType::Void => "()".to_owned(),
            CType::Bool => "bool".to_owned(),
            CType::I8 => "i8".to_owned(),
            CType::I16 => "i16".to_owned(),
            CType::I32 => "i32".to_owned(),
            CType::I64 => "i64".to_owned(),
            CType::U8 | CType::Char => "u8".to_owned(),
            CType::U16 => "u16".to_owned(),
            CType::U32 => "u32".to_owned(),
            CType::U64 => "u64".to_owned(),
            CType::ISize => "isize".to_owned(),
            CType::USize => "usize".to_owned(),
            CType::F32 => "f32".to_owned(),
            CType::F64 => "f64".to_owned(),
            CType::Named(name) => sanitize_ident(name),
            CType::Ptr {
                const_pointee,
                pointee,
            } => {
                let inner = match pointee.as_ref() {
                    CType::Void => "u8".to_owned(),
                    other => other.to_slime(),
                };
                if *const_pointee {
                    format!("Ptr<{inner}>")
                } else {
                    format!("MutPtr<{inner}>")
                }
            }
            CType::Array { elem, len } => format!("[{}; {len}]", elem.to_slime()),
            CType::FnPtr { .. } => "Ptr<u8>".to_owned(),
            CType::Unsupported(_) => "Ptr<u8>".to_owned(),
        }
    }

    /// Returns the highest-risk pointer/callback exposure contained in this type.
    pub fn pointer_kind(&self) -> Option<PointerKind> {
        match self {
            CType::FnPtr { .. } => Some(PointerKind::Callback),
            CType::Ptr {
                const_pointee,
                pointee,
            } => {
                let own = if *const_pointee {
                    PointerKind::ConstPtr
                } else {
                    PointerKind::MutPtr
                };
                match pointee.pointer_kind() {
                    Some(PointerKind::Callback) => Some(PointerKind::Callback),
                    Some(PointerKind::MutPtr) => Some(PointerKind::MutPtr),
                    _ => Some(own),
                }
            }
            CType::Array { elem, .. } => elem.pointer_kind(),
            _ => None,
        }
    }

    /// Counts raw pointer / callback slots inside this type.
    pub fn raw_ptr_count(&self) -> usize {
        match self {
            CType::Ptr { pointee, .. } => 1 + usize::from(matches!(pointee.as_ref(), CType::Ptr { .. })),
            CType::FnPtr { .. } => 1,
            CType::Array { elem, .. } => elem.raw_ptr_count(),
            _ => 0,
        }
    }
}

/// Computed C11 byte layout for a struct or union.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructLayoutInfo {
    /// Total ABI byte size including trailing padding.
    pub size: u64,
    /// Required ABI alignment in bytes.
    pub align: u64,
    /// Trailing padding bytes appended after the last field.
    pub trailing_padding: u64,
    /// True if all field types had statically known sizes.
    pub complete: bool,
}

/// Field belonging to a bound C11 struct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundField {
    /// Original C field name (synthesized if anonymous).
    pub name: String,
    /// Mapped C/Slime type.
    pub ty: CType,
    /// Computed byte offset within the parent struct.
    pub offset: u64,
    /// Computed byte size of this field (`None` if type size unknown).
    pub size: Option<u64>,
    /// Leading padding bytes immediately before this field.
    pub padding_before: u64,
    /// True when the field is a C bitfield (layout approximated or skipped).
    pub is_bitfield: bool,
    /// Optional note (e.g., C function pointer signature).
    pub note: Option<String>,
}

/// Extracted C11 struct or union declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundStruct {
    /// Struct tag name (e.g., `SDL_Rect`, `z_stream_s`, `sqlite3`).
    pub name: String,
    /// True for forward/opaque declarations lacking a body in the header.
    pub is_opaque: bool,
    /// True when declared as a C `union`.
    pub is_union: bool,
    /// Extracted fields (empty for opaque handles).
    pub fields: Vec<BoundField>,
    /// Computed layout (`None` for opaque handles).
    pub layout: Option<StructLayoutInfo>,
}

/// Extracted C11 enum declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundEnum {
    /// Enum tag name (synthesized for anonymous enums).
    pub name: String,
    /// Enumerators `(name, value)`.
    pub variants: Vec<(String, i64)>,
}

/// Extracted C11 `typedef` alias.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundTypedef {
    /// Alias identifier.
    pub name: String,
    /// Target type.
    pub target: CType,
}

/// Extracted numeric `#define` constant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundConstant {
    /// Macro identifier.
    pub name: String,
    /// Evaluated signed 64-bit integer value.
    pub value: i64,
    /// True when the value fits in `i32`.
    pub fits_i32: bool,
}

/// Extracted C function parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundParam {
    /// Parameter name (synthesized as `argN` when unnamed in C).
    pub name: String,
    /// Mapped parameter type.
    pub ty: CType,
}

/// Extracted C `extern "c"` function declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundFunc {
    /// Original C symbol name.
    pub name: String,
    /// Parameter list.
    pub params: Vec<BoundParam>,
    /// Return type.
    pub ret: CType,
    /// True if any parameter or return carries a callback function pointer.
    pub has_callback: bool,
    /// True if any parameter or return carries a `MutPtr`.
    pub has_mut_ptr: bool,
    /// Replay fidelity classification for this call edge.
    pub fidelity: AuditFidelity,
    /// Short explanation of the fidelity tag.
    pub fidelity_reason: String,
}

/// Detected `@linear` lifecycle handle pair (`open`/`close`, `create`/`destroy`, etc.).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinearHandlePair {
    /// Generated Slime `@linear` wrapper struct name (e.g., `Sqlite3Handle`).
    pub wrapper_name: String,
    /// Underlying C handle type name (e.g., `sqlite3`, `SDL_Window`, `z_stream_s`).
    pub handle_type: String,
    /// Constructor function names paired with `destructor`.
    pub constructors: Vec<String>,
    /// Destructor function name consuming the handle.
    pub destructor: String,
    /// Matched lifecycle pattern label (e.g., `"open/close"`).
    pub pattern: String,
}

/// Declaration skipped during binding (e.g., variadic function or non-integer macro).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkippedDecl {
    /// Declaration name.
    pub name: String,
    /// Reason it was skipped.
    pub reason: String,
}

/// Parsed representation of one C11 header before package emission.
#[derive(Clone, Debug)]
pub struct BoundHeader {
    /// Source header path string.
    pub source_header: String,
    /// Owning Slime package name.
    pub package_name: String,
    /// Generated capability wrapper name.
    pub capability_name: String,
    /// Extracted structs, unions, and opaque handle tags.
    pub structs: Vec<BoundStruct>,
    /// Extracted enums.
    pub enums: Vec<BoundEnum>,
    /// Extracted typedef aliases.
    pub typedefs: Vec<BoundTypedef>,
    /// Extracted numeric `#define` constants.
    pub constants: Vec<BoundConstant>,
    /// Extracted `extern "c"` functions.
    pub functions: Vec<BoundFunc>,
    /// Detected `@linear` handle wrapper pairs.
    pub linear_handles: Vec<LinearHandlePair>,
    /// Parsed variadic C declarations (fixed prefix + return type) available for trampoline generation.
    pub variadics: Vec<BoundFunc>,
    /// Skipped variadic or unsupported declarations.
    pub skipped: Vec<SkippedDecl>,
}

/// Result of binding a C11 header and writing or rendering its Slime package.
#[derive(Clone, Debug)]
pub struct BoundResult {
    /// Package directory written (or configured output directory).
    pub package_dir: PathBuf,
    /// Parsed header IR.
    pub header: BoundHeader,
    /// Emitted `slime.toml` manifest contents.
    pub manifest_toml: String,
    /// Emitted `src/lib.slime` contents.
    pub slime_source: String,
    /// Audit summary for this bound package.
    pub audit: AuditReport,
}

/// Invokes `clang`, binds the C11 header, and returns the generated package contents
/// without writing files to disk.
pub fn bind_header(opts: &BindOptions) -> Result<BoundResult, BindError> {
    let header_path = &opts.header;
    let ast_json = run_clang_ast_json(opts)?;
    let macro_defs = run_clang_macros(opts)?;
    let header_text = fs::read_to_string(header_path).unwrap_or_default();
    let mut header_macro_names = collect_header_macro_names(&header_text);

    let long_is_64 = target_long_is_64(opts.target_abi, opts.target_triple.as_deref());
    let explicit_siblings = if opts.include_umbrella_siblings {
        collect_umbrella_siblings(header_path, &header_text, opts)
    } else {
        BTreeSet::new()
    };
    let mut bound = parse_clang_ast_json_with_siblings(
        &ast_json,
        &header_path.to_string_lossy(),
        &opts.package_name,
        opts.target_abi,
        opts.allow_system_decls,
        long_is_64,
        &explicit_siblings,
    )?;

    let mut active_siblings = explicit_siblings;
    if !opts.allow_system_decls && !opts.include_umbrella_siblings && bound.functions.is_empty() {
        let auto_siblings = collect_umbrella_siblings(header_path, &header_text, opts);
        if !auto_siblings.is_empty() {
            let expanded = parse_clang_ast_json_with_siblings(
                &ast_json,
                &header_path.to_string_lossy(),
                &opts.package_name,
                opts.target_abi,
                false,
                long_is_64,
                &auto_siblings,
            )?;
            if !expanded.functions.is_empty()
                || expanded.structs.len() > bound.structs.len()
                || expanded.enums.len() > bound.enums.len()
            {
                bound = expanded;
                active_siblings = auto_siblings;
            }
        }
    }
    for sib in &active_siblings {
        if let Ok(sib_text) = fs::read_to_string(sib) {
            header_macro_names.extend(collect_header_macro_names(&sib_text));
        }
    }

    let mut constants = extract_macro_constants(&macro_defs, &header_macro_names);
    let existing_consts: BTreeSet<String> = bound
        .enums
        .iter()
        .flat_map(|e| e.variants.iter().map(|(n, _)| n.clone()))
        .collect();
    constants.retain(|c| !existing_consts.contains(&c.name));
    bound.constants = constants;

    let manifest_toml = emit_manifest_toml(opts);
    let slime_source = emit_slime_source(&bound);
    let audit = build_audit_report(vec![audit_package_from_header(&bound)]);

    Ok(BoundResult {
        package_dir: opts.out_dir.clone(),
        header: bound,
        manifest_toml,
        slime_source,
        audit,
    })
}

/// Binds a C11 header and writes `slime.toml` and `src/lib.slime` into `opts.out_dir`.
/// When `opts.variadic_trampolines` is non-empty, also writes `variadic_shims.c` and appends
/// the typed fixed-arity `extern "c"` declarations into the generated raw Slime bindings.
pub fn bind_header_to_package(opts: &BindOptions) -> Result<BoundResult, BindError> {
    let mut result = bind_header(opts)?;
    let src_dir = opts.out_dir.join("src");
    fs::create_dir_all(&src_dir).map_err(|e| BindError::Io(e.to_string()))?;
    if !opts.variadic_trampolines.is_empty() {
        let header_include = opts
            .header
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| BindError::Io("header path has no valid UTF-8 filename".to_owned()))?;
        let (tramp_c, tramp_slime) =
            emit_variadic_trampolines(&result.header, header_include, &opts.variadic_trampolines)?;
        fs::write(opts.out_dir.join("variadic_shims.c"), tramp_c)
            .map_err(|e| BindError::Io(e.to_string()))?;
        result.slime_source.push('\n');
        result.slime_source.push_str(&tramp_slime);
    }
    fs::write(opts.out_dir.join("slime.toml"), &result.manifest_toml)
        .map_err(|e| BindError::Io(e.to_string()))?;
    if opts.emit_safe_wrappers {
        fs::write(src_dir.join("raw.slime"), &result.slime_source)
            .map_err(|e| BindError::Io(e.to_string()))?;
        let wrapper = emit_safe_wrapper_source(&result.header);
        fs::write(src_dir.join("lib.slime"), wrapper)
            .map_err(|e| BindError::Io(e.to_string()))?;
    } else {
        fs::write(src_dir.join("lib.slime"), &result.slime_source)
            .map_err(|e| BindError::Io(e.to_string()))?;
    }
    Ok(result)
}

/// Builds an [`AuditPackage`] from a parsed [`BoundHeader`].
pub fn audit_package_from_header(bound: &BoundHeader) -> AuditPackage {
    let symbols = bound
        .functions
        .iter()
        .map(|f| {
            let mut raw_ptr_count = f.ret.raw_ptr_count();
            let params = f
                .params
                .iter()
                .map(|p| {
                    raw_ptr_count += p.ty.raw_ptr_count();
                    AuditParam {
                        name: p.name.clone(),
                        ty: p.ty.to_slime(),
                        pointer_kind: p.ty.pointer_kind(),
                    }
                })
                .collect();
            AuditSymbol {
                name: f.name.clone(),
                params,
                ret_ty: f.ret.to_slime(),
                ret_pointer_kind: f.ret.pointer_kind(),
                raw_ptr_count,
                has_mut_ptr: f.has_mut_ptr,
                has_callback: f.has_callback,
                capability: Some(bound.capability_name.clone()),
                fidelity: f.fidelity,
                reason: f.fidelity_reason.clone(),
            }
        })
        .collect();
    AuditPackage {
        name: bound.package_name.clone(),
        trusted: true,
        source_header: Some(bound.source_header.clone()),
        capabilities: vec![bound.capability_name.clone()],
        symbols,
        linear_handles: bound
            .linear_handles
            .iter()
            .map(|h| h.wrapper_name.clone())
            .collect(),
        skipped_symbols: bound.skipped.iter().map(|s| s.name.clone()).collect(),
    }
}

/// Parses `clang -Xclang -ast-dump=json -fsyntax-only` output into a [`BoundHeader`].
pub fn parse_clang_ast_json(
    ast_json: &str,
    source_header: &str,
    package_name: &str,
    target_abi: TargetAbi,
    allow_system_decls: bool,
) -> Result<BoundHeader, BindError> {
    parse_clang_ast_json_with_long_width(
        ast_json,
        source_header,
        package_name,
        target_abi,
        allow_system_decls,
        target_abi.ptr_bytes >= 8,
    )
}

fn target_long_is_64(abi: TargetAbi, triple: Option<&str>) -> bool {
    if abi.ptr_bytes < 8 {
        return false;
    }
    if let Some(t) = triple {
        let lower = t.to_ascii_lowercase();
        if lower.contains("windows") || lower.contains("msvc") || lower.contains("mingw") {
            return false;
        }
    }
    true
}

fn parse_clang_ast_json_with_long_width(
    ast_json: &str,
    source_header: &str,
    package_name: &str,
    target_abi: TargetAbi,
    allow_system_decls: bool,
    long_is_64: bool,
) -> Result<BoundHeader, BindError> {
    parse_clang_ast_json_with_siblings(
        ast_json,
        source_header,
        package_name,
        target_abi,
        allow_system_decls,
        long_is_64,
        &BTreeSet::new(),
    )
}

fn parse_clang_ast_json_with_siblings(
    ast_json: &str,
    source_header: &str,
    package_name: &str,
    target_abi: TargetAbi,
    allow_system_decls: bool,
    long_is_64: bool,
    umbrella_siblings: &BTreeSet<PathBuf>,
) -> Result<BoundHeader, BindError> {
    let root = Json::parse(ast_json).map_err(BindError::InvalidAstJson)?;
    let inner = root
        .get("inner")
        .and_then(Json::as_array)
        .ok_or_else(|| BindError::InvalidAstJson("missing top-level `inner` array".to_owned()))?;

    let target_key = normalize_header_key(source_header);
    let mut typedefs_map: BTreeMap<String, CType> = BTreeMap::new();
    let mut typedef_list: Vec<BoundTypedef> = Vec::new();
    let mut structs_map: BTreeMap<String, BoundStruct> = BTreeMap::new();
    let mut enums_list: Vec<BoundEnum> = Vec::new();
    let mut seen_enum_variants: BTreeSet<String> = BTreeSet::new();
    let mut funcs_map: BTreeMap<String, BoundFunc> = BTreeMap::new();
    let mut variadics_map: BTreeMap<String, BoundFunc> = BTreeMap::new();
    let mut skipped: Vec<SkippedDecl> = Vec::new();
    let mut skipped_names: BTreeSet<String> = BTreeSet::new();
    let mut last_file: Option<String> = None;
    let mut anon_enum_idx = 0usize;

    // Pass 1: gather typedefs and anonymous record definitions by AST id.
    let mut raw_typedefs: HashMap<String, (String, Option<String>)> = HashMap::new();
    let mut records_by_id: HashMap<String, &Json> = HashMap::new();
    for node in inner {
        let kind = node.get("kind").and_then(Json::as_str);
        if kind == Some("RecordDecl") {
            let complete = node
                .get("completeDefinition")
                .and_then(Json::as_bool)
                .unwrap_or(false);
            if complete {
                if let Some(id) = node.get("id").and_then(Json::as_str) {
                    records_by_id.insert(id.to_owned(), node);
                }
            }
        } else if kind == Some("TypedefDecl") {
            if let Some(name) = node.get("name").and_then(Json::as_str) {
                if let Some(ty_obj) = node.get("type") {
                    if let Some(qt) = ty_obj.get("qualType").and_then(Json::as_str) {
                        let dq = ty_obj
                            .get("desugaredQualType")
                            .and_then(Json::as_str)
                            .map(str::to_owned);
                        raw_typedefs.insert(name.to_owned(), (qt.to_owned(), dq));
                    }
                }
            }
        }
    }

    // Pass 2: collect target-header declarations (tracking clang's sticky `loc.file`).
    for node in inner {
        if let Some(f) = extract_loc_file(node) {
            last_file = Some(f);
        }
        let in_target = allow_system_decls
            || match &last_file {
                Some(f) => {
                    header_matches(f, &target_key)
                        || (!umbrella_siblings.is_empty()
                            && umbrella_siblings.contains(&normalize_header_key(f)))
                }
                None => true,
            };
        // Keep compiler-supplied types for resolution in pass 1, but only
        // export declarations written in headers (e.g. not MSVC's implicit _GUID).
        if !in_target || node.get("isImplicit").and_then(Json::as_bool) == Some(true) {
            continue;
        }
        let Some(kind) = node.get("kind").and_then(Json::as_str) else {
            continue;
        };
        match kind {
            "TypedefDecl" => {
                let Some(name) = node.get("name").and_then(Json::as_str) else {
                    continue;
                };
                if is_compiler_builtin_name(name) {
                    continue;
                }
                if let Some(rec_id) = find_typedef_record_id(node) {
                    if let Some(rec_node) = records_by_id.get(rec_id) {
                        let rec_name = rec_node.get("name").and_then(Json::as_str).unwrap_or("");
                        if rec_name.is_empty() && !structs_map.contains_key(name) {
                            let is_union = rec_node.get("tagUsed").and_then(Json::as_str) == Some("union");
                            let fields = extract_record_fields(rec_node, &raw_typedefs, long_is_64);
                            structs_map.insert(
                                name.to_owned(),
                                BoundStruct {
                                    name: name.to_owned(),
                                    is_opaque: false,
                                    is_union,
                                    fields,
                                    layout: None,
                                },
                            );
                            continue;
                        }
                    }
                }
                let Some(ty_obj) = node.get("type") else {
                    continue;
                };
                let qt = ty_obj.get("qualType").and_then(Json::as_str).unwrap_or("");
                let dq = ty_obj.get("desugaredQualType").and_then(Json::as_str);
                let parsed = parse_c_type_with_width(qt, dq, long_is_64);
                if matches!(&parsed, CType::Named(n) if n == name) {
                    continue;
                }
                if !typedefs_map.contains_key(name) {
                    typedefs_map.insert(name.to_owned(), parsed.clone());
                    typedef_list.push(BoundTypedef {
                        name: name.to_owned(),
                        target: parsed,
                    });
                }
            }
            "RecordDecl" => {
                let Some(name) = node.get("name").and_then(Json::as_str) else {
                    continue;
                };
                if name.is_empty() || is_compiler_builtin_name(name) {
                    continue;
                }
                let is_union = node.get("tagUsed").and_then(Json::as_str) == Some("union");
                let complete = node
                    .get("completeDefinition")
                    .and_then(Json::as_bool)
                    .unwrap_or(false);
                if !complete {
                    structs_map.entry(name.to_owned()).or_insert_with(|| BoundStruct {
                        name: name.to_owned(),
                        is_opaque: true,
                        is_union,
                        fields: Vec::new(),
                        layout: None,
                    });
                    continue;
                }
                let fields = extract_record_fields(node, &raw_typedefs, long_is_64);
                structs_map.insert(
                    name.to_owned(),
                    BoundStruct {
                        name: name.to_owned(),
                        is_opaque: false,
                        is_union,
                        fields,
                        layout: None,
                    },
                );
            }
            "EnumDecl" => {
                let raw_name = node.get("name").and_then(Json::as_str).unwrap_or("");
                let name = if raw_name.is_empty() {
                    anon_enum_idx += 1;
                    format!("AnonEnum{anon_enum_idx}")
                } else {
                    raw_name.to_owned()
                };
                let mut variants = Vec::new();
                let mut next_val = 0i64;
                if let Some(children) = node.get("inner").and_then(Json::as_array) {
                    for ch in children {
                        if ch.get("kind").and_then(Json::as_str) != Some("EnumConstantDecl") {
                            continue;
                        }
                        let Some(vname) = ch.get("name").and_then(Json::as_str) else {
                            continue;
                        };
                        let val = extract_enum_value(ch).unwrap_or(next_val);
                        next_val = val.wrapping_add(1);
                        if seen_enum_variants.insert(vname.to_owned()) {
                            variants.push((vname.to_owned(), val));
                        }
                    }
                }
                if !variants.is_empty() {
                    enums_list.push(BoundEnum { name, variants });
                }
            }
            "FunctionDecl" => {
                let Some(name) = node.get("name").and_then(Json::as_str) else {
                    continue;
                };
                if is_compiler_builtin_name(name) {
                    continue;
                }
                if node.get("storageClass").and_then(Json::as_str) == Some("static") {
                    continue;
                }
                let is_variadic = node
                    .get("variadic")
                    .and_then(Json::as_bool)
                    .unwrap_or(false)
                    || node
                        .get("type")
                        .and_then(|t| t.get("qualType"))
                        .and_then(Json::as_str)
                        .is_some_and(is_top_level_variadic_qt);
                if is_variadic {
                    let fn_qt = node
                        .get("type")
                        .and_then(|t| t.get("qualType"))
                        .and_then(Json::as_str)
                        .unwrap_or("int ()");
                    let ret_qt = extract_return_qual_type(fn_qt);
                    let ret_raw = parse_c_type_with_width(ret_qt, None, long_is_64);
                    let ret = resolve_scalar_typedefs(ret_raw, &raw_typedefs, 0, long_is_64);
                    let params = extract_fn_params(node, &raw_typedefs, long_is_64);
                    if skipped_names.insert(name.to_owned()) {
                        let fixed = params
                            .iter()
                            .map(|p| format!("{}: {}", p.name, p.ty.to_slime()))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let reason = if fixed.is_empty() {
                            "variadic C function".to_owned()
                        } else {
                            format!("variadic C function (fixed params: {fixed})")
                        };
                        skipped.push(SkippedDecl {
                            name: name.to_owned(),
                            reason,
                        });
                    }
                    let (has_mut_ptr, has_callback, fidelity, fidelity_reason) =
                        classify_fn_fidelity(&params, &ret);
                    variadics_map.entry(name.to_owned()).or_insert(BoundFunc {
                        name: name.to_owned(),
                        params,
                        ret,
                        has_callback,
                        has_mut_ptr,
                        fidelity,
                        fidelity_reason,
                    });
                    continue;
                }
                let fn_qt = node
                    .get("type")
                    .and_then(|t| t.get("qualType"))
                    .and_then(Json::as_str)
                    .unwrap_or("int ()");
                let ret_qt = extract_return_qual_type(fn_qt);
                let ret_raw = parse_c_type_with_width(ret_qt, None, long_is_64);
                let ret = resolve_scalar_typedefs(ret_raw, &raw_typedefs, 0, long_is_64);
                let params = extract_fn_params(node, &raw_typedefs, long_is_64);

                let (has_mut_ptr, has_callback, fidelity, fidelity_reason) =
                    classify_fn_fidelity(&params, &ret);
                funcs_map.entry(name.to_owned()).or_insert(BoundFunc {
                    name: name.to_owned(),
                    params,
                    ret,
                    has_callback,
                    has_mut_ptr,
                    fidelity,
                    fidelity_reason,
                });
            }
            _ => {}
        }
    }

    // Pass 3: compute C11 struct layouts once all structs/typedefs are collected.
    let layout_snapshot: BTreeMap<String, BoundStruct> = structs_map.clone();
    for st in structs_map.values_mut() {
        if !st.is_opaque {
            compute_struct_layout(st, &layout_snapshot, &raw_typedefs, target_abi, long_is_64);
        }
    }

    // Pull in transitively included typedefs referenced by bound declarations (e.g. `Bytef`,
    // `uLongf` from `zconf.h`) so both `raw.slime` and safe wrappers resolve them accurately.
    let enum_names: BTreeSet<String> = enums_list.iter().map(|e| e.name.clone()).collect();
    let mut worklist: Vec<String> = Vec::new();
    let collect_named = |ty: &CType, out: &mut Vec<String>| {
        let mut stack = vec![ty];
        while let Some(cur) = stack.pop() {
            match cur {
                CType::Named(n) => out.push(n.clone()),
                CType::Ptr { pointee, .. } => stack.push(pointee),
                CType::Array { elem, .. } => stack.push(elem),
                _ => {}
            }
        }
    };
    for f in funcs_map.values() {
        for p in &f.params {
            collect_named(&p.ty, &mut worklist);
        }
        collect_named(&f.ret, &mut worklist);
    }
    for st in structs_map.values() {
        for field in &st.fields {
            collect_named(&field.ty, &mut worklist);
        }
    }
    for td in &typedef_list {
        collect_named(&td.target, &mut worklist);
    }
    let mut seen_refs: BTreeSet<String> = BTreeSet::new();
    while let Some(name) = worklist.pop() {
        if !seen_refs.insert(name.clone())
            || structs_map.contains_key(&name)
            || enum_names.contains(&name)
            || typedefs_map.contains_key(&name)
            || is_compiler_builtin_name(&name)
        {
            continue;
        }
        if let Some((qt, dq)) = raw_typedefs.get(&name) {
            let parsed = parse_c_type_with_width(qt, dq.as_deref(), long_is_64);
            if !matches!(&parsed, CType::Named(n) if n == &name)
                && !matches!(&parsed, CType::Unsupported(_))
            {
                collect_named(&parsed, &mut worklist);
                typedefs_map.insert(name.clone(), parsed.clone());
                typedef_list.push(BoundTypedef {
                    name,
                    target: parsed,
                });
            }
        }
    }

    // Drop typedef aliases whose name matches a struct tag (e.g., `typedef struct sqlite3 sqlite3`).
    typedef_list.retain(|td| !structs_map.contains_key(&td.name));

    let functions: Vec<BoundFunc> = funcs_map.into_values().collect();
    let variadics: Vec<BoundFunc> = variadics_map.into_values().collect();
    let linear_handles = detect_linear_handles(&functions, &raw_typedefs, &structs_map, long_is_64);
    let capability_name = format!("{}Cap", to_pascal_case(package_name));

    Ok(BoundHeader {
        source_header: source_header.to_owned(),
        package_name: package_name.to_owned(),
        capability_name,
        structs: structs_map.into_values().collect(),
        enums: enums_list,
        typedefs: typedef_list,
        constants: Vec::new(),
        functions,
        linear_handles,
        variadics,
        skipped,
    })
}

fn classify_fn_fidelity(params: &[BoundParam], ret: &CType) -> (bool, bool, AuditFidelity, String) {
    let mut has_mut_ptr = false;
    let mut has_callback = false;
    for p in params {
        match p.ty.pointer_kind() {
            Some(PointerKind::Callback) => has_callback = true,
            Some(PointerKind::MutPtr) => has_mut_ptr = true,
            _ => {}
        }
    }
    match ret.pointer_kind() {
        Some(PointerKind::Callback) => has_callback = true,
        Some(PointerKind::MutPtr) => has_mut_ptr = true,
        _ => {}
    }
    if has_callback {
        (
            has_mut_ptr,
            true,
            AuditFidelity::BoundaryTainted,
            "passes or returns a C function pointer callback".to_owned(),
        )
    } else if has_mut_ptr {
        (
            true,
            false,
            AuditFidelity::BoundaryTainted,
            "crosses a mutable raw pointer (MutPtr<T>) boundary".to_owned(),
        )
    } else {
        (
            false,
            false,
            AuditFidelity::ValueLogged,
            "pure values and/or read-only Ptr<T> inputs".to_owned(),
        )
    }
}

fn detect_linear_handles(
    functions: &[BoundFunc],
    raw_typedefs: &HashMap<String, (String, Option<String>)>,
    structs: &BTreeMap<String, BoundStruct>,
    long_is_64: bool,
) -> Vec<LinearHandlePair> {
    const PAIRS: &[(&str, &str, &str)] = &[
        ("open", "close", "open/close"),
        ("create", "destroy", "create/destroy"),
        ("init", "end", "init/end"),
        ("prepare", "finalize", "prepare/finalize"),
        ("alloc", "free", "alloc/free"),
        ("new", "free", "new/free"),
    ];

    // Map canonical handle type -> list of (func_name, ctor_stem, pattern_idx).
    let mut ctors: BTreeMap<String, Vec<(String, String, usize)>> = BTreeMap::new();
    let mut dtors: BTreeMap<String, Vec<(String, String, usize)>> = BTreeMap::new();

    for f in functions {
        let base = f.name.trim_end_matches('_');
        let base_no_ver = strip_version_suffix(base);
        for (pidx, &(ctor_kw, dtor_kw, _)) in PAIRS.iter().enumerate() {
            if let Some(stem) = match_lifecycle_keyword(base_no_ver, ctor_kw) {
                for h in candidate_ctor_handles(f, raw_typedefs, structs, long_is_64) {
                    ctors
                        .entry(h)
                        .or_default()
                        .push((f.name.clone(), stem.clone(), pidx));
                }
            }
            if let Some(stem) = match_lifecycle_keyword(base_no_ver, dtor_kw) {
                if let Some(h) = candidate_dtor_handle(f, raw_typedefs, structs, long_is_64) {
                    dtors
                        .entry(h)
                        .or_default()
                        .push((f.name.clone(), stem, pidx));
                }
            }
        }
    }

    let mut out = Vec::new();
    let mut used_wrappers = BTreeSet::new();
    for (handle, dtor_list) in dtors {
        let Some(ctor_list) = ctors.get(&handle) else {
            continue;
        };
        let mut chosen: Option<(String, Vec<String>, &'static str)> = None;
        for (dfname, dstem, pidx) in &dtor_list {
            let matching_ctors: Vec<String> = ctor_list
                .iter()
                .filter(|(_, cstem, cpidx)| cpidx == pidx && stems_compatible(cstem, dstem))
                .map(|(n, _, _)| n.clone())
                .collect();
            if !matching_ctors.is_empty() {
                let exact_dtor = dfname.trim_end_matches('_') == strip_version_suffix(dfname.trim_end_matches('_'));
                if chosen.is_none() || exact_dtor {
                    chosen = Some((dfname.clone(), matching_ctors, PAIRS[*pidx].2));
                    if exact_dtor {
                        break;
                    }
                }
            }
        }
        if let Some((destructor, mut constructors, pattern)) = chosen {
            constructors.sort();
            constructors.dedup();
            let base_name = to_pascal_case(handle.trim_end_matches("_s"));
            let mut wrapper_name = format!("{base_name}Handle");
            if !used_wrappers.insert(wrapper_name.clone()) {
                wrapper_name = format!("{base_name}LinearHandle");
                let _ = used_wrappers.insert(wrapper_name.clone());
            }
            out.push(LinearHandlePair {
                wrapper_name,
                handle_type: handle,
                constructors,
                destructor,
                pattern: pattern.to_owned(),
            });
        }
    }
    out
}

fn strip_version_suffix(name: &str) -> &str {
    // Strip trailing `_v2`, `_v3`, `2` (for `open_v2`, `prepare_v3`, `close_v2`).
    if let Some((head, tail)) = name.rsplit_once('_') {
        if tail.len() >= 2
            && (tail.starts_with('v') || tail.starts_with('V'))
            && tail[1..].chars().all(|c| c.is_ascii_digit())
        {
            return head;
        }
    }
    name
}

/// Matches a lifecycle verb (`open`, `create`, `init`, `prepare`, `alloc`) inside
/// snake_case (`sqlite3_open`), CamelCase (`SDL_CreateWindow`), or compact (`gzopen`) names.
fn match_lifecycle_keyword(name: &str, kw: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    if let Some(pos) = lower.rfind(kw) {
        let after = pos + kw.len();
        let ok_before = pos == 0
            || name.as_bytes()[pos - 1] == b'_'
            || (pos >= 1 && name.as_bytes()[pos - 1].is_ascii_lowercase() && name.as_bytes()[pos].is_ascii_uppercase())
            || (kw == "open" || kw == "close" || kw == "init" || kw == "end");
        let ok_after = after == name.len()
            || name.as_bytes()[after] == b'_'
            || name.as_bytes()[after].is_ascii_uppercase();
        if ok_before && ok_after {
            let prefix = name[..pos].trim_end_matches('_');
            let suffix = name[after..].trim_start_matches('_');
            let stem = if !suffix.is_empty() {
                format!("{prefix}_{suffix}").to_ascii_lowercase()
            } else {
                prefix.to_ascii_lowercase()
            };
            return Some(stem);
        }
    }
    None
}

fn stems_compatible(a: &str, b: &str) -> bool {
    a == b || a.trim_matches('_') == b.trim_matches('_')
}

fn propose_ownership_note(f: &BoundFunc, handles: &[LinearHandlePair]) -> String {
    let mut notes = Vec::new();
    let is_dtor = handles.iter().any(|h| h.destructor == f.name);
    let is_ctor = handles.iter().any(|h| h.constructors.contains(&f.name));
    if matches!(f.ret, CType::Ptr { const_pointee: false, .. }) {
        notes.push(if is_ctor {
            "return=owned_ret".to_owned()
        } else {
            "return=borrowed_mut_or_owned".to_owned()
        });
    } else if matches!(f.ret, CType::Ptr { const_pointee: true, .. }) {
        notes.push("return=borrowed_static_or_callee".to_owned());
    }
    for (idx, p) in f.params.iter().enumerate() {
        let cls = match &p.ty {
            CType::FnPtr { .. } => "callback_borrowed",
            CType::Ptr { pointee, const_pointee: false }
                if matches!(pointee.as_ref(), CType::Ptr { .. }) && is_ctor =>
            {
                "owned_out_transfer"
            }
            CType::Ptr { const_pointee: false, .. } if idx == 0 && is_dtor => "owned_consumed",
            CType::Ptr { const_pointee: false, .. } => "borrowed_out_or_mut",
            CType::Ptr { const_pointee: true, .. } => "borrowed_in",
            _ => continue,
        };
        notes.push(format!("{}={cls}", p.name));
    }
    if notes.is_empty() {
        "value".to_owned()
    } else {
        notes.join("; ")
    }
}

/// Count pointer layers through typedefs. A handle, a caller-owned slot
/// containing a handle, and a by-value struct have distinct calling conventions.
fn mutable_record(
    ty: &CType,
    raw_typedefs: &HashMap<String, (String, Option<String>)>,
    structs: &BTreeMap<String, BoundStruct>,
    long_is_64: bool,
) -> Option<(String, usize)> {
    let mut pointers = 0;
    let mut current = ty.clone();
    let mut seen = BTreeSet::new();
    loop {
        match current {
            CType::Ptr { pointee, const_pointee: false } if pointers < 2 => {
                pointers += 1;
                current = *pointee;
            }
            CType::Named(name) if structs.contains_key(&name) => return Some((name, pointers)),
            CType::Named(name) if seen.insert(name.clone()) => {
                let (qt, dq) = raw_typedefs.get(&name)?;
                current = parse_c_type_with_width(qt, dq.as_deref(), long_is_64);
            }
            _ => return None,
        }
    }
}

fn candidate_ctor_handles(
    f: &BoundFunc,
    raw_typedefs: &HashMap<String, (String, Option<String>)>,
    structs: &BTreeMap<String, BoundStruct>,
    long_is_64: bool,
) -> Vec<String> {
    let mut handles = Vec::new();
    if let Some((name, 1)) = mutable_record(&f.ret, raw_typedefs, structs, long_is_64) {
        handles.push(name);
    }
    // Prefer an explicit T * return or T ** out slot (sqlite3_open). For
    // in-place construction the caller supplies T * storage (deflateInit_).
    let mut in_place = Vec::new();
    for param in &f.params {
        match mutable_record(&param.ty, raw_typedefs, structs, long_is_64) {
            Some((name, 2)) => handles.push(name),
            Some((name, 1)) => in_place.push(name),
            _ => {}
        }
    }
    if handles.is_empty() {
        handles = in_place;
    }
    handles.sort();
    handles.dedup();
    handles
}

fn candidate_dtor_handle(
    f: &BoundFunc,
    raw_typedefs: &HashMap<String, (String, Option<String>)>,
    structs: &BTreeMap<String, BoundStruct>,
    long_is_64: bool,
) -> Option<String> {
    // The generated close(take self) passes exactly one T *. Keep complex
    // cleanup APIs and callback setters available with their full raw signature.
    let [handle] = f.params.as_slice() else { return None };
    let (name, 1) = mutable_record(&handle.ty, raw_typedefs, structs, long_is_64)? else {
        return None;
    };
    Some(name)
}

fn find_typedef_record_id(node: &Json) -> Option<&str> {
    let children = node.get("inner")?.as_array()?;
    for ch in children {
        match ch.get("kind").and_then(Json::as_str) {
            Some("RecordType") => {
                if let Some(id) = ch.get("decl").and_then(|d| d.get("id")).and_then(Json::as_str) {
                    return Some(id);
                }
            }
            Some("ElaboratedType" | "AttributedType" | "ParenType") => {
                if let Some(id) = find_typedef_record_id(ch) {
                    return Some(id);
                }
            }
            _ => {}
        }
    }
    None
}

fn extract_record_fields(
    node: &Json,
    raw_typedefs: &HashMap<String, (String, Option<String>)>,
    long_is_64: bool,
) -> Vec<BoundField> {
    let mut fields = Vec::new();
    let mut anon_idx = 0usize;
    if let Some(children) = node.get("inner").and_then(Json::as_array) {
        for ch in children {
            if ch.get("kind").and_then(Json::as_str) != Some("FieldDecl") {
                continue;
            }
            let raw_name = ch.get("name").and_then(Json::as_str).unwrap_or("");
            let fname = if raw_name.is_empty() {
                anon_idx += 1;
                format!("_anon_{anon_idx}")
            } else {
                raw_name.to_owned()
            };
            let is_bitfield = ch
                .get("isBitfield")
                .and_then(Json::as_bool)
                .unwrap_or(false);
            let ty_obj = ch.get("type");
            let qt = ty_obj
                .and_then(|t| t.get("qualType"))
                .and_then(Json::as_str)
                .unwrap_or("int");
            let dq = ty_obj
                .and_then(|t| t.get("desugaredQualType"))
                .and_then(Json::as_str);
            let cty = resolve_scalar_typedefs(
                parse_c_type_with_width(qt, dq, long_is_64),
                raw_typedefs,
                0,
                long_is_64,
            );
            let note = match &cty {
                CType::FnPtr { signature } => Some(format!("callback: {signature}")),
                CType::Unsupported(raw) => Some(format!("unsupported C type: {raw}")),
                _ if is_bitfield => Some("bitfield".to_owned()),
                _ => None,
            };
            fields.push(BoundField {
                name: fname,
                ty: cty,
                offset: 0,
                size: None,
                padding_before: 0,
                is_bitfield,
                note,
            });
        }
    }
    fields
}

fn extract_fn_params(
    node: &Json,
    raw_typedefs: &HashMap<String, (String, Option<String>)>,
    long_is_64: bool,
) -> Vec<BoundParam> {
    let mut params = Vec::new();
    if let Some(children) = node.get("inner").and_then(Json::as_array) {
        let mut p_idx = 0usize;
        let mut used_pnames: BTreeSet<String> = BTreeSet::new();
        for ch in children {
            if ch.get("kind").and_then(Json::as_str) != Some("ParmVarDecl") {
                continue;
            }
            let raw_p = ch.get("name").and_then(Json::as_str).unwrap_or("");
            let mut pname = if raw_p.is_empty() {
                format!("arg{p_idx}")
            } else {
                sanitize_ident(raw_p)
            };
            while !used_pnames.insert(pname.clone()) {
                pname = format!("{pname}_{p_idx}");
            }
            p_idx += 1;
            let ty_obj = ch.get("type");
            let qt = ty_obj
                .and_then(|t| t.get("qualType"))
                .and_then(Json::as_str)
                .unwrap_or("int");
            let dq = ty_obj
                .and_then(|t| t.get("desugaredQualType"))
                .and_then(Json::as_str);
            let pty = resolve_scalar_typedefs(
                parse_c_type_with_width(qt, dq, long_is_64),
                raw_typedefs,
                0,
                long_is_64,
            );
            params.push(BoundParam {
                name: pname,
                ty: pty,
            });
        }
    }
    params
}

fn compute_struct_layout(
    st: &mut BoundStruct,
    all_structs: &BTreeMap<String, BoundStruct>,
    raw_typedefs: &HashMap<String, (String, Option<String>)>,
    abi: TargetAbi,
    long_is_64: bool,
) {
    let mut offset = 0u64;
    let mut max_align = 1u64;
    let mut complete = true;
    for field in &mut st.fields {
        let Some((sz, al)) =
            c_type_size_align(&field.ty, all_structs, raw_typedefs, abi, long_is_64, 0)
        else {
            complete = false;
            field.size = None;
            continue;
        };
        max_align = max_align.max(al);
        if st.is_union {
            field.offset = 0;
            field.padding_before = 0;
            field.size = Some(sz);
            offset = offset.max(sz);
        } else {
            let aligned = align_up(offset, al);
            field.padding_before = aligned - offset;
            field.offset = aligned;
            field.size = Some(sz);
            offset = aligned + sz;
        }
    }
    let total = align_up(offset, max_align);
    st.layout = Some(StructLayoutInfo {
        size: total,
        align: max_align,
        trailing_padding: total.saturating_sub(offset),
        complete,
    });
}

fn c_type_size_align(
    ty: &CType,
    structs: &BTreeMap<String, BoundStruct>,
    raw_typedefs: &HashMap<String, (String, Option<String>)>,
    abi: TargetAbi,
    long_is_64: bool,
    depth: usize,
) -> Option<(u64, u64)> {
    if depth > 8 {
        return None;
    }
    let ptr = abi.ptr_bytes as u64;
    let align64 = abi.align_64 as u64;
    match ty {
        CType::Void => None,
        CType::Bool | CType::I8 | CType::U8 | CType::Char => Some((1, 1)),
        CType::I16 | CType::U16 => Some((2, 2)),
        CType::I32 | CType::U32 | CType::F32 => Some((4, 4)),
        CType::I64 | CType::U64 | CType::F64 => Some((8, align64)),
        CType::ISize | CType::USize | CType::Ptr { .. } | CType::FnPtr { .. } => Some((ptr, ptr)),
        CType::Array { elem, len } => {
            let (es, ea) = c_type_size_align(elem, structs, raw_typedefs, abi, long_is_64, depth + 1)?;
            Some((es.checked_mul(*len)?, ea))
        }
        CType::Named(name) => {
            if let Some(st) = structs.get(name) {
                if st.is_opaque {
                    return None;
                }
                let mut off = 0u64;
                let mut ma = 1u64;
                for f in &st.fields {
                    let (fs, fa) =
                        c_type_size_align(&f.ty, structs, raw_typedefs, abi, long_is_64, depth + 1)?;
                    ma = ma.max(fa);
                    off = if st.is_union {
                        off.max(fs)
                    } else {
                        align_up(off, fa) + fs
                    };
                }
                return Some((align_up(off, ma), ma));
            }
            if let Some((qt, dq)) = raw_typedefs.get(name) {
                let target = parse_c_type_with_width(qt, dq.as_deref(), long_is_64);
                if !matches!(&target, CType::Named(n) if n == name) {
                    return c_type_size_align(&target, structs, raw_typedefs, abi, long_is_64, depth + 1);
                }
            }
            // Fallback: enums are `int`-sized in standard C11.
            Some((4, 4))
        }
        CType::Unsupported(_) => None,
    }
}

fn align_up(value: u64, align: u64) -> u64 {
    if align <= 1 {
        return value;
    }
    let rem = value % align;
    if rem == 0 {
        value
    } else {
        value + (align - rem)
    }
}

fn resolve_scalar_typedefs(
    ty: CType,
    raw_typedefs: &HashMap<String, (String, Option<String>)>,
    depth: usize,
    long_is_64: bool,
) -> CType {
    if depth > 8 {
        return ty;
    }
    match ty {
        CType::Ptr {
            const_pointee,
            pointee,
        } => CType::Ptr {
            const_pointee,
            pointee: Box::new(resolve_scalar_typedefs(*pointee, raw_typedefs, depth + 1, long_is_64)),
        },
        CType::Array { elem, len } => CType::Array {
            elem: Box::new(resolve_scalar_typedefs(*elem, raw_typedefs, depth + 1, long_is_64)),
            len,
        },
        CType::Named(ref name) => {
            if let Some((qt, dq)) = raw_typedefs.get(name) {
                let parsed = parse_c_type_with_width(qt, dq.as_deref(), long_is_64);
                if !matches!(&parsed, CType::Named(n) if n == name)
                    && matches!(
                        parsed,
                        CType::Bool
                            | CType::I8
                            | CType::I16
                            | CType::I32
                            | CType::I64
                            | CType::U8
                            | CType::Char
                            | CType::U16
                            | CType::U32
                            | CType::U64
                            | CType::ISize
                            | CType::USize
                            | CType::F32
                            | CType::F64
                            | CType::Void
                            | CType::Ptr { .. }
                            | CType::FnPtr { .. }
                    )
                {
                    return resolve_scalar_typedefs(parsed, raw_typedefs, depth + 1, long_is_64);
                }
            }
            ty
        }
        other => other,
    }
}

fn extract_return_qual_type(fn_qt: &str) -> &str {
    // Returning a function pointer (`void (*(*)(int))(double)`) decays to a raw pointer signature.
    if fn_qt.contains("(*") {
        if let Some(idx) = fn_qt.find('(') {
            if fn_qt[idx..].starts_with("(*") {
                return fn_qt.trim();
            }
            return fn_qt[..idx].trim();
        }
    }
    if let Some(idx) = fn_qt.find('(') {
        fn_qt[..idx].trim()
    } else {
        fn_qt.trim()
    }
}

/// Parses a clang C11 `qualType` string (optionally using `desugaredQualType`).
fn parse_c_type_with_width(qual: &str, desugared: Option<&str>, long_is_64: bool) -> CType {
    let q = strip_c_attributes(qual);
    if q.contains("(*") {
        return CType::FnPtr {
            signature: q.trim().to_owned(),
        };
    }
    if let Some(arr) = parse_c_array(&q, desugared, long_is_64) {
        return arr;
    }
    let parsed = parse_c_ptr_or_base(&q, long_is_64);
    if matches!(&parsed, CType::Unsupported(_)) {
        if let Some(dq) = desugared {
            if dq != qual {
                return parse_c_type_with_width(dq, None, long_is_64);
            }
        }
    }
    parsed
}

fn strip_c_attributes(s: &str) -> String {
    let mut out = s.trim().to_owned();
    for tok in [
        " _Nullable",
        " _Nonnull",
        " _Null_unspecified",
        " __restrict__",
        " __restrict",
        " restrict",
        " volatile",
    ] {
        out = out.replace(tok, "");
    }
    for prefix in ["volatile ", "restrict ", "__restrict ", "__extension__ "] {
        while let Some(rest) = out.strip_prefix(prefix) {
            out = rest.trim_start().to_owned();
        }
    }
    out
}

fn parse_c_array(s: &str, desugared: Option<&str>, long_is_64: bool) -> Option<CType> {
    let trimmed = s.trim();
    if !trimmed.ends_with(']') {
        return None;
    }
    let open = trimmed.rfind('[')?;
    let dim_str = trimmed[open + 1..trimmed.len() - 1].trim();
    let len = dim_str.parse::<u64>().ok()?;
    let elem_str = trimmed[..open].trim();
    let elem = parse_c_type_with_width(
        elem_str,
        desugared.and_then(|d| d.rfind('[').map(|i| d[..i].trim())),
        long_is_64,
    );
    Some(CType::Array {
        elem: Box::new(elem),
        len,
    })
}

fn parse_c_ptr_or_base(s: &str, long_is_64: bool) -> CType {
    let mut cur = s.trim();
    // Peel trailing `*` / `* const` layers right-to-left.
    if let Some(star) = cur.rfind('*') {
        let after = cur[star + 1..].trim();
        let valid_after = after.is_empty() || after == "const";
        if valid_after {
            let before = cur[..star].trim();
            let (is_const, inner_str) = strip_ptr_pointee_const(before);
            let inner = parse_c_ptr_or_base(inner_str, long_is_64);
            return CType::Ptr {
                const_pointee: is_const,
                pointee: Box::new(inner),
            };
        }
    }
    let (_, base) = strip_outer_const(cur);
    cur = base;
    for kw in ["struct ", "union ", "enum "] {
        if let Some(rest) = cur.strip_prefix(kw) {
            cur = rest.trim();
        }
    }
    match cur {
        "void" => CType::Void,
        "bool" | "_Bool" => CType::Bool,
        "char" => CType::Char,
        "unsigned char" | "uint8_t" | "__uint8_t" => CType::U8,
        "signed char" | "int8_t" | "__int8_t" => CType::I8,
        "short" | "short int" | "signed short" | "signed short int" | "int16_t" | "__int16_t" => {
            CType::I16
        }
        "unsigned short" | "unsigned short int" | "uint16_t" | "__uint16_t" => CType::U16,
        "int" | "signed" | "signed int" | "int32_t" | "__int32_t" => CType::I32,
        "unsigned" | "unsigned int" | "uint32_t" | "__uint32_t" => CType::U32,
        "long" | "long int" | "signed long" | "signed long int" => {
            if long_is_64 { CType::I64 } else { CType::I32 }
        }
        "long long" | "long long int" | "signed long long" | "signed long long int" | "int64_t"
        | "__int64_t" => CType::I64,
        "unsigned long" | "unsigned long int" => {
            if long_is_64 { CType::U64 } else { CType::U32 }
        }
        "unsigned long long" | "unsigned long long int" | "uint64_t" | "__uint64_t" => CType::U64,
        "size_t" | "__darwin_size_t" | "uintptr_t" => CType::USize,
        "ssize_t" | "__darwin_ssize_t" | "ptrdiff_t" | "intptr_t" => CType::ISize,
        "float" => CType::F32,
        "double" => CType::F64,
        "long double" | "__int128" | "unsigned __int128" => CType::Unsupported(cur.to_owned()),
        other if is_valid_c_ident(other) => CType::Named(other.to_owned()),
        other => CType::Unsupported(other.to_owned()),
    }
}

fn strip_outer_const(s: &str) -> (bool, &str) {
    let t = s.trim();
    if let Some(rest) = t.strip_prefix("const ") {
        return (true, rest.trim());
    }
    if let Some(rest) = t.strip_suffix(" const") {
        return (true, rest.trim());
    }
    (false, t)
}

fn strip_ptr_pointee_const(before: &str) -> (bool, &str) {
    let t = before.trim();
    if t.contains('*') {
        if let Some(rest) = t.strip_suffix(" const") {
            return (true, rest.trim());
        }
        if t.ends_with("*const") {
            return (true, &t[..t.len() - 5]);
        }
        return (false, t);
    }
    strip_outer_const(t)
}

fn is_top_level_variadic_qt(qt: &str) -> bool {
    let bytes = qt.as_bytes();
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b'.' if depth == 1 && qt[i..].starts_with("...") => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

fn emit_manifest_toml(opts: &BindOptions) -> String {
    let mut out = String::new();
    out.push_str("[package]\n");
    let _ = writeln!(out, "name = \"{}\"", opts.package_name);
    out.push_str("version = \"0.1.0\"\n");
    out.push_str("edition = \"0.5\"\n");
    out.push_str("trusted = true\n");
    if let Some(lib) = &opts.link_lib {
        let _ = writeln!(out, "links = [\"{lib}\"]");
    }
    out
}

fn emit_slime_source(bound: &BoundHeader) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "// Auto-generated by `slime bind` from `{}`.",
        bound.source_header
    );
    out.push_str("// Package requires `trusted = true` in `slime.toml` for raw Ptr/MutPtr types.\n\n");

    if !bound.constants.is_empty() {
        out.push_str("// Numeric macro constants\n");
        for c in &bound.constants {
            let ty = if c.fits_i32 { "i32" } else { "i64" };
            let _ = writeln!(out, "pub const {}: {ty} = {}", sanitize_ident(&c.name), c.value);
        }
        out.push('\n');
    }

    if !bound.enums.is_empty() {
        out.push_str("// C11 enum constants\n");
        for en in &bound.enums {
            let _ = writeln!(out, "pub type {} = i32", sanitize_ident(&en.name));
            for (vname, val) in &en.variants {
                let ty = if i32::try_from(*val).is_ok() {
                    "i32"
                } else {
                    "i64"
                };
                let _ = writeln!(out, "pub const {}: {ty} = {val}", sanitize_ident(vname));
            }
        }
        out.push('\n');
    }

    if !bound.structs.is_empty() {
        out.push_str("// C11 structs and opaque handles\n");
        for st in &bound.structs {
            let sname = sanitize_ident(&st.name);
            if st.is_opaque {
                let _ = writeln!(out, "// opaque C handle `struct {}`", st.name);
                let _ = writeln!(out, "pub struct {sname} {{}}");
            } else if st.is_union {
                if let Some(layout) = &st.layout {
                    let _ = writeln!(
                        out,
                        "// C11 union `{}` (size={}, align={} — align explicitly in foreign buffers)",
                        st.name, layout.size, layout.align
                    );
                    for f in &st.fields {
                        let _ = writeln!(out, "//   variant `{}`: {}", f.name, f.ty.to_slime());
                    }
                    let size = layout.size.max(1);
                    let _ = writeln!(out, "@copy");
                    let _ = writeln!(out, "pub struct {sname} {{");
                    let _ = writeln!(out, "    bytes: [u8; {size}]");
                    out.push_str("}\n");
                } else {
                    let _ = writeln!(out, "pub struct {sname} {{}}");
                }
            } else {
                if let Some(layout) = &st.layout {
                    let _ = writeln!(
                        out,
                        "// C11 layout: size={}, align={}, trailing_padding={}",
                        layout.size, layout.align, layout.trailing_padding
                    );
                }
                let _ = writeln!(out, "@copy");
                let _ = writeln!(out, "pub struct {sname} {{");
                let mut used_fields = BTreeSet::new();
                for (i, field) in st.fields.iter().enumerate() {
                    let mut fname = sanitize_ident(&field.name);
                    while !used_fields.insert(fname.clone()) {
                        fname = format!("{fname}_{i}");
                    }
                    let size_note = field
                        .size
                        .map(|s| format!(", size={s}"))
                        .unwrap_or_default();
                    let extra = field
                        .note
                        .as_deref()
                        .map(|n| format!(" ({n})"))
                        .unwrap_or_default();
                    let _ = writeln!(
                        out,
                        "    // offset={}{size_note}{extra}",
                        field.offset
                    );
                    let _ = writeln!(out, "    {fname}: {}", field.ty.to_slime());
                }
                out.push_str("}\n");
            }
        }
        out.push('\n');
    }

    if !bound.typedefs.is_empty() {
        out.push_str("// C11 typedef aliases\n");
        let struct_names: BTreeSet<String> =
            bound.structs.iter().map(|s| sanitize_ident(&s.name)).collect();
        let enum_names: BTreeSet<String> =
            bound.enums.iter().map(|e| sanitize_ident(&e.name)).collect();
        for td in &bound.typedefs {
            let name = sanitize_ident(&td.name);
            if struct_names.contains(&name) || enum_names.contains(&name) {
                continue;
            }
            if let CType::FnPtr { signature } = &td.target {
                let _ = writeln!(out, "// function pointer typedef: {signature}");
            }
            let target = td.target.to_slime();
            if target != name {
                let _ = writeln!(out, "pub type {name} = {target}");
            }
        }
        out.push('\n');
    }

    if !bound.skipped.is_empty() {
        out.push_str("// Skipped unsupported/variadic declarations:\n");
        for sk in &bound.skipped {
            let _ = writeln!(out, "// - {}: {}", sk.name, sk.reason);
        }
        out.push('\n');
    }

    out.push_str("extern \"c\" {\n");
    for f in &bound.functions {
        let params = f
            .params
            .iter()
            .map(|p| format!("{}: {}", sanitize_ident(&p.name), p.ty.to_slime()))
            .collect::<Vec<_>>()
            .join(", ");
        let ret = if matches!(f.ret, CType::Void) {
            String::new()
        } else {
            format!(" -> {}", f.ret.to_slime())
        };
        let _ = writeln!(
            out,
            "    // .slimerun fidelity: {} ({})",
            f.fidelity.as_str(),
            f.fidelity_reason
        );
        let ownership = propose_ownership_note(f, &bound.linear_handles);
        let _ = writeln!(out, "    // proposed ownership: {ownership}");
        let _ = writeln!(out, "    pub fn {}({params}){ret}", sanitize_ident(&f.name));
    }
    out.push_str("}\n\n");

    if !bound.linear_handles.is_empty() {
        out.push_str("// Auto-detected @linear lifecycle handle wrappers\n");
        for h in &bound.linear_handles {
            let _ = writeln!(
                out,
                "// lifecycle {}: ctor(s) [{}] -> dtor `{}`",
                h.pattern,
                h.constructors.join(", "),
                h.destructor
            );
            let raw_ty = format!("MutPtr<{}>", sanitize_ident(&h.handle_type));
            let _ = writeln!(out, "@linear");
            let _ = writeln!(out, "pub struct {} {{", h.wrapper_name);
            let _ = writeln!(out, "    raw: {raw_ty}");
            out.push_str("}\n");
            let _ = writeln!(out, "impl {} {{", h.wrapper_name);
            let _ = writeln!(out, "    pub fn from_raw(raw: {raw_ty}) -> {} {{", h.wrapper_name);
            let _ = writeln!(out, "        {} {{ raw }}", h.wrapper_name);
            out.push_str("    }\n");
            let _ = writeln!(out, "    pub fn as_ptr(self) -> {raw_ty} {{");
            out.push_str("        self.raw\n");
            out.push_str("    }\n");
            let _ = writeln!(out, "    pub fn replace_raw(mut self, next: {raw_ty}) -> {raw_ty} {{");
            out.push_str("        let prev = self.raw\n");
            out.push_str("        self.raw = next\n");
            out.push_str("        prev\n");
            out.push_str("    }\n");
            let dtor_fn = bound.functions.iter().find(|f| f.name == h.destructor);
            let ret = dtor_fn
                .filter(|f| !matches!(f.ret, CType::Void))
                .map(|f| format!(" -> {}", f.ret.to_slime()))
                .unwrap_or_default();
            let _ = writeln!(out, "    pub fn close(take self){ret} {{");
            let _ = writeln!(out, "        let {} {{ raw }} = self", h.wrapper_name);
            let _ = writeln!(out, "        {}(raw)", sanitize_ident(&h.destructor));
            out.push_str("    }\n");
            out.push_str("}\n\n");
        }
    }

    let _ = writeln!(out, "capability {} {{", bound.capability_name);
    for f in &bound.functions {
        let params = f
            .params
            .iter()
            .map(|p| format!("{}: {}", sanitize_ident(&p.name), p.ty.to_slime()))
            .collect::<Vec<_>>()
            .join(", ");
        let ret = if matches!(f.ret, CType::Void) {
            String::new()
        } else {
            format!(" -> {}", f.ret.to_slime())
        };
        let _ = writeln!(out, "    // fidelity: {}", f.fidelity.as_str());
        let _ = writeln!(out, "    fn {}({params}){ret}", sanitize_ident(&f.name));
    }
    out.push_str("}\n");
    out
}

fn resolve_ctype<'a>(ty: &'a CType, typedefs: &'a HashMap<&'a str, &'a CType>, depth: usize) -> &'a CType {
    if depth >= 16 {
        return ty;
    }
    match ty {
        CType::Named(name) => typedefs
            .get(name.as_str())
            .map(|next| resolve_ctype(next, typedefs, depth + 1))
            .unwrap_or(ty),
        other => other,
    }
}

fn is_scalar_ctype(ty: &CType) -> bool {
    matches!(
        ty,
        CType::Bool
            | CType::I8
            | CType::I16
            | CType::I32
            | CType::I64
            | CType::U8
            | CType::Char
            | CType::U16
            | CType::U32
            | CType::U64
            | CType::ISize
            | CType::USize
            | CType::F32
            | CType::F64
    )
}

fn is_safe_field_ctype(
    ty: &CType,
    typedefs: &HashMap<&str, &CType>,
    enum_names: &BTreeSet<&str>,
    safe_structs: &BTreeSet<String>,
) -> bool {
    match resolve_ctype(ty, typedefs, 0) {
        t if is_scalar_ctype(t) => true,
        CType::Named(name) => enum_names.contains(name.as_str()) || safe_structs.contains(name),
        CType::Array { elem, .. } => is_safe_field_ctype(elem, typedefs, enum_names, safe_structs),
        _ => false,
    }
}

fn collect_safe_value_structs(
    bound: &BoundHeader,
    typedefs: &HashMap<&str, &CType>,
    enum_names: &BTreeSet<&str>,
) -> BTreeSet<String> {
    let mut safe = BTreeSet::new();
    for st in &bound.structs {
        if !st.is_opaque && st.is_union && st.layout.is_some() {
            safe.insert(st.name.clone());
        }
    }
    loop {
        let mut added = false;
        for st in &bound.structs {
            if st.is_opaque || st.is_union || st.layout.is_none() || safe.contains(&st.name) {
                continue;
            }
            if st
                .fields
                .iter()
                .all(|f| !f.is_bitfield && is_safe_field_ctype(&f.ty, typedefs, enum_names, &safe))
            {
                safe.insert(st.name.clone());
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    safe
}

fn safe_value_type_name(
    orig: &CType,
    resolved: &CType,
    enum_names: &BTreeSet<&str>,
    safe_structs: &BTreeSet<String>,
) -> Option<String> {
    if let CType::Named(name) = orig {
        if enum_names.contains(name.as_str()) || safe_structs.contains(name) {
            return Some(sanitize_ident(name));
        }
    }
    match resolved {
        t if is_scalar_ctype(t) => Some(t.to_slime()),
        CType::Named(name) if enum_names.contains(name.as_str()) => Some(sanitize_ident(name)),
        CType::Named(name) if safe_structs.contains(name) => Some(sanitize_ident(name)),
        _ => None,
    }
}

fn emit_safe_wrapper_source(bound: &BoundHeader) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "// Auto-generated safe wrapper facade over `raw` for `{}`.",
        bound.source_header
    );
    out.push_str("// Consumers enable `allow_trusted = true` on this dependency and never touch Ptr/MutPtr.\n");
    out.push_str("mod raw\n");

    let typedefs: HashMap<&str, &CType> = bound
        .typedefs
        .iter()
        .map(|td| (td.name.as_str(), &td.target))
        .collect();
    let enum_names: BTreeSet<&str> = bound.enums.iter().map(|e| e.name.as_str()).collect();
    let safe_structs = collect_safe_value_structs(bound, &typedefs, &enum_names);
    let const_names: BTreeSet<String> = bound
        .constants
        .iter()
        .map(|c| sanitize_ident(&c.name))
        .collect();

    let mut wrappers: Vec<(String, Vec<String>, Vec<String>, String)> = Vec::new();
    let mut wrapper_names: BTreeSet<String> = BTreeSet::new();
    for f in &bound.functions {
        let ret_res = resolve_ctype(&f.ret, &typedefs, 0);
        let ret_ty = if matches!(ret_res, CType::Void) {
            Some(String::new())
        } else {
            safe_value_type_name(&f.ret, ret_res, &enum_names, &safe_structs)
                .map(|ty| format!(" -> {ty}"))
        };
        let Some(ret) = ret_ty else {
            continue;
        };
        let mut sig_params = Vec::with_capacity(f.params.len());
        let mut call_args = Vec::with_capacity(f.params.len());
        let mut supported = true;
        for p in &f.params {
            let pname = sanitize_ident(&p.name);
            let pr = resolve_ctype(&p.ty, &typedefs, 0);
            if let Some(vty) = safe_value_type_name(&p.ty, pr, &enum_names, &safe_structs) {
                sig_params.push(format!("{pname}: {vty}"));
                call_args.push(pname);
                continue;
            }
            match pr {
                CType::Ptr { const_pointee, pointee } => {
                    let pt = resolve_ctype(pointee, &typedefs, 0);
                    match (const_pointee, pt) {
                        (true, CType::U8 | CType::I8 | CType::Char) => {
                            sig_params.push(format!("{pname}: [u8]"));
                            call_args.push(pname);
                        }
                        (false, CType::U8 | CType::I8 | CType::Char) => {
                            sig_params.push(format!("mut {pname}: Vec<u8>"));
                            call_args.push(format!("mut {pname}"));
                        }
                        (true, t) if is_scalar_ctype(t) => {
                            sig_params.push(format!("{pname}: {}", t.to_slime()));
                            call_args.push(pname);
                        }
                        (false, t) if is_scalar_ctype(t) => {
                            sig_params.push(format!("mut {pname}: {}", t.to_slime()));
                            call_args.push(format!("mut {pname}"));
                        }
                        _ => {
                            supported = false;
                            break;
                        }
                    }
                }
                _ => {
                    supported = false;
                    break;
                }
            }
        }
        if !supported {
            continue;
        }
        let fname = sanitize_ident(&f.name);
        wrapper_names.insert(fname.clone());
        wrappers.push((fname, sig_params, call_args, ret));
    }

    let mut reexports: BTreeSet<String> = BTreeSet::new();
    let struct_names: BTreeSet<String> = bound
        .structs
        .iter()
        .map(|s| sanitize_ident(&s.name))
        .collect();
    let enum_sanitized: BTreeSet<String> = bound
        .enums
        .iter()
        .map(|e| sanitize_ident(&e.name))
        .collect();
    for en in &bound.enums {
        let ename = sanitize_ident(&en.name);
        if !const_names.contains(&ename) && !wrapper_names.contains(&ename) {
            reexports.insert(ename);
        }
        for (vname, _) in &en.variants {
            let sv = sanitize_ident(vname);
            if !const_names.contains(&sv) && !wrapper_names.contains(&sv) {
                reexports.insert(sv);
            }
        }
    }
    for st in &bound.structs {
        if safe_structs.contains(&st.name) {
            let sname = sanitize_ident(&st.name);
            if !const_names.contains(&sname) && !wrapper_names.contains(&sname) {
                reexports.insert(sname);
            }
        }
    }
    for td in &bound.typedefs {
        let name = sanitize_ident(&td.name);
        if struct_names.contains(&name)
            || enum_sanitized.contains(&name)
            || const_names.contains(&name)
            || wrapper_names.contains(&name)
            || td.target.to_slime() == name
        {
            continue;
        }
        let resolved = resolve_ctype(&td.target, &typedefs, 0);
        if safe_value_type_name(&td.target, resolved, &enum_names, &safe_structs).is_some() {
            reexports.insert(name);
        }
    }

    if !reexports.is_empty() {
        let items: Vec<String> = reexports.into_iter().collect();
        let _ = writeln!(out, "pub use raw.{{{}}}", items.join(", "));
    }
    if !wrappers.is_empty() {
        let imports: Vec<String> = wrappers
            .iter()
            .map(|(fname, _, _, _)| format!("{fname} as __raw_{fname}"))
            .collect();
        let _ = writeln!(out, "use raw.{{{}}}", imports.join(", "));
    }
    out.push('\n');

    for c in &bound.constants {
        let ty = if c.fits_i32 { "i32" } else { "i64" };
        let name = sanitize_ident(&c.name);
        let _ = writeln!(out, "pub const {name}: {ty} = {}", c.value);
    }
    if !bound.constants.is_empty() {
        out.push('\n');
    }

    for (fname, sig_params, call_args, ret) in wrappers {
        let _ = writeln!(out, "pub fn {fname}({}){ret} {{", sig_params.join(", "));
        let _ = writeln!(out, "    __raw_{fname}({})", call_args.join(", "));
        out.push_str("}\n");
    }
    out
}

fn bindgen_sandbox_paths(opts: &BindOptions) -> crate::c_sandbox::BindgenSandboxPaths {
    crate::c_sandbox::BindgenSandboxPaths::for_header(
        &opts.header,
        &opts.include_dirs,
        opts.sysroot.as_deref(),
        Some(opts.out_dir.as_path()),
    )
}

fn run_clang_ast_json(opts: &BindOptions) -> Result<String, BindError> {
    let mut cmd = clang_base_cmd(opts)?;
    cmd.args(["-std=c11", "-Xclang", "-ast-dump=json", "-fsyntax-only"])
        .arg(&opts.header);
    let sandbox_paths = bindgen_sandbox_paths(opts);
    let output = crate::c_sandbox::run_confined_command(&mut cmd, opts.sandbox_bindgen, &sandbox_paths)
        .map_err(BindError::ToolIo)?;
    if !output.status.success() {
        return Err(BindError::ClangFailed(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    String::from_utf8(output.stdout).map_err(|e| BindError::InvalidAstJson(e.to_string()))
}

fn run_clang_macros(opts: &BindOptions) -> Result<String, BindError> {
    let mut cmd = clang_base_cmd(opts)?;
    cmd.args(["-std=c11", "-dM", "-E"]).arg(&opts.header);
    let sandbox_paths = bindgen_sandbox_paths(opts);
    let output = crate::c_sandbox::run_confined_command(&mut cmd, opts.sandbox_bindgen, &sandbox_paths)
        .map_err(BindError::ToolIo)?;
    if !output.status.success() {
        return Err(BindError::ClangFailed(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    String::from_utf8(output.stdout).map_err(|e| BindError::InvalidAstJson(e.to_string()))
}

fn clang_base_cmd(opts: &BindOptions) -> Result<Command, BindError> {
    let mut cmd = crate::compiler::command("clang").map_err(BindError::ToolIo)?;
    if let Some(triple) = &opts.target_triple {
        cmd.arg(format!("--target={triple}"));
    }
    if let Some(sysroot) = &opts.sysroot {
        cmd.arg("-isysroot").arg(sysroot);
    } else if cfg!(target_os = "macos") && Path::new(cmd.get_program()).is_relative() {
        if let Ok(out) = Command::new("xcrun").arg("--show-sdk-path").output() {
            if out.status.success() {
                let sdk = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                if !sdk.is_empty() {
                    cmd.arg("-isysroot").arg(sdk);
                }
            }
        }
    }
    for dir in &opts.include_dirs {
        cmd.arg("-I").arg(dir);
    }
    for def in &opts.defines {
        cmd.arg(format!("-D{def}"));
    }
    Ok(cmd)
}

fn collect_header_macro_names(text: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        let Some(after_hash) = trimmed.strip_prefix('#') else {
            continue;
        };
        let Some(rest) = after_hash.trim_start().strip_prefix("define") else {
            continue;
        };
        if !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let body = rest.trim_start();
        let ident_end = body
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(body.len());
        if ident_end == 0 {
            continue;
        }
        // Skip function-like macros `#define FOO(x) ...`.
        if body.as_bytes().get(ident_end) == Some(&b'(') {
            continue;
        }
        names.insert(body[..ident_end].to_owned());
    }
    names
}

fn extract_macro_constants(dm_output: &str, allowed: &BTreeSet<String>) -> Vec<BoundConstant> {
    let mut raw: BTreeMap<String, String> = BTreeMap::new();
    for line in dm_output.lines() {
        let Some(rest) = line.strip_prefix("#define ") else {
            continue;
        };
        let Some((name, val)) = rest.split_once(' ') else {
            continue;
        };
        if allowed.contains(name) && !is_compiler_builtin_name(name) {
            raw.insert(name.to_owned(), val.trim().to_owned());
        }
    }
    let mut resolved: BTreeMap<String, i64> = BTreeMap::new();
    // Fixed-point passes evaluate chained macros up to 16 levels deep.
    for _ in 0..16 {
        let mut progress = false;
        for (name, expr) in &raw {
            if resolved.contains_key(name) {
                continue;
            }
            if let Some(val) = eval_c_int_expr(expr, &resolved) {
                resolved.insert(name.clone(), val);
                progress = true;
            }
        }
        if !progress {
            break;
        }
    }
    resolved
        .into_iter()
        .map(|(name, value)| BoundConstant {
            name,
            value,
            fits_i32: i32::try_from(value).is_ok(),
        })
        .collect()
}

/// Evaluates simple C integer macro expressions (`|`, `&`, `^`, `<<`, `>>`, `+`, `-`, `~`, parens).
fn eval_c_int_expr(src: &str, env: &BTreeMap<String, i64>) -> Option<i64> {
    let mut p = IntExprParser {
        s: src.as_bytes(),
        i: 0,
        env,
    };
    let v = p.parse_ternary()?;
    p.skip_ws();
    (p.i == p.s.len()).then_some(v)
}

struct IntExprParser<'a> {
    s: &'a [u8],
    i: usize,
    env: &'a BTreeMap<String, i64>,
}

impl IntExprParser<'_> {
    fn skip_ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }

    fn eat(&mut self, tok: &[u8]) -> bool {
        self.skip_ws();
        if self.s[self.i..].starts_with(tok) {
            self.i += tok.len();
            true
        } else {
            false
        }
    }

    fn parse_ternary(&mut self) -> Option<i64> {
        let cond = self.parse_logor()?;
        if self.eat(b"?") {
            let then_v = self.parse_ternary()?;
            if !self.eat(b":") {
                return None;
            }
            let else_v = self.parse_ternary()?;
            Some(if cond != 0 { then_v } else { else_v })
        } else {
            Some(cond)
        }
    }

    fn parse_logor(&mut self) -> Option<i64> {
        let mut lhs = self.parse_logand()?;
        while self.eat(b"||") {
            let rhs = self.parse_logand()?;
            lhs = i64::from(lhs != 0 || rhs != 0);
        }
        Some(lhs)
    }

    fn parse_logand(&mut self) -> Option<i64> {
        let mut lhs = self.parse_bitor()?;
        while self.eat(b"&&") {
            let rhs = self.parse_bitor()?;
            lhs = i64::from(lhs != 0 && rhs != 0);
        }
        Some(lhs)
    }

    fn parse_bitor(&mut self) -> Option<i64> {
        let mut lhs = self.parse_bitxor()?;
        loop {
            self.skip_ws();
            if self.s[self.i..].starts_with(b"|") && !self.s[self.i..].starts_with(b"||") {
                self.i += 1;
                lhs |= self.parse_bitxor()?;
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_bitxor(&mut self) -> Option<i64> {
        let mut lhs = self.parse_bitand()?;
        while self.eat(b"^") {
            lhs ^= self.parse_bitand()?;
        }
        Some(lhs)
    }

    fn parse_bitand(&mut self) -> Option<i64> {
        let mut lhs = self.parse_eq()?;
        loop {
            self.skip_ws();
            if self.s[self.i..].starts_with(b"&") && !self.s[self.i..].starts_with(b"&&") {
                self.i += 1;
                lhs &= self.parse_eq()?;
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_eq(&mut self) -> Option<i64> {
        let mut lhs = self.parse_rel()?;
        loop {
            if self.eat(b"==") {
                lhs = i64::from(lhs == self.parse_rel()?);
            } else if self.eat(b"!=") {
                lhs = i64::from(lhs != self.parse_rel()?);
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_rel(&mut self) -> Option<i64> {
        let mut lhs = self.parse_shift()?;
        loop {
            if self.eat(b"<=") {
                lhs = i64::from(lhs <= self.parse_shift()?);
            } else if self.eat(b">=") {
                lhs = i64::from(lhs >= self.parse_shift()?);
            } else if self.s[self.i..].starts_with(b"<") && !self.s[self.i..].starts_with(b"<<") {
                self.i += 1;
                lhs = i64::from(lhs < self.parse_shift()?);
            } else if self.s[self.i..].starts_with(b">") && !self.s[self.i..].starts_with(b">>") {
                self.i += 1;
                lhs = i64::from(lhs > self.parse_shift()?);
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_shift(&mut self) -> Option<i64> {
        let mut lhs = self.parse_add()?;
        loop {
            if self.eat(b"<<") {
                let rhs = self.parse_add()?;
                if !(0..64).contains(&rhs) {
                    return None;
                }
                lhs = lhs.wrapping_shl(rhs as u32);
            } else if self.eat(b">>") {
                let rhs = self.parse_add()?;
                if !(0..64).contains(&rhs) {
                    return None;
                }
                lhs = lhs.wrapping_shr(rhs as u32);
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_add(&mut self) -> Option<i64> {
        let mut lhs = self.parse_mul()?;
        loop {
            if self.eat(b"+") {
                lhs = lhs.checked_add(self.parse_mul()?)?;
            } else if self.eat(b"-") {
                lhs = lhs.checked_sub(self.parse_mul()?)?;
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_mul(&mut self) -> Option<i64> {
        let mut lhs = self.parse_unary()?;
        loop {
            if self.eat(b"*") {
                lhs = lhs.checked_mul(self.parse_unary()?)?;
            } else if self.eat(b"/") {
                let rhs = self.parse_unary()?;
                if rhs == 0 {
                    return None;
                }
                lhs = lhs.checked_div(rhs)?;
            } else if self.eat(b"%") {
                let rhs = self.parse_unary()?;
                if rhs == 0 {
                    return None;
                }
                lhs = lhs.checked_rem(rhs)?;
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_unary(&mut self) -> Option<i64> {
        if self.eat(b"(") {
            let saved = self.i;
            if let Some(val) = self.try_skip_int_cast() {
                return Some(val);
            }
            self.i = saved;
            let v = self.parse_ternary()?;
            return self.eat(b")").then_some(v);
        }
        if self.eat(b"-") {
            return self.parse_unary()?.checked_neg();
        }
        if self.eat(b"+") {
            return self.parse_unary();
        }
        if self.eat(b"~") {
            return Some(!self.parse_unary()?);
        }
        if self.eat(b"!") {
            return Some(i64::from(self.parse_unary()? == 0));
        }
        self.skip_ws();
        let start = self.i;
        if start >= self.s.len() {
            return None;
        }
        if self.s[start].is_ascii_digit() {
            while self.i < self.s.len()
                && (self.s[self.i].is_ascii_alphanumeric() || self.s[self.i] == b'_')
            {
                self.i += 1;
            }
            let raw = std::str::from_utf8(&self.s[start..self.i]).ok()?;
            let trimmed = raw.trim_end_matches(['u', 'U', 'l', 'L']);
            if let Some(hex) = trimmed
                .strip_prefix("0x")
                .or_else(|| trimmed.strip_prefix("0X"))
            {
                u64::from_str_radix(hex, 16)
                    .ok()
                    .and_then(|u| i64::try_from(u).ok())
            } else if let Some(bin) = trimmed
                .strip_prefix("0b")
                .or_else(|| trimmed.strip_prefix("0B"))
            {
                u64::from_str_radix(bin, 2)
                    .ok()
                    .and_then(|u| i64::try_from(u).ok())
            } else if trimmed.len() > 1 && trimmed.starts_with('0') {
                u64::from_str_radix(&trimmed[1..], 8)
                    .ok()
                    .and_then(|u| i64::try_from(u).ok())
            } else {
                trimmed.parse::<i64>().ok()
            }
        } else if self.s[start].is_ascii_alphabetic() || self.s[start] == b'_' {
            while self.i < self.s.len()
                && (self.s[self.i].is_ascii_alphanumeric() || self.s[self.i] == b'_')
            {
                self.i += 1;
            }
            let ident = std::str::from_utf8(&self.s[start..self.i]).ok()?;
            self.env.get(ident).copied()
        } else {
            None
        }
    }

    fn try_skip_int_cast(&mut self) -> Option<i64> {
        let mut depth = 1usize;
        let start = self.i;
        while self.i < self.s.len() && depth > 0 {
            if self.s[self.i] == b'(' {
                depth += 1;
            } else if self.s[self.i] == b')' {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            self.i += 1;
        }
        if depth != 0 {
            return None;
        }
        let ty = std::str::from_utf8(&self.s[start..self.i]).ok()?.trim();
        let is_int_cast = matches!(
            ty,
            "int" | "unsigned" | "unsigned int" | "signed" | "signed int"
                | "long" | "unsigned long" | "long long" | "unsigned long long"
                | "short" | "unsigned short" | "char" | "signed char" | "unsigned char"
                | "int8_t" | "uint8_t" | "int16_t" | "uint16_t"
                | "int32_t" | "uint32_t" | "int64_t" | "uint64_t" | "size_t" | "ssize_t"
        );
        if !is_int_cast {
            return None;
        }
        self.i += 1; // skip ')'
        self.parse_unary()
    }
}

fn extract_enum_value(node: &Json) -> Option<i64> {
    let children = node.get("inner")?.as_array()?;
    let ce = children
        .iter()
        .find(|c| c.get("kind").and_then(Json::as_str) == Some("ConstantExpr"))?;
    if let Some(s) = ce.get("value").and_then(Json::as_str) {
        return s.parse::<i64>().ok();
    }
    None
}

fn extract_loc_file(node: &Json) -> Option<String> {
    let loc = node.get("loc")?;
    if let Some(f) = loc.get("file").and_then(Json::as_str) {
        return Some(f.to_owned());
    }
    loc.get("expansionLoc")
        .and_then(|e| e.get("file"))
        .and_then(Json::as_str)
        .map(str::to_owned)
}

fn normalize_header_key(path: &str) -> PathBuf {
    let p = Path::new(path);
    fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn collect_umbrella_siblings(
    header_path: &Path,
    header_text: &str,
    opts: &BindOptions,
) -> BTreeSet<PathBuf> {
    let mut out = BTreeSet::new();
    let canon_hdr = normalize_header_key(&header_path.to_string_lossy());
    let Some(hdr_dir) = canon_hdr.parent() else {
        return out;
    };
    let mut search_roots = vec![hdr_dir.to_path_buf()];
    if let Some(grand) = hdr_dir.parent() {
        search_roots.push(grand.to_path_buf());
    }
    for dir in &opts.include_dirs {
        search_roots.push(dir.clone());
    }
    if let Some(sysroot) = &opts.sysroot {
        search_roots.push(sysroot.join("usr/include"));
    } else if cfg!(target_os = "macos") {
        if let Ok(o) = Command::new("xcrun").arg("--show-sdk-path").output() {
            if o.status.success() {
                let sdk = String::from_utf8_lossy(&o.stdout).trim().to_owned();
                if !sdk.is_empty() {
                    search_roots.push(PathBuf::from(sdk).join("usr/include"));
                }
            }
        }
    }
    for line in header_text.lines() {
        let t = line.trim_start();
        let Some(after_hash) = t.strip_prefix('#') else {
            continue;
        };
        let Some(rest) = after_hash.trim_start().strip_prefix("include") else {
            continue;
        };
        let arg = rest.trim_start();
        let inc_rel = if let Some(s) = arg.strip_prefix('"') {
            s.split('"').next()
        } else if let Some(s) = arg.strip_prefix('<') {
            s.split('>').next()
        } else {
            None
        };
        let Some(inc_rel) = inc_rel.map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        for root in &search_roots {
            let candidate = root.join(inc_rel);
            if !candidate.is_file() {
                continue;
            }
            let canon_cand = normalize_header_key(&candidate.to_string_lossy());
            // Strictly require same parent directory so `sub/api.h` never leaks into `api.h`.
            if canon_cand != canon_hdr && canon_cand.parent() == Some(hdr_dir) {
                out.insert(canon_cand);
                break;
            }
        }
    }
    out
}

/// Validates strict RFC 8259 JSON syntax (reused by `cpp_bind`).
pub(crate) fn parse_json(src: &str) -> Result<Json, String> {
    Json::parse(src)
}

/// Emits a C11 debug-build ownership-checker shim wired to `slime_ownership_debug.h`
/// for the proposed ownership notes on every bound function in `bound`.
pub fn emit_ownership_debug_shim(bound: &BoundHeader, include_header: &str) -> String {
    let mut out = String::new();
    let mut raw_guard = bound
        .package_name
        .to_ascii_uppercase()
        .replace(|c: char| !c.is_ascii_alphanumeric(), "_");
    while raw_guard.contains("__") {
        raw_guard = raw_guard.replace("__", "_");
    }
    let guard = format!("SLIME_OWN_DBG_{}_H", raw_guard.trim_matches('_'));
    let _ = writeln!(out, "/* Generated debug ownership shim for `{}`. */", bound.package_name);
    let _ = writeln!(out, "#ifndef {guard}");
    let _ = writeln!(out, "#define {guard}");
    let _ = writeln!(out, "#include \"{include_header}\"");
    let _ = writeln!(out, "#include \"slime_ownership_debug.h\"");
    out.push('\n');
    for f in &bound.functions {
        let is_dtor = bound.linear_handles.iter().any(|h| h.destructor == f.name);
        let dtor_handle_ty = bound
            .linear_handles
            .iter()
            .find(|h| h.destructor == f.name)
            .map(|h| h.handle_type.as_str());
        let is_ctor = bound
            .linear_handles
            .iter()
            .any(|h| h.constructors.contains(&f.name));
        if !is_ctor && !is_dtor && f.params.iter().all(|p| !matches!(p.ty, CType::Ptr { .. })) {
            continue;
        }
        let note = propose_ownership_note(f, &bound.linear_handles);
        let _ = writeln!(out, "/* ownership: {note} */");
        let mut sig_params = vec!["SlimeOwnerTracker *tracker".to_owned(), "SlimeAbiError *out_err".to_owned()];
        for (i, p) in f.params.iter().enumerate() {
            if matches!(p.ty, CType::Ptr { .. }) {
                sig_params.push(format!("const void *arg_{i}"));
            }
        }
        if matches!(f.ret, CType::Ptr { .. }) {
            sig_params.push("const void *ret_ptr".to_owned());
        }
        let _ = writeln!(
            out,
            "static inline int32_t slime_dbg_begin_{}({}) {{",
            sanitize_ident(&f.name),
            sig_params.join(", ")
        );
        out.push_str("    uint64_t tid = slime_owner_current_thread_id();\n");
        out.push_str("    int32_t rc = SLIME_ABI_OK;\n");
        let mut dtor_consumed = false;
        for (i, p) in f.params.iter().enumerate() {
            let matches_dtor_ty = dtor_handle_ty.is_some_and(|ht| {
                matches!(&p.ty, CType::Ptr { pointee, const_pointee: false }
                    if matches!(pointee.as_ref(), CType::Named(n) if n == ht))
            });
            match &p.ty {
                CType::Ptr { const_pointee: false, .. } if is_dtor && !dtor_consumed && (i == 0 || matches_dtor_ty) => {
                    dtor_consumed = true;
                    let _ = writeln!(out, "    rc = slime_owner_consume(tracker, arg_{i}, 0u, tid, out_err);");
                    out.push_str("    if (rc != SLIME_ABI_OK) return rc;\n");
                }
                CType::Ptr { pointee, const_pointee: false }
                    if is_ctor && matches!(pointee.as_ref(), CType::Ptr { .. }) =>
                {
                    let _ = writeln!(out, "    /* owned_out_transfer: register *arg_{i} via slime_dbg_end_{} */", sanitize_ident(&f.name));
                    let _ = writeln!(out, "    rc = slime_owner_borrow_begin(tracker, arg_{i}, 0u, 1, 0, tid, out_err);");
                    out.push_str("    if (rc != SLIME_ABI_OK) return rc;\n");
                }
                CType::Ptr { const_pointee, .. } => {
                    let mut_flag = if *const_pointee { 0 } else { 1 };
                    let _ = writeln!(
                        out,
                        "    rc = slime_owner_borrow_begin(tracker, arg_{i}, 0u, {mut_flag}, 1, tid, out_err);"
                    );
                    out.push_str("    if (rc != SLIME_ABI_OK) return rc;\n");
                }
                _ => {}
            }
        }
        if matches!(f.ret, CType::Ptr { const_pointee: false, .. }) && is_ctor {
            out.push_str("    if (ret_ptr) {\n");
            out.push_str("        rc = slime_owner_acquire(tracker, ret_ptr, 0u, tid, out_err);\n");
            out.push_str("        if (rc != SLIME_ABI_OK) return rc;\n");
            out.push_str("    }\n");
        }
        out.push_str("    return rc;\n}\n");
        let _ = writeln!(
            out,
            "static inline void slime_dbg_end_{}({}) {{",
            sanitize_ident(&f.name),
            sig_params.join(", ")
        );
        out.push_str("    (void)tracker;\n");
        out.push_str("    (void)out_err;\n");
        out.push_str("    uint64_t tid = slime_owner_current_thread_id();\n");
        out.push_str("    (void)tid;\n");
        let mut dtor_skipped = false;
        for (i, p) in f.params.iter().enumerate() {
            let matches_dtor_ty = dtor_handle_ty.is_some_and(|ht| {
                matches!(&p.ty, CType::Ptr { pointee, const_pointee: false }
                    if matches!(pointee.as_ref(), CType::Named(n) if n == ht))
            });
            if matches!(&p.ty, CType::Ptr { const_pointee: false, .. }) && is_dtor && !dtor_skipped && (i == 0 || matches_dtor_ty) {
                dtor_skipped = true;
                let _ = writeln!(out, "    (void)arg_{i};");
                continue;
            }
            if let CType::Ptr { pointee, const_pointee } = &p.ty {
                let mut_flag = if *const_pointee { 0 } else { 1 };
                let _ = writeln!(out, "    (void)slime_owner_borrow_end(tracker, arg_{i}, {mut_flag}, tid, NULL);");
                if is_ctor && !*const_pointee && matches!(pointee.as_ref(), CType::Ptr { .. }) {
                    let _ = writeln!(out, "    if (arg_{i}) {{ void *const *out_p = (void *const *)arg_{i}; if (*out_p) (void)slime_owner_acquire(tracker, *out_p, 0u, tid, NULL); }}");
                }
            }
        }
        if matches!(f.ret, CType::Ptr { .. }) {
            out.push_str("    (void)ret_ptr;\n");
        }
        out.push_str("}\n\n");
    }
    let _ = writeln!(out, "#endif /* {guard} */");
    out
}

/// Emits C11 strict-aliasing-safe (`memcpy`) typed accessor helpers for bound unions.
pub fn emit_union_accessors(bound: &BoundHeader) -> String {
    let mut out = String::from("#include <string.h>\n#include <stdint.h>\n\n");
    for st in bound.structs.iter().filter(|s| s.is_union && !s.is_opaque) {
        let size = st.layout.as_ref().map_or(1, |l| l.size.max(1));
        let align = st.layout.as_ref().map_or(1, |l| l.align.max(1));
        let uname = sanitize_ident(&st.name);
        let _ = writeln!(out, "/* union `{}`: size={size}, align={align} */", st.name);
        for f in &st.fields {
            if let Some(c_ty) = ctype_to_c_scalar(&f.ty) {
                let fname = sanitize_ident(&f.name);
                let _ = writeln!(
                    out,
                    "static inline {c_ty} slime_union_{uname}_get_{fname}(const unsigned char bytes[{size}]) {{\n\
                     \x20   {c_ty} v; memcpy(&v, bytes, sizeof(v) <= {size}u ? sizeof(v) : {size}u); return v;\n\
                     }}\n\
                     static inline void slime_union_{uname}_set_{fname}(unsigned char bytes[{size}], {c_ty} v) {{\n\
                     \x20   if (sizeof(v) <= {size}u) memcpy(bytes, &v, sizeof(v));\n\
                     }}"
                );
            }
        }
    }
    out
}

fn ctype_to_c_scalar(ty: &CType) -> Option<&'static str> {
    Some(match ty {
        CType::Bool => "uint8_t",
        CType::I8 => "int8_t",
        CType::U8 => "uint8_t",
        CType::Char => "char",
        CType::I16 => "int16_t",
        CType::U16 => "uint16_t",
        CType::I32 => "int32_t",
        CType::U32 => "uint32_t",
        CType::I64 => "int64_t",
        CType::U64 => "uint64_t",
        CType::F32 => "float",
        CType::F64 => "double",
        CType::ISize => "ptrdiff_t",
        CType::USize => "size_t",
        _ => return None,
    })
}

/// Fixed-arity trampoline specification for a variadic C declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariadicWrapperSpec {
    /// Original variadic C function symbol present in `bound.variadics`.
    pub c_symbol: String,
    /// Generated fixed-arity wrapper function name.
    pub wrapper_name: String,
    /// Concrete C types supplied for the variadic `...` tail arguments.
    pub extra_args: Vec<CType>,
}

fn is_c_or_slime_keyword(s: &str) -> bool {
    matches!(
        s,
        "auto" | "break" | "case" | "char" | "const" | "continue" | "default" | "do" | "double"
            | "else" | "enum" | "extern" | "float" | "for" | "goto" | "if" | "inline" | "int"
            | "long" | "register" | "restrict" | "return" | "short" | "signed" | "sizeof"
            | "static" | "struct" | "switch" | "typedef" | "union" | "unsigned" | "void"
            | "volatile" | "while" | "as" | "async" | "await" | "fn" | "impl" | "in" | "let"
            | "loop" | "match" | "mod" | "move" | "mut" | "pub" | "ref" | "self" | "Self"
            | "trait" | "true" | "false" | "type" | "use" | "where"
            | "uses" | "needs" | "take" | "defer" | "errdefer" | "test"
            | "capability" | "export" | "linear" | "copy"
    )
}

fn is_clean_c_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else { return false };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn ctype_to_c_decl(ty: &CType) -> Result<String, BindError> {
    match ty {
        CType::Void => Ok("void".to_owned()),
        CType::Bool => Ok("_Bool".to_owned()),
        CType::I8 => Ok("int8_t".to_owned()),
        CType::U8 => Ok("uint8_t".to_owned()),
        CType::Char => Ok("char".to_owned()),
        CType::I16 => Ok("int16_t".to_owned()),
        CType::U16 => Ok("uint16_t".to_owned()),
        CType::I32 => Ok("int32_t".to_owned()),
        CType::U32 => Ok("uint32_t".to_owned()),
        CType::I64 => Ok("int64_t".to_owned()),
        CType::U64 => Ok("uint64_t".to_owned()),
        CType::ISize => Ok("ptrdiff_t".to_owned()),
        CType::USize => Ok("size_t".to_owned()),
        CType::F32 => Ok("float".to_owned()),
        CType::F64 => Ok("double".to_owned()),
        CType::Named(name) if is_clean_c_ident(name) => Ok(name.clone()),
        CType::Ptr { const_pointee, pointee } => {
            let inner = ctype_to_c_decl(pointee)?;
            let qual = if *const_pointee { "const " } else { "" };
            if matches!(pointee.as_ref(), CType::Ptr { .. }) {
                Ok(format!("{inner}{qual}*"))
            } else {
                Ok(format!("{qual}{inner} *"))
            }
        }
        other => Err(BindError::Io(format!(
            "unsupported variadic trampoline type: {other:?}"
        ))),
    }
}

/// Generates callable fixed-arity C11 trampoline wrappers and matching Slime
/// `extern "c"` declarations for variadic C functions declared in `bound`.
pub fn emit_variadic_trampolines(
    bound: &BoundHeader,
    header_include: &str,
    specs: &[VariadicWrapperSpec],
) -> Result<(String, String), BindError> {
    if header_include.is_empty()
        || header_include.contains('"')
        || header_include.contains('\n')
        || header_include.contains('\r')
    {
        return Err(BindError::Io(format!("invalid header include `{header_include}`")));
    }
    let mut c_out = String::new();
    let _ = writeln!(c_out, "/* Generated fixed-arity C11 trampolines for variadic declarations. */");
    let _ = writeln!(c_out, "#include \"{header_include}\"");
    c_out.push_str("#include <stddef.h>\n#include <stdint.h>\n\n");

    let mut slime_out = String::from("extern \"c\" {\n");
    let mut used = BTreeSet::new();
    for f in &bound.functions { used.insert(f.name.clone()); }
    for v in &bound.variadics { used.insert(v.name.clone()); }
    for s in &bound.structs { used.insert(s.name.clone()); }
    for e in &bound.enums {
        used.insert(e.name.clone());
        for (vn, _) in &e.variants { used.insert(vn.clone()); }
    }
    for t in &bound.typedefs { used.insert(t.name.clone()); }
    for c in &bound.constants { used.insert(c.name.clone()); }
    for lh in &bound.linear_handles { used.insert(lh.wrapper_name.clone()); }

    for spec in specs {
        if !is_clean_c_ident(&spec.wrapper_name) || is_c_or_slime_keyword(&spec.wrapper_name) {
            return Err(BindError::Io(format!(
                "invalid wrapper identifier `{}`",
                spec.wrapper_name
            )));
        }
        if !used.insert(spec.wrapper_name.clone()) {
            return Err(BindError::Io(format!(
                "wrapper name `{}` collides with an existing symbol",
                spec.wrapper_name
            )));
        }
        let decl = bound
            .variadics
            .iter()
            .find(|v| v.name == spec.c_symbol)
            .ok_or_else(|| {
                BindError::Io(format!("variadic symbol `{}` not found in header", spec.c_symbol))
            })?;
        let ret_c = ctype_to_c_decl(&decl.ret)?;
        let ret_slime = decl.ret.to_slime();
        let mut c_params = Vec::new();
        let mut c_call_args = Vec::new();
        let mut s_params = Vec::new();
        for (i, p) in decl.params.iter().enumerate() {
            if matches!(p.ty, CType::Void) {
                return Err(BindError::Io(format!(
                    "void fixed parameter in variadic `{}`",
                    spec.c_symbol
                )));
            }
            let pname = format!("p{i}");
            c_params.push(format!("{} {pname}", ctype_to_c_decl(&p.ty)?));
            c_call_args.push(pname.clone());
            s_params.push(format!("{pname}: {}", p.ty.to_slime()));
        }
        for (i, ty) in spec.extra_args.iter().enumerate() {
            if matches!(ty, CType::Void) {
                return Err(BindError::Io(format!(
                    "void variadic argument in wrapper `{}`",
                    spec.wrapper_name
                )));
            }
            let vname = format!("v{i}");
            c_params.push(format!("{} {vname}", ctype_to_c_decl(ty)?));
            // Apply explicit C11 default argument promotions for `...`.
            let promoted = match ty {
                CType::F32 => format!("(double){vname}"),
                CType::Bool | CType::I8 | CType::U8 | CType::Char | CType::I16 | CType::U16 => {
                    format!("(int){vname}")
                }
                _ => vname.clone(),
            };
            c_call_args.push(promoted);
            s_params.push(format!("{vname}: {}", ty.to_slime()));
        }
        let c_sig = if c_params.is_empty() {
            "void".to_owned()
        } else {
            c_params.join(", ")
        };
        let _ = writeln!(c_out, "{ret_c} {}({c_sig}) {{", spec.wrapper_name);
        if matches!(decl.ret, CType::Void) {
            let _ = writeln!(c_out, "    {}({});", decl.name, c_call_args.join(", "));
        } else {
            let _ = writeln!(c_out, "    return {}({});", decl.name, c_call_args.join(", "));
        }
        c_out.push_str("}\n\n");
        let _ = writeln!(
            slime_out,
            "    pub fn {}({}) -> {ret_slime}",
            spec.wrapper_name,
            s_params.join(", ")
        );
    }
    slime_out.push_str("}\n");
    Ok((c_out, slime_out))
}

/// Renders explicit diagnostics for every skipped variadic C function,
/// distinguishing wrappable declarations from unsupported fixed-signature ABI shapes.
pub fn format_variadic_wrapper_notes(bound: &BoundHeader) -> String {
    let mut out = String::new();
    for sk in bound.skipped.iter().filter(|s| s.reason.contains("variadic")) {
        if let Some(decl) = bound.variadics.iter().find(|v| v.name == sk.name) {
            let bad_shape = ctype_to_c_decl(&decl.ret).err().or_else(|| {
                decl.params.iter().find_map(|p| {
                    if matches!(p.ty, CType::Void) {
                        Some(BindError::Io(format!("void fixed parameter `{}`", p.name)))
                    } else {
                        ctype_to_c_decl(&p.ty).err()
                    }
                })
            });
            if let Some(err) = bad_shape {
                let _ = writeln!(
                    out,
                    "variadic `{}`: {} — unsupported ABI shape for generated trampoline ({err})",
                    sk.name, sk.reason
                );
                continue;
            }
        }
        let _ = writeln!(
            out,
            "variadic `{}`: {} — use `emit_variadic_trampolines` to generate typed fixed-arity C wrappers",
            sk.name, sk.reason
        );
    }
    out
}

fn header_matches(file: &str, target_path: &Path) -> bool {
    let candidate = Path::new(file);
    let cand_has_dir = candidate.parent().is_some_and(|p| !p.as_os_str().is_empty());
    if !cand_has_dir {
        return candidate.file_name() == target_path.file_name();
    }
    if candidate == target_path {
        return true;
    }
    if let Ok(canon) = fs::canonicalize(candidate) {
        if canon == target_path {
            return true;
        }
    }
    // If target itself had no directory (synthetic unit test), allow exact match on basename.
    let target_has_dir = target_path.parent().is_some_and(|p| !p.as_os_str().is_empty());
    !target_has_dir && candidate.file_name() == target_path.file_name()
}

fn is_compiler_builtin_name(name: &str) -> bool {
    name.starts_with("__builtin")
        || name.starts_with("__darwin")
        || name == "__va_list_tag"
        || name == "__gnuc_va_list"
}

fn is_valid_c_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn sanitize_ident(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for (i, ch) in raw.chars().enumerate() {
        if (i == 0 && (ch.is_ascii_alphabetic() || ch == '_'))
            || (i > 0 && (ch.is_ascii_alphanumeric() || ch == '_'))
        {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        return "c_unnamed".to_owned();
    }
    if is_slime_keyword(&out) {
        format!("c_{out}")
    } else {
        out
    }
}

fn is_slime_keyword(s: &str) -> bool {
    matches!(
        s,
        "mod"
            | "use"
            | "pub"
            | "fn"
            | "struct"
            | "enum"
            | "trait"
            | "impl"
            | "type"
            | "capability"
            | "const"
            | "extern"
            | "test"
            | "let"
            | "mut"
            | "take"
            | "if"
            | "else"
            | "match"
            | "for"
            | "in"
            | "while"
            | "loop"
            | "break"
            | "continue"
            | "return"
            | "assert"
            | "where"
            | "uses"
            | "needs"
            | "defer"
            | "errdefer"
            | "export"
            | "linear"
            | "as"
            | "async"
            | "await"
            | "move"
            | "ref"
            | "with"
            | "self"
            | "Self"
            | "true"
            | "false"
            | "view"
            | "from"
    )
}

fn to_pascal_case(s: &str) -> String {
    let mut out = String::new();
    for part in s.split(|c: char| !c.is_ascii_alphanumeric()) {
        if part.is_empty() {
            continue;
        }
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() {
        "Handle".to_owned()
    } else {
        out
    }
}

// --- Minimal zero-dependency RFC 8259 JSON parser (bounded recursion depth) ---

#[derive(Clone, Debug)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<Json>),
    Obj(HashMap<String, Json>),
}

impl Json {
    fn parse(input: &str) -> Result<Self, String> {
        let mut p = JsonParser {
            bytes: input.as_bytes(),
            pos: 0,
            depth: 0,
        };
        let v = p.parse_value()?;
        p.skip_ws();
        if p.pos != p.bytes.len() {
            return Err(format!("trailing JSON garbage at byte {}", p.pos));
        }
        Ok(v)
    }

    pub(crate) fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(m) => m.get(key),
            _ => None,
        }
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub(crate) fn as_num(&self) -> Option<&str> {
        match self {
            Json::Num(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub(crate) fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub(crate) fn as_array(&self) -> Option<&[Json]> {
        match self {
            Json::Arr(a) => Some(a.as_slice()),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl JsonParser<'_> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\n' | b'\r' | b'\t' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn parse_value(&mut self) -> Result<Json, String> {
        self.skip_ws();
        if self.depth >= 256 {
            return Err("JSON nesting depth exceeded 256".to_owned());
        }
        let &b = self
            .bytes
            .get(self.pos)
            .ok_or_else(|| "unexpected end of JSON".to_owned())?;
        match b {
            b'{' => self.parse_obj(),
            b'[' => self.parse_arr(),
            b'"' => self.parse_string().map(Json::Str),
            b't' => self.expect_lit(b"true", Json::Bool(true)),
            b'f' => self.expect_lit(b"false", Json::Bool(false)),
            b'n' => self.expect_lit(b"null", Json::Null),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(format!("unexpected JSON byte 0x{b:02x} at {}", self.pos)),
        }
    }

    fn expect_lit(&mut self, lit: &[u8], val: Json) -> Result<Json, String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(format!("invalid JSON literal at {}", self.pos))
        }
    }

    fn parse_number(&mut self) -> Result<Json, String> {
        let start = self.pos;
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9' => self.pos += 1,
                _ => break,
            }
        }
        Ok(Json::Num(String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned()))
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.pos += 1; // skip opening '"'
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'"' {
                return Ok(out);
            }
            if b == b'\\' {
                let &esc = self
                    .bytes
                    .get(self.pos)
                    .ok_or_else(|| "unterminated JSON escape".to_owned())?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xd800..=0xdbff).contains(&code) {
                            if !self.bytes[self.pos..].starts_with(b"\\u") {
                                return Err("unpaired high surrogate in JSON string".to_owned());
                            }
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if !(0xdc00..=0xdfff).contains(&low) {
                                return Err("invalid low surrogate in JSON string".to_owned());
                            }
                            let cp = 0x10000
                                + (((u32::from(code) - 0xd800) << 10)
                                    | (u32::from(low) - 0xdc00));
                            let ch = char::from_u32(cp)
                                .ok_or_else(|| "invalid Unicode scalar in JSON string".to_owned())?;
                            out.push(ch);
                        } else if (0xdc00..=0xdfff).contains(&code) {
                            return Err("unpaired low surrogate in JSON string".to_owned());
                        } else if let Some(ch) = char::from_u32(u32::from(code)) {
                            out.push(ch);
                        }
                    }
                    _ => return Err(format!("invalid JSON escape \\{}", esc as char)),
                }
            } else if b < 0x80 {
                out.push(b as char);
            } else {
                let start = self.pos - 1;
                while self.pos < self.bytes.len() && (self.bytes[self.pos] & 0xc0) == 0x80 {
                    self.pos += 1;
                }
                let s = std::str::from_utf8(&self.bytes[start..self.pos])
                    .map_err(|e| format!("invalid UTF-8 in JSON string: {e}"))?;
                out.push_str(s);
            }
        }
        Err("unterminated JSON string".to_owned())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| "truncated \\uXXXX escape".to_owned())?;
        self.pos += 4;
        let s = std::str::from_utf8(slice).map_err(|_| "invalid \\uXXXX escape".to_owned())?;
        u16::from_str_radix(s, 16).map_err(|_| "invalid hex in \\uXXXX escape".to_owned())
    }

    fn parse_arr(&mut self) -> Result<Json, String> {
        self.pos += 1;
        self.depth += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(Json::Arr(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(Json::Arr(items));
                }
                _ => return Err(format!("expected ',' or ']' at {}", self.pos)),
            }
        }
    }

    fn parse_obj(&mut self) -> Result<Json, String> {
        self.pos += 1;
        self.depth += 1;
        let mut map = HashMap::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(Json::Obj(map));
        }
        loop {
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b'"') {
                return Err(format!("expected JSON object key at {}", self.pos));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err(format!("expected ':' at {}", self.pos));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            map.insert(key, val);
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(Json::Obj(map));
                }
                _ => return Err(format!("expected ',' or '}}' at {}", self.pos)),
            }
        }
    }
}
