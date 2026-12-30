//! Rust crate public-API importer (`rustdoc` JSON -> safe Slime package + audited Rust shim).
//!
//! Reads a Rust crate's `rustdoc --output-format json` description (supporting
//! current nightly `format_version` payloads without external JSON crates) and
//! emits:
//! - A `trusted = true` Slime wrapper package (`slime.toml`, `lib.slime`, `audit.json`)
//!   covering ABI-safe structs, enums, functions, methods, `@linear` handles,
//!   pull-based `Iterator` wrappers (`next` + `next_batch`), trait contract
//!   descriptors, and non-blocking `async` calls backed by cooperative
//!   cancellation and a bounded scheduler adapter.
//! - A Rust `staticlib`/`cdylib` shim crate (`Cargo.toml`, `src/lib.rs`) with
//!   `std::panic::catch_unwind` containment, zero-copy borrowed `&str`/`&[T]`
//!   validation, and exact ABI v1 version/digest exports.
//! - A structured [`RustBindReport`] listing every skipped item and the exact
//!   missing feature code explaining why it cannot be wrapped without glue.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt::{self, Write as _};
use std::path::Path;
use std::process::Command;

use crate::abi::SLIME_ABI_VERSION;
use crate::audio_abi::json_escape;
use crate::audit::{
    build_audit_report, format_audit_json, AuditFidelity, AuditPackage, AuditParam, AuditSymbol,
    PointerKind,
};

/// Diagnostic code constants for unsupported Rust public-API constructs.
pub const R_BIND_GENERIC_FN: &str = "R_BIND_GENERIC_FN";
/// Generic associated type (`GAT`) inside a trait definition.
pub const R_BIND_GAT: &str = "R_BIND_GAT";
/// Higher-ranked trait bound (`for<'a>`).
pub const R_BIND_HRTB: &str = "R_BIND_HRTB";
/// `unsafe fn` or `unsafe trait` omitted unless explicitly opted in.
pub const R_BIND_UNSAFE_ITEM: &str = "R_BIND_UNSAFE_ITEM";
/// Procedural macro cannot cross runtime FFI.
pub const R_BIND_PROC_MACRO: &str = "R_BIND_PROC_MACRO";
/// Declarative `macro_rules!` macro cannot cross runtime FFI.
pub const R_BIND_DECL_MACRO: &str = "R_BIND_DECL_MACRO";
/// Borrowed return lifetime cannot be inferred across the ABI boundary.
pub const R_BIND_LIFETIME_RETURN: &str = "R_BIND_LIFETIME_RETURN";
/// Opaque `impl Trait` return other than `Iterator` or `Future`.
pub const R_BIND_OPAQUE_IMPL_TRAIT: &str = "R_BIND_OPAQUE_IMPL_TRAIT";
/// Dynamic trait object (`dyn Trait`) requiring manual vtable bridging.
pub const R_BIND_DYN_TRAIT: &str = "R_BIND_DYN_TRAIT";
/// Raw pointer (`*const T` / `*mut T`) flagged as boundary-tainted.
pub const R_BIND_RAW_PTR: &str = "R_BIND_RAW_PTR";
/// Closure / function-trait parameter (`Fn`/`FnMut`/`FnOnce`).
pub const R_BIND_CLOSURE_PARAM: &str = "R_BIND_CLOSURE_PARAM";
/// Unmapped external crate type.
pub const R_BIND_EXTERN_TYPE: &str = "R_BIND_EXTERN_TYPE";
/// C-variadic function signature (`...`).
pub const R_BIND_C_VARIADIC: &str = "R_BIND_C_VARIADIC";
/// Const generic parameter.
pub const R_BIND_CONST_GENERIC: &str = "R_BIND_CONST_GENERIC";
/// 128-bit integer (`i128` / `u128`) not native to Slime ABI v1.
pub const R_BIND_I128: &str = "R_BIND_I128";
/// Generic struct/enum requiring concrete monomorphization.
pub const R_BIND_GENERIC_TYPE: &str = "R_BIND_GENERIC_TYPE";
/// Trait with non-object-safe features or associated constants.
pub const R_BIND_TRAIT_FEATURE: &str = "R_BIND_TRAIT_FEATURE";
/// Crate exposed no wrappable non-macro runtime items.
pub const R_BIND_NO_PUBLIC_ITEMS: &str = "R_BIND_NO_PUBLIC_ITEMS";

/// Options controlling [`bind_rust_crate_from_json`].
#[derive(Debug, Clone)]
pub struct RustBindOptions {
    /// Override emitted Slime package name (defaults to root crate name).
    pub package_name: Option<String>,
    /// Override linked static/dynamic shim library stem (defaults to `<crate>_slime_shim`).
    pub link_lib_name: Option<String>,
    /// Bounded scheduler worker count emitted in the async bridge shim (`1..=64`).
    pub max_workers: usize,
    /// Bounded scheduler queue capacity emitted in the async bridge shim (`>= 1`).
    pub max_queue: usize,
    /// Include `unsafe fn` items (still wrapped inside audited `catch_unwind` shims).
    pub allow_unsafe: bool,
    /// Optional Cargo package name (e.g. hyphenated `foo-bar`) when different from Rust crate ident.
    pub cargo_package_name: Option<String>,
    /// Whether generated shim `Cargo.toml` enables the target crate's default features.
    pub default_features: bool,
    /// Optional dependency `rustdoc` JSON payloads keyed by Rust crate ident (or Cargo package name)
    /// used to follow cross-crate `pub use` re-exports without external network access.
    pub dep_jsons: BTreeMap<String, String>,
}

impl Default for RustBindOptions {
    fn default() -> Self {
        Self {
            package_name: None,
            link_lib_name: None,
            max_workers: 4,
            max_queue: 64,
            allow_unsafe: false,
            cargo_package_name: None,
            default_features: true,
            dep_jsons: BTreeMap::new(),
        }
    }
}

/// Error returned when `rustdoc` JSON input or options are invalid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustBindError {
    /// Human-readable error message.
    pub message: String,
}

impl fmt::Display for RustBindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RustBindError {}

/// Single public item that could not be wrapped automatically without hand-written glue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustSkippedItem {
    /// Item name or qualified method name (`Type::method`).
    pub name: String,
    /// Item kind (`function`, `method`, `struct`, `enum`, `trait`, `macro`, `proc_macro`).
    pub kind: String,
    /// Stable diagnostic code (`R_BIND_*`).
    pub code: String,
    /// Exact explanation of what is missing.
    pub reason: String,
}

/// Structured coverage and diagnostics report for one imported Rust crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustBindReport {
    /// Crate name from `rustdoc` root item.
    pub crate_name: String,
    /// Crate version from `rustdoc` JSON, if present.
    pub crate_version: String,
    /// `rustdoc` JSON `format_version` read.
    pub format_version: u64,
    /// Wrapped free functions (excluding async and iterator returns).
    pub wrapped_functions: usize,
    /// Wrapped inherent/trait methods.
    pub wrapped_methods: usize,
    /// Wrapped `@copy` value structs.
    pub wrapped_value_structs: usize,
    /// Wrapped `@linear` opaque handle structs.
    pub wrapped_handles: usize,
    /// Wrapped enums (unit-only and payload).
    pub wrapped_enums: usize,
    /// Wrapped trait contract descriptors.
    pub wrapped_traits: usize,
    /// Wrapped `Iterator` constructors/impls (`next` + `next_batch`).
    pub wrapped_iterators: usize,
    /// Wrapped `async fn` / `impl Future` entrypoints (parked-task bridge).
    pub wrapped_async_fns: usize,
    /// Public items that require manual glue, with exact reason codes.
    pub skipped: Vec<RustSkippedItem>,
    /// Count of skipped items grouped by `R_BIND_*` code.
    pub missing_capabilities: BTreeMap<String, usize>,
    /// `"wrapped_complete"`, `"wrapped_with_diagnostics"`, or `"diagnostics_only"`.
    pub status: String,
}

impl RustBindReport {
    /// Total count of automatically wrapped API items.
    pub fn total_wrapped(&self) -> usize {
        self.wrapped_functions
            + self.wrapped_methods
            + self.wrapped_value_structs
            + self.wrapped_handles
            + self.wrapped_enums
            + self.wrapped_traits
            + self.wrapped_iterators
            + self.wrapped_async_fns
    }

    /// Serializes this report as RFC 8259 JSON.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{\n");
        let _ = writeln!(out, "  \"crate_name\": \"{}\",", json_escape(&self.crate_name));
        let _ = writeln!(
            out,
            "  \"crate_version\": \"{}\",",
            json_escape(&self.crate_version)
        );
        let _ = writeln!(out, "  \"format_version\": {},", self.format_version);
        let _ = writeln!(out, "  \"status\": \"{}\",", json_escape(&self.status));
        let _ = writeln!(out, "  \"total_wrapped\": {},", self.total_wrapped());
        let _ = writeln!(out, "  \"wrapped_functions\": {},", self.wrapped_functions);
        let _ = writeln!(out, "  \"wrapped_methods\": {},", self.wrapped_methods);
        let _ = writeln!(
            out,
            "  \"wrapped_value_structs\": {},",
            self.wrapped_value_structs
        );
        let _ = writeln!(out, "  \"wrapped_handles\": {},", self.wrapped_handles);
        let _ = writeln!(out, "  \"wrapped_enums\": {},", self.wrapped_enums);
        let _ = writeln!(out, "  \"wrapped_traits\": {},", self.wrapped_traits);
        let _ = writeln!(out, "  \"wrapped_iterators\": {},", self.wrapped_iterators);
        let _ = writeln!(out, "  \"wrapped_async_fns\": {},", self.wrapped_async_fns);
        out.push_str("  \"missing_capabilities\": {");
        for (i, (k, v)) in self.missing_capabilities.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "\"{}\": {}", json_escape(k), v);
        }
        out.push_str("},\n");
        out.push_str("  \"skipped\": [");
        for (i, s) in self.skipped.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("\n    {");
            let _ = write!(
                out,
                "\"name\": \"{}\", \"kind\": \"{}\", \"code\": \"{}\", \"reason\": \"{}\"",
                json_escape(&s.name),
                json_escape(&s.kind),
                json_escape(&s.code),
                json_escape(&s.reason)
            );
            out.push('}');
        }
        if !self.skipped.is_empty() {
            out.push_str("\n  ");
        }
        out.push_str("]\n}\n");
        out
    }

    /// Formats a compact human-readable summary.
    pub fn to_human(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "{} v{} (rustdoc v{}): {} — wrapped={} (fn={} method={} struct={} handle={} enum={} trait={} iter={} async={}) skipped={}",
            self.crate_name,
            self.crate_version,
            self.format_version,
            self.status,
            self.total_wrapped(),
            self.wrapped_functions,
            self.wrapped_methods,
            self.wrapped_value_structs,
            self.wrapped_handles,
            self.wrapped_enums,
            self.wrapped_traits,
            self.wrapped_iterators,
            self.wrapped_async_fns,
            self.skipped.len()
        );
        for (code, count) in &self.missing_capabilities {
            let _ = writeln!(out, "  missing {code}: {count}");
        }
        out
    }
}

/// Complete output bundle emitted by [`bind_rust_crate_from_json`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustBoundCrate {
    /// Emitted Slime `slime.toml` manifest (`trusted = true`, `links = [...]`).
    pub slime_toml: String,
    /// Emitted safe Slime wrapper source (`lib.slime`).
    pub slime_lib: String,
    /// Emitted `slime audit --json` compatible report.
    pub audit_json: String,
    /// Emitted Rust shim `Cargo.toml`.
    pub shim_cargo_toml: String,
    /// Emitted Rust shim `src/lib.rs` with `catch_unwind`, cancellation, and bounded scheduler.
    pub shim_lib_rs: String,
    /// Machine- and human-readable coverage/gap report.
    pub report: RustBindReport,
}

#[derive(Clone, Debug)]
enum MappedType {
    Unit,
    Scalar { slime: String, rust: String },
    Str,
    OwnedString,
    Slice { elem: Box<MappedType>, mutable: bool },
    Vec { elem: Box<MappedType> },
    Array { elem: Box<MappedType>, len: usize },
    Option(Box<MappedType>),
    Result(Box<MappedType>, Box<MappedType>),
    Handle(String),
    ValueStruct(String),
    Enum(String),
    Iterator(Box<MappedType>),
    Future(Box<MappedType>),
}

impl MappedType {
    fn slime_name(&self) -> String {
        match self {
            MappedType::Unit => "()".to_owned(),
            MappedType::Scalar { slime, .. } => slime.clone(),
            MappedType::Str | MappedType::OwnedString => "str".to_owned(),
            MappedType::Slice { elem, mutable } => {
                if *mutable {
                    format!("mut [{}]", elem.slime_name())
                } else {
                    format!("[{}]", elem.slime_name())
                }
            }
            MappedType::Vec { elem } => format!("[{}]", elem.slime_name()),
            MappedType::Array { elem, len } => format!("[{}; {len}]", elem.slime_name()),
            MappedType::Option(inner) => format!("Option<{}>", inner.slime_name()),
            MappedType::Result(ok, err) => format!("Result<{}, {}>", ok.slime_name(), err.slime_name()),
            MappedType::Handle(n) | MappedType::ValueStruct(n) | MappedType::Enum(n) => n.clone(),
            MappedType::Iterator(item) => format!("Iter_{}", sanitize_ident(&item.slime_name())),
            MappedType::Future(out) => format!("Async_{}", sanitize_ident(&out.slime_name())),
        }
    }

    fn is_abi_direct(&self) -> bool {
        match self {
            MappedType::Unit | MappedType::Scalar { .. } | MappedType::ValueStruct(_) => true,
            MappedType::Array { elem, .. } => elem.is_abi_direct(),
            _ => false,
        }
    }
}

/// Stable identity for an item within one loaded `rustdoc` JSON crate.
/// `crate_idx == 0` is the root crate; `1..` are dependency crates from [`RustBindOptions::dep_jsons`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct ItemKey {
    crate_idx: usize,
    id: String,
}

struct CrateDoc {
    name: String,
    version: String,
    format_version: u64,
    root_id: String,
    index: HashMap<String, Json>,
    paths: Option<HashMap<String, Json>>,
    external_crates: HashMap<String, String>,
    /// Local defining items (`paths[id].crate_id == 0`) indexed by `(path, kind)` for O(1) cross-crate lookup.
    by_path: HashMap<(Vec<String>, String), String>,
}

struct CollectedItem {
    key: ItemKey,
    mod_path: Vec<String>,
    export_name: String,
}

struct UnresolvedUse {
    name: String,
    kind: String,
    code: &'static str,
    reason: String,
}

struct OwnerInfo<'a> {
    export_name: &'a str,
    slime_name: &'a str,
    key: &'a ItemKey,
}

fn sanitize_crate_key(name: &str) -> String {
    name.replace('-', "_")
}

fn is_stdlib_crate(name: &str) -> bool {
    matches!(
        name,
        "std"
            | "core"
            | "alloc"
            | "proc_macro"
            | "test"
            | "compiler_builtins"
            | "rustc_std_workspace_core"
            | "rustc_std_workspace_alloc"
            | "rustc_std_workspace_std"
    )
}

fn parse_crate_doc(label: &str, json_str: &str) -> Result<CrateDoc, RustBindError> {
    let root_val = Json::parse(json_str).map_err(|e| RustBindError {
        message: format!("invalid rustdoc JSON for `{label}`: {e}"),
    })?;
    let Json::Obj(mut root_map) = root_val else {
        return Err(RustBindError {
            message: format!("rustdoc JSON for `{label}` must be a JSON object"),
        });
    };
    let format_version = root_map
        .get("format_version")
        .and_then(Json::as_u64)
        .ok_or_else(|| RustBindError {
            message: format!("rustdoc JSON for `{label}` missing `format_version`"),
        })?;
    let root_id = root_map
        .get("root")
        .and_then(Json::as_id)
        .ok_or_else(|| RustBindError {
            message: format!("rustdoc JSON for `{label}` missing `root` item id"),
        })?;
    let Some(Json::Obj(index)) = root_map.remove("index") else {
        return Err(RustBindError {
            message: format!("rustdoc JSON for `{label}` missing `index` map"),
        });
    };
    let root_item = index.get(&root_id).ok_or_else(|| RustBindError {
        message: format!("rustdoc JSON for `{label}` `index` missing root id `{root_id}`"),
    })?;
    let name = root_item
        .get("name")
        .and_then(Json::as_str)
        .unwrap_or(label)
        .to_owned();
    let version = root_map
        .get("crate_version")
        .and_then(Json::as_str)
        .unwrap_or("0.1.0")
        .to_owned();
    let paths = match root_map.remove("paths") {
        Some(Json::Obj(m)) => Some(m),
        _ => None,
    };
    let mut external_crates = HashMap::new();
    if let Some(Json::Obj(ext_map)) = root_map.remove("external_crates") {
        for (cid, info) in ext_map {
            if let Some(cname) = info.get("name").and_then(Json::as_str) {
                external_crates.insert(cid, cname.to_owned());
            }
        }
    }
    let mut by_path = HashMap::new();
    if let Some(pmap) = &paths {
        for (pid, pinfo) in pmap {
            if pinfo.get("crate_id").and_then(Json::as_id).as_deref() != Some("0")
                || !index.contains_key(pid)
            {
                continue;
            }
            let Some(kind) = pinfo.get("kind").and_then(Json::as_str) else {
                continue;
            };
            let Some(segs) = pinfo.get("path").and_then(Json::as_array) else {
                continue;
            };
            let mut path = Vec::with_capacity(segs.len());
            let mut all_str = true;
            for seg in segs {
                match seg.as_str() {
                    Some(s) => path.push(s.to_owned()),
                    None => {
                        all_str = false;
                        break;
                    }
                }
            }
            if all_str && !path.is_empty() {
                by_path.insert((path, kind.to_owned()), pid.clone());
            }
        }
    }
    Ok(CrateDoc {
        name,
        version,
        format_version,
        root_id,
        index,
        paths,
        external_crates,
        by_path,
    })
}

/// Discovers and generates offline dependency `rustdoc` JSON payloads for cross-crate
/// `pub use` re-exports referenced by `root_json`, using `cargo metadata --offline` and
/// `cargo +nightly rustdoc --offline` under `manifest_path`/`target_dir`.
pub fn discover_dep_rustdoc_jsons(
    root_json: &str,
    manifest_path: &Path,
    target_dir: &Path,
) -> Result<BTreeMap<String, String>, RustBindError> {
    const MAX_DEP_CRATES: usize = 64;
    let root_doc = parse_crate_doc("root", root_json)?;
    let mut out = BTreeMap::new();
    let mut visited = BTreeSet::new();
    visited.insert(sanitize_crate_key(&root_doc.name));
    let mut queue = VecDeque::new();
    for dep in referenced_external_reexport_crates(&root_doc) {
        if visited.insert(sanitize_crate_key(&dep)) {
            queue.push_back(dep);
        }
    }
    if queue.is_empty() {
        return Ok(out);
    }
    let mut pkg_specs: Option<HashMap<String, String>> = None;
    let doc_dir = target_dir.join("doc");
    while let Some(crate_name) = queue.pop_front() {
        if out.len() >= MAX_DEP_CRATES {
            break;
        }
        let crate_key = sanitize_crate_key(&crate_name);
        if is_stdlib_crate(&crate_key) {
            continue;
        }
        let json_path = doc_dir.join(format!("{crate_key}.json"));
        let raw_json = if json_path.is_file() {
            std::fs::read_to_string(&json_path).ok()
        } else {
            if pkg_specs.is_none() {
                pkg_specs = Some(cargo_metadata_crate_specs(manifest_path)?);
            }
            let spec = pkg_specs
                .as_ref()
                .and_then(|m| m.get(&crate_key))
                .cloned();
            let Some(spec) = spec else { continue };
            let out = Command::new("cargo")
                .args(["+nightly", "rustdoc", "--offline", "--manifest-path"])
                .arg(manifest_path)
                .arg("--target-dir")
                .arg(target_dir)
                .args(["-p", &spec, "--lib", "--", "-Z", "unstable-options", "--output-format", "json"])
                .output()
                .map_err(|e| RustBindError {
                    message: format!("failed to run cargo +nightly rustdoc for `{spec}`: {e}"),
                })?;
            if !out.status.success() {
                continue;
            }
            std::fs::read_to_string(&json_path).ok()
        };
        let Some(raw_json) = raw_json else { continue };
        let Ok(dep_doc) = parse_crate_doc(&crate_key, &raw_json) else {
            continue;
        };
        for next_dep in referenced_external_reexport_crates(&dep_doc) {
            if visited.insert(sanitize_crate_key(&next_dep)) {
                queue.push_back(next_dep);
            }
        }
        out.insert(crate_key, raw_json);
    }
    Ok(out)
}

fn referenced_external_reexport_crates(doc: &CrateDoc) -> BTreeSet<String> {
    let mut deps = BTreeSet::new();
    let Some(pmap) = &doc.paths else { return deps };
    let mut queue = VecDeque::new();
    let mut visited = BTreeSet::new();
    if visited.insert(doc.root_id.clone()) {
        queue.push_back(doc.root_id.clone());
    }
    while let Some(mid) = queue.pop_front() {
        let Some(mod_item) = doc.index.get(&mid) else { continue };
        let Some(items) = mod_item
            .get("inner")
            .and_then(|i| i.get("module"))
            .and_then(|m| m.get("items"))
            .and_then(Json::as_array)
        else {
            continue;
        };
        for id_val in items {
            let Some(id) = id_val.as_id() else { continue };
            let Some(child) = doc.index.get(&id) else { continue };
            if !is_public(child) || is_doc_hidden(child) {
                continue;
            }
            if let Some(use_obj) = child.get("inner").and_then(|i| i.get("use")) {
                let Some(tid) = use_obj.get("id").and_then(Json::as_id) else {
                    continue;
                };
                if let Some(target) = doc.index.get(&tid) {
                    if !is_doc_hidden(target)
                        && target.get("inner").and_then(|i| i.get("module")).is_some()
                        && visited.insert(tid.clone())
                    {
                        queue.push_back(tid);
                    }
                    continue;
                }
                if let Some(cid) = pmap.get(&tid).and_then(|p| p.get("crate_id")).and_then(Json::as_id) {
                    if let Some(cname) = doc.external_crates.get(&cid) {
                        if !is_stdlib_crate(cname) {
                            deps.insert(cname.clone());
                        }
                    }
                }
            } else if child.get("inner").and_then(|i| i.get("module")).is_some()
                && visited.insert(id.clone())
            {
                queue.push_back(id);
            }
        }
    }
    deps
}

fn cargo_metadata_crate_specs(manifest_path: &Path) -> Result<HashMap<String, String>, RustBindError> {
    let output = Command::new("cargo")
        .args(["metadata", "--offline", "--format-version", "1", "--manifest-path"])
        .arg(manifest_path)
        .output()
        .map_err(|e| RustBindError {
            message: format!("failed to run cargo metadata --offline: {e}"),
        })?;
    if !output.status.success() {
        return Err(RustBindError {
            message: format!(
                "cargo metadata --offline failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        });
    }
    let meta = Json::parse(&String::from_utf8_lossy(&output.stdout)).map_err(|e| RustBindError {
        message: format!("invalid cargo metadata JSON: {e}"),
    })?;
    let mut specs_by_id = HashMap::new();
    let mut lib_names_by_id = HashMap::new();
    if let Some(packages) = meta.get("packages").and_then(Json::as_array) {
        for pkg in packages {
            let Some(pid) = pkg.get("id").and_then(Json::as_str) else { continue };
            let Some(pname) = pkg.get("name").and_then(Json::as_str) else { continue };
            let Some(pver) = pkg.get("version").and_then(Json::as_str) else { continue };
            specs_by_id.insert(pid.to_owned(), format!("{pname}@{pver}"));
            if let Some(targets) = pkg.get("targets").and_then(Json::as_array) {
                for t in targets {
                    let is_lib = t
                        .get("kind")
                        .and_then(Json::as_array)
                        .is_some_and(|ks| {
                            ks.iter().any(|k| matches!(k.as_str(), Some("lib" | "proc-macro")))
                        });
                    if is_lib {
                        if let Some(tname) = t.get("name").and_then(Json::as_str) {
                            lib_names_by_id.insert(pid.to_owned(), sanitize_crate_key(tname));
                            break;
                        }
                    }
                }
            }
        }
    }
    // Prefer versions actually linked by the root package's dependency graph when multiple exist.
    let mut out = HashMap::new();
    if let (Some(root_pkg), Some(nodes)) = (
        meta.get("resolve")
            .and_then(|r| r.get("root"))
            .and_then(Json::as_str),
        meta.get("resolve")
            .and_then(|r| r.get("nodes"))
            .and_then(Json::as_array),
    ) {
        let mut node_deps: HashMap<&str, Vec<&str>> = HashMap::new();
        for node in nodes {
            let Some(nid) = node.get("id").and_then(Json::as_str) else { continue };
            let mut deps = Vec::new();
            if let Some(arr) = node.get("dependencies").and_then(Json::as_array) {
                for d in arr {
                    if let Some(did) = d.as_str() {
                        deps.push(did);
                    }
                }
            }
            node_deps.insert(nid, deps);
        }
        let mut q = VecDeque::new();
        let mut seen = BTreeSet::new();
        q.push_back(root_pkg);
        seen.insert(root_pkg);
        while let Some(nid) = q.pop_front() {
            if let (Some(k), Some(spec)) = (lib_names_by_id.get(nid), specs_by_id.get(nid)) {
                out.entry(k.clone()).or_insert_with(|| spec.clone());
            }
            if let Some(deps) = node_deps.get(nid) {
                for did in deps {
                    if seen.insert(*did) {
                        q.push_back(*did);
                    }
                }
            }
        }
    }
    for (pid, k) in lib_names_by_id {
        if let Some(spec) = specs_by_id.get(&pid) {
            out.entry(k).or_insert_with(|| spec.clone());
        }
    }
    Ok(out)
}

/// Parses a `rustdoc` JSON payload and produces a complete Slime package + Rust shim.
pub fn bind_rust_crate_from_json(
    json_str: &str,
    options: &RustBindOptions,
) -> Result<RustBoundCrate, RustBindError> {
    if options.max_workers == 0 || options.max_workers > 64 {
        return Err(RustBindError {
            message: "max_workers must be in 1..=64".to_owned(),
        });
    }
    if options.max_queue == 0 {
        return Err(RustBindError {
            message: "max_queue must be >= 1".to_owned(),
        });
    }
    let root_doc = parse_crate_doc("root", json_str)?;
    let crate_name = root_doc.name.clone();
    let crate_version = root_doc.version.clone();
    let format_version = root_doc.format_version;
    let pkg_name = options
        .package_name
        .clone()
        .unwrap_or_else(|| sanitize_ident(&crate_name));
    let shim_lib = options
        .link_lib_name
        .clone()
        .unwrap_or_else(|| format!("{}_slime_shim", sanitize_ident(&crate_name)));

    let mut crates = vec![root_doc];
    let mut dep_by_name: HashMap<String, usize> = HashMap::new();
    let root_key = sanitize_crate_key(&crate_name);
    for (label, dep_json) in &options.dep_jsons {
        let dep_doc = parse_crate_doc(label, dep_json)?;
        let dep_idx = crates.len();
        let label_key = sanitize_crate_key(label);
        let name_key = sanitize_crate_key(&dep_doc.name);
        if label_key != root_key {
            dep_by_name.entry(label_key).or_insert(dep_idx);
        }
        if name_key != root_key {
            dep_by_name.entry(name_key).or_insert(dep_idx);
        }
        crates.push(dep_doc);
    }

    let mut ctx = BindCtx {
        crates: &crates,
        dep_by_name: &dep_by_name,
        options,
        crate_name: crate_name.clone(),
        value_structs: BTreeSet::new(),
        handles: BTreeSet::new(),
        enums: BTreeSet::new(),
        value_struct_ids: BTreeSet::new(),
        handle_ids: BTreeSet::new(),
        enum_ids: BTreeSet::new(),
        item_slime_names: BTreeMap::new(),
        used_slime_names: BTreeSet::new(),
        used_c_syms: BTreeSet::new(),
        emitted_struct_defs: Vec::new(),
        emitted_enum_defs: Vec::new(),
        emitted_trait_defs: Vec::new(),
        emitted_fns: Vec::new(),
        emitted_shims: Vec::new(),
        audit_symbols: Vec::new(),
        report: RustBindReport {
            crate_name: crate_name.clone(),
            crate_version: crate_version.clone(),
            format_version,
            wrapped_functions: 0,
            wrapped_methods: 0,
            wrapped_value_structs: 0,
            wrapped_handles: 0,
            wrapped_enums: 0,
            wrapped_traits: 0,
            wrapped_iterators: 0,
            wrapped_async_fns: 0,
            skipped: Vec::new(),
            missing_capabilities: BTreeMap::new(),
            status: String::new(),
        },
        visited_items: BTreeSet::new(),
    };

    // Pass 1: discover top-level & submodule public types (preferring shortest `pub use` path).
    let (top_items, unresolved_uses) = collect_module_items(&crates, &dep_by_name);
    for entry in &top_items {
        if let Some(item) = crates
            .get(entry.key.crate_idx)
            .and_then(|d| d.index.get(&entry.key.id))
        {
            ctx.classify_type_item(&entry.key, item, &entry.mod_path, &entry.export_name);
        }
    }

    // Pass 2: emit structs, enums, traits, methods, free functions.
    for entry in &top_items {
        if let Some(item) = crates
            .get(entry.key.crate_idx)
            .and_then(|d| d.index.get(&entry.key.id))
        {
            ctx.process_item(&entry.key, item, &entry.mod_path, &entry.export_name);
        }
    }

    for miss in unresolved_uses {
        ctx.skip(&miss.name, &miss.kind, miss.code, miss.reason);
    }

    if ctx.report.total_wrapped() == 0 {
        ctx.skip(
            &ctx.report.crate_name.clone(),
            "crate",
            R_BIND_NO_PUBLIC_ITEMS,
            "crate exposes no wrappable non-macro runtime items without hand-written glue",
        );
        ctx.report.status = "diagnostics_only".to_owned();
    } else if ctx.report.skipped.is_empty() {
        ctx.report.status = "wrapped_complete".to_owned();
    } else {
        ctx.report.status = "wrapped_with_diagnostics".to_owned();
    }

    let slime_toml = format!(
        "[package]\n\
         name = \"{pkg_name}\"\n\
         version = \"{}\"\n\
         edition = \"0.5\"\n\
         trusted = true\n\
         links = [\"{shim_lib}\"]\n\
         \n\
         [lib]\n\
         path = \"lib.slime\"\n",
        ctx.report.crate_version
    );

    let mut slime_lib = String::with_capacity(4096);
    let _ = writeln!(
        slime_lib,
        "// Auto-generated by slime-interop rust_bind from Rust crate `{}` v{} (rustdoc format v{}).",
        ctx.report.crate_name, ctx.report.crate_version, ctx.report.format_version
    );
    let _ = writeln!(
        slime_lib,
        "// Async calls use cooperative cancellation and bounded parked-task completion (S04 model)."
    );
    let _ = writeln!(slime_lib, "// Boundary safety: every shim entrypoint enforces catch_unwind.");
    let _ = writeln!(slime_lib);
    for def in &ctx.emitted_enum_defs {
        slime_lib.push_str(def);
        slime_lib.push('\n');
    }
    for def in &ctx.emitted_struct_defs {
        slime_lib.push_str(def);
        slime_lib.push('\n');
    }
    for def in &ctx.emitted_trait_defs {
        slime_lib.push_str(def);
        slime_lib.push('\n');
    }
    for def in &ctx.emitted_fns {
        slime_lib.push_str(def);
        slime_lib.push('\n');
    }
    for s in &ctx.report.skipped {
        let _ = writeln!(
            slime_lib,
            "// skipped [{}] {} `{}`: {}",
            s.code, s.kind, s.name, s.reason
        );
    }

    let root_item = crates[0]
        .index
        .get(&crates[0].root_id)
        .ok_or_else(|| RustBindError {
            message: format!("rustdoc JSON `index` missing root id `{}`", crates[0].root_id),
        })?;
    let cargo_pkg = infer_cargo_package_name(options, root_item, &crate_name, &crate_version);
    let rust_dep_ident = sanitize_ident(&ctx.report.crate_name);
    let dep_line = match (cargo_pkg.replace('-', "_") == rust_dep_ident, options.default_features) {
        (true, true) => format!("{cargo_pkg} = \"={}\"", ctx.report.crate_version),
        (true, false) => format!(
            "{cargo_pkg} = {{ version = \"={}\", default-features = false }}",
            ctx.report.crate_version
        ),
        (false, true) => format!(
            "{rust_dep_ident} = {{ package = \"{cargo_pkg}\", version = \"={}\" }}",
            ctx.report.crate_version
        ),
        (false, false) => format!(
            "{rust_dep_ident} = {{ package = \"{cargo_pkg}\", version = \"={}\", default-features = false }}",
            ctx.report.crate_version
        ),
    };
    let shim_cargo_toml = format!(
        "[package]\n\
         name = \"{shim_lib}\"\n\
         version = \"0.1.0\"\n\
         edition = \"2021\"\n\
         \n\
         [lib]\n\
         name = \"{shim_lib}\"\n\
         crate-type = [\"staticlib\", \"cdylib\"]\n\
         path = \"src/lib.rs\"\n\
         \n\
         [dependencies]\n\
         {dep_line}\n\
         \n\
         [package.metadata.slime_bridge]\n\
         abi_version = {SLIME_ABI_VERSION}\n\
         max_workers = {}\n\
         max_queue = {}\n",
        options.max_workers, options.max_queue
    );

    let prefix = sanitize_ident(&ctx.report.crate_name);
    let mut shim_lib_rs = String::with_capacity(4096);
    emit_shim_preamble(
        &mut shim_lib_rs,
        &prefix,
        &ctx.report.crate_name,
        options.max_workers,
        options.max_queue,
    );
    for s in &ctx.emitted_shims {
        shim_lib_rs.push_str(s);
        shim_lib_rs.push('\n');
    }

    let audit_pkg = AuditPackage {
        name: pkg_name,
        trusted: true,
        source_header: Some(format!("rustdoc:{}:{}", ctx.report.crate_name, ctx.report.crate_version)),
        capabilities: vec!["RustFfi".to_owned()],
        symbols: ctx.audit_symbols,
        linear_handles: ctx.handles.iter().cloned().collect(),
        skipped_symbols: ctx
            .report
            .skipped
            .iter()
            .map(|s| format!("{}:{}", s.code, s.name))
            .collect(),
    };
    let audit_json = format_audit_json(&build_audit_report(vec![audit_pkg]));

    Ok(RustBoundCrate {
        slime_toml,
        slime_lib,
        audit_json,
        shim_cargo_toml,
        shim_lib_rs,
        report: ctx.report,
    })
}

fn emit_shim_preamble(
    out: &mut String,
    prefix: &str,
    crate_name: &str,
    max_workers: usize,
    max_queue: usize,
) {
    let _ = writeln!(
        out,
        "//! Generated Rust FFI shim for `{crate_name}` with ABI v1 panic containment,"
    );
    let _ = writeln!(
        out,
        "//! zero-copy slice validation, cancellation, and a bounded scheduler adapter."
    );
    let _ = writeln!(out, "#![allow(non_camel_case_types, non_snake_case, dead_code)]");
    let _ = writeln!(out);
    let _ = writeln!(out, "use std::collections::VecDeque;");
    let _ = writeln!(out, "use std::panic::{{catch_unwind, AssertUnwindSafe}};");
    let _ = writeln!(out, "use std::sync::atomic::{{AtomicU32, Ordering}};");
    let _ = writeln!(out, "use std::sync::{{Arc, Condvar, Mutex, OnceLock}};");
    let _ = writeln!(out, "use std::thread;");
    let _ = writeln!(out);
    let _ = writeln!(out, "pub const SLIME_ABI_VERSION: u32 = {SLIME_ABI_VERSION};");
    let _ = writeln!(out, "pub const SLIME_ABI_OK: i32 = 0;");
    let _ = writeln!(out, "pub const SLIME_ABI_ERR_NULL_PTR: i32 = 2;");
    let _ = writeln!(out, "pub const SLIME_ABI_ERR_INVALID_ALIGN: i32 = 3;");
    let _ = writeln!(out, "pub const SLIME_ABI_ERR_OVERFLOW: i32 = 4;");
    let _ = writeln!(out, "pub const SLIME_ABI_ERR_INVALID_UTF8: i32 = 6;");
    let _ = writeln!(out, "pub const SLIME_ABI_ERR_CANCELLED: i32 = 13;");
    let _ = writeln!(out, "pub const SLIME_ABI_ERR_OOM: i32 = 15;");
    let _ = writeln!(out, "pub const SLIME_ABI_ERR_PANIC: i32 = 16;");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "#[no_mangle] pub extern \"C\" fn slime_{prefix}_abi_version() -> u32 {{ SLIME_ABI_VERSION }}"
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "#[repr(C)] pub struct SlimeCancelToken {{ pub cancelled: AtomicU32 }}");
    let _ = writeln!(
        out,
        "pub type SlimeCompletionFn = Option<extern \"C\" fn(*mut core::ffi::c_void, i32, *const u8, usize)>;"
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "/// Validates a borrowed slice without allocating or copying."
    );
    let _ = writeln!(
        out,
        "pub unsafe fn borrow_slice<'a, T>(ptr: *const T, len: usize) -> Result<&'a [T], i32> {{"
    );
    let _ = writeln!(out, "    if len == 0 {{ return Ok(&[]); }}");
    let _ = writeln!(out, "    if ptr.is_null() {{ return Err(SLIME_ABI_ERR_NULL_PTR); }}");
    let _ = writeln!(
        out,
        "    if (ptr as usize) % core::mem::align_of::<T>() != 0 {{ return Err(SLIME_ABI_ERR_INVALID_ALIGN); }}"
    );
    let _ = writeln!(
        out,
        "    if !len.checked_mul(core::mem::size_of::<T>()).is_some_and(|b| b <= isize::MAX as usize) {{ return Err(SLIME_ABI_ERR_OVERFLOW); }}"
    );
    let _ = writeln!(out, "    Ok(core::slice::from_raw_parts(ptr, len))");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "pub unsafe fn borrow_str<'a>(ptr: *const u8, len: usize) -> Result<&'a str, i32> {{"
    );
    let _ = writeln!(out, "    let bytes = borrow_slice(ptr, len)?;");
    let _ = writeln!(out, "    core::str::from_utf8(bytes).map_err(|_| SLIME_ABI_ERR_INVALID_UTF8)");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "pub unsafe fn borrow_mut_slice<'a, T>(ptr: *mut T, len: usize) -> Result<&'a mut [T], i32> {{"
    );
    let _ = writeln!(out, "    if len == 0 {{ return Ok(&mut []); }}");
    let _ = writeln!(out, "    if ptr.is_null() {{ return Err(SLIME_ABI_ERR_NULL_PTR); }}");
    let _ = writeln!(
        out,
        "    if (ptr as usize) % core::mem::align_of::<T>() != 0 {{ return Err(SLIME_ABI_ERR_INVALID_ALIGN); }}"
    );
    let _ = writeln!(
        out,
        "    if !len.checked_mul(core::mem::size_of::<T>()).is_some_and(|b| b <= isize::MAX as usize) {{ return Err(SLIME_ABI_ERR_OVERFLOW); }}"
    );
    let _ = writeln!(out, "    Ok(core::slice::from_raw_parts_mut(ptr, len))");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "struct BridgeState {{ q: VecDeque<Box<dyn FnOnce() + Send + 'static>>, closed: bool }}"
    );
    let _ = writeln!(
        out,
        "fn scheduler() -> &'static Arc<(Mutex<BridgeState>, Condvar)> {{"
    );
    let _ = writeln!(out, "    static POOL: OnceLock<Arc<(Mutex<BridgeState>, Condvar)>> = OnceLock::new();");
    let _ = writeln!(out, "    POOL.get_or_init(|| {{");
    let _ = writeln!(
        out,
        "        let pair = Arc::new((Mutex::new(BridgeState {{ q: VecDeque::with_capacity({max_queue}.min(64)), closed: false }}), Condvar::new()));"
    );
    let _ = writeln!(out, "        for idx in 0..{max_workers}usize {{");
    let _ = writeln!(out, "            let st = Arc::clone(&pair);");
    let _ = writeln!(out, "            let _ = thread::Builder::new().name(format!(\"slime-rust-bridge-{{idx}}\")).spawn(move || loop {{");
    let _ = writeln!(out, "                let job = {{");
    let _ = writeln!(out, "                    let (lock, cv) = &*st;");
    let _ = writeln!(out, "                    let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());");
    let _ = writeln!(out, "                    while g.q.is_empty() && !g.closed {{ g = cv.wait(g).unwrap_or_else(|e| e.into_inner()); }}");
    let _ = writeln!(out, "                    match g.q.pop_front() {{ Some(j) => j, None => return }}");
    let _ = writeln!(out, "                }};");
    let _ = writeln!(out, "                let _ = catch_unwind(AssertUnwindSafe(job));");
    let _ = writeln!(out, "            }});");
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "        pair");
    let _ = writeln!(out, "    }})");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "pub fn submit_bounded<F: FnOnce() + Send + 'static>(job: F) -> Result<(), i32> {{");
    let _ = writeln!(out, "    let (lock, cv) = &**scheduler();");
    let _ = writeln!(out, "    let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());");
    let _ = writeln!(
        out,
        "    if g.closed || g.q.len() >= {max_queue} {{ return Err(SLIME_ABI_ERR_OOM); }}"
    );
    let _ = writeln!(out, "    g.q.push_back(Box::new(job));");
    let _ = writeln!(out, "    cv.notify_one();");
    let _ = writeln!(out, "    Ok(())");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
    let _ = writeln!(out, "/// Drives a future to completion strictly on a bounded bridge worker thread.");
    let _ = writeln!(out, "pub fn poll_on_worker<F: core::future::Future>(fut: F, cancel: Option<*const SlimeCancelToken>) -> Option<F::Output> {{");
    let _ = writeln!(out, "    use core::task::{{Context, Poll, RawWaker, RawWakerVTable, Waker}};");
    let _ = writeln!(out, "    struct Notify {{ lock: Mutex<bool>, cv: Condvar }}");
    let _ = writeln!(out, "    unsafe fn clone_w(p: *const ()) -> RawWaker {{ Arc::increment_strong_count(p as *const Notify); RawWaker::new(p, &VTABLE) }}");
    let _ = writeln!(out, "    unsafe fn wake_w(p: *const ()) {{ let n = Arc::from_raw(p as *const Notify); *n.lock.lock().unwrap_or_else(|e| e.into_inner()) = true; n.cv.notify_one(); }}");
    let _ = writeln!(out, "    unsafe fn wake_ref(p: *const ()) {{ let n = &*(p as *const Notify); *n.lock.lock().unwrap_or_else(|e| e.into_inner()) = true; n.cv.notify_one(); }}");
    let _ = writeln!(out, "    unsafe fn drop_w(p: *const ()) {{ drop(Arc::from_raw(p as *const Notify)); }}");
    let _ = writeln!(out, "    static VTABLE: RawWakerVTable = RawWakerVTable::new(clone_w, wake_w, wake_ref, drop_w);");
    let _ = writeln!(out, "    let notify = Arc::new(Notify {{ lock: Mutex::new(false), cv: Condvar::new() }});");
    let _ = writeln!(out, "    let raw_p = Arc::into_raw(Arc::clone(&notify)) as *const ();");
    let _ = writeln!(out, "    let waker = unsafe {{ Waker::from_raw(RawWaker::new(raw_p, &VTABLE)) }};");
    let _ = writeln!(out, "    let mut cx = Context::from_waker(&waker);");
    let _ = writeln!(out, "    let mut pinned = Box::pin(fut);");
    let _ = writeln!(out, "    loop {{");
    let _ = writeln!(out, "        if let Some(c) = cancel {{ if !c.is_null() && unsafe {{ (*c).cancelled.load(Ordering::Acquire) != 0 }} {{ return None; }} }}");
    let _ = writeln!(out, "        match pinned.as_mut().poll(&mut cx) {{");
    let _ = writeln!(out, "            Poll::Ready(out) => return Some(out),");
    let _ = writeln!(out, "            Poll::Pending => {{");
    let _ = writeln!(out, "                let mut g = notify.lock.lock().unwrap_or_else(|e| e.into_inner());");
    let _ = writeln!(out, "                if !*g {{ let (ng, _) = notify.cv.wait_timeout(g, std::time::Duration::from_millis(5)).unwrap_or_else(|e| e.into_inner()); g = ng; }}");
    let _ = writeln!(out, "                *g = false;");
    let _ = writeln!(out, "            }}");
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
}

struct BindCtx<'a> {
    crates: &'a [CrateDoc],
    dep_by_name: &'a HashMap<String, usize>,
    options: &'a RustBindOptions,
    crate_name: String,
    value_structs: BTreeSet<String>,
    handles: BTreeSet<String>,
    enums: BTreeSet<String>,
    value_struct_ids: BTreeSet<ItemKey>,
    handle_ids: BTreeSet<ItemKey>,
    enum_ids: BTreeSet<ItemKey>,
    item_slime_names: BTreeMap<ItemKey, String>,
    used_slime_names: BTreeSet<String>,
    used_c_syms: BTreeSet<String>,
    emitted_struct_defs: Vec<String>,
    emitted_enum_defs: Vec<String>,
    emitted_trait_defs: Vec<String>,
    emitted_fns: Vec<String>,
    emitted_shims: Vec<String>,
    audit_symbols: Vec<AuditSymbol>,
    report: RustBindReport,
    visited_items: BTreeSet<ItemKey>,
}

fn infer_cargo_package_name(
    options: &RustBindOptions,
    root_item: &Json,
    crate_name: &str,
    crate_version: &str,
) -> String {
    if let Some(pkg) = options
        .cargo_package_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return pkg.to_owned();
    }
    if let Some(filename) = root_item
        .get("span")
        .and_then(|s| s.get("filename"))
        .and_then(Json::as_str)
    {
        let normalized = filename.replace('\\', "/");
        let parts: Vec<&str> = normalized.split('/').collect();
        let ver_suffix = format!("-{crate_version}");
        let crate_norm = crate_name.replace('-', "_");
        for seg in parts.iter().rev().skip(1) {
            let candidate = seg.strip_suffix(&ver_suffix).unwrap_or(seg);
            if candidate != crate_name && candidate.replace('-', "_") == crate_norm {
                return candidate.to_owned();
            }
        }
    }
    crate_name.to_owned()
}

fn is_doc_hidden(item: &Json) -> bool {
    let Some(attrs) = item.get("attrs").and_then(Json::as_array) else {
        return false;
    };
    attrs.iter().any(|attr| {
        if let Some(s) = attr.as_str().or_else(|| attr.get("other").and_then(Json::as_str)) {
            let trimmed = s.trim();
            if let Some(inner) = trimmed
                .strip_prefix("#[doc(")
                .and_then(|rest| rest.strip_suffix(")]"))
            {
                return inner.split(',').any(|tok| tok.trim() == "hidden");
            }
        }
        false
    })
}

fn unresolved_diag_code(kind: &str) -> &'static str {
    match kind {
        "proc_derive" | "proc_attr" | "proc_macro" => R_BIND_PROC_MACRO,
        "macro" => R_BIND_DECL_MACRO,
        _ => R_BIND_EXTERN_TYPE,
    }
}

fn walk_path_in_crate(doc: &CrateDoc, segments: &[String]) -> Option<String> {
    let mut cur_id = doc.root_id.clone();
    let mut seen_hops = BTreeSet::new();
    for (idx, seg) in segments.iter().enumerate() {
        let is_last = idx + 1 == segments.len();
        let mut stack = vec![cur_id.clone()];
        let mut visited_mods = BTreeSet::new();
        let mut matched: Option<String> = None;
        while let Some(mid) = stack.pop() {
            if !visited_mods.insert(mid.clone()) {
                continue;
            }
            let Some(items) = doc
                .index
                .get(&mid)
                .and_then(|m| m.get("inner"))
                .and_then(|i| i.get("module"))
                .and_then(|m| m.get("items"))
                .and_then(Json::as_array)
            else {
                continue;
            };
            for id_val in items {
                let Some(cid) = id_val.as_id() else { continue };
                let Some(child) = doc.index.get(&cid) else { continue };
                if let Some(use_obj) = child.get("inner").and_then(|i| i.get("use")) {
                    let is_glob = use_obj.get("is_glob").and_then(Json::as_bool).unwrap_or(false);
                    if is_glob {
                        if let Some(tid) = use_obj.get("id").and_then(Json::as_id) {
                            if doc.index.contains_key(&tid) {
                                stack.push(tid);
                            }
                        }
                    } else if use_obj.get("name").and_then(Json::as_str) == Some(seg.as_str()) {
                        if let Some(tid) = use_obj.get("id").and_then(Json::as_id) {
                            if doc.index.contains_key(&tid) {
                                matched = Some(tid);
                                break;
                            }
                        }
                    }
                    continue;
                }
                if child.get("name").and_then(Json::as_str) == Some(seg.as_str()) {
                    let is_mod = child.get("inner").and_then(|i| i.get("module")).is_some();
                    if is_last || is_mod {
                        matched = Some(cid);
                        break;
                    }
                }
            }
            if matched.is_some() {
                break;
            }
        }
        let next_id = matched?;
        if !seen_hops.insert((idx, next_id.clone())) {
            return None;
        }
        cur_id = next_id;
    }
    Some(cur_id)
}

fn resolve_target_id(
    crates: &[CrateDoc],
    dep_by_name: &HashMap<String, usize>,
    owner_crate_idx: usize,
    target_id: &str,
) -> Option<ItemKey> {
    let owner = crates.get(owner_crate_idx)?;
    if owner.index.contains_key(target_id) {
        return Some(ItemKey {
            crate_idx: owner_crate_idx,
            id: target_id.to_owned(),
        });
    }
    let pinfo = owner.paths.as_ref()?.get(target_id)?;
    let crate_id = pinfo.get("crate_id").and_then(Json::as_id)?;
    let ext_name = owner.external_crates.get(&crate_id)?;
    let dep_idx = *dep_by_name.get(&sanitize_crate_key(ext_name))?;
    let dep = crates.get(dep_idx)?;
    let kind = pinfo.get("kind").and_then(Json::as_str).unwrap_or("");
    let segs = pinfo.get("path").and_then(Json::as_array)?;
    let mut path = Vec::with_capacity(segs.len());
    for seg in segs {
        path.push(seg.as_str()?.to_owned());
    }
    if path.is_empty() {
        return None;
    }
    if path.len() == 1 && kind == "module" {
        return Some(ItemKey {
            crate_idx: dep_idx,
            id: dep.root_id.clone(),
        });
    }
    if let Some(did) = dep.by_path.get(&(path.clone(), kind.to_owned())) {
        return Some(ItemKey {
            crate_idx: dep_idx,
            id: did.clone(),
        });
    }
    let tail = if path.len() > 1 { &path[1..] } else { &path[..] };
    let did = walk_path_in_crate(dep, tail)?;
    Some(ItemKey {
        crate_idx: dep_idx,
        id: did,
    })
}

fn resolve_use_chain(
    crates: &[CrateDoc],
    dep_by_name: &HashMap<String, usize>,
    owner_crate_idx: usize,
    use_obj: &Json,
) -> Option<ItemKey> {
    let mut cur_crate_idx = owner_crate_idx;
    let mut cur_target = use_obj.get("id").and_then(Json::as_id)?;
    let mut visited_uses = BTreeSet::new();
    loop {
        let key = resolve_target_id(crates, dep_by_name, cur_crate_idx, &cur_target)?;
        let item = crates.get(key.crate_idx)?.index.get(&key.id)?;
        let Some(next_use) = item.get("inner").and_then(|i| i.get("use")) else {
            return Some(key);
        };
        if !visited_uses.insert(key.clone()) {
            return None;
        }
        cur_crate_idx = key.crate_idx;
        cur_target = next_use.get("id").and_then(Json::as_id)?;
    }
}

fn describe_unresolved_use(
    owner: &CrateDoc,
    use_obj: &Json,
    mod_path: &[String],
) -> UnresolvedUse {
    let source = use_obj
        .get("source")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_owned();
    let local_name = use_obj
        .get("name")
        .and_then(Json::as_str)
        .unwrap_or("");
    let display_name = if !source.is_empty() {
        source.clone()
    } else if !local_name.is_empty() {
        if mod_path.is_empty() {
            local_name.to_owned()
        } else {
            format!("{}::{local_name}", mod_path.join("::"))
        }
    } else {
        "<unresolved>".to_owned()
    };
    if let Some(tid) = use_obj.get("id").and_then(Json::as_id) {
        if let Some(pinfo) = owner.paths.as_ref().and_then(|m| m.get(&tid)) {
            let kind = pinfo.get("kind").and_then(Json::as_str).unwrap_or("reexport");
            let code = unresolved_diag_code(kind);
            let full_path = pinfo
                .get("path")
                .and_then(Json::as_array)
                .map(|segs| {
                    segs.iter()
                        .filter_map(Json::as_str)
                        .collect::<Vec<_>>()
                        .join("::")
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| display_name.clone());
            let ext_crate = pinfo
                .get("crate_id")
                .and_then(Json::as_id)
                .and_then(|cid| owner.external_crates.get(&cid))
                .map(String::as_str);
            let reason = match ext_crate {
                Some(cname) if is_stdlib_crate(cname) => {
                    format!("re-export of standard library item `{full_path}` requires explicit binding rule")
                }
                Some(cname) => format!(
                    "unresolved cross-crate re-export `{full_path}` (crate `{cname}` rustdoc JSON not loaded or item missing)"
                ),
                None => format!(
                    "unresolved `pub use` target `{full_path}` (missing from rustdoc index)"
                ),
            };
            return UnresolvedUse {
                name: display_name,
                kind: kind.to_owned(),
                code,
                reason,
            };
        }
    }
    UnresolvedUse {
        name: display_name.clone(),
        kind: "reexport".to_owned(),
        code: R_BIND_EXTERN_TYPE,
        reason: format!("unresolved `pub use` target `{display_name}` (missing from rustdoc index and paths)"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ExportNamespace {
    Type,
    Value,
    Macro,
}

fn item_namespace(item: &Json) -> ExportNamespace {
    let Some(inner) = item.get("inner") else {
        return ExportNamespace::Value;
    };
    if inner.get("struct").is_some()
        || inner.get("enum").is_some()
        || inner.get("trait").is_some()
        || inner.get("type_alias").is_some()
    {
        ExportNamespace::Type
    } else if inner.get("macro").is_some() || inner.get("proc_macro").is_some() {
        ExportNamespace::Macro
    } else {
        ExportNamespace::Value
    }
}

/// Collects public items across the crate root, same- and cross-crate `pub use` re-exports,
/// and `pub mod` submodules. Traverses in BFS order over module depth so a root `pub use`
/// re-export takes precedence over the item's deeper defining submodule path.
fn collect_module_items(
    crates: &[CrateDoc],
    dep_by_name: &HashMap<String, usize>,
) -> (Vec<CollectedItem>, Vec<UnresolvedUse>) {
    let mut queue = VecDeque::new();
    let mut visited_mods = BTreeSet::new();
    let mut seen_items = BTreeSet::new();
    let mut seen_exports = BTreeSet::new();
    let mut seen_unresolved = BTreeSet::new();
    let mut anon_uses: Vec<(Vec<String>, ItemKey, String)> = Vec::new();
    let mut out = Vec::new();
    let mut unresolved = Vec::new();
    let root_key = ItemKey {
        crate_idx: 0,
        id: crates[0].root_id.clone(),
    };
    visited_mods.insert(root_key.clone());
    queue.push_back((root_key, Vec::<String>::new()));

    let mut push_unresolved = |mod_path: &[String], miss: UnresolvedUse| {
        if seen_unresolved.insert((mod_path.to_vec(), miss.name.clone(), miss.code)) {
            unresolved.push(miss);
        }
    };

    while let Some((mod_key, mod_path)) = queue.pop_front() {
        let Some(owner) = crates.get(mod_key.crate_idx) else {
            continue;
        };
        let Some(items) = owner
            .index
            .get(&mod_key.id)
            .and_then(|m| m.get("inner"))
            .and_then(|i| i.get("module"))
            .and_then(|m| m.get("items"))
            .and_then(Json::as_array)
        else {
            continue;
        };
        // Pass A: direct items and `pub use` re-exports at this depth take priority over child modules.
        for id_val in items {
            let Some(id) = id_val.as_id() else { continue };
            let Some(child) = owner.index.get(&id) else { continue };
            if !is_public(child) || is_doc_hidden(child) {
                continue;
            }
            if let Some(use_obj) = child.get("inner").and_then(|i| i.get("use")) {
                let is_glob = use_obj.get("is_glob").and_then(Json::as_bool).unwrap_or(false);
                let use_name = use_obj.get("name").and_then(Json::as_str);
                let Some(target_key) =
                    resolve_use_chain(crates, dep_by_name, mod_key.crate_idx, use_obj)
                else {
                    push_unresolved(&mod_path, describe_unresolved_use(owner, use_obj, &mod_path));
                    continue;
                };
                let Some(target) = crates
                    .get(target_key.crate_idx)
                    .and_then(|d| d.index.get(&target_key.id))
                else {
                    push_unresolved(&mod_path, describe_unresolved_use(owner, use_obj, &mod_path));
                    continue;
                };
                if is_doc_hidden(target) {
                    continue;
                }
                if target.get("inner").and_then(|i| i.get("module")).is_some() {
                    if is_glob {
                        if visited_mods.insert(target_key.clone()) {
                            queue.push_front((target_key, mod_path.clone()));
                        }
                    } else if use_name != Some("_") && visited_mods.insert(target_key.clone()) {
                        let mut sub_path = mod_path.clone();
                        if let Some(sub_name) = use_name
                            .filter(|s| !s.is_empty())
                            .or_else(|| target.get("name").and_then(Json::as_str))
                        {
                            sub_path.push(sub_name.to_owned());
                        }
                        queue.push_back((target_key, sub_path));
                    }
                    continue;
                }
                if is_glob {
                    let source = use_obj
                        .get("source")
                        .and_then(Json::as_str)
                        .unwrap_or("<glob>");
                    push_unresolved(
                        &mod_path,
                        UnresolvedUse {
                            name: source.to_owned(),
                            kind: "reexport".to_owned(),
                            code: R_BIND_EXTERN_TYPE,
                            reason: format!(
                                "glob re-export `{source}::*` of non-module item cannot be expanded automatically"
                            ),
                        },
                    );
                    continue;
                }
                if use_name == Some("_") {
                    // Defer until after BFS so an `as _` import before its named re-export is not flagged.
                    let source = use_obj
                        .get("source")
                        .and_then(Json::as_str)
                        .unwrap_or("_")
                        .to_owned();
                    anon_uses.push((mod_path.clone(), target_key, source));
                    continue;
                }
                let export_name = use_name
                    .filter(|s| !s.is_empty())
                    .or_else(|| target.get("name").and_then(Json::as_str))
                    .unwrap_or("<anon>")
                    .to_owned();
                let ns = item_namespace(target);
                if seen_exports.insert((mod_path.clone(), ns, export_name.clone()))
                    && seen_items.insert(target_key.clone())
                {
                    out.push(CollectedItem {
                        key: target_key,
                        mod_path: mod_path.clone(),
                        export_name,
                    });
                }
                continue;
            }
            if child.get("inner").and_then(|i| i.get("module")).is_none() {
                let item_key = ItemKey {
                    crate_idx: mod_key.crate_idx,
                    id,
                };
                let export_name = child
                    .get("name")
                    .and_then(Json::as_str)
                    .unwrap_or("<anon>")
                    .to_owned();
                let ns = item_namespace(child);
                if seen_exports.insert((mod_path.clone(), ns, export_name.clone()))
                    && seen_items.insert(item_key.clone())
                {
                    out.push(CollectedItem {
                        key: item_key,
                        mod_path: mod_path.clone(),
                        export_name,
                    });
                }
            }
        }
        // Pass B: recurse into `pub mod` submodules with extended module path.
        for id_val in items {
            let Some(id) = id_val.as_id() else { continue };
            let Some(child) = owner.index.get(&id) else { continue };
            if !is_public(child) || is_doc_hidden(child) {
                continue;
            }
            if child.get("inner").and_then(|i| i.get("use")).is_some() {
                continue;
            }
            if child.get("inner").and_then(|i| i.get("module")).is_some() {
                let sub_key = ItemKey {
                    crate_idx: mod_key.crate_idx,
                    id,
                };
                if visited_mods.insert(sub_key.clone()) {
                    let mut sub_path = mod_path.clone();
                    if let Some(sub_name) = child.get("name").and_then(Json::as_str) {
                        sub_path.push(sub_name.to_owned());
                    }
                    queue.push_back((sub_key, sub_path));
                }
            }
        }
    }
    for (mod_path, target_key, source) in anon_uses {
        if !seen_items.contains(&target_key) {
            push_unresolved(
                &mod_path,
                UnresolvedUse {
                    name: source.clone(),
                    kind: "reexport".to_owned(),
                    code: R_BIND_EXTERN_TYPE,
                    reason: format!(
                        "anonymous `pub use {source} as _` re-export has no nameable Rust path"
                    ),
                },
            );
        }
    }
    (out, unresolved)
}

fn rust_item_path(prefix: &str, mod_path: &[String], owner: Option<&str>, name: &str) -> String {
    let mut parts = Vec::with_capacity(mod_path.len() + 3);
    parts.push(prefix);
    for seg in mod_path {
        parts.push(seg.as_str());
    }
    if let Some(o) = owner {
        parts.push(o);
    }
    parts.push(name);
    parts.join("::")
}

fn sym_with_mod(prefix: &str, mod_path: &[String], owner: Option<&str>, name: &str) -> String {
    let mut parts = Vec::with_capacity(mod_path.len() + 4);
    parts.push("slime".to_owned());
    parts.push(prefix.to_owned());
    for seg in mod_path {
        parts.push(sanitize_ident(seg).to_ascii_lowercase());
    }
    if let Some(o) = owner {
        parts.push(sanitize_ident(o).to_ascii_lowercase());
    }
    parts.push(sanitize_ident(name).to_ascii_lowercase());
    parts.join("_")
}

fn is_public(item: &Json) -> bool {
    matches!(
        item.get("visibility").and_then(Json::as_str),
        Some("public") | None
    )
}

impl BindCtx<'_> {
    fn skip(&mut self, name: &str, kind: &str, code: &str, reason: impl Into<String>) {
        *self
            .report
            .missing_capabilities
            .entry(code.to_owned())
            .or_insert(0) += 1;
        self.report.skipped.push(RustSkippedItem {
            name: name.to_owned(),
            kind: kind.to_owned(),
            code: code.to_owned(),
            reason: reason.into(),
        });
    }

    fn alloc_c_sym(&mut self, base: String) -> String {
        let mut unique = base.clone();
        let mut n = 2usize;
        while !self.used_c_syms.insert(unique.clone()) {
            unique = format!("{base}_{n}");
            n += 1;
        }
        unique
    }

    fn alloc_slime_name(&mut self, key: &ItemKey, mod_path: &[String], name: &str) -> String {
        let base = sanitize_ident(name);
        let candidate = if !self.used_slime_names.contains(&base) {
            base
        } else if !mod_path.is_empty() {
            let prefix = mod_path
                .iter()
                .map(|s| sanitize_ident(s))
                .collect::<Vec<_>>()
                .join("_");
            format!("{prefix}_{base}")
        } else {
            base
        };
        let mut unique = candidate.clone();
        let mut n = 2usize;
        while !self.used_slime_names.insert(unique.clone()) {
            unique = format!("{candidate}_{n}");
            n += 1;
        }
        self.item_slime_names.insert(key.clone(), unique.clone());
        unique
    }

    fn slime_name_for(&self, key: &ItemKey, fallback: &str) -> String {
        self.item_slime_names
            .get(key)
            .cloned()
            .unwrap_or_else(|| sanitize_ident(fallback))
    }

    fn classify_type_item(
        &mut self,
        key: &ItemKey,
        item: &Json,
        mod_path: &[String],
        export_name: &str,
    ) {
        let Some(inner) = item.get("inner") else {
            return;
        };
        let index = &self.crates[key.crate_idx].index;
        if let Some(s) = inner.get("struct") {
            if has_any_non_synthetic_generic_params(s.get("generics"))
                || is_unsized_struct(index, s)
            {
                return;
            }
            let slime_name = self.alloc_slime_name(key, mod_path, export_name);
            if self.struct_is_copy_value(key.crate_idx, s) {
                self.value_struct_ids.insert(key.clone());
                self.value_structs.insert(slime_name);
            } else {
                self.handle_ids.insert(key.clone());
                self.handles.insert(slime_name);
            }
        } else if let Some(e) = inner.get("enum") {
            if !has_any_non_synthetic_generic_params(e.get("generics")) {
                let slime_name = self.alloc_slime_name(key, mod_path, export_name);
                self.enum_ids.insert(key.clone());
                self.enums.insert(slime_name);
            }
        }
    }

    fn struct_is_copy_value(&self, crate_idx: usize, s: &Json) -> bool {
        let Some(kind) = s.get("kind") else {
            return false;
        };
        let index = &self.crates[crate_idx].index;
        if let Some(plain) = kind.get("plain") {
            if plain
                .get("has_stripped_fields")
                .and_then(Json::as_bool)
                .unwrap_or(false)
            {
                return false;
            }
            let Some(fields) = plain.get("fields").and_then(Json::as_array) else {
                return false;
            };
            if fields.is_empty() {
                return true;
            }
            return fields.iter().all(|fid| {
                let Some(id) = fid.as_id() else { return false };
                let Some(fi) = index.get(&id) else { return false };
                is_public(fi)
                    && fi
                        .get("inner")
                        .and_then(|i| i.get("struct_field"))
                        .and_then(|ty| self.map_type_dry(crate_idx, ty))
                        .is_some_and(|t| t.is_abi_direct())
            });
        }
        if let Some(tuple_fields) = kind.get("tuple").and_then(Json::as_array) {
            if tuple_fields.is_empty() {
                return true;
            }
            return tuple_fields.iter().all(|fid| {
                let Some(id) = fid.as_id() else { return false };
                let Some(fi) = index.get(&id) else { return false };
                is_public(fi)
                    && fi
                        .get("inner")
                        .and_then(|i| i.get("struct_field"))
                        .and_then(|ty| self.map_type_dry(crate_idx, ty))
                        .is_some_and(|t| t.is_abi_direct())
            });
        }
        kind.get("unit").is_some()
    }

    fn process_item(
        &mut self,
        key: &ItemKey,
        item: &Json,
        mod_path: &[String],
        export_name: &str,
    ) {
        if !self.visited_items.insert(key.clone()) {
            return;
        }
        let Some(inner) = item.get("inner") else {
            return;
        };
        if let Some(s) = inner.get("struct") {
            self.process_struct(key, export_name, s, mod_path);
        } else if let Some(e) = inner.get("enum") {
            self.process_enum(key, export_name, e, mod_path);
        } else if let Some(t) = inner.get("trait") {
            self.process_trait(key.crate_idx, export_name, t);
        } else if let Some(f) = inner.get("function") {
            self.process_function(key.crate_idx, export_name, None, f, mod_path);
        } else if inner.get("proc_macro").is_some() {
            self.skip(
                export_name,
                "proc_macro",
                R_BIND_PROC_MACRO,
                "procedural macro executes at Rust compile time and cannot be called across runtime FFI",
            );
        } else if inner.get("macro").is_some() {
            self.skip(
                export_name,
                "macro",
                R_BIND_DECL_MACRO,
                "declarative macro expands at Rust compile time and cannot be called across runtime FFI",
            );
        }
    }

    fn process_struct(&mut self, key: &ItemKey, name: &str, s: &Json, mod_path: &[String]) {
        if has_const_generic_params(s.get("generics")) {
            self.skip(
                name,
                "struct",
                R_BIND_CONST_GENERIC,
                "struct has const generic parameters requiring explicit specialization",
            );
            return;
        }
        if has_lifetime_generic_params(s.get("generics")) {
            self.skip(
                name,
                "struct",
                R_BIND_LIFETIME_RETURN,
                "struct has lifetime parameters that cannot cross the C ABI without explicit lifetime erasure",
            );
            return;
        }
        if has_generic_type_params(s.get("generics")) {
            self.skip(
                name,
                "struct",
                R_BIND_GENERIC_TYPE,
                "generic struct requires concrete type arguments before FFI layout generation",
            );
            return;
        }
        let index = &self.crates[key.crate_idx].index;
        if is_unsized_struct(index, s) {
            self.skip(
                name,
                "struct",
                R_BIND_EXTERN_TYPE,
                "unsized (`!Sized`) DST struct cannot cross a thin C pointer without custom fat-pointer glue",
            );
            return;
        }
        let prefix = sanitize_ident(&self.crate_name);
        let name_s = self.slime_name_for(key, name);
        if self.value_struct_ids.contains(key) {
            let mut def = format!("@copy\npub struct {name_s} {{\n");
            if let Some(kind) = s.get("kind") {
                if let Some(fields) = kind
                    .get("plain")
                    .and_then(|p| p.get("fields"))
                    .and_then(Json::as_array)
                {
                    for fid in fields {
                        if let Some(fi) = fid.as_id().and_then(|id| index.get(&id)) {
                            let fname = fi.get("name").and_then(Json::as_str).unwrap_or("field");
                            if let Some(ty) = fi
                                .get("inner")
                                .and_then(|i| i.get("struct_field"))
                                .and_then(|ty| self.map_type_dry(key.crate_idx, ty))
                            {
                                let _ = writeln!(def, "    pub {}: {},", sanitize_ident(fname), ty.slime_name());
                            }
                        }
                    }
                } else if let Some(fields) = kind.get("tuple").and_then(Json::as_array) {
                    for (idx, fid) in fields.iter().enumerate() {
                        if let Some(fi) = fid.as_id().and_then(|id| index.get(&id)) {
                            if let Some(ty) = fi
                                .get("inner")
                                .and_then(|i| i.get("struct_field"))
                                .and_then(|ty| self.map_type_dry(key.crate_idx, ty))
                            {
                                let _ = writeln!(def, "    pub _{idx}: {},", ty.slime_name());
                            }
                        }
                    }
                }
            }
            def.push_str("}\n");
            self.emitted_struct_defs.push(def);
            self.report.wrapped_value_structs += 1;
        } else {
            let drop_sym = self.alloc_c_sym(sym_with_mod(&prefix, mod_path, Some(name), "drop"));
            let rust_ty = rust_item_path(&prefix, mod_path, None, name);
            let mut def = format!("// Opaque Rust handle `{name}` (private fields or non-Copy)\n");
            let _ = writeln!(def, "extern \"c\" fn {drop_sym}(ptr: MutPtr<u8>)");
            let _ = writeln!(def, "@linear\npub struct {name_s} {{ raw: MutPtr<u8> }}");
            let _ = writeln!(def, "impl {name_s} {{");
            let _ = writeln!(def, "    pub fn as_ptr(self) -> MutPtr<u8> {{ self.raw }}");
            let _ = writeln!(def, "    pub fn close(take self) {{");
            let _ = writeln!(def, "        let {name_s} {{ raw }} = self");
            let _ = writeln!(def, "        {drop_sym}(raw)");
            let _ = writeln!(def, "    }}");
            let _ = writeln!(def, "}}");
            self.emitted_struct_defs.push(def);
            self.emitted_shims.push(format!(
                "#[no_mangle] pub extern \"C\" fn {drop_sym}(ptr: *mut core::ffi::c_void) {{\n    if !ptr.is_null() {{ let _ = catch_unwind(AssertUnwindSafe(|| unsafe {{ drop(Box::from_raw(ptr as *mut {rust_ty})); }})); }}\n}}"
            ));
            self.audit_symbols.push(AuditSymbol {
                name: drop_sym,
                params: vec![AuditParam {
                    name: "ptr".to_owned(),
                    ty: "MutPtr<u8>".to_owned(),
                    pointer_kind: Some(PointerKind::MutPtr),
                }],
                ret_ty: "()".to_owned(),
                ret_pointer_kind: None,
                raw_ptr_count: 1,
                has_mut_ptr: true,
                has_callback: false,
                capability: Some("RustFfi".to_owned()),
                fidelity: AuditFidelity::BoundaryTainted,
                reason: "drops opaque Rust heap handle via MutPtr".to_owned(),
            });
            self.report.wrapped_handles += 1;
        }

        // Process inherent and Iterator impl methods attached to this struct.
        let owner = OwnerInfo {
            export_name: name,
            slime_name: &name_s,
            key,
        };
        self.process_impls(&owner, s.get("impls").and_then(Json::as_array), mod_path);
    }

    fn process_enum(&mut self, key: &ItemKey, name: &str, e: &Json, mod_path: &[String]) {
        if has_const_generic_params(e.get("generics")) {
            self.skip(
                name,
                "enum",
                R_BIND_CONST_GENERIC,
                "enum has const generic parameters",
            );
            return;
        }
        if has_lifetime_generic_params(e.get("generics")) {
            self.skip(
                name,
                "enum",
                R_BIND_LIFETIME_RETURN,
                "enum has lifetime parameters that cannot cross the C ABI without explicit lifetime erasure",
            );
            return;
        }
        if has_generic_type_params(e.get("generics")) {
            self.skip(
                name,
                "enum",
                R_BIND_GENERIC_TYPE,
                "generic enum requires concrete monomorphization",
            );
            return;
        }
        let Some(variants) = e.get("variants").and_then(Json::as_array) else {
            return;
        };
        let index = &self.crates[key.crate_idx].index;
        let name_s = self.slime_name_for(key, name);
        let mut def = format!("pub enum {name_s} {{\n");
        let mut ok = true;
        for vid in variants {
            let Some(vi) = vid.as_id().and_then(|id| index.get(&id)) else {
                continue;
            };
            let vname = vi.get("name").and_then(Json::as_str).unwrap_or("Variant");
            let Some(vinner) = vi.get("inner").and_then(|i| i.get("variant")) else {
                continue;
            };
            let kind = vinner.get("kind");
            if kind.and_then(|k| k.get("plain")).is_some()
                || kind.and_then(Json::as_str) == Some("plain")
            {
                let _ = writeln!(def, "    {},", sanitize_ident(vname));
            } else if let Some(fields) = kind.and_then(|k| k.get("tuple")).and_then(Json::as_array) {
                let mut payload = Vec::new();
                for fid in fields {
                    let mapped = fid
                        .as_id()
                        .and_then(|id| index.get(&id))
                        .and_then(|fi| fi.get("inner"))
                        .and_then(|i| i.get("struct_field"))
                        .and_then(|ty| self.map_type_dry(key.crate_idx, ty));
                    match mapped {
                        Some(t) if is_enum_variant_payload_storable(&t) => {
                            payload.push(t.slime_name())
                        }
                        _ => {
                            ok = false;
                            break;
                        }
                    }
                }
                if !ok {
                    break;
                }
                let _ = writeln!(def, "    {}({}),", sanitize_ident(vname), payload.join(", "));
            } else {
                ok = false;
                break;
            }
        }
        def.push_str("}\n");
        if ok {
            self.emitted_enum_defs.push(def);
            self.report.wrapped_enums += 1;
            let owner = OwnerInfo {
                export_name: name,
                slime_name: &name_s,
                key,
            };
            self.process_impls(&owner, e.get("impls").and_then(Json::as_array), mod_path);
        } else {
            self.skip(
                name,
                "enum",
                R_BIND_EXTERN_TYPE,
                "enum variant contains unmapped or struct-variant payload requiring explicit glue",
            );
        }
    }

    fn process_trait(&mut self, crate_idx: usize, name: &str, t: &Json) {
        if t.get("is_unsafe").and_then(Json::as_bool).unwrap_or(false) && !self.options.allow_unsafe {
            self.skip(
                name,
                "trait",
                R_BIND_UNSAFE_ITEM,
                "unsafe trait requires explicit allow_unsafe opt-in and audit review",
            );
            return;
        }
        if has_hrtb(t.get("generics")) {
            self.skip(
                name,
                "trait",
                R_BIND_HRTB,
                "trait requires higher-ranked trait bounds (for<'a>)",
            );
            return;
        }
        let index = &self.crates[crate_idx].index;
        let mut method_names = Vec::new();
        if let Some(items) = t.get("items").and_then(Json::as_array) {
            for iid in items {
                let Some(mi) = iid.as_id().and_then(|id| index.get(&id)) else {
                    continue;
                };
                let mname = mi.get("name").and_then(Json::as_str).unwrap_or("item");
                let Some(minner) = mi.get("inner") else { continue };
                if let Some(assoc_ty) = minner.get("assoc_type") {
                    if assoc_ty
                        .get("generics")
                        .and_then(|g| g.get("params"))
                        .and_then(Json::as_array)
                        .is_some_and(|p| !p.is_empty())
                    {
                        self.skip(
                            &format!("{name}::{mname}"),
                            "trait",
                            R_BIND_GAT,
                            "generic associated type (GAT) is not representable as a static Slime contract",
                        );
                        return;
                    }
                } else if minner.get("assoc_const").is_some() {
                    self.skip(
                        &format!("{name}::{mname}"),
                        "trait",
                        R_BIND_TRAIT_FEATURE,
                        "trait associated constant requires explicit binding",
                    );
                    return;
                } else if minner.get("function").is_some() {
                    method_names.push(mname.to_owned());
                }
            }
        }
        let mut def = format!(
            "// Trait contract `{name}` (methods: {})\n",
            if method_names.is_empty() {
                "marker".to_owned()
            } else {
                method_names.join(", ")
            }
        );
        let _ = writeln!(def, "// Explicit adapter required to pass host trait impls across FFI.");
        self.emitted_trait_defs.push(def);
        self.report.wrapped_traits += 1;
    }

    fn process_impls(&mut self, owner: &OwnerInfo<'_>, impls: Option<&Vec<Json>>, mod_path: &[String]) {
        let Some(impls) = impls else { return };
        let crate_idx = owner.key.crate_idx;
        let index = &self.crates[crate_idx].index;
        for iid in impls {
            let Some(id) = iid.as_id() else { continue };
            let Some(item) = index.get(&id) else { continue };
            let Some(imp) = item.get("inner").and_then(|i| i.get("impl")) else {
                continue;
            };
            if imp.get("is_synthetic").and_then(Json::as_bool).unwrap_or(false)
                || imp.get("blanket_impl").is_some_and(|v| !matches!(v, Json::Null))
                || imp.get("is_negative").and_then(Json::as_bool).unwrap_or(false)
            {
                continue;
            }
            if let Some(tr) = imp.get("trait").and_then(Json::as_obj) {
                let path = tr.get("path").and_then(Json::as_str).unwrap_or("");
                if path == "Iterator" || path.ends_with("::Iterator") {
                    self.emit_iterator_wrapper(crate_idx, owner.export_name, imp, mod_path);
                }
                continue;
            }
            if has_any_non_synthetic_generic_params(imp.get("generics")) {
                continue;
            }
            if let Some(items) = imp.get("items").and_then(Json::as_array) {
                for mid in items {
                    let Some(m_id) = mid.as_id() else { continue };
                    let Some(m_item) = index.get(&m_id) else { continue };
                    if !is_public(m_item) || is_doc_hidden(m_item) {
                        continue;
                    }
                    let Some(mname) = m_item.get("name").and_then(Json::as_str) else {
                        continue;
                    };
                    if let Some(f) = m_item.get("inner").and_then(|i| i.get("function")) {
                        self.process_function(crate_idx, mname, Some(owner), f, mod_path);
                    }
                }
            }
        }
    }

    fn emit_iterator_wrapper(&mut self, crate_idx: usize, owner: &str, imp: &Json, mod_path: &[String]) {
        let prefix = sanitize_ident(&self.crate_name);
        let next_sym = sym_with_mod(&prefix, mod_path, Some(owner), "next");
        let batch_sym = sym_with_mod(&prefix, mod_path, Some(owner), "next_batch");
        let rust_owner = rust_item_path(&prefix, mod_path, None, owner);
        let index = &self.crates[crate_idx].index;
        let mut scalar_item: Option<(String, String, bool)> = None;
        if let Some(items) = imp.get("items").and_then(Json::as_array) {
            for iid in items {
                let Some(mi) = iid.as_id().and_then(|id| index.get(&id)) else {
                    continue;
                };
                if mi.get("name").and_then(Json::as_str) == Some("Item") {
                    if let Some(ty) = mi.get("inner").and_then(|i| i.get("assoc_type")).and_then(|a| a.get("type")) {
                        if let Some(MappedType::Scalar { slime, rust }) = self.map_type_dry(crate_idx, ty) {
                            let is_char = rust == "char";
                            let c_rust = if is_char { "u32".to_owned() } else { rust };
                            scalar_item = Some((slime, c_rust, is_char));
                        }
                    }
                }
            }
        }
        let Some((item_slime, ir, is_char)) = scalar_item else {
            self.skip(
                &format!("{owner}::next"),
                "iterator",
                R_BIND_EXTERN_TYPE,
                "Iterator::Item is not a scalar ABI v1 type and requires manual element marshaling",
            );
            return;
        };
        let next_sym = self.alloc_c_sym(next_sym);
        let batch_sym = self.alloc_c_sym(batch_sym);
        let write_val = if is_char { "v as u32" } else { "v" };
        let mut def = format!("// Pull-based Iterator adapter for `{owner}` (next + zero-per-element-hop batch)\n");
        let _ = writeln!(def, "extern \"c\" fn {next_sym}(it: MutPtr<u8>, out: MutPtr<{item_slime}>) -> i32");
        let _ = writeln!(def, "extern \"c\" fn {batch_sym}(it: MutPtr<u8>, out_ptr: MutPtr<{item_slime}>, cap: usize) -> usize");
        self.emitted_fns.push(def);
        self.emitted_shims.push(format!(
            "#[no_mangle] pub extern \"C\" fn {next_sym}(it: *mut {rust_owner}, out: *mut {ir}) -> i32 {{\n\
             \x20   if it.is_null() || out.is_null() {{ return SLIME_ABI_ERR_NULL_PTR; }}\n\
             \x20   match catch_unwind(AssertUnwindSafe(|| unsafe {{ Iterator::next(&mut *it) }})) {{\n\
             \x20       Ok(Some(v)) => {{ unsafe {{ out.write({write_val}); }} 1 }}\n\
             \x20       Ok(None) => 0,\n\
             \x20       Err(_) => SLIME_ABI_ERR_PANIC,\n\
             \x20   }}\n\
             }}\n\
             #[no_mangle] pub extern \"C\" fn {batch_sym}(it: *mut {rust_owner}, out: *mut {ir}, cap: usize) -> usize {{\n\
             \x20   if it.is_null() || out.is_null() || cap == 0 {{ return 0; }}\n\
             \x20   catch_unwind(AssertUnwindSafe(|| {{\n\
             \x20       let mut n = 0usize;\n\
             \x20       while n < cap {{\n\
             \x20           match unsafe {{ Iterator::next(&mut *it) }} {{\n\
             \x20               Some(v) => {{ unsafe {{ out.add(n).write({write_val}); }} n += 1; }}\n\
             \x20               None => break,\n\
             \x20           }}\n\
             \x20       }}\n\
             \x20       n\n\
             \x20   }})).unwrap_or(0)\n\
             }}"
        ));
        self.report.wrapped_iterators += 1;
    }

    fn process_function(
        &mut self,
        crate_idx: usize,
        name: &str,
        owner: Option<&OwnerInfo<'_>>,
        f: &Json,
        mod_path: &[String],
    ) {
        let owner_name = owner.map(|o| o.export_name);
        let qual = match owner_name {
            Some(o) => format!("{o}::{name}"),
            None => name.to_owned(),
        };
        let header = f.get("header");
        let is_unsafe = header
            .and_then(|h| h.get("is_unsafe"))
            .and_then(Json::as_bool)
            .unwrap_or(false);
        let is_async = header
            .and_then(|h| h.get("is_async"))
            .and_then(Json::as_bool)
            .unwrap_or(false);
        if is_unsafe && !self.options.allow_unsafe {
            self.skip(
                &qual,
                if owner_name.is_some() { "method" } else { "function" },
                R_BIND_UNSAFE_ITEM,
                "unsafe function requires explicit allow_unsafe opt-in and audit review",
            );
            return;
        }
        if has_hrtb(f.get("generics")) {
            self.skip(
                &qual,
                if owner_name.is_some() { "method" } else { "function" },
                R_BIND_HRTB,
                "function uses higher-ranked trait bounds (for<'a>)",
            );
            return;
        }
        if has_const_generic_params(f.get("generics")) {
            self.skip(
                &qual,
                if owner_name.is_some() { "method" } else { "function" },
                R_BIND_CONST_GENERIC,
                "function has const generic parameters",
            );
            return;
        }
        if has_generic_type_params(f.get("generics")) {
            self.skip(
                &qual,
                if owner_name.is_some() { "method" } else { "function" },
                R_BIND_GENERIC_FN,
                "generic function requires explicit monomorphization list",
            );
            return;
        }
        let Some(sig) = f.get("sig") else { return };
        if sig
            .get("is_c_variadic")
            .and_then(Json::as_bool)
            .unwrap_or(false)
        {
            self.skip(
                &qual,
                if owner_name.is_some() { "method" } else { "function" },
                R_BIND_C_VARIADIC,
                "C variadic signature requires fixed-arity wrapper",
            );
            return;
        }

        let mut mapped_params = Vec::new();
        let mut audit_params = Vec::new();
        let mut raw_ptr_count = 0usize;
        let mut has_mut_ptr = false;
        let inputs = sig.get("inputs").and_then(Json::as_array);
        if let Some(inputs) = inputs {
            for entry in inputs {
                let Some(pair) = entry.as_array() else { continue };
                if pair.len() != 2 {
                    continue;
                }
                let pname = pair[0].as_str().unwrap_or("arg");
                match self.map_type(crate_idx, &pair[1], owner, false) {
                    Ok(mt) => {
                        let pk = match &mt {
                            MappedType::Str | MappedType::Slice { mutable: false, .. } => {
                                raw_ptr_count += 1;
                                Some(PointerKind::ConstPtr)
                            }
                            MappedType::Slice { mutable: true, .. } | MappedType::Handle(_) => {
                                raw_ptr_count += 1;
                                has_mut_ptr = true;
                                Some(PointerKind::MutPtr)
                            }
                            _ => None,
                        };
                        audit_params.push(AuditParam {
                            name: pname.to_owned(),
                            ty: mt.slime_name(),
                            pointer_kind: pk,
                        });
                        mapped_params.push((sanitize_ident(pname), mt));
                    }
                    Err((code, reason)) => {
                        self.skip(
                            &qual,
                            if owner_name.is_some() { "method" } else { "function" },
                            code,
                            reason,
                        );
                        return;
                    }
                }
            }
        }

        let ret_mapped = match sig.get("output") {
            None | Some(Json::Null) => MappedType::Unit,
            Some(out_ty) => match self.map_type(crate_idx, out_ty, owner, true) {
                Ok(mt) => mt,
                Err((code, reason)) => {
                    self.skip(
                        &qual,
                        if owner_name.is_some() { "method" } else { "function" },
                        code,
                        reason,
                    );
                    return;
                }
            },
        };

        let prefix = sanitize_ident(&self.crate_name);
        let raw_sym = sym_with_mod(&prefix, mod_path, owner_name, name);
        let is_iter = matches!(ret_mapped, MappedType::Iterator(_));
        let is_future = is_async || matches!(ret_mapped, MappedType::Future(_));
        let mut def = String::new();
        let params_slime = mapped_params
            .iter()
            .map(|(n, t)| format!("{n}: {}", t.slime_name()))
            .collect::<Vec<_>>()
            .join(", ");
        let sym = if is_future {
            let Some(code) = build_shim_call(&prefix, mod_path, owner_name, name, &mapped_params, &ret_mapped, true) else {
                self.skip(
                    &qual,
                    if owner_name.is_some() { "method" } else { "function" },
                    R_BIND_EXTERN_TYPE,
                    "async function requires Send scalar arguments and unit/scalar return (borrowed args or compound return need explicit trampoline)",
                );
                return;
            };
            let sym_start = self.alloc_c_sym(format!("{raw_sym}_start"));
            let _ = writeln!(def, "// Async parked-task bridge (S04 model) with cooperative CancelToken");
            let _ = writeln!(
                def,
                "extern \"c\" fn {sym_start}({params_slime}{}cancel: Ptr<u8>, on_done: Ptr<u8>, user_data: MutPtr<u8>) -> i32",
                if params_slime.is_empty() { "" } else { ", " }
            );
            self.emitted_shims.push(code.replace("__SYM___start", &sym_start));
            self.report.wrapped_async_fns += 1;
            sym_start
        } else if is_iter {
            self.skip(
                &qual,
                if owner_name.is_some() { "method" } else { "function" },
                R_BIND_OPAQUE_IMPL_TRAIT,
                "function returning `impl Iterator` requires an explicit boxed iterator shim",
            );
            return;
        } else {
            let sym = self.alloc_c_sym(raw_sym);
            let shim_call = build_shim_call(&prefix, mod_path, owner_name, name, &mapped_params, &ret_mapped, false);
            if let Some(code) = shim_call {
                // Match the generated panic-contained C shim signature exactly.
                let mut abi_params: Vec<String> = Vec::new();
                for (n, t) in &mapped_params {
                    match t {
                        MappedType::Str => {
                            abi_params.push(format!("{n}_ptr: Ptr<u8>"));
                            abi_params.push(format!("{n}_len: usize"));
                        }
                        MappedType::Slice { elem, mutable: false } => {
                            abi_params.push(format!("{n}_ptr: Ptr<{}>", elem.slime_name()));
                            abi_params.push(format!("{n}_len: usize"));
                        }
                        _ => abi_params.push(format!("{n}: {}", t.slime_name())),
                    }
                }
                if !matches!(ret_mapped, MappedType::Unit) {
                    abi_params.push(format!("out_val: MutPtr<{}>", ret_mapped.slime_name()));
                }
                let _ = writeln!(def, "extern \"c\" fn {sym}({}) -> i32", abi_params.join(", "));
                self.emitted_shims.push(code.replace("__SYM__", &sym));
            } else {
                let _ = writeln!(
                    def,
                    "// requires manual C trampoline for compound return/param types\n// extern \"c\" fn {sym}({params_slime}) -> {}",
                    ret_mapped.slime_name()
                );
            }
            if owner_name.is_some() {
                self.report.wrapped_methods += 1;
            } else {
                self.report.wrapped_functions += 1;
            }
            sym
        };
        self.emitted_fns.push(def);
        let fidelity = if has_mut_ptr || is_future {
            AuditFidelity::BoundaryTainted
        } else {
            AuditFidelity::ValueLogged
        };
        let reason = if is_future {
            "async completion crosses host scheduler boundary".to_owned()
        } else if has_mut_ptr {
            "passes MutPtr or mutable opaque Rust handle".to_owned()
        } else if raw_ptr_count > 0 {
            "zero-copy borrowed const slice/str across Rust boundary".to_owned()
        } else {
            "value-only ABI call with catch_unwind containment".to_owned()
        };
        self.audit_symbols.push(AuditSymbol {
            name: sym,
            params: audit_params,
            ret_ty: ret_mapped.slime_name(),
            ret_pointer_kind: None,
            raw_ptr_count,
            has_mut_ptr,
            has_callback: is_future,
            capability: Some("RustFfi".to_owned()),
            fidelity,
            reason,
        });
    }

    fn map_type_dry(&self, crate_idx: usize, ty: &Json) -> Option<MappedType> {
        self.map_type(crate_idx, ty, None, false).ok()
    }

    fn map_type(
        &self,
        crate_idx: usize,
        ty: &Json,
        owner: Option<&OwnerInfo<'_>>,
        is_return: bool,
    ) -> Result<MappedType, (&'static str, String)> {
        if let Some(prim) = ty.get("primitive").and_then(Json::as_str) {
            return match prim {
                "bool" => Ok(MappedType::Scalar { slime: "bool".into(), rust: "bool".into() }),
                "i8" => Ok(MappedType::Scalar { slime: "i8".into(), rust: "i8".into() }),
                "u8" => Ok(MappedType::Scalar { slime: "u8".into(), rust: "u8".into() }),
                "i16" => Ok(MappedType::Scalar { slime: "i16".into(), rust: "i16".into() }),
                "u16" => Ok(MappedType::Scalar { slime: "u16".into(), rust: "u16".into() }),
                "i32" => Ok(MappedType::Scalar { slime: "i32".into(), rust: "i32".into() }),
                "u32" => Ok(MappedType::Scalar { slime: "u32".into(), rust: "u32".into() }),
                "i64" => Ok(MappedType::Scalar { slime: "i64".into(), rust: "i64".into() }),
                "u64" => Ok(MappedType::Scalar { slime: "u64".into(), rust: "u64".into() }),
                "isize" => Ok(MappedType::Scalar { slime: "isize".into(), rust: "isize".into() }),
                "usize" => Ok(MappedType::Scalar { slime: "usize".into(), rust: "usize".into() }),
                "f32" => Ok(MappedType::Scalar { slime: "f32".into(), rust: "f32".into() }),
                "f64" => Ok(MappedType::Scalar { slime: "f64".into(), rust: "f64".into() }),
                "char" => Ok(MappedType::Scalar { slime: "u32".into(), rust: "char".into() }),
                "i128" | "u128" => Err((R_BIND_I128, format!("`{prim}` is not yet a native ABI v1 scalar"))),
                "str" => Ok(MappedType::Str),
                other => Err((R_BIND_EXTERN_TYPE, format!("unsupported primitive `{other}`"))),
            };
        }
        if let Some(tuple) = ty.get("tuple").and_then(Json::as_array) {
            if tuple.is_empty() {
                return Ok(MappedType::Unit);
            }
            return Err((R_BIND_EXTERN_TYPE, "multi-element tuple requires explicit struct projection".to_owned()));
        }
        if let Some(arr) = ty.get("array") {
            let elem = arr.get("type").ok_or((R_BIND_EXTERN_TYPE, "array missing element type".to_owned()))?;
            let len_str = arr.get("len").and_then(Json::as_str).unwrap_or("0");
            let len = len_str.parse::<usize>().map_err(|_| {
                (R_BIND_CONST_GENERIC, format!("non-literal array length `{len_str}`"))
            })?;
            let mapped = self.map_type(crate_idx, elem, owner, is_return)?;
            return Ok(MappedType::Array { elem: Box::new(mapped), len });
        }
        if let Some(slice_elem) = ty.get("slice") {
            let mapped = self.map_type(crate_idx, slice_elem, owner, is_return)?;
            return Ok(MappedType::Slice { elem: Box::new(mapped), mutable: false });
        }
        if let Some(br) = ty.get("borrowed_ref") {
            let is_mut = br.get("is_mutable").and_then(Json::as_bool).unwrap_or(false);
            let lt = br.get("lifetime").and_then(Json::as_str);
            if is_return && lt.is_some() && lt != Some("'static") {
                return Err((
                    R_BIND_LIFETIME_RETURN,
                    format!("borrowed return with explicit lifetime `{}` cannot cross C ABI safely", lt.unwrap_or("")),
                ));
            }
            let inner = br.get("type").ok_or((R_BIND_EXTERN_TYPE, "borrowed_ref missing type".to_owned()))?;
            if inner.get("primitive").and_then(Json::as_str) == Some("str") {
                return Ok(MappedType::Str);
            }
            if let Some(elem) = inner.get("slice") {
                let mapped = self.map_type(crate_idx, elem, owner, is_return)?;
                return Ok(MappedType::Slice { elem: Box::new(mapped), mutable: is_mut });
            }
            return self.map_type(crate_idx, inner, owner, is_return);
        }
        if ty.get("raw_pointer").is_some() {
            return Err((R_BIND_RAW_PTR, "raw pointer parameter/return requires explicit ownership audit".to_owned()));
        }
        if ty.get("dyn_trait").is_some() {
            return Err((R_BIND_DYN_TRAIT, "dynamic trait object `dyn Trait` requires manual vtable adapter".to_owned()));
        }
        if ty.get("function_pointer").is_some() {
            return Err((R_BIND_CLOSURE_PARAM, "function pointer callback requires explicit C trampoline".to_owned()));
        }
        if let Some(impl_tr) = ty.get("impl_trait").and_then(Json::as_array) {
            for bound in impl_tr {
                let Some(tb) = bound.get("trait_bound").and_then(|b| b.get("trait")) else {
                    continue;
                };
                let path = tb.get("path").and_then(Json::as_str).unwrap_or("");
                if is_return && (path == "Iterator" || path.ends_with("::Iterator")) {
                    let item_ty = extract_assoc_eq(tb, "Item")
                        .and_then(|t| self.map_type(crate_idx, t, owner, false).ok())
                        .unwrap_or(MappedType::Scalar { slime: "u8".into(), rust: "u8".into() });
                    return Ok(MappedType::Iterator(Box::new(item_ty)));
                }
                if is_return && (path == "Future" || path.ends_with("::Future")) {
                    let out_ty = extract_assoc_eq(tb, "Output")
                        .and_then(|t| self.map_type(crate_idx, t, owner, true).ok())
                        .unwrap_or(MappedType::Unit);
                    return Ok(MappedType::Future(Box::new(out_ty)));
                }
                if matches!(path, "Fn" | "FnMut" | "FnOnce")
                    || path.ends_with("::Fn")
                    || path.ends_with("::FnMut")
                    || path.ends_with("::FnOnce")
                {
                    return Err((R_BIND_CLOSURE_PARAM, format!("`impl {path}` closure requires manual callback bridge")));
                }
            }
            return Err((
                R_BIND_OPAQUE_IMPL_TRAIT,
                "opaque `impl Trait` (not Iterator/Future) requires explicit concrete type".to_owned(),
            ));
        }
        if let Some(g) = ty.get("generic").and_then(Json::as_str) {
            if g == "Self" {
                if let Some(o) = owner {
                    if self.value_struct_ids.contains(o.key) {
                        return Ok(MappedType::ValueStruct(o.slime_name.to_owned()));
                    }
                    if self.enum_ids.contains(o.key) {
                        return Ok(MappedType::Enum(o.slime_name.to_owned()));
                    }
                    return Ok(MappedType::Handle(o.slime_name.to_owned()));
                }
            }
            return Err((R_BIND_GENERIC_FN, format!("unresolved generic type parameter `{g}`")));
        }
        if let Some(rp) = ty.get("resolved_path") {
            let path = rp.get("path").and_then(Json::as_str).unwrap_or("");
            let short = path.rsplit("::").next().unwrap_or(path);
            let args = rp
                .get("args")
                .and_then(|a| a.get("angle_bracketed"))
                .and_then(|ab| ab.get("args"))
                .and_then(Json::as_array);
            match short {
                "String" => return Ok(MappedType::OwnedString),
                "Vec" => {
                    let elem = args
                        .and_then(|a| a.first())
                        .and_then(|a| a.get("type"))
                        .ok_or((R_BIND_EXTERN_TYPE, "Vec missing element type".to_owned()))?;
                    let mapped = self.map_type(crate_idx, elem, owner, is_return)?;
                    return Ok(MappedType::Vec { elem: Box::new(mapped) });
                }
                "Option" => {
                    let inner = args
                        .and_then(|a| a.first())
                        .and_then(|a| a.get("type"))
                        .ok_or((R_BIND_EXTERN_TYPE, "Option missing inner type".to_owned()))?;
                    let mapped = self.map_type(crate_idx, inner, owner, is_return)?;
                    return Ok(MappedType::Option(Box::new(mapped)));
                }
                "Result" => {
                    let ok = args
                        .and_then(|a| a.first())
                        .and_then(|a| a.get("type"))
                        .ok_or((R_BIND_EXTERN_TYPE, "Result missing Ok type".to_owned()))?;
                    let err = args
                        .and_then(|a| a.get(1))
                        .and_then(|a| a.get("type"))
                        .ok_or((R_BIND_EXTERN_TYPE, "Result missing Err type".to_owned()))?;
                    let ok_m = self.map_type(crate_idx, ok, owner, is_return)?;
                    let err_m = self.map_type(crate_idx, err, owner, is_return)?;
                    return Ok(MappedType::Result(Box::new(ok_m), Box::new(err_m)));
                }
                _ => {}
            }
            if let Some(id) = rp.get("id").and_then(Json::as_id) {
                let candidate = resolve_target_id(self.crates, self.dep_by_name, crate_idx, &id)
                    .unwrap_or(ItemKey {
                        crate_idx,
                        id: id.clone(),
                    });
                if let Some(sn) = self.item_slime_names.get(&candidate) {
                    if self.value_struct_ids.contains(&candidate) {
                        return Ok(MappedType::ValueStruct(sn.clone()));
                    }
                    if self.enum_ids.contains(&candidate) {
                        return Ok(MappedType::Enum(sn.clone()));
                    }
                    if self.handle_ids.contains(&candidate) {
                        return Ok(MappedType::Handle(sn.clone()));
                    }
                }
                // Check external path info before falling back to short names so e.g.
                // `std::io::Error` is never misbound to a crate's own `Error` type.
                let doc = &self.crates[crate_idx];
                if let Some(pinfo) = doc.paths.as_ref().and_then(|m| m.get(&id)) {
                    let kind = pinfo.get("kind").and_then(Json::as_str).unwrap_or("type");
                    let is_local = pinfo.get("crate_id").and_then(Json::as_id).as_deref() == Some("0");
                    if !is_local {
                        return Err((
                            R_BIND_EXTERN_TYPE,
                            format!("external {kind} `{path}` is not yet mapped into Slime ABI v1"),
                        ));
                    }
                }
            } else {
                if self.value_structs.contains(short) {
                    return Ok(MappedType::ValueStruct(short.to_owned()));
                }
                if self.enums.contains(short) {
                    return Ok(MappedType::Enum(short.to_owned()));
                }
                if self.handles.contains(short) {
                    return Ok(MappedType::Handle(short.to_owned()));
                }
            }
            return Err((
                R_BIND_EXTERN_TYPE,
                format!("unmapped type `{path}` requires explicit binding rule"),
            ));
        }
        Err((R_BIND_EXTERN_TYPE, "unrecognized rustdoc type node".to_owned()))
    }
}

fn build_shim_call(
    prefix: &str,
    mod_path: &[String],
    owner: Option<&str>,
    name: &str,
    params: &[(String, MappedType)],
    ret: &MappedType,
    is_async: bool,
) -> Option<String> {
    let target = rust_item_path(prefix, mod_path, owner, name);
    // Build real zero-stub extern "C" shim when all arguments are scalars / borrowed slices / str.
    let mut c_params = Vec::new();
    let mut prelude = Vec::new();
    let mut call_args = Vec::new();
    for (pname, ty) in params {
        match ty {
            MappedType::Scalar { rust, .. } if rust != "bool" && rust != "char" => {
                c_params.push(format!("{pname}: {rust}"));
                call_args.push(pname.clone());
            }
            MappedType::Scalar { rust, .. } if rust == "bool" => {
                c_params.push(format!("{pname}: u8"));
                call_args.push(format!("{pname} != 0"));
            }
            MappedType::Str => {
                c_params.push(format!("{pname}_ptr: *const u8, {pname}_len: usize"));
                prelude.push(format!(
                    "let {pname} = match unsafe {{ borrow_str({pname}_ptr, {pname}_len) }} {{ Ok(s) => s, Err(e) => return e }};"
                ));
                call_args.push(pname.clone());
            }
            MappedType::Slice { elem, mutable: false } => {
                if let MappedType::Scalar { rust, .. } = &**elem {
                    if rust != "bool" && rust != "char" {
                        c_params.push(format!("{pname}_ptr: *const {rust}, {pname}_len: usize"));
                        prelude.push(format!(
                            "let {pname} = match unsafe {{ borrow_slice({pname}_ptr, {pname}_len) }} {{ Ok(s) => s, Err(e) => return e }};"
                        ));
                        call_args.push(pname.clone());
                        continue;
                    }
                }
                return None;
            }
            _ => return None,
        }
    }
    if is_async {
        for (_, ty) in params {
            if !matches!(ty, MappedType::Scalar { .. }) {
                // Borrowed pointers cannot safely outlive an async submission without copy/pin.
                return None;
            }
        }
        let ok_arm = match ret {
            MappedType::Unit => {
                "Ok(Some(())) => cb(ud_addr as *mut core::ffi::c_void, SLIME_ABI_OK, core::ptr::null(), 0),".to_owned()
            }
            MappedType::Scalar { rust, .. } if rust == "bool" => {
                "Ok(Some(v)) => { let __b = [u8::from(v)]; cb(ud_addr as *mut core::ffi::c_void, SLIME_ABI_OK, __b.as_ptr(), __b.len()); }".to_owned()
            }
            MappedType::Scalar { rust, .. } if rust == "char" => {
                "Ok(Some(v)) => { let __b = (v as u32).to_le_bytes(); cb(ud_addr as *mut core::ffi::c_void, SLIME_ABI_OK, __b.as_ptr(), __b.len()); }".to_owned()
            }
            MappedType::Scalar { .. } => {
                "Ok(Some(v)) => { let __b = v.to_le_bytes(); cb(ud_addr as *mut core::ffi::c_void, SLIME_ABI_OK, __b.as_ptr(), __b.len()); }".to_owned()
            }
            _ => return None,
        };
        c_params.push("cancel: *const SlimeCancelToken".to_owned());
        c_params.push("on_done: SlimeCompletionFn".to_owned());
        c_params.push("user_data: *mut core::ffi::c_void".to_owned());
        let call = format!("{target}({})", call_args.join(", "));
        return Some(format!(
            "#[no_mangle] pub extern \"C\" fn __SYM___start({}) -> i32 {{\n\
             \x20   let c_addr = cancel as usize;\n\
             \x20   let ud_addr = user_data as usize;\n\
             \x20   if c_addr != 0 && unsafe {{ (*(c_addr as *const SlimeCancelToken)).cancelled.load(Ordering::Acquire) != 0 }} {{ return SLIME_ABI_ERR_CANCELLED; }}\n\
             \x20   match catch_unwind(AssertUnwindSafe(|| submit_bounded(move || {{\n\
             \x20       let c_ptr = (c_addr != 0).then_some(c_addr as *const SlimeCancelToken);\n\
             \x20       let out = catch_unwind(AssertUnwindSafe(|| poll_on_worker({call}, c_ptr)));\n\
             \x20       if let Some(cb) = on_done {{\n\
             \x20           match out {{\n\
             \x20               {ok_arm}\n\
             \x20               Ok(None) => cb(ud_addr as *mut core::ffi::c_void, SLIME_ABI_ERR_CANCELLED, core::ptr::null(), 0),\n\
             \x20               Err(_) => cb(ud_addr as *mut core::ffi::c_void, SLIME_ABI_ERR_PANIC, core::ptr::null(), 0),\n\
             \x20           }}\n\
             \x20       }}\n\
             \x20   }}))) {{ Ok(Ok(())) => SLIME_ABI_OK, Ok(Err(e)) => e, Err(_) => SLIME_ABI_ERR_PANIC }}\n\
             }}",
            c_params.join(", ")
        ));
    }
    match ret {
        MappedType::Scalar { rust, .. } if rust != "bool" && rust != "char" => {
            c_params.push(format!("out_val: *mut {rust}"));
            let pre = if prelude.is_empty() {
                String::new()
            } else {
                format!("    {}\n", prelude.join("\n    "))
            };
            Some(format!(
                "#[no_mangle] pub extern \"C\" fn __SYM__({}) -> i32 {{\n\
                 \x20   if out_val.is_null() {{ return SLIME_ABI_ERR_NULL_PTR; }}\n\
                 {pre}\
                 \x20   match catch_unwind(AssertUnwindSafe(|| {target}({}))) {{\n\
                 \x20       Ok(v) => {{ unsafe {{ out_val.write(v); }} SLIME_ABI_OK }}\n\
                 \x20       Err(_) => SLIME_ABI_ERR_PANIC,\n\
                 \x20   }}\n\
                 }}",
                c_params.join(", "),
                call_args.join(", ")
            ))
        }
        MappedType::Unit => {
            let pre = if prelude.is_empty() {
                String::new()
            } else {
                format!("    {}\n", prelude.join("\n    "))
            };
            Some(format!(
                "#[no_mangle] pub extern \"C\" fn __SYM__({}) -> i32 {{\n\
                 {pre}\
                 \x20   match catch_unwind(AssertUnwindSafe(|| {target}({}))) {{\n\
                 \x20       Ok(()) => SLIME_ABI_OK,\n\
                 \x20       Err(_) => SLIME_ABI_ERR_PANIC,\n\
                 \x20   }}\n\
                 }}",
                c_params.join(", "),
                call_args.join(", ")
            ))
        }
        _ => None,
    }
}

fn has_generic_type_params(generics: Option<&Json>) -> bool {
    generics
        .and_then(|g| g.get("params"))
        .and_then(Json::as_array)
        .is_some_and(|params| {
            params.iter().any(|p| {
                let kind = p.get("kind");
                let is_synth = kind
                    .and_then(|k| k.get("type"))
                    .and_then(|t| t.get("is_synthetic"))
                    .and_then(Json::as_bool)
                    .unwrap_or(false);
                kind.and_then(|k| k.get("type")).is_some() && !is_synth
            })
        })
}

fn is_enum_variant_payload_storable(t: &MappedType) -> bool {
    match t {
        MappedType::Unit
        | MappedType::Scalar { .. }
        | MappedType::ValueStruct(_)
        | MappedType::Enum(_)
        | MappedType::Handle(_) => true,
        MappedType::Array { elem, .. } | MappedType::Option(elem) => {
            is_enum_variant_payload_storable(elem)
        }
        MappedType::Result(ok, err) => {
            is_enum_variant_payload_storable(ok) && is_enum_variant_payload_storable(err)
        }
        MappedType::Str
        | MappedType::OwnedString
        | MappedType::Slice { .. }
        | MappedType::Vec { .. }
        | MappedType::Iterator(_)
        | MappedType::Future(_) => false,
    }
}

fn is_unsized_struct(index: &HashMap<String, Json>, s: &Json) -> bool {
    s.get("impls")
        .and_then(Json::as_array)
        .is_some_and(|impls| {
            impls.iter().any(|iid| {
                let Some(id) = iid.as_id() else { return false };
                let Some(imp) = index
                    .get(&id)
                    .and_then(|i| i.get("inner"))
                    .and_then(|i| i.get("impl"))
                else {
                    return false;
                };
                if !imp
                    .get("is_negative")
                    .and_then(Json::as_bool)
                    .unwrap_or(false)
                {
                    return false;
                }
                let path = imp
                    .get("trait")
                    .and_then(|t| t.get("path"))
                    .and_then(Json::as_str)
                    .unwrap_or("");
                path == "Sized" || path.ends_with("::Sized")
            })
        })
}

fn has_lifetime_generic_params(generics: Option<&Json>) -> bool {
    generics
        .and_then(|g| g.get("params"))
        .and_then(Json::as_array)
        .is_some_and(|params| {
            params
                .iter()
                .any(|p| p.get("kind").and_then(|k| k.get("lifetime")).is_some())
        })
}

fn has_any_non_synthetic_generic_params(generics: Option<&Json>) -> bool {
    has_generic_type_params(generics)
        || has_const_generic_params(generics)
        || has_lifetime_generic_params(generics)
}

fn has_const_generic_params(generics: Option<&Json>) -> bool {
    generics
        .and_then(|g| g.get("params"))
        .and_then(Json::as_array)
        .is_some_and(|params| {
            params
                .iter()
                .any(|p| p.get("kind").and_then(|k| k.get("const")).is_some())
        })
}

fn has_hrtb(generics: Option<&Json>) -> bool {
    generics
        .and_then(|g| g.get("where_predicates"))
        .and_then(Json::as_array)
        .is_some_and(|preds| {
            preds.iter().any(|pr| {
                pr.get("bound_predicate")
                    .and_then(|bp| bp.get("generic_params"))
                    .and_then(Json::as_array)
                    .is_some_and(|gp| !gp.is_empty())
            })
        })
}

fn extract_assoc_eq<'a>(tb: &'a Json, name: &str) -> Option<&'a Json> {
    let constraints = tb
        .get("args")
        .and_then(|a| a.get("angle_bracketed"))
        .and_then(|ab| ab.get("constraints"))
        .and_then(Json::as_array)?;
    for c in constraints {
        if c.get("name").and_then(Json::as_str) == Some(name) {
            return c
                .get("binding")
                .and_then(|b| b.get("equality"))
                .and_then(|eq| eq.get("type"));
        }
    }
    None
}

fn sanitize_ident(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 1);
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        return "item".to_owned();
    }
    if out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, '_');
    }
    if matches!(out.as_str(), "self" | "Self" | "super" | "crate") {
        out.push('_');
    }
    out
}

// --- Zero-dependency strict RFC 8259 JSON parser (bounded depth) ---

#[derive(Clone, Debug)]
enum Json {
    Null,
    Bool(bool),
    Num(u64),
    Float,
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

    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(m) => m.get(key),
            _ => None,
        }
    }

    fn as_obj(&self) -> Option<&HashMap<String, Json>> {
        match self {
            Json::Obj(m) => Some(m),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&Vec<Json>> {
        match self {
            Json::Arr(a) => Some(a),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }

    fn as_u64(&self) -> Option<u64> {
        match self {
            Json::Num(n) => Some(*n),
            _ => None,
        }
    }

    /// `rustdoc` JSON uses integer IDs in newer format versions and string IDs in older ones.
    fn as_id(&self) -> Option<String> {
        match self {
            Json::Num(n) => Some(n.to_string()),
            Json::Str(s) => Some(s.clone()),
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
            .ok_or_else(|| "unexpected EOF in JSON".to_owned())?;
        match b {
            b'{' => self.parse_object(),
            b'[' => self.parse_array(),
            b'"' => self.parse_string().map(Json::Str),
            b't' => self.expect_kw(b"true", Json::Bool(true)),
            b'f' => self.expect_kw(b"false", Json::Bool(false)),
            b'n' => self.expect_kw(b"null", Json::Null),
            b'-' | b'0'..=b'9' => self.parse_number(),
            other => Err(format!("unexpected byte 0x{other:02x} at {}", self.pos)),
        }
    }

    fn expect_kw(&mut self, kw: &[u8], val: Json) -> Result<Json, String> {
        if self.bytes[self.pos..].starts_with(kw) {
            self.pos += kw.len();
            Ok(val)
        } else {
            Err(format!("invalid JSON token at {}", self.pos))
        }
    }

    fn parse_object(&mut self) -> Result<Json, String> {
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
                return Err(format!("expected object key string at {}", self.pos));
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

    fn parse_array(&mut self) -> Result<Json, String> {
        self.pos += 1;
        self.depth += 1;
        let mut arr = Vec::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(Json::Arr(arr));
        }
        loop {
            arr.push(self.parse_value()?);
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(Json::Arr(arr));
                }
                _ => return Err(format!("expected ',' or ']' at {}", self.pos)),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = *self
                        .bytes
                        .get(self.pos)
                        .ok_or_else(|| "unterminated escape".to_owned())?;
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
                            let hi = self.parse_hex4()?;
                            let ch = if (0xD800..=0xDBFF).contains(&hi) {
                                if !self.bytes[self.pos..].starts_with(b"\\u") {
                                    return Err("unpaired UTF-16 high surrogate".to_owned());
                                }
                                self.pos += 2;
                                let lo = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&lo) {
                                    return Err("invalid UTF-16 low surrogate".to_owned());
                                }
                                let cp = 0x10000
                                    + (((hi as u32 - 0xD800) << 10) | (lo as u32 - 0xDC00));
                                char::from_u32(cp).ok_or_else(|| "invalid codepoint".to_owned())?
                            } else if (0xDC00..=0xDFFF).contains(&hi) {
                                return Err("unpaired UTF-16 low surrogate".to_owned());
                            } else {
                                char::from_u32(hi as u32)
                                    .ok_or_else(|| "invalid unicode escape".to_owned())?
                            };
                            out.push(ch);
                        }
                        other => return Err(format!("invalid escape '\\{}'", other as char)),
                    }
                }
                0x00..=0x1f => return Err("unescaped control byte in JSON string".to_owned()),
                _ => {
                    let start = self.pos - 1;
                    while self.pos < self.bytes.len()
                        && self.bytes[self.pos] >= 0x20
                        && self.bytes[self.pos] != b'"'
                        && self.bytes[self.pos] != b'\\'
                    {
                        self.pos += 1;
                    }
                    let slice = std::str::from_utf8(&self.bytes[start..self.pos])
                        .map_err(|_| "invalid UTF-8 in JSON string".to_owned())?;
                    out.push_str(slice);
                }
            }
        }
        Err("unterminated JSON string".to_owned())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("truncated \\uXXXX escape".to_owned());
        }
        let s = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
            .map_err(|_| "invalid hex escape".to_owned())?;
        self.pos += 4;
        u16::from_str_radix(s, 16).map_err(|_| format!("invalid hex escape `\\u{s}`"))
    }

    fn parse_number(&mut self) -> Result<Json, String> {
        let start = self.pos;
        let mut neg = false;
        if self.bytes.get(self.pos) == Some(&b'-') {
            neg = true;
            self.pos += 1;
        }
        if !self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
            return Err(format!("invalid JSON number at {start}"));
        }
        if self.bytes[self.pos] == b'0' {
            self.pos += 1;
        } else {
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
        }
        let mut is_float = false;
        if self.bytes.get(self.pos) == Some(&b'.') {
            is_float = true;
            self.pos += 1;
            if !self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                return Err(format!("invalid fraction at {}", self.pos));
            }
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                return Err(format!("invalid exponent at {}", self.pos));
            }
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
        }
        if neg || is_float {
            Ok(Json::Float)
        } else {
            let s = std::str::from_utf8(&self.bytes[start..self.pos])
                .map_err(|_| "invalid number UTF-8".to_owned())?;
            Ok(s.parse::<u64>().map(Json::Num).unwrap_or(Json::Float))
        }
    }
}
