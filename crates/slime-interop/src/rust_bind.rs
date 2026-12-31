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

mod mono;
mod mono_ext;
mod traits;
pub use mono::validate_cargo_features;
use mono::{collect_trait_ext_dep_crates, MonoContext, MonoStructSpec};
use mono_ext::{MapSetMonoContext, MapSetMonoSpec};
use traits::{
    async_type_contains_handle, try_monomorphize_generics, try_resolve_impl_trait_param,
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
    /// Wrapped trait-object vtable bridges (`bridge_new` + `bridge_drop` + `invoke_*`).
    pub wrapped_traits: usize,
    /// Wrapped concrete trait-impl method shims (`Display`/`Debug`/`Default`/`Clone`/`PartialEq`/`Ord` + crate traits).
    pub wrapped_trait_methods: usize,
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
            + self.wrapped_trait_methods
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
        let _ = writeln!(
            out,
            "  \"wrapped_trait_methods\": {},",
            self.wrapped_trait_methods
        );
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
            "{} v{} (rustdoc v{}): {} — wrapped={} (fn={} method={} struct={} handle={} enum={} trait={} trait_method={} iter={} async={}) skipped={}",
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
            self.wrapped_trait_methods,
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

/// Parameter passing mode preserved from `rustdoc` JSON.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PassMode {
    ByValue,
    Ref,
    MutRef,
}

#[derive(Clone, Debug)]
struct ParamSpec {
    name: String,
    ty: MappedType,
    pass: PassMode,
}

#[derive(Clone, Debug)]
struct StructFieldSpec {
    rust_name: String,
    ty: MappedType,
}

#[derive(Clone, Debug)]
enum StructLayout {
    Plain(Vec<StructFieldSpec>),
    Tuple(Vec<StructFieldSpec>),
    Unit,
}

#[derive(Clone, Debug)]
struct EnumVariantSpec {
    rust_name: String,
    fields: Vec<MappedType>,
    is_struct: bool,
    field_names: Vec<String>,
}

#[derive(Clone, Debug)]
struct EnumLayout {
    variants: Vec<EnumVariantSpec>,
    is_unit_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum FreeHelper {
    Bytes,
    Vec(&'static str),
}

impl FreeHelper {
    fn symbol(&self, prefix: &str) -> String {
        match self {
            FreeHelper::Bytes => format!("slime_{prefix}_bytes_free"),
            FreeHelper::Vec(ty) => format!("slime_{prefix}_vec_{ty}_free"),
        }
    }
}

/// Result of offline transitive dependency `rustdoc` JSON discovery.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DepDiscovery {
    /// Loaded dependency `rustdoc` JSON payloads keyed by sanitized crate ident.
    pub jsons: BTreeMap<String, String>,
    /// Explicit failure reasons for any dependency whose `rustdoc` JSON could not be loaded.
    pub warnings: Vec<String>,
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
    Handle { slime: String, key: Option<ItemKey> },
    ValueStruct { slime: String, key: Option<ItemKey> },
    Enum { slime: String, key: Option<ItemKey> },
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
            MappedType::Handle { slime, .. }
            | MappedType::ValueStruct { slime, .. }
            | MappedType::Enum { slime, .. } => slime.clone(),
            MappedType::Iterator(item) => format!("Iter_{}", sanitize_ident(&item.slime_name())),
            MappedType::Future(out) => format!("Async_{}", sanitize_ident(&out.slime_name())),
        }
    }

    fn is_abi_direct(&self) -> bool {
        match self {
            MappedType::Unit | MappedType::Scalar { .. } | MappedType::ValueStruct { .. } => true,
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
/// `pub use` re-exports referenced by `root_json`, surfacing any dependency failure explicitly.
pub fn discover_dep_rustdoc_jsons(
    root_json: &str,
    manifest_path: &Path,
    target_dir: &Path,
) -> Result<BTreeMap<String, String>, RustBindError> {
    let disc = discover_dep_rustdoc_jsons_detailed(root_json, manifest_path, target_dir)?;
    if disc.jsons.is_empty() && !disc.warnings.is_empty() {
        return Err(RustBindError {
            message: format!(
                "failed to discover dependency rustdoc JSON: {}",
                disc.warnings.join("; ")
            ),
        });
    }
    Ok(disc.jsons)
}

/// Like [`discover_dep_rustdoc_jsons`], returning both loaded JSON payloads and explicit
/// per-dependency failure reasons so callers never silently swallow stderr or missing metadata.
pub fn discover_dep_rustdoc_jsons_detailed(
    root_json: &str,
    manifest_path: &Path,
    target_dir: &Path,
) -> Result<DepDiscovery, RustBindError> {
    discover_dep_rustdoc_jsons_with_features(root_json, manifest_path, target_dir, true, &[])
}

/// Like [`discover_dep_rustdoc_jsons_detailed`], forwarding root Cargo `default_features` and
/// `features` into `cargo metadata` (and applying each resolved package's exact active feature
/// list to workspace-member `cargo +nightly rustdoc` calls; Cargo rejects `--features` on
/// non-workspace `-p <dep>` invocations).
pub fn discover_dep_rustdoc_jsons_with_features(
    root_json: &str,
    manifest_path: &Path,
    target_dir: &Path,
    default_features: bool,
    features: &[&str],
) -> Result<DepDiscovery, RustBindError> {
    const MAX_DEP_CRATES: usize = 64;
    validate_cargo_features(features)?;
    let root_doc = parse_crate_doc("root", root_json)?;
    let mut out = BTreeMap::new();
    let mut warnings = Vec::new();
    let mut visited = BTreeSet::new();
    visited.insert(sanitize_crate_key(&root_doc.name));
    let mut queue = VecDeque::new();
    for dep in referenced_external_reexport_crates(&root_doc) {
        if visited.insert(sanitize_crate_key(&dep)) {
            queue.push_back(dep);
        }
    }
    if queue.is_empty() {
        return Ok(DepDiscovery { jsons: out, warnings });
    }
    let mut pkg_specs: Option<HashMap<String, DepPkgSpec>> = None;
    let doc_dir = target_dir.join("doc");
    let mut sorted_features: Vec<&str> = features.to_vec();
    sorted_features.sort_unstable();
    let expected_stamp = format!(
        "default_features={default_features}\nfeatures={}\n",
        sorted_features.join(",")
    );
    while let Some(crate_name) = queue.pop_front() {
        if out.len() >= MAX_DEP_CRATES {
            warnings.push(format!(
                "dependency discovery cap ({MAX_DEP_CRATES}) reached before `{crate_name}`"
            ));
            break;
        }
        let crate_key = sanitize_crate_key(&crate_name);
        if is_stdlib_crate(&crate_key) {
            continue;
        }
        let json_path = doc_dir.join(format!("{crate_key}.json"));
        let stamp_path = doc_dir.join(format!("{crate_key}.json.features"));
        let cached_ok = json_path.is_file()
            && match std::fs::read_to_string(&stamp_path) {
                Ok(stamp) => stamp == expected_stamp,
                // Allow pre-staged dep JSONs without a sidecar only for default features.
                Err(_) => default_features && features.is_empty(),
            };
        let raw_json = if cached_ok {
            match std::fs::read_to_string(&json_path) {
                Ok(s) => s,
                Err(e) => {
                    warnings.push(format!(
                        "failed to read cached rustdoc JSON `{}` for `{crate_key}`: {e}",
                        json_path.display()
                    ));
                    continue;
                }
            }
        } else {
            if pkg_specs.is_none() {
                pkg_specs = Some(cargo_metadata_crate_specs(
                    manifest_path,
                    default_features,
                    features,
                )?);
            }
            let dep_pkg = pkg_specs
                .as_ref()
                .and_then(|m| m.get(&crate_key).or_else(|| m.get(&crate_name)))
                .cloned();
            let Some(dep_pkg) = dep_pkg else {
                warnings.push(format!(
                    "dependency `{crate_name}` (`{crate_key}`) not found in cargo metadata for `{}`",
                    manifest_path.display()
                ));
                continue;
            };
            let mut cmd = Command::new("cargo");
            cmd.args(["+nightly", "rustdoc", "--offline", "--manifest-path"])
                .arg(manifest_path)
                .arg("--target-dir")
                .arg(target_dir)
                .args(["-p", &dep_pkg.spec]);
            if dep_pkg.is_workspace_member {
                let resolved_refs: Vec<&str> = dep_pkg
                    .resolved_features
                    .iter()
                    .map(String::as_str)
                    .collect();
                validate_cargo_features(&resolved_refs)?;
                cmd.arg("--no-default-features");
                if !resolved_refs.is_empty() {
                    cmd.arg("--features").arg(resolved_refs.join(","));
                }
            }
            let cmd_out = cmd
                .args(["--lib", "--", "-Z", "unstable-options", "--output-format", "json"])
                .output()
                .map_err(|e| RustBindError {
                    message: format!(
                        "failed to run cargo +nightly rustdoc for `{}`: {e}",
                        dep_pkg.spec
                    ),
                })?;
            if !cmd_out.status.success() {
                let stderr = String::from_utf8_lossy(&cmd_out.stderr);
                let excerpt: String = stderr.trim().chars().take(400).collect();
                warnings.push(format!(
                    "cargo +nightly rustdoc --offline -p `{}` failed ({}): {excerpt}",
                    dep_pkg.spec, cmd_out.status
                ));
                continue;
            }
            let s = match std::fs::read_to_string(&json_path) {
                Ok(s) => s,
                Err(e) => {
                    warnings.push(format!(
                        "cargo +nightly rustdoc -p `{}` succeeded but `{}` unreadable: {e}",
                        dep_pkg.spec,
                        json_path.display()
                    ));
                    continue;
                }
            };
            if let Err(e) = std::fs::write(&stamp_path, &expected_stamp) {
                warnings.push(format!(
                    "failed to write feature stamp `{}`: {e}",
                    stamp_path.display()
                ));
            }
            s
        };
        let dep_doc = match parse_crate_doc(&crate_key, &raw_json) {
            Ok(d) => d,
            Err(e) => {
                warnings.push(format!(
                    "failed to parse dependency rustdoc JSON for `{crate_key}`: {}",
                    e.message
                ));
                continue;
            }
        };
        for next_dep in referenced_external_reexport_crates(&dep_doc) {
            if visited.insert(sanitize_crate_key(&next_dep)) {
                queue.push_back(next_dep);
            }
        }
        out.insert(crate_key, raw_json);
    }
    Ok(DepDiscovery { jsons: out, warnings })
}

fn referenced_external_reexport_crates(doc: &CrateDoc) -> BTreeSet<String> {
    let mut deps = BTreeSet::new();
    collect_trait_ext_dep_crates(doc, &mut deps);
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
                let mut cur_tid = use_obj.get("id").and_then(Json::as_id);
                let mut seen_hops = BTreeSet::new();
                while let Some(tid) = cur_tid {
                    if !seen_hops.insert(tid.clone()) {
                        break;
                    }
                    if let Some(target) = doc.index.get(&tid) {
                        if is_doc_hidden(target) {
                            break;
                        }
                        if target.get("inner").and_then(|i| i.get("module")).is_some() {
                            if visited.insert(tid.clone()) {
                                queue.push_back(tid);
                            }
                            break;
                        }
                        if let Some(next_use) = target.get("inner").and_then(|i| i.get("use")) {
                            cur_tid = next_use.get("id").and_then(Json::as_id);
                            continue;
                        }
                        break;
                    }
                    if let Some(cid) = pmap.get(&tid).and_then(|p| p.get("crate_id")).and_then(Json::as_id) {
                        if let Some(cname) = doc.external_crates.get(&cid) {
                            if !is_stdlib_crate(cname) {
                                deps.insert(cname.clone());
                            }
                        }
                    }
                    break;
                }
            } else if child.get("inner").and_then(|i| i.get("module")).is_some()
                && visited.insert(id.clone())
            {
                queue.push_back(id);
            } else if let Some(s) = child.get("inner").and_then(|i| i.get("struct")) {
                mono_ext::collect_eq_hash_default_ext_crates(doc, s, &mut deps);
            }
        }
    }
    deps
}

#[derive(Clone)]
struct DepPkgSpec {
    spec: String,
    is_workspace_member: bool,
    resolved_features: Vec<String>,
}

fn cargo_metadata_crate_specs(
    manifest_path: &Path,
    default_features: bool,
    features: &[&str],
) -> Result<HashMap<String, DepPkgSpec>, RustBindError> {
    let mut cmd = Command::new("cargo");
    cmd.args(["metadata", "--offline", "--format-version", "1", "--manifest-path"])
        .arg(manifest_path);
    if !default_features {
        cmd.arg("--no-default-features");
    }
    if !features.is_empty() {
        cmd.arg("--features").arg(features.join(","));
    }
    let output = cmd.output().map_err(|e| RustBindError {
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
    let ws_members: BTreeSet<String> = meta
        .get("workspace_members")
        .and_then(Json::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Json::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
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
    // Prefer versions and active features resolved by the root package's dependency graph.
    let mut out = HashMap::new();
    let mut node_features: HashMap<&str, Vec<String>> = HashMap::new();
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
            let feats = node
                .get("features")
                .and_then(Json::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Json::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            node_deps.insert(nid, deps);
            node_features.insert(nid, feats);
        }
        let mut q = VecDeque::new();
        let mut seen = BTreeSet::new();
        q.push_back(root_pkg);
        seen.insert(root_pkg);
        while let Some(nid) = q.pop_front() {
            if let (Some(k), Some(spec)) = (lib_names_by_id.get(nid), specs_by_id.get(nid)) {
                let resolved_features = node_features.get(nid).cloned().unwrap_or_default();
                let is_workspace_member = ws_members.contains(nid);
                out.entry(k.clone()).or_insert_with(|| DepPkgSpec {
                    spec: spec.clone(),
                    is_workspace_member,
                    resolved_features,
                });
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
            let is_workspace_member = ws_members.contains(&pid);
            let resolved_features = node_features.get(pid.as_str()).cloned().unwrap_or_default();
            out.entry(k).or_insert_with(|| DepPkgSpec {
                spec: spec.clone(),
                is_workspace_member,
                resolved_features,
            });
        }
    }
    Ok(out)
}

/// Parses a `rustdoc` JSON payload and produces a complete Slime package + Rust shim.
pub fn bind_rust_crate_from_json(
    json_str: &str,
    options: &RustBindOptions,
) -> Result<RustBoundCrate, RustBindError> {
    bind_rust_crate_from_json_with_features(json_str, options, &[])
}

/// Like [`bind_rust_crate_from_json`], enabling explicit Cargo features on the target crate
/// in the generated shim `Cargo.toml` without changing [`RustBindOptions`].
pub fn bind_rust_crate_from_json_with_features(
    json_str: &str,
    options: &RustBindOptions,
    features: &[&str],
) -> Result<RustBoundCrate, RustBindError> {
    validate_cargo_features(features)?;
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
        item_rust_paths: BTreeMap::new(),
        mono_structs: Vec::new(),
        mono_active: None,
        map_set_mono_structs: Vec::new(),
        map_set_active: None,
        used_ext_deps: BTreeMap::new(),
        ext_handle_items: Vec::new(),
        struct_layouts: BTreeMap::new(),
        enum_layouts: BTreeMap::new(),
        used_free_helpers: BTreeSet::new(),
        used_slime_names: BTreeSet::new(),
        used_c_syms: BTreeSet::new(),
        emitted_trait_impls: BTreeSet::new(),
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
            wrapped_trait_methods: 0,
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

    // Pass 1.5: resolve field/variant layouts once all local and re-exported type keys are registered.
    for entry in &top_items {
        if let Some(item) = crates
            .get(entry.key.crate_idx)
            .and_then(|d| d.index.get(&entry.key.id))
        {
            ctx.populate_type_layout(&entry.key, item);
        }
    }

    // Pass 1.8: register concrete monomorphizations of array-backed generic structs and
    // dependency handle types referenced directly by concrete primitive trait impls.
    ctx.discover_mono_structs(&top_items);
    ctx.discover_map_set_mono_structs(&top_items);
    ctx.discover_ext_dep_handles(&top_items);

    // Pass 2: emit structs, enums, traits, methods, free functions.
    for entry in &top_items {
        if let Some(item) = crates
            .get(entry.key.crate_idx)
            .and_then(|d| d.index.get(&entry.key.id))
        {
            ctx.process_item(&entry.key, item, &entry.mod_path, &entry.export_name);
        }
    }
    ctx.emit_mono_structs();
    ctx.emit_map_set_mono_structs();
    ctx.emit_ext_dep_handles();

    // Emit shared owned-buffer free helpers only when actually referenced by String/Vec returns.
    let prefix = sanitize_ident(&ctx.report.crate_name);
    let helpers: Vec<FreeHelper> = ctx.used_free_helpers.iter().cloned().collect();
    for helper in helpers {
        let sym = helper.symbol(&prefix);
        ctx.emitted_fns
            .push(format!("extern \"c\" fn {sym}(ptr: MutPtr<u8>, len: usize)\n"));
        match helper {
            FreeHelper::Bytes => {
                ctx.emitted_shims.push(format!(
                    "#[no_mangle] pub extern \"C\" fn {sym}(ptr: *mut u8, len: usize) {{\n    if ptr.is_null() || len == 0 {{ return; }}\n    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {{ drop(Box::from_raw(core::ptr::slice_from_raw_parts_mut(ptr, len))); }}));\n}}"
                ));
            }
            FreeHelper::Vec(ty) => {
                ctx.emitted_shims.push(format!(
                    "#[no_mangle] pub extern \"C\" fn {sym}(ptr: *mut u8, len: usize) {{\n    if ptr.is_null() || len == 0 || (ptr as usize) % core::mem::align_of::<{ty}>() != 0 {{ return; }}\n    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {{ drop(Box::from_raw(core::ptr::slice_from_raw_parts_mut(ptr as *mut {ty}, len))); }}));\n}}"
                ));
            }
        }
        ctx.audit_symbols.push(AuditSymbol {
            name: sym,
            params: vec![
                AuditParam {
                    name: "ptr".to_owned(),
                    ty: "MutPtr<u8>".to_owned(),
                    pointer_kind: Some(PointerKind::MutPtr),
                },
                AuditParam {
                    name: "len".to_owned(),
                    ty: "usize".to_owned(),
                    pointer_kind: None,
                },
            ],
            ret_ty: "()".to_owned(),
            ret_pointer_kind: None,
            raw_ptr_count: 1,
            has_mut_ptr: true,
            has_callback: false,
            capability: Some("RustFfi".to_owned()),
            fidelity: AuditFidelity::BoundaryTainted,
            reason: "frees owned Rust buffer returned by generated shim".to_owned(),
        });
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
    let dep_line = format_cargo_dep_line(
        &rust_dep_ident,
        &cargo_pkg,
        &ctx.report.crate_version,
        options.default_features,
        features,
    );
    let mut dep_lines = vec![dep_line];
    for (dep_ident, (dep_pkg, dep_ver)) in &ctx.used_ext_deps {
        if dep_ident != &rust_dep_ident {
            dep_lines.push(format_cargo_dep_line(dep_ident, dep_pkg, dep_ver, true, &[]));
        }
    }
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
         {}\n\
         \n\
         [package.metadata.slime_bridge]\n\
         abi_version = {SLIME_ABI_VERSION}\n\
         max_workers = {}\n\
         max_queue = {}\n",
        dep_lines.join("\n"),
        options.max_workers,
        options.max_queue
    );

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
        "//! zero-copy slice validation, cancellation, and a non-blocking waker executor."
    );
    let _ = writeln!(out, "#![allow(non_camel_case_types, non_snake_case, dead_code, unreachable_patterns)]");
    let _ = writeln!(out);
    let _ = writeln!(out, "use core::future::Future;");
    let _ = writeln!(out, "use core::pin::Pin;");
    let _ = writeln!(out, "use core::task::{{Context, Poll, RawWaker, RawWakerVTable, Waker}};");
    let _ = writeln!(out, "use std::collections::VecDeque;");
    let _ = writeln!(out, "use std::mem::ManuallyDrop;");
    let _ = writeln!(out, "use std::panic::{{catch_unwind, AssertUnwindSafe}};");
    let _ = writeln!(out, "use std::sync::atomic::{{AtomicU8, AtomicU32, AtomicU64, Ordering}};");
    let _ = writeln!(out, "use std::sync::{{Arc, Condvar, Mutex, OnceLock}};");
    let _ = writeln!(out, "use std::thread;");
    let _ = writeln!(out);
    let _ = writeln!(out, "pub const SLIME_ABI_VERSION: u32 = {SLIME_ABI_VERSION};");
    let _ = writeln!(out, "pub const SLIME_ABI_OK: i32 = 0;");
    let _ = writeln!(out, "pub const SLIME_ABI_ERR_INVALID_ARG: i32 = 1;");
    let _ = writeln!(out, "pub const SLIME_ABI_ERR_NULL_PTR: i32 = 2;");
    let _ = writeln!(out, "pub const SLIME_ABI_ERR_INVALID_ALIGN: i32 = 3;");
    let _ = writeln!(out, "pub const SLIME_ABI_ERR_OVERFLOW: i32 = 4;");
    let _ = writeln!(out, "pub const SLIME_ABI_ERR_BUFFER_TOO_SMALL: i32 = 5;");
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
    let _ = writeln!(
        out,
        "/// S04-compatible parked-task wake notification `(hook_ctx, task_id)`."
    );
    let _ = writeln!(
        out,
        "pub type SlimeWakeFn = Option<extern \"C\" fn(*mut core::ffi::c_void, u64)>;"
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "static WAKE_HOOK: Mutex<(SlimeWakeFn, usize)> = Mutex::new((None, 0));");
    let _ = writeln!(out, "static NEXT_TASK_ID: AtomicU64 = AtomicU64::new(1);");
    let _ = writeln!(
        out,
        "#[no_mangle] pub extern \"C\" fn slime_{prefix}_set_wake_hook(on_wake: SlimeWakeFn, hook_ctx: *mut core::ffi::c_void) {{"
    );
    let _ = writeln!(
        out,
        "    *WAKE_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = (on_wake, hook_ctx as usize);"
    );
    let _ = writeln!(out, "}}");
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
    let _ = writeln!(out, "const TASK_QUEUED: u8 = 1;");
    let _ = writeln!(out, "const TASK_POLLING: u8 = 2;");
    let _ = writeln!(out, "const TASK_NOTIFIED: u8 = 4;");
    let _ = writeln!(out, "const TASK_DONE: u8 = 8;");
    let _ = writeln!(out);
    let _ = writeln!(out, "struct AsyncTask {{");
    let _ = writeln!(out, "    state: AtomicU8,");
    let _ = writeln!(out, "    task_id: u64,");
    let _ = writeln!(out, "    cancel_addr: usize,");
    let _ = writeln!(out, "    on_done: SlimeCompletionFn,");
    let _ = writeln!(out, "    on_wake: SlimeWakeFn,");
    let _ = writeln!(out, "    user_data: usize,");
    let _ = writeln!(out, "    fut: Mutex<Option<Pin<Box<dyn Future<Output = Vec<u8>> + Send + 'static>>>>,");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "enum BridgeJob {{ Closure(Box<dyn FnOnce() + Send + 'static>), Task(Arc<AsyncTask>) }}"
    );
    let _ = writeln!(out, "struct BridgeState {{ q: VecDeque<BridgeJob>, reserved: usize, closed: bool }}");
    let _ = writeln!(
        out,
        "fn scheduler() -> &'static Arc<(Mutex<BridgeState>, Condvar)> {{"
    );
    let _ = writeln!(out, "    static POOL: OnceLock<Arc<(Mutex<BridgeState>, Condvar)>> = OnceLock::new();");
    let _ = writeln!(out, "    POOL.get_or_init(|| {{");
    let _ = writeln!(
        out,
        "        let pair = Arc::new((Mutex::new(BridgeState {{ q: VecDeque::with_capacity({max_queue}.min(64)), reserved: 0, closed: false }}), Condvar::new()));"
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
    let _ = writeln!(out, "                match job {{");
    let _ = writeln!(out, "                    BridgeJob::Closure(f) => {{ let _ = catch_unwind(AssertUnwindSafe(f)); }}");
    let _ = writeln!(out, "                    BridgeJob::Task(t) => run_async_task(t),");
    let _ = writeln!(out, "                }}");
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
        "    if g.closed || g.q.len() + g.reserved >= {max_queue} {{ return Err(SLIME_ABI_ERR_OOM); }}"
    );
    let _ = writeln!(out, "    g.q.push_back(BridgeJob::Closure(Box::new(job)));");
    let _ = writeln!(out, "    drop(g);");
    let _ = writeln!(out, "    cv.notify_one();");
    let _ = writeln!(out, "    Ok(())");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
    let _ = writeln!(out, "fn is_cancelled(cancel_addr: usize) -> bool {{");
    let _ = writeln!(
        out,
        "    cancel_addr != 0 && unsafe {{ (*(cancel_addr as *const SlimeCancelToken)).cancelled.load(Ordering::Acquire) != 0 }}"
    );
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "fn enqueue_ready_task(task: Arc<AsyncTask>) {{");
    let _ = writeln!(out, "    let (lock, cv) = &**scheduler();");
    let _ = writeln!(out, "    let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());");
    let _ = writeln!(out, "    if g.closed {{ return; }}");
    let _ = writeln!(out, "    g.q.push_back(BridgeJob::Task(task));");
    let _ = writeln!(out, "    drop(g);");
    let _ = writeln!(out, "    cv.notify_one();");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "fn notify_wake_hook(task: &AsyncTask) {{");
    let _ = writeln!(out, "    if let Some(wake) = task.on_wake {{");
    let _ = writeln!(
        out,
        "        let _ = catch_unwind(AssertUnwindSafe(|| wake(task.user_data as *mut core::ffi::c_void, task.task_id)));"
    );
    let _ = writeln!(out, "        return;");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "    let (hook, ctx) = *WAKE_HOOK.lock().unwrap_or_else(|e| e.into_inner());");
    let _ = writeln!(out, "    if let Some(wake) = hook {{");
    let _ = writeln!(
        out,
        "        let _ = catch_unwind(AssertUnwindSafe(|| wake(ctx as *mut core::ffi::c_void, task.task_id)));"
    );
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "fn wake_async_task(task: &Arc<AsyncTask>) {{");
    let _ = writeln!(out, "    loop {{");
    let _ = writeln!(out, "        let cur = task.state.load(Ordering::Acquire);");
    let _ = writeln!(out, "        if cur & TASK_DONE != 0 {{ return; }}");
    let _ = writeln!(out, "        if cur & TASK_POLLING != 0 {{");
    let _ = writeln!(
        out,
        "            if task.state.compare_exchange_weak(cur, cur | TASK_NOTIFIED, Ordering::AcqRel, Ordering::Acquire).is_ok() {{ return; }}"
    );
    let _ = writeln!(out, "            continue;");
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "        if cur & TASK_QUEUED != 0 {{ return; }}");
    let _ = writeln!(
        out,
        "        if task.state.compare_exchange_weak(cur, cur | TASK_QUEUED, Ordering::AcqRel, Ordering::Acquire).is_ok() {{"
    );
    let _ = writeln!(out, "            notify_wake_hook(task);");
    let _ = writeln!(out, "            enqueue_ready_task(Arc::clone(task));");
    let _ = writeln!(out, "            return;");
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "unsafe fn clone_task_waker(p: *const ()) -> RawWaker {{ Arc::increment_strong_count(p as *const AsyncTask); RawWaker::new(p, &TASK_WAKER_VTABLE) }}");
    let _ = writeln!(out, "unsafe fn wake_task_by_val(p: *const ()) {{ let t = Arc::from_raw(p as *const AsyncTask); wake_async_task(&t); }}");
    let _ = writeln!(out, "unsafe fn wake_task_by_ref(p: *const ()) {{ let t = ManuallyDrop::new(Arc::from_raw(p as *const AsyncTask)); wake_async_task(&t); }}");
    let _ = writeln!(out, "unsafe fn drop_task_waker(p: *const ()) {{ drop(Arc::from_raw(p as *const AsyncTask)); }}");
    let _ = writeln!(
        out,
        "static TASK_WAKER_VTABLE: RawWakerVTable = RawWakerVTable::new(clone_task_waker, wake_task_by_val, wake_task_by_ref, drop_task_waker);"
    );
    let _ = writeln!(out, "fn finish_async_task(task: &Arc<AsyncTask>, status: i32, bytes: &[u8]) {{");
    let _ = writeln!(out, "    let prev = task.state.fetch_or(TASK_DONE, Ordering::AcqRel);");
    let _ = writeln!(
        out,
        "    task.state.fetch_and(!(TASK_POLLING | TASK_QUEUED | TASK_NOTIFIED), Ordering::AcqRel);"
    );
    let _ = writeln!(out, "    if prev & TASK_DONE != 0 {{ return; }}");
    let _ = writeln!(out, "    *task.fut.lock().unwrap_or_else(|e| e.into_inner()) = None;");
    let _ = writeln!(out, "    let ptr = if bytes.is_empty() {{ core::ptr::null() }} else {{ bytes.as_ptr() }};");
    let _ = writeln!(out, "    if let Some(cb) = task.on_done {{");
    let _ = writeln!(
        out,
        "        let _ = catch_unwind(AssertUnwindSafe(|| cb(task.user_data as *mut core::ffi::c_void, status, ptr, bytes.len())));"
    );
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "fn run_async_task(task: Arc<AsyncTask>) {{");
    let _ = writeln!(out, "    loop {{");
    let _ = writeln!(out, "        let cur = task.state.load(Ordering::Acquire);");
    let _ = writeln!(out, "        if cur & TASK_DONE != 0 {{ return; }}");
    let _ = writeln!(out, "        let next = (cur & !(TASK_QUEUED | TASK_NOTIFIED)) | TASK_POLLING;");
    let _ = writeln!(
        out,
        "        if task.state.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire).is_ok() {{ break; }}"
    );
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "    if is_cancelled(task.cancel_addr) {{ finish_async_task(&task, SLIME_ABI_ERR_CANCELLED, &[]); return; }}");
    let _ = writeln!(out, "    let raw_w = Arc::into_raw(Arc::clone(&task)) as *const ();");
    let _ = writeln!(out, "    let waker = unsafe {{ Waker::from_raw(RawWaker::new(raw_w, &TASK_WAKER_VTABLE)) }};");
    let _ = writeln!(out, "    let mut cx = Context::from_waker(&waker);");
    let _ = writeln!(out, "    let poll_res = {{");
    let _ = writeln!(out, "        let mut g = task.fut.lock().unwrap_or_else(|e| e.into_inner());");
    let _ = writeln!(out, "        let Some(fut) = g.as_mut() else {{ drop(g); task.state.fetch_and(!TASK_POLLING, Ordering::AcqRel); return; }};");
    let _ = writeln!(out, "        catch_unwind(AssertUnwindSafe(|| fut.as_mut().poll(&mut cx)))");
    let _ = writeln!(out, "    }};");
    let _ = writeln!(out, "    match poll_res {{");
    let _ = writeln!(out, "        Ok(Poll::Ready(bytes)) => finish_async_task(&task, SLIME_ABI_OK, &bytes),");
    let _ = writeln!(out, "        Err(_) => finish_async_task(&task, SLIME_ABI_ERR_PANIC, &[]),");
    let _ = writeln!(out, "        Ok(Poll::Pending) => {{");
    let _ = writeln!(out, "            if is_cancelled(task.cancel_addr) {{ finish_async_task(&task, SLIME_ABI_ERR_CANCELLED, &[]); return; }}");
    let _ = writeln!(out, "            let mut cur = task.state.load(Ordering::Acquire);");
    let _ = writeln!(out, "            loop {{");
    let _ = writeln!(out, "                if cur & TASK_DONE != 0 {{ return; }}");
    let _ = writeln!(out, "                if cur & TASK_NOTIFIED != 0 {{");
    let _ = writeln!(out, "                    let next = (cur & !(TASK_POLLING | TASK_NOTIFIED)) | TASK_QUEUED;");
    let _ = writeln!(out, "                    if task.state.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire).is_ok() {{");
    let _ = writeln!(out, "                        notify_wake_hook(&task);");
    let _ = writeln!(out, "                        enqueue_ready_task(Arc::clone(&task));");
    let _ = writeln!(out, "                        return;");
    let _ = writeln!(out, "                    }}");
    let _ = writeln!(out, "                }} else {{");
    let _ = writeln!(out, "                    let next = cur & !TASK_POLLING;");
    let _ = writeln!(out, "                    if task.state.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire).is_ok() {{ return; }}");
    let _ = writeln!(out, "                }}");
    let _ = writeln!(out, "                cur = task.state.load(Ordering::Acquire);");
    let _ = writeln!(out, "            }}");
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "struct SlotReservation(bool);");
    let _ = writeln!(out, "impl Drop for SlotReservation {{");
    let _ = writeln!(out, "    fn drop(&mut self) {{");
    let _ = writeln!(out, "        if self.0 {{");
    let _ = writeln!(out, "            let (lock, _) = &**scheduler();");
    let _ = writeln!(out, "            let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());");
    let _ = writeln!(out, "            g.reserved = g.reserved.saturating_sub(1);");
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "fn reserve_async_slot(cancel_addr: usize) -> Result<SlotReservation, i32> {{");
    let _ = writeln!(out, "    if is_cancelled(cancel_addr) {{ return Err(SLIME_ABI_ERR_CANCELLED); }}");
    let _ = writeln!(out, "    let (lock, _) = &**scheduler();");
    let _ = writeln!(out, "    let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());");
    let _ = writeln!(out, "    if g.closed || g.q.len() + g.reserved >= {max_queue} {{ return Err(SLIME_ABI_ERR_OOM); }}");
    let _ = writeln!(out, "    g.reserved += 1;");
    let _ = writeln!(out, "    Ok(SlotReservation(true))");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "impl SlotReservation {{");
    let _ = writeln!(out, "    fn commit<F>(mut self, fut: F, task_id: u64, cancel_addr: usize, on_done: SlimeCompletionFn, on_wake: SlimeWakeFn, user_data: *mut core::ffi::c_void)");
    let _ = writeln!(out, "    where F: Future<Output = Vec<u8>> + Send + 'static {{");
    let _ = writeln!(out, "        let task = Arc::new(AsyncTask {{");
    let _ = writeln!(out, "            state: AtomicU8::new(TASK_QUEUED),");
    let _ = writeln!(out, "            task_id, cancel_addr, on_done, on_wake, user_data: user_data as usize,");
    let _ = writeln!(out, "            fut: Mutex::new(Some(Box::pin(fut))),");
    let _ = writeln!(out, "        }});");
    let _ = writeln!(out, "        let (lock, cv) = &**scheduler();");
    let _ = writeln!(out, "        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());");
    let _ = writeln!(out, "        g.reserved = g.reserved.saturating_sub(1);");
    let _ = writeln!(out, "        self.0 = false;");
    let _ = writeln!(out, "        g.q.push_back(BridgeJob::Task(task));");
    let _ = writeln!(out, "        drop(g);");
    let _ = writeln!(out, "        cv.notify_one();");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "}}");
    let _ = writeln!(
        out,
        "/// Parks pending futures on the heap without holding any OS worker thread (zero starvation)."
    );
    let _ = writeln!(
        out,
        "pub fn spawn_async_task_with_wake<F>(fut: F, task_id: u64, cancel: Option<*const SlimeCancelToken>, on_done: SlimeCompletionFn, on_wake: SlimeWakeFn, user_data: *mut core::ffi::c_void) -> Result<(), i32>"
    );
    let _ = writeln!(out, "where F: Future<Output = Vec<u8>> + Send + 'static {{");
    let _ = writeln!(out, "    let cancel_addr = cancel.map_or(0, |p| p as usize);");
    let _ = writeln!(out, "    let slot = reserve_async_slot(cancel_addr)?;");
    let _ = writeln!(out, "    slot.commit(fut, task_id, cancel_addr, on_done, on_wake, user_data);");
    let _ = writeln!(out, "    Ok(())");
    let _ = writeln!(out, "}}");
    let _ = writeln!(
        out,
        "pub fn spawn_async_task<F>(fut: F, cancel: Option<*const SlimeCancelToken>, on_done: SlimeCompletionFn, user_data: *mut core::ffi::c_void) -> Result<(), i32>"
    );
    let _ = writeln!(out, "where F: Future<Output = Vec<u8>> + Send + 'static {{");
    let _ = writeln!(out, "    spawn_async_task_with_wake(fut, NEXT_TASK_ID.fetch_add(1, Ordering::Relaxed), cancel, on_done, None, user_data)");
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
    item_rust_paths: BTreeMap<ItemKey, String>,
    mono_structs: Vec<MonoStructSpec>,
    mono_active: Option<MonoContext>,
    map_set_mono_structs: Vec<MapSetMonoSpec>,
    map_set_active: Option<MapSetMonoContext>,
    used_ext_deps: BTreeMap<String, (String, String)>,
    ext_handle_items: Vec<ItemKey>,
    struct_layouts: BTreeMap<ItemKey, StructLayout>,
    enum_layouts: BTreeMap<ItemKey, EnumLayout>,
    used_free_helpers: BTreeSet<FreeHelper>,
    used_slime_names: BTreeSet<String>,
    used_c_syms: BTreeSet<String>,
    emitted_trait_impls: BTreeSet<(ItemKey, &'static str)>,
    emitted_struct_defs: Vec<String>,
    emitted_enum_defs: Vec<String>,
    emitted_trait_defs: Vec<String>,
    emitted_fns: Vec<String>,
    emitted_shims: Vec<String>,
    audit_symbols: Vec<AuditSymbol>,
    report: RustBindReport,
    visited_items: BTreeSet<ItemKey>,
}

const STD_STRING: &[&[&str]] = &[
    &["alloc", "string", "String"],
    &["std", "string", "String"],
];
const STD_VEC: &[&[&str]] = &[
    &["alloc", "vec", "Vec"],
    &["std", "vec", "Vec"],
];
const STD_OPTION: &[&[&str]] = &[
    &["core", "option", "Option"],
    &["std", "option", "Option"],
];
const STD_RESULT: &[&[&str]] = &[
    &["core", "result", "Result"],
    &["std", "result", "Result"],
];
const STD_ITERATOR: &[&[&str]] = &[
    &["core", "iter", "traits", "iterator", "Iterator"],
    &["core", "iter", "Iterator"],
    &["std", "iter", "traits", "iterator", "Iterator"],
    &["std", "iter", "Iterator"],
];
const STD_FUTURE: &[&[&str]] = &[
    &["core", "future", "future", "Future"],
    &["core", "future", "Future"],
    &["std", "future", "future", "Future"],
    &["std", "future", "Future"],
];
const STD_DROP: &[&[&str]] = &[
    &["core", "ops", "drop", "Drop"],
    &["core", "ops", "Drop"],
    &["std", "ops", "drop", "Drop"],
    &["std", "ops", "Drop"],
];
const STD_FN_TRAIT: &[&[&str]] = &[
    &["core", "ops", "function", "Fn"],
    &["core", "ops", "function", "FnMut"],
    &["core", "ops", "function", "FnOnce"],
    &["core", "ops", "Fn"],
    &["core", "ops", "FnMut"],
    &["core", "ops", "FnOnce"],
    &["std", "ops", "function", "Fn"],
    &["std", "ops", "function", "FnMut"],
    &["std", "ops", "function", "FnOnce"],
    &["std", "ops", "Fn"],
    &["std", "ops", "FnMut"],
    &["std", "ops", "FnOnce"],
];

fn is_std_item(doc: &CrateDoc, id: &str, canonical_paths: &[&[&str]]) -> bool {
    let Some(pinfo) = doc.paths.as_ref().and_then(|m| m.get(id)) else {
        return false;
    };
    let Some(cid) = pinfo.get("crate_id").and_then(Json::as_id) else {
        return false;
    };
    let Some(ext) = doc.external_crates.get(&cid).map(String::as_str) else {
        return false;
    };
    if !matches!(ext, "core" | "alloc" | "std") {
        return false;
    }
    let Some(raw_segs) = pinfo.get("path").and_then(Json::as_array) else {
        return false;
    };
    let Some(segs) = raw_segs.iter().map(Json::as_str).collect::<Option<Vec<_>>>() else {
        return false;
    };
    segs.first().copied() == Some(ext)
        && canonical_paths.contains(&segs.as_slice())
}

fn is_non_exhaustive(item: &Json) -> bool {
    let Some(attrs) = item.get("attrs").and_then(Json::as_array) else {
        return false;
    };
    attrs.iter().any(|attr| {
        if let Some(s) = attr.as_str().or_else(|| attr.get("other").and_then(Json::as_str)) {
            let trimmed = s.trim();
            return trimmed == "non_exhaustive" || trimmed == "#[non_exhaustive]";
        }
        attr.get("non_exhaustive").is_some()
    })
}

fn enum_skip_reason(item: &Json, e: &Json) -> Option<&'static str> {
    if e.get("has_stripped_variants")
        .and_then(Json::as_bool)
        .unwrap_or(false)
    {
        return Some(
            "enum has stripped (`#[doc(hidden)]`) variants and cannot be matched exhaustively across FFI",
        );
    }
    if is_non_exhaustive(item) {
        return Some(
            "`#[non_exhaustive]` enum is open for future variants and requires explicit binding glue",
        );
    }
    None
}

fn format_cargo_dep_line(
    rust_dep_ident: &str,
    cargo_pkg: &str,
    version: &str,
    default_features: bool,
    features: &[&str],
) -> String {
    let renamed = cargo_pkg.replace('-', "_") != rust_dep_ident;
    if !renamed && default_features && features.is_empty() {
        return format!("{cargo_pkg} = \"={version}\"");
    }
    let lhs = if renamed { rust_dep_ident } else { cargo_pkg };
    let mut parts = Vec::new();
    if renamed {
        parts.push(format!("package = \"{cargo_pkg}\""));
    }
    parts.push(format!("version = \"={version}\""));
    if !default_features {
        parts.push("default-features = false".to_owned());
    }
    if !features.is_empty() {
        let flist = features
            .iter()
            .map(|f| format!("\"{f}\""))
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!("features = [{flist}]"));
    }
    format!("{lhs} = {{ {} }}", parts.join(", "))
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
        let prefix = sanitize_ident(&self.crate_name);
        if let Some(s) = inner.get("struct") {
            if has_any_non_synthetic_generic_params(s.get("generics"))
                || is_unsized_struct(index, s)
            {
                return;
            }
            let slime_name = self.alloc_slime_name(key, mod_path, export_name);
            let rust_path = rust_item_path(&prefix, mod_path, None, export_name);
            self.item_rust_paths.insert(key.clone(), rust_path);
            if self.struct_is_copy_value(key.crate_idx, item, s) {
                self.value_struct_ids.insert(key.clone());
                self.value_structs.insert(slime_name);
            } else {
                self.handle_ids.insert(key.clone());
                self.handles.insert(slime_name);
            }
        } else if let Some(e) = inner.get("enum") {
            if !has_any_non_synthetic_generic_params(e.get("generics"))
                && enum_skip_reason(item, e).is_none()
            {
                let slime_name = self.alloc_slime_name(key, mod_path, export_name);
                let rust_path = rust_item_path(&prefix, mod_path, None, export_name);
                self.item_rust_paths.insert(key.clone(), rust_path);
                self.enum_ids.insert(key.clone());
                self.enums.insert(slime_name);
            }
        } else if inner.get("trait").is_some() {
            let rust_path = rust_item_path(&prefix, mod_path, None, export_name);
            self.item_rust_paths.entry(key.clone()).or_insert(rust_path);
        }
    }

    fn populate_type_layout(&mut self, key: &ItemKey, item: &Json) {
        let Some(inner) = item.get("inner") else {
            return;
        };
        let index = &self.crates[key.crate_idx].index;
        if self.value_struct_ids.contains(key) {
            let Some(s) = inner.get("struct") else { return };
            let Some(kind) = s.get("kind") else { return };
            let layout = if let Some(fields) = kind
                .get("plain")
                .and_then(|p| p.get("fields"))
                .and_then(Json::as_array)
            {
                let mut out = Vec::with_capacity(fields.len());
                for fid in fields {
                    let Some(fi) = fid.as_id().and_then(|id| index.get(&id)) else { return };
                    let fname = fi.get("name").and_then(Json::as_str).unwrap_or("field");
                    let Some(ty) = fi
                        .get("inner")
                        .and_then(|i| i.get("struct_field"))
                        .and_then(|ty| self.map_type_dry(key.crate_idx, ty))
                    else {
                        return;
                    };
                    out.push(StructFieldSpec {
                        rust_name: rust_ident(fname),
                        ty,
                    });
                }
                StructLayout::Plain(out)
            } else if let Some(fields) = kind.get("tuple").and_then(Json::as_array) {
                let mut out = Vec::with_capacity(fields.len());
                for (idx, fid) in fields.iter().enumerate() {
                    let Some(fi) = fid.as_id().and_then(|id| index.get(&id)) else { return };
                    let Some(ty) = fi
                        .get("inner")
                        .and_then(|i| i.get("struct_field"))
                        .and_then(|ty| self.map_type_dry(key.crate_idx, ty))
                    else {
                        return;
                    };
                    out.push(StructFieldSpec {
                        rust_name: idx.to_string(),
                        ty,
                    });
                }
                StructLayout::Tuple(out)
            } else if kind.get("unit").is_some() {
                StructLayout::Unit
            } else {
                return;
            };
            self.struct_layouts.insert(key.clone(), layout);
        } else if self.enum_ids.contains(key) {
            let Some(e) = inner.get("enum") else { return };
            let Some(variants) = e.get("variants").and_then(Json::as_array) else { return };
            let mut out = Vec::with_capacity(variants.len());
            let mut is_unit_only = true;
            for vid in variants {
                let Some(vi) = vid.as_id().and_then(|id| index.get(&id)) else { return };
                if is_doc_hidden(vi) {
                    return;
                }
                let vname = vi.get("name").and_then(Json::as_str).unwrap_or("Variant");
                let Some(vinner) = vi.get("inner").and_then(|i| i.get("variant")) else { return };
                let kind = vinner.get("kind");
                if kind.and_then(|k| k.get("plain")).is_some()
                    || kind.and_then(Json::as_str) == Some("plain")
                {
                    out.push(EnumVariantSpec {
                        rust_name: rust_ident(vname),
                        fields: Vec::new(),
                        is_struct: false,
                        field_names: Vec::new(),
                    });
                } else if let Some(fields) = kind.and_then(|k| k.get("tuple")).and_then(Json::as_array) {
                    let mut payload = Vec::with_capacity(fields.len());
                    for fid in fields {
                        let Some(mapped) = fid
                            .as_id()
                            .and_then(|id| index.get(&id))
                            .and_then(|fi| fi.get("inner"))
                            .and_then(|i| i.get("struct_field"))
                            .and_then(|ty| self.map_type_dry(key.crate_idx, ty))
                        else {
                            return;
                        };
                        if !is_enum_variant_payload_storable(&mapped) {
                            return;
                        }
                        payload.push(mapped);
                    }
                    if !payload.is_empty() {
                        is_unit_only = false;
                    }
                    out.push(EnumVariantSpec {
                        rust_name: rust_ident(vname),
                        fields: payload,
                        is_struct: false,
                        field_names: Vec::new(),
                    });
                } else if let Some(st) = kind.and_then(|k| k.get("struct")) {
                    if st.get("has_stripped_fields").and_then(Json::as_bool).unwrap_or(false) {
                        return;
                    }
                    let Some(fields) = st.get("fields").and_then(Json::as_array) else {
                        return;
                    };
                    let mut payload = Vec::with_capacity(fields.len());
                    let mut field_names = Vec::with_capacity(fields.len());
                    for fid in fields {
                        let Some(fi) = fid.as_id().and_then(|id| index.get(&id)) else {
                            return;
                        };
                        let fname = fi.get("name").and_then(Json::as_str).unwrap_or("field");
                        let Some(mapped) = fi
                            .get("inner")
                            .and_then(|i| i.get("struct_field"))
                            .and_then(|ty| self.map_type_dry(key.crate_idx, ty))
                        else {
                            return;
                        };
                        if !is_enum_variant_payload_storable(&mapped) {
                            return;
                        }
                        payload.push(mapped);
                        field_names.push(rust_ident(fname));
                    }
                    if !payload.is_empty() {
                        is_unit_only = false;
                    }
                    out.push(EnumVariantSpec {
                        rust_name: rust_ident(vname),
                        fields: payload,
                        is_struct: true,
                        field_names,
                    });
                } else {
                    return;
                }
            }
            if !out.is_empty() {
                self.enum_layouts.insert(
                    key.clone(),
                    EnumLayout {
                        variants: out,
                        is_unit_only,
                    },
                );
            }
        }
    }

    fn struct_is_copy_value(&self, crate_idx: usize, item: &Json, s: &Json) -> bool {
        if is_non_exhaustive(item) {
            return false;
        }
        let doc = &self.crates[crate_idx];
        let index = &doc.index;
        if s.get("impls").and_then(Json::as_array).is_some_and(|impls| {
            impls.iter().any(|iid| {
                iid.as_id()
                    .and_then(|id| index.get(&id))
                    .and_then(|it| it.get("inner"))
                    .and_then(|i| i.get("impl"))
                    .and_then(|imp| imp.get("trait"))
                    .and_then(|tr| tr.get("id"))
                    .and_then(Json::as_id)
                    .is_some_and(|tid| is_std_item(doc, &tid, STD_DROP))
            })
        }) {
            return false;
        }
        let Some(kind) = s.get("kind") else {
            return false;
        };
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
                    && !is_doc_hidden(fi)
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
                    && !is_doc_hidden(fi)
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
            self.process_enum(key, item, export_name, e, mod_path);
        } else if let Some(t) = inner.get("trait") {
            self.process_trait(key, export_name, t, mod_path);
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
        } else if inner.get("constant").is_some() {
            self.skip(
                export_name,
                "const",
                R_BIND_EXTERN_TYPE,
                "public const item requires explicit constant export",
            );
        } else if inner.get("static").is_some() {
            self.skip(
                export_name,
                "static",
                R_BIND_EXTERN_TYPE,
                "public static item cannot cross the C ABI without an explicit getter or ownership rule",
            );
        } else if inner.get("type_alias").is_some() {
            self.skip(
                export_name,
                "type_alias",
                R_BIND_EXTERN_TYPE,
                "public type alias requires expansion or an explicit binding rule",
            );
        } else if inner.get("union").is_some() {
            self.skip(
                export_name,
                "union",
                R_BIND_EXTERN_TYPE,
                "Rust union has untagged layout and requires explicit safe accessor glue",
            );
        } else if inner.get("trait_alias").is_some() {
            self.skip(
                export_name,
                "trait_alias",
                R_BIND_TRAIT_FEATURE,
                "trait alias requires callback/vtable adapter bridging across FFI",
            );
        } else if inner.get("extern_crate").is_some() {
            self.skip(
                export_name,
                "extern_crate",
                R_BIND_EXTERN_TYPE,
                "re-exported extern crate requires explicit crate binding",
            );
        } else {
            self.skip(
                export_name,
                "item",
                R_BIND_EXTERN_TYPE,
                "unsupported rustdoc item kind requires explicit binding glue",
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

    fn process_enum(&mut self, key: &ItemKey, item: &Json, name: &str, e: &Json, mod_path: &[String]) {
        if let Some(reason) = enum_skip_reason(item, e) {
            self.skip(name, "enum", R_BIND_EXTERN_TYPE, reason);
            return;
        }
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
            } else if let Some(st) = kind.and_then(|k| k.get("struct")) {
                if st.get("has_stripped_fields").and_then(Json::as_bool).unwrap_or(false) {
                    ok = false;
                    break;
                }
                let Some(fields) = st.get("fields").and_then(Json::as_array) else {
                    ok = false;
                    break;
                };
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

    fn process_trait(&mut self, key: &ItemKey, name: &str, t: &Json, mod_path: &[String]) {
        if t.get("is_unsafe").and_then(Json::as_bool).unwrap_or(false) && !self.options.allow_unsafe {
            let _ = self.emit_safe_scalar_bytes_trait_methods(key, name, t, mod_path);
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
        if has_const_generic_params(t.get("generics")) {
            self.skip(
                name,
                "trait",
                R_BIND_CONST_GENERIC,
                "trait has const generic parameters requiring explicit specialization",
            );
            return;
        }
        if has_lifetime_generic_params(t.get("generics")) {
            self.skip(
                name,
                "trait",
                R_BIND_LIFETIME_RETURN,
                "trait has lifetime parameters that cannot cross the C ABI without explicit erasure",
            );
            return;
        }
        if has_generic_type_params(t.get("generics")) {
            self.skip(
                name,
                "trait",
                R_BIND_GENERIC_TYPE,
                "generic trait requires concrete type arguments before FFI adapter generation",
            );
            return;
        }
        let index = &self.crates[key.crate_idx].index;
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
                    self.skip(
                        &format!("{name}::{mname}"),
                        "trait",
                        R_BIND_TRAIT_FEATURE,
                        "trait associated type requires explicit concrete adapter binding",
                    );
                    return;
                } else if minner.get("assoc_const").is_some() {
                    self.skip(
                        &format!("{name}::{mname}"),
                        "trait",
                        R_BIND_TRAIT_FEATURE,
                        "trait associated constant requires explicit binding",
                    );
                    return;
                } else if let Some(f) = minner.get("function") {
                    let is_unsafe = f
                        .get("header")
                        .and_then(|h| h.get("is_unsafe"))
                        .and_then(Json::as_bool)
                        .unwrap_or(false);
                    if is_unsafe && !self.options.allow_unsafe {
                        self.skip(
                            &format!("{name}::{mname}"),
                            "trait",
                            R_BIND_UNSAFE_ITEM,
                            "trait has unsafe method requiring explicit allow_unsafe opt-in",
                        );
                        return;
                    }
                    if has_hrtb(f.get("generics")) {
                        self.skip(
                            &format!("{name}::{mname}"),
                            "trait",
                            R_BIND_HRTB,
                            "trait method uses higher-ranked trait bounds (for<'a>)",
                        );
                        return;
                    }
                    if has_const_generic_params(f.get("generics")) {
                        self.skip(
                            &format!("{name}::{mname}"),
                            "trait",
                            R_BIND_CONST_GENERIC,
                            "trait method has const generic parameters",
                        );
                        return;
                    }
                    if has_generic_type_params(f.get("generics")) {
                        self.skip(
                            &format!("{name}::{mname}"),
                            "trait",
                            R_BIND_GENERIC_FN,
                            "trait method is generic and not object-safe across FFI",
                        );
                        return;
                    }
                }
            }
        }
        if self.emit_trait_vtable_bridge(key, name, t, mod_path) {
            return;
        }
        let _ = self.emit_primitive_trait_impl_shims(key, name, t, mod_path);
        let _ = self.emit_safe_scalar_bytes_trait_methods(key, name, t, mod_path);
        self.skip(
            name,
            "trait",
            R_BIND_TRAIT_FEATURE,
            "trait requires explicit host callback/vtable adapter across FFI (not auto-wrapped)",
        );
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
                let tid_opt = tr.get("id").and_then(Json::as_id);
                let is_std_iter = tid_opt
                    .as_deref()
                    .is_some_and(|tid| is_std_item(&self.crates[crate_idx], tid, STD_ITERATOR));
                if is_std_iter {
                    self.emit_iterator_wrapper(crate_idx, owner, imp, mod_path);
                    continue;
                }
                if let Some(tid) = tid_opt.as_deref() {
                    let tr_json = imp.get("trait").unwrap_or(&Json::Null);
                    if self.emit_std_trait_impl_shim(crate_idx, owner, imp, tid, tr_json, mod_path) {
                        continue;
                    }
                    if self.emit_concrete_trait_impl_shims(crate_idx, owner, imp, tid, tr_json, mod_path) {
                        continue;
                    }
                }
                self.skip(
                    &format!("{} as {path}", owner.export_name),
                    "trait_impl",
                    R_BIND_TRAIT_FEATURE,
                    format!("trait impl `{path}` requires explicit trait adapter bridging"),
                );
                continue;
            }
            if has_any_non_synthetic_generic_params(imp.get("generics")) {
                self.skip(
                    &format!("{}::<...>", owner.export_name),
                    "generic_impl",
                    R_BIND_GENERIC_TYPE,
                    "generic inherent impl block requires concrete monomorphization",
                );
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
                    } else if m_item
                        .get("inner")
                        .and_then(|i| i.get("assoc_const"))
                        .is_some()
                    {
                        self.skip(
                            &format!("{}::{mname}", owner.export_name),
                            "const",
                            R_BIND_EXTERN_TYPE,
                            "associated constant requires explicit constant export",
                        );
                    } else if m_item
                        .get("inner")
                        .and_then(|i| i.get("assoc_type"))
                        .is_some()
                    {
                        self.skip(
                            &format!("{}::{mname}", owner.export_name),
                            "type_alias",
                            R_BIND_EXTERN_TYPE,
                            "associated type requires concrete binding rule",
                        );
                    }
                }
            }
        }
    }

    fn emit_iterator_wrapper(
        &mut self,
        crate_idx: usize,
        owner: &OwnerInfo<'_>,
        imp: &Json,
        mod_path: &[String],
    ) {
        let prefix = sanitize_ident(&self.crate_name);
        let owner_name = owner.export_name;
        let next_sym = sym_with_mod(&prefix, mod_path, Some(owner_name), "next");
        let batch_sym = sym_with_mod(&prefix, mod_path, Some(owner_name), "next_batch");
        let rust_owner = self
            .item_rust_paths
            .get(owner.key)
            .cloned()
            .unwrap_or_else(|| rust_item_path(&prefix, mod_path, None, owner_name));
        let index = &self.crates[crate_idx].index;
        let mut scalar_item: Option<(String, String, String)> = None;
        if let Some(items) = imp.get("items").and_then(Json::as_array) {
            for iid in items {
                let Some(mi) = iid.as_id().and_then(|id| index.get(&id)) else {
                    continue;
                };
                if mi.get("name").and_then(Json::as_str) == Some("Item") {
                    if let Some(ty) = mi.get("inner").and_then(|i| i.get("assoc_type")).and_then(|a| a.get("type")) {
                        if let Some(MappedType::Scalar { rust, .. }) = self.map_type_dry(crate_idx, ty) {
                            let c_ty = scalar_c_out_type(&rust).to_owned();
                            let conv = match rust.as_str() {
                                "char" => "v as u32".to_owned(),
                                "bool" => "u8::from(v)".to_owned(),
                                _ => "v".to_owned(),
                            };
                            scalar_item = Some((c_ty.clone(), c_ty, conv));
                        }
                    }
                }
            }
        }
        let Some((item_slime, ir, write_val)) = scalar_item else {
            self.skip(
                &format!("{owner_name}::next"),
                "iterator",
                R_BIND_EXTERN_TYPE,
                "Iterator::Item is not a scalar ABI v1 type and requires manual element marshaling",
            );
            return;
        };
        let next_sym = self.alloc_c_sym(next_sym);
        let batch_sym = self.alloc_c_sym(batch_sym);
        let mut def = format!("// Pull-based Iterator adapter for `{owner_name}` (next + zero-per-element-hop batch)\n");
        let _ = writeln!(def, "extern \"c\" fn {next_sym}(it: MutPtr<u8>, out: MutPtr<{item_slime}>) -> i32");
        let _ = writeln!(def, "extern \"c\" fn {batch_sym}(it: MutPtr<u8>, out_ptr: MutPtr<{item_slime}>, cap: usize) -> usize");
        self.emitted_fns.push(def);
        self.emitted_shims.push(format!(
            "#[no_mangle] pub extern \"C\" fn {next_sym}(it: *mut core::ffi::c_void, out: *mut {ir}) -> i32 {{\n\
             \x20   if it.is_null() || out.is_null() {{ return SLIME_ABI_ERR_NULL_PTR; }}\n\
             \x20   if (it as usize) % core::mem::align_of::<{rust_owner}>() != 0 || (out as usize) % core::mem::align_of::<{ir}>() != 0 {{ return SLIME_ABI_ERR_INVALID_ALIGN; }}\n\
             \x20   match catch_unwind(AssertUnwindSafe(|| unsafe {{ Iterator::next(&mut *(it as *mut {rust_owner})) }})) {{\n\
             \x20       Ok(Some(v)) => {{ unsafe {{ out.write({write_val}); }} 1 }}\n\
             \x20       Ok(None) => 0,\n\
             \x20       Err(_) => SLIME_ABI_ERR_PANIC,\n\
             \x20   }}\n\
             }}\n\
             #[no_mangle] pub extern \"C\" fn {batch_sym}(it: *mut core::ffi::c_void, out: *mut {ir}, cap: usize) -> usize {{\n\
             \x20   if it.is_null() || out.is_null() || cap == 0 {{ return 0; }}\n\
             \x20   if (it as usize) % core::mem::align_of::<{rust_owner}>() != 0 || (out as usize) % core::mem::align_of::<{ir}>() != 0 {{ return 0; }}\n\
             \x20   catch_unwind(AssertUnwindSafe(|| {{\n\
             \x20       let mut n = 0usize;\n\
             \x20       while n < cap {{\n\
             \x20           match unsafe {{ Iterator::next(&mut *(it as *mut {rust_owner})) }} {{\n\
             \x20               Some(v) => {{ unsafe {{ out.add(n).write({write_val}); }} n += 1; }}\n\
             \x20               None => break,\n\
             \x20           }}\n\
             \x20       }}\n\
             \x20       n\n\
             \x20   }})).unwrap_or(0)\n\
             }}"
        ));
        for (sym, ret_ty, params) in [
            (
                next_sym,
                "i32",
                vec![
                    AuditParam { name: "it".to_owned(), ty: "MutPtr<u8>".to_owned(), pointer_kind: Some(PointerKind::MutPtr) },
                    AuditParam { name: "out".to_owned(), ty: format!("MutPtr<{item_slime}>"), pointer_kind: Some(PointerKind::MutPtr) },
                ],
            ),
            (
                batch_sym,
                "usize",
                vec![
                    AuditParam { name: "it".to_owned(), ty: "MutPtr<u8>".to_owned(), pointer_kind: Some(PointerKind::MutPtr) },
                    AuditParam { name: "out_ptr".to_owned(), ty: format!("MutPtr<{item_slime}>"), pointer_kind: Some(PointerKind::MutPtr) },
                    AuditParam { name: "cap".to_owned(), ty: "usize".to_owned(), pointer_kind: None },
                ],
            ),
        ] {
            self.audit_symbols.push(AuditSymbol {
                name: sym,
                params,
                ret_ty: ret_ty.to_owned(),
                ret_pointer_kind: None,
                raw_ptr_count: 2,
                has_mut_ptr: true,
                has_callback: false,
                capability: Some("RustFfi".to_owned()),
                fidelity: AuditFidelity::BoundaryTainted,
                reason: "advances opaque mutable Rust Iterator via MutPtr".to_owned(),
            });
        }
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
        let _ = self.try_emit_function_impl(crate_idx, name, owner, f, mod_path, None, false);
    }

    #[allow(clippy::too_many_arguments)]
    fn try_emit_function_impl(
        &mut self,
        crate_idx: usize,
        name: &str,
        owner: Option<&OwnerInfo<'_>>,
        f: &Json,
        mod_path: &[String],
        target_override: Option<&str>,
        is_trait_method: bool,
    ) -> bool {
        let owner_name = owner.map(|o| o.export_name);
        let item_kind = if is_trait_method {
            "trait_method"
        } else if owner_name.is_some() {
            "method"
        } else {
            "function"
        };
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
            if !is_trait_method {
                self.skip(
                    &qual,
                    item_kind,
                    R_BIND_UNSAFE_ITEM,
                    "unsafe function requires explicit allow_unsafe opt-in and audit review",
                );
            }
            return false;
        }
        if has_hrtb(f.get("generics")) {
            if !is_trait_method {
                self.skip(
                    &qual,
                    item_kind,
                    R_BIND_HRTB,
                    "function uses higher-ranked trait bounds (for<'a>)",
                );
            }
            return false;
        }
        if has_const_generic_params(f.get("generics")) {
            if !is_trait_method {
                self.skip(
                    &qual,
                    item_kind,
                    R_BIND_CONST_GENERIC,
                    "function has const generic parameters",
                );
            }
            return false;
        }
        let mut generic_subst: Option<BTreeMap<String, MappedType>> = None;
        let mut turbofish: Vec<String> = Vec::new();
        if has_generic_type_params(f.get("generics")) {
            if let Some((subst, tf)) = try_monomorphize_generics(&self.crates[crate_idx], f.get("generics")) {
                generic_subst = Some(subst);
                turbofish = tf;
            } else {
                if !is_trait_method
                    && !is_async
                    && owner.is_none()
                    && self.try_emit_generic_free_fn_shims(crate_idx, name, f, mod_path) > 0
                {
                    return true;
                }
                if !is_trait_method {
                    self.skip(
                        &qual,
                        item_kind,
                        R_BIND_GENERIC_FN,
                        "generic function requires explicit monomorphization list",
                    );
                }
                return false;
            }
        } else if let Some((subst, _)) = try_monomorphize_generics(&self.crates[crate_idx], f.get("generics")) {
            // Synthetic `impl AsRef<[u8]>` / `impl AsRef<str>` / `impl Into<String>` / `impl Display` params.
            generic_subst = Some(subst);
        }
        let Some(sig) = f.get("sig") else { return false };
        if sig
            .get("is_c_variadic")
            .and_then(Json::as_bool)
            .unwrap_or(false)
        {
            if !is_trait_method {
                self.skip(
                    &qual,
                    item_kind,
                    R_BIND_C_VARIADIC,
                    "C variadic signature requires fixed-arity wrapper",
                );
            }
            return false;
        }

        let subst_ref = generic_subst.as_ref();
        let mut mapped_params = Vec::new();
        let inputs = sig.get("inputs").and_then(Json::as_array);
        if let Some(inputs) = inputs {
            for (idx, entry) in inputs.iter().enumerate() {
                let Some(pair) = entry.as_array() else { continue };
                if pair.len() != 2 {
                    continue;
                }
                let pname = pair[0].as_str().unwrap_or("arg");
                match self.map_param_type_with_subst(crate_idx, &pair[1], owner, subst_ref) {
                    Ok((mt, pass)) => {
                        mapped_params.push(ParamSpec {
                            name: sanitize_param_ident(pname, idx),
                            ty: mt,
                            pass,
                        });
                    }
                    Err((code, reason)) => {
                        if !is_trait_method {
                            self.skip(&qual, item_kind, code, reason);
                        }
                        return false;
                    }
                }
            }
        }

        let ret_mapped = match sig.get("output") {
            None | Some(Json::Null) => MappedType::Unit,
            Some(out_ty) => match self.map_type_with_subst(crate_idx, out_ty, owner, true, subst_ref, None, 0) {
                Ok(mt) => mt,
                Err((code, reason)) => {
                    if !is_trait_method {
                        self.skip(&qual, item_kind, code, reason);
                    }
                    return false;
                }
            },
        };

        let prefix = sanitize_ident(&self.crate_name);
        let raw_sym = sym_with_mod(&prefix, mod_path, owner_name, name);
        let is_iter = matches!(ret_mapped, MappedType::Iterator(_));
        let is_future = is_async || matches!(ret_mapped, MappedType::Future(_));
        if is_iter {
            if !is_trait_method {
                self.skip(
                    &qual,
                    item_kind,
                    R_BIND_OPAQUE_IMPL_TRAIT,
                    "function returning `impl Iterator` requires an explicit boxed iterator shim",
                );
            }
            return false;
        }
        let mut target_path = if let Some(ov) = target_override {
            ov.to_owned()
        } else {
            match owner {
                Some(o) => {
                    let owner_path = self
                        .item_rust_paths
                        .get(o.key)
                        .cloned()
                        .unwrap_or_else(|| rust_item_path(&prefix, mod_path, None, o.export_name));
                    format!("{owner_path}::{}", rust_ident(name))
                }
                None => {
                    let mut parts = Vec::with_capacity(mod_path.len() + 2);
                    parts.push(prefix.clone());
                    for seg in mod_path {
                        parts.push(rust_ident(seg));
                    }
                    parts.push(rust_ident(name));
                    parts.join("::")
                }
            }
        };
        if !turbofish.is_empty() {
            let _ = write!(target_path, "::<{}>", turbofish.join(", "));
        }

        let built = self.build_shim_call(&target_path, &mapped_params, &ret_mapped, is_future, is_unsafe);
        let built = match built {
            Ok(b) => b,
            Err((code, reason)) => {
                if !is_trait_method {
                    self.skip(&qual, item_kind, code, reason);
                }
                return false;
            }
        };

        let sym = if is_future {
            self.alloc_c_sym(format!("{raw_sym}_start"))
        } else {
            self.alloc_c_sym(raw_sym)
        };
        let mut def = String::new();
        if is_future {
            let _ = writeln!(def, "// Async parked-task bridge (non-blocking waker executor; S04 wake hook)");
        }
        let slime_params = built
            .c_params
            .iter()
            .map(|p| format!("{}: {}", p.name, p.slime_ty))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(def, "extern \"c\" fn {sym}({slime_params}) -> {}", built.slime_ret);
        self.emitted_fns.push(def);
        self.emitted_shims.push(built.rust_code.replace("__SYM__", &sym));
        for h in &built.free_helpers {
            self.used_free_helpers.insert(h.clone());
        }
        if is_future {
            self.report.wrapped_async_fns += 1;
        } else if is_trait_method {
            self.report.wrapped_trait_methods += 1;
        } else if owner_name.is_some() {
            self.report.wrapped_methods += 1;
        } else {
            self.report.wrapped_functions += 1;
        }
        let reason = if is_future {
            "async completion crosses non-blocking waker executor boundary"
        } else if built.c_params.iter().any(|p| p.pointer_kind == Some(PointerKind::MutPtr))
            || built.ret_pointer_kind == Some(PointerKind::MutPtr)
        {
            "passes MutPtr or opaque Rust handle across boundary"
        } else if built.c_params.iter().any(|p| p.pointer_kind.is_some())
            || built.ret_pointer_kind.is_some()
        {
            "zero-copy borrowed const slice/str across Rust boundary"
        } else {
            "value-only ABI call with catch_unwind containment"
        };
        self.record_audit_symbol(sym, &built, is_future, reason);
        true
    }

    fn map_param_type(
        &self,
        crate_idx: usize,
        ty: &Json,
        owner: Option<&OwnerInfo<'_>>,
    ) -> Result<(MappedType, PassMode), (&'static str, String)> {
        self.map_param_type_with_subst(crate_idx, ty, owner, None)
    }

    fn map_param_type_with_subst(
        &self,
        crate_idx: usize,
        ty: &Json,
        owner: Option<&OwnerInfo<'_>>,
        subst: Option<&BTreeMap<String, MappedType>>,
    ) -> Result<(MappedType, PassMode), (&'static str, String)> {
        if let Some(br) = ty.get("borrowed_ref") {
            let is_mut = br.get("is_mutable").and_then(Json::as_bool).unwrap_or(false);
            let inner = br
                .get("type")
                .ok_or((R_BIND_EXTERN_TYPE, "borrowed_ref missing type".to_owned()))?;
            let mt = match self.map_type_with_subst(crate_idx, inner, owner, false, subst, None, 0)? {
                MappedType::Slice { elem, .. } => MappedType::Slice { elem, mutable: is_mut },
                other => other,
            };
            let pass = if is_mut { PassMode::MutRef } else { PassMode::Ref };
            return Ok((mt, pass));
        }
        let mt = self.map_type_with_subst(crate_idx, ty, owner, false, subst, None, 0)?;
        Ok((mt, PassMode::ByValue))
    }

    fn map_type_dry(&self, crate_idx: usize, ty: &Json) -> Option<MappedType> {
        self.map_type_with_subst(crate_idx, ty, None, false, None, None, 0).ok()
    }

    fn map_type(
        &self,
        crate_idx: usize,
        ty: &Json,
        owner: Option<&OwnerInfo<'_>>,
        is_return: bool,
    ) -> Result<MappedType, (&'static str, String)> {
        self.map_type_with_subst(crate_idx, ty, owner, is_return, None, None, 0)
    }

    #[allow(clippy::too_many_arguments)]
    fn map_type_with_subst(
        &self,
        crate_idx: usize,
        ty: &Json,
        owner: Option<&OwnerInfo<'_>>,
        is_return: bool,
        subst: Option<&BTreeMap<String, MappedType>>,
        raw_subst: Option<&BTreeMap<String, Json>>,
        depth: usize,
    ) -> Result<MappedType, (&'static str, String)> {
        if depth > 8 {
            return Err((R_BIND_EXTERN_TYPE, "type alias expansion depth exceeded".to_owned()));
        }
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
            let mapped = self.map_type_with_subst(crate_idx, elem, owner, is_return, subst, raw_subst, depth + 1)?;
            return Ok(MappedType::Array { elem: Box::new(mapped), len });
        }
        if let Some(slice_elem) = ty.get("slice") {
            let mapped = self.map_type_with_subst(crate_idx, slice_elem, owner, is_return, subst, raw_subst, depth + 1)?;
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
            if is_return {
                return Err((
                    R_BIND_LIFETIME_RETURN,
                    "borrowed reference return cannot cross C ABI without an explicit lifetime rule".to_owned(),
                ));
            }
            let inner = br.get("type").ok_or((R_BIND_EXTERN_TYPE, "borrowed_ref missing type".to_owned()))?;
            if inner.get("primitive").and_then(Json::as_str) == Some("str") {
                return Ok(MappedType::Str);
            }
            if let Some(elem) = inner.get("slice") {
                let mapped = self.map_type_with_subst(crate_idx, elem, owner, is_return, subst, raw_subst, depth + 1)?;
                return Ok(MappedType::Slice { elem: Box::new(mapped), mutable: is_mut });
            }
            return self.map_type_with_subst(crate_idx, inner, owner, is_return, subst, raw_subst, depth + 1);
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
            if !is_return {
                if let Some(mt) = try_resolve_impl_trait_param(&self.crates[crate_idx], impl_tr) {
                    return Ok(mt);
                }
            }
            for bound in impl_tr {
                let Some(tb) = bound.get("trait_bound").and_then(|b| b.get("trait")) else {
                    continue;
                };
                let path = tb.get("path").and_then(Json::as_str).unwrap_or("");
                let tid = tb.get("id").and_then(Json::as_id);
                let doc = &self.crates[crate_idx];
                if is_return
                    && tid
                        .as_deref()
                        .is_some_and(|id| is_std_item(doc, id, STD_ITERATOR))
                {
                    let raw_item = extract_assoc_eq(tb, "Item").ok_or((
                        R_BIND_OPAQUE_IMPL_TRAIT,
                        "`impl Iterator` missing concrete `Item` associated type".to_owned(),
                    ))?;
                    let item_ty = self.map_type_with_subst(crate_idx, raw_item, owner, false, subst, raw_subst, depth + 1)?;
                    return Ok(MappedType::Iterator(Box::new(item_ty)));
                }
                if is_return
                    && tid
                        .as_deref()
                        .is_some_and(|id| is_std_item(doc, id, STD_FUTURE))
                {
                    let raw_out = extract_assoc_eq(tb, "Output").ok_or((
                        R_BIND_OPAQUE_IMPL_TRAIT,
                        "`impl Future` missing concrete `Output` associated type".to_owned(),
                    ))?;
                    let out_ty = self.map_type_with_subst(crate_idx, raw_out, owner, true, subst, raw_subst, depth + 1)?;
                    return Ok(MappedType::Future(Box::new(out_ty)));
                }
                if tid
                    .as_deref()
                    .is_some_and(|id| is_std_item(doc, id, STD_FN_TRAIT))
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
            if let Some(raw_ty) = raw_subst.and_then(|m| m.get(g)) {
                return self.map_type_with_subst(crate_idx, raw_ty, owner, is_return, subst, None, depth + 1);
            }
            if let Some(mt) = subst.and_then(|m| m.get(g)) {
                return Ok(mt.clone());
            }
            if g == "Self" {
                if let Some(o) = owner {
                    if self.value_struct_ids.contains(o.key) {
                        return Ok(MappedType::ValueStruct {
                            slime: o.slime_name.to_owned(),
                            key: Some(o.key.clone()),
                        });
                    }
                    if self.enum_ids.contains(o.key) {
                        return Ok(MappedType::Enum {
                            slime: o.slime_name.to_owned(),
                            key: Some(o.key.clone()),
                        });
                    }
                    return Ok(MappedType::Handle {
                        slime: o.slime_name.to_owned(),
                        key: Some(o.key.clone()),
                    });
                }
            }
            return Err((R_BIND_GENERIC_FN, format!("unresolved generic type parameter `{g}`")));
        }
        if let Some(mc) = &self.mono_active {
            if let Some(mt) = mc.resolve_assoc_item(ty) {
                return Ok(mt);
            }
        }
        if let Some(rp) = ty.get("resolved_path") {
            if let Some(mc) = &self.mono_active {
                if let Some(mt) = mc.resolve_self_struct(crate_idx, rp) {
                    return Ok(mt);
                }
            }
            if let Some(mc) = &self.map_set_active {
                if let Some(mt) = mc.resolve_self_struct(crate_idx, rp) {
                    return Ok(mt);
                }
            }
            let path = rp.get("path").and_then(Json::as_str).unwrap_or("");
            let short = path.rsplit("::").next().unwrap_or(path);
            let args = rp
                .get("args")
                .and_then(|a| a.get("angle_bracketed"))
                .and_then(|ab| ab.get("args"))
                .and_then(Json::as_array);
            if let Some(id) = rp.get("id").and_then(Json::as_id) {
                let doc = &self.crates[crate_idx];
                if is_std_item(doc, &id, STD_STRING) {
                    return Ok(MappedType::OwnedString);
                }
                if is_std_item(doc, &id, STD_VEC) {
                    let elem = args
                        .and_then(|a| a.first())
                        .and_then(|a| a.get("type"))
                        .ok_or((R_BIND_EXTERN_TYPE, "Vec missing element type".to_owned()))?;
                    let mapped = self.map_type_with_subst(crate_idx, elem, owner, is_return, subst, raw_subst, depth + 1)?;
                    return Ok(MappedType::Vec { elem: Box::new(mapped) });
                }
                if is_std_item(doc, &id, STD_OPTION) {
                    let inner = args
                        .and_then(|a| a.first())
                        .and_then(|a| a.get("type"))
                        .ok_or((R_BIND_EXTERN_TYPE, "Option missing inner type".to_owned()))?;
                    let mapped = self.map_type_with_subst(crate_idx, inner, owner, is_return, subst, raw_subst, depth + 1)?;
                    return Ok(MappedType::Option(Box::new(mapped)));
                }
                if is_std_item(doc, &id, STD_RESULT) {
                    let ok = args
                        .and_then(|a| a.first())
                        .and_then(|a| a.get("type"))
                        .ok_or((R_BIND_EXTERN_TYPE, "Result missing Ok type".to_owned()))?;
                    let err = args
                        .and_then(|a| a.get(1))
                        .and_then(|a| a.get("type"))
                        .ok_or((R_BIND_EXTERN_TYPE, "Result missing Err type".to_owned()))?;
                    let ok_m = self.map_type_with_subst(crate_idx, ok, owner, is_return, subst, raw_subst, depth + 1)?;
                    let err_m = self.map_type_with_subst(crate_idx, err, owner, is_return, subst, raw_subst, depth + 1)?;
                    return Ok(MappedType::Result(Box::new(ok_m), Box::new(err_m)));
                }
                let candidate = resolve_target_id(self.crates, self.dep_by_name, crate_idx, &id)
                    .unwrap_or(ItemKey {
                        crate_idx,
                        id: id.clone(),
                    });
                // Expand local or resolved dependency `type_alias` (e.g. `reqwest::Result<T>`).
                if let Some(alias) = self
                    .crates
                    .get(candidate.crate_idx)
                    .and_then(|d| d.index.get(&candidate.id))
                    .and_then(|it| it.get("inner"))
                    .and_then(|i| i.get("type_alias"))
                {
                    if let Some(target_ty) = alias.get("type") {
                        let mut next_raw = BTreeMap::new();
                        let alias_params = alias
                            .get("generics")
                            .and_then(|g| g.get("params"))
                            .and_then(Json::as_array);
                        if let Some(aps) = alias_params {
                            let mut ty_idx = 0usize;
                            for ap in aps {
                                let Some(ty_p) = ap.get("kind").and_then(|k| k.get("type")) else {
                                    continue;
                                };
                                let Some(pname) = ap.get("name").and_then(Json::as_str) else {
                                    continue;
                                };
                                let arg_ty = args
                                    .and_then(|a| a.iter().filter_map(|x| x.get("type")).nth(ty_idx))
                                    .or_else(|| ty_p.get("default"));
                                ty_idx += 1;
                                if let Some(at) = arg_ty {
                                    // Resolve nested generic args in the caller's `raw_subst` before passing down.
                                    let resolved_arg = at
                                        .get("generic")
                                        .and_then(Json::as_str)
                                        .and_then(|gn| raw_subst.and_then(|m| m.get(gn)))
                                        .unwrap_or(at);
                                    next_raw.insert(pname.to_owned(), resolved_arg.clone());
                                }
                            }
                        }
                        let rs = (!next_raw.is_empty()).then_some(&next_raw);
                        return self.map_type_with_subst(
                            candidate.crate_idx,
                            target_ty,
                            owner,
                            is_return,
                            subst,
                            rs,
                            depth + 1,
                        );
                    }
                }
                if let Some(sn) = self.item_slime_names.get(&candidate) {
                    if self.value_struct_ids.contains(&candidate) {
                        return Ok(MappedType::ValueStruct {
                            slime: sn.clone(),
                            key: Some(candidate),
                        });
                    }
                    if self.enum_ids.contains(&candidate) {
                        return Ok(MappedType::Enum {
                            slime: sn.clone(),
                            key: Some(candidate),
                        });
                    }
                    if self.handle_ids.contains(&candidate) {
                        return Ok(MappedType::Handle {
                            slime: sn.clone(),
                            key: Some(candidate),
                        });
                    }
                }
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
                    return Ok(MappedType::ValueStruct { slime: short.to_owned(), key: None });
                }
                if self.enums.contains(short) {
                    return Ok(MappedType::Enum { slime: short.to_owned(), key: None });
                }
                if self.handles.contains(short) {
                    return Ok(MappedType::Handle { slime: short.to_owned(), key: None });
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

#[derive(Clone)]
struct CAbiParam {
    name: String,
    slime_ty: String,
    rust_ty: String,
    pointer_kind: Option<PointerKind>,
}

struct BuiltShim {
    c_params: Vec<CAbiParam>,
    slime_ret: &'static str,
    ret_pointer_kind: Option<PointerKind>,
    rust_code: String,
    free_helpers: Vec<FreeHelper>,
}

struct EncodeOut<'a> {
    params: &'a mut Vec<CAbiParam>,
    null_checks: &'a mut Vec<String>,
    writes: &'a mut Vec<String>,
    prefix: &'a str,
    slot: usize,
}

struct DecodeState<'a> {
    bytes: &'a str,
    off: &'a str,
    err_ret: &'a str,
    stmts: &'a mut Vec<String>,
    seq: usize,
}

struct FlatField {
    rust_access: String,
    scalar_rust: String,
    is_unit_enum: bool,
}

fn scalar_c_param_type(rust: &str) -> &'static str {
    match rust {
        "bool" | "u8" | "u16" | "u32" | "char" => "u32",
        "i8" | "i16" | "i32" => "i32",
        "i64" => "i64",
        "u64" => "u64",
        "isize" => "isize",
        "usize" => "usize",
        "f32" => "f32",
        "f64" => "f64",
        _ => "u32",
    }
}

fn scalar_c_out_type(rust: &str) -> &'static str {
    match rust {
        "bool" | "u8" => "u8",
        "char" | "u32" => "u32",
        "i8" => "i8",
        "u16" => "u16",
        "i16" => "i16",
        "i32" => "i32",
        "i64" => "i64",
        "u64" => "u64",
        "isize" => "isize",
        "usize" => "usize",
        "f32" => "f32",
        "f64" => "f64",
        _ => "u32",
    }
}

fn scalar_decode_expr(rust: &str, src: &str, err_ret: &str) -> String {
    match rust {
        "bool" => format!("{src} != 0"),
        "char" => format!("match char::from_u32({src}) {{ Some(c) => c, None => return {err_ret} }}"),
        "u8" | "u16" | "i8" | "i16" => {
            format!("match {rust}::try_from({src}) {{ Ok(v) => v, Err(_) => return {err_ret} }}")
        }
        _ => src.to_owned(),
    }
}

fn scalar_encode_expr(rust: &str, src: &str) -> String {
    match rust {
        "bool" => format!("u8::from({src})"),
        "char" => format!("{src} as u32"),
        _ => src.to_owned(),
    }
}

fn scalar_to_le_expr(rust: &str, src: &str) -> String {
    match rust {
        "bool" => format!("[u8::from({src})]"),
        "char" => format!("({src} as u32).to_le_bytes()"),
        _ => format!("{src}.to_le_bytes()"),
    }
}

fn scalar_from_le_expr(rust: &str, slice_expr: &str, err_ret: &str) -> String {
    match rust {
        "bool" => format!(
            "match {slice_expr}[0] {{ 0 => false, 1 => true, _ => return {err_ret} }}"
        ),
        "char" => format!(
            "match char::from_u32(u32::from_le_bytes({slice_expr}.try_into().unwrap())) {{ Some(c) => c, None => return {err_ret} }}"
        ),
        _ => format!("{rust}::from_le_bytes({slice_expr}.try_into().unwrap())"),
    }
}

fn scalar_byte_len_expr(rust: &str) -> String {
    match rust {
        "bool" | "u8" | "i8" => "1".to_owned(),
        "u16" | "i16" => "2".to_owned(),
        "u32" | "i32" | "f32" | "char" => "4".to_owned(),
        "u64" | "i64" | "f64" => "8".to_owned(),
        "usize" | "isize" => format!("core::mem::size_of::<{rust}>()"),
        _ => "4".to_owned(),
    }
}

fn vec_free_helper(elem_rust: &str) -> FreeHelper {
    match elem_rust {
        "bool" | "u8" => FreeHelper::Bytes,
        "char" => FreeHelper::Vec("u32"),
        "i8" => FreeHelper::Vec("i8"),
        "u16" => FreeHelper::Vec("u16"),
        "i16" => FreeHelper::Vec("i16"),
        "u32" => FreeHelper::Vec("u32"),
        "i32" => FreeHelper::Vec("i32"),
        "u64" => FreeHelper::Vec("u64"),
        "i64" => FreeHelper::Vec("i64"),
        "usize" => FreeHelper::Vec("usize"),
        "isize" => FreeHelper::Vec("isize"),
        "f32" => FreeHelper::Vec("f32"),
        "f64" => FreeHelper::Vec("f64"),
        _ => FreeHelper::Bytes,
    }
}

fn is_supported_scalar_vec_elem(ty: &MappedType) -> Option<&str> {
    match ty {
        MappedType::Scalar { rust, .. } => Some(rust.as_str()),
        _ => None,
    }
}

fn is_direct_borrow_numeric(rust: &str) -> bool {
    !matches!(rust, "bool" | "char")
}

struct LoweredArg {
    c_params: Vec<CAbiParam>,
    prelude: String,
    expr: String,
    postlude: String,
}

impl BindCtx<'_> {
    fn rust_type_path(&self, key: &Option<ItemKey>, fallback_slime: &str) -> Result<String, (&'static str, String)> {
        if let Some(k) = key {
            if let Some(p) = self.item_rust_paths.get(k) {
                return Ok(p.clone());
            }
        }
        Err((
            R_BIND_EXTERN_TYPE,
            format!("missing canonical Rust path for `{fallback_slime}`"),
        ))
    }

    fn flatten_value_fields(
        &self,
        ty: &MappedType,
        access: &str,
        suffix: &str,
        depth: usize,
        out: &mut Vec<FlatField>,
    ) -> Result<(), (&'static str, String)> {
        const MAX_DEPTH: usize = 8;
        const MAX_FIELDS: usize = 16;
        if depth > MAX_DEPTH || out.len() >= MAX_FIELDS {
            return Err((
                R_BIND_EXTERN_TYPE,
                "value struct nesting/field count exceeds ABI flat-projection limit (16)".to_owned(),
            ));
        }
        match ty {
            MappedType::Unit => Ok(()),
            MappedType::Scalar { rust, .. } => {
                out.push(FlatField {
                    rust_access: access.to_owned(),
                    scalar_rust: rust.clone(),
                    is_unit_enum: false,
                });
                Ok(())
            }
            MappedType::Enum { key, slime } => {
                let k = key.as_ref().ok_or((
                    R_BIND_EXTERN_TYPE,
                    format!("missing enum layout for `{slime}`"),
                ))?;
                let el = self.enum_layouts.get(k).ok_or((
                    R_BIND_EXTERN_TYPE,
                    format!("enum `{slime}` layout unavailable"),
                ))?;
                if !el.is_unit_only {
                    return Err((
                        R_BIND_EXTERN_TYPE,
                        format!("nested payload enum `{slime}` inside value struct requires manual glue"),
                    ));
                }
                out.push(FlatField {
                    rust_access: access.to_owned(),
                    scalar_rust: "i32".to_owned(),
                    is_unit_enum: true,
                });
                Ok(())
            }
            MappedType::Array { elem, len } => {
                if *len > 8 || out.len() + *len > MAX_FIELDS {
                    return Err((
                        R_BIND_EXTERN_TYPE,
                        "fixed-size array field exceeds ABI flat-projection limit".to_owned(),
                    ));
                }
                for i in 0..*len {
                    self.flatten_value_fields(elem, &format!("{access}[{i}]"), &format!("{suffix}_{i}"), depth + 1, out)?;
                }
                Ok(())
            }
            MappedType::ValueStruct { key, slime } => {
                let k = key.as_ref().ok_or((
                    R_BIND_EXTERN_TYPE,
                    format!("missing struct layout for `{slime}`"),
                ))?;
                let layout = self.struct_layouts.get(k).ok_or((
                    R_BIND_EXTERN_TYPE,
                    format!("value struct `{slime}` layout unavailable"),
                ))?;
                match layout {
                    StructLayout::Unit => Ok(()),
                    StructLayout::Plain(fields) | StructLayout::Tuple(fields) => {
                        for (i, f) in fields.iter().enumerate() {
                            self.flatten_value_fields(
                                &f.ty,
                                &format!("{access}.{}", f.rust_name),
                                &format!("{suffix}_{i}"),
                                depth + 1,
                                out,
                            )?;
                        }
                        Ok(())
                    }
                }
            }
            _ => Err((
                R_BIND_EXTERN_TYPE,
                "field type is not flat value-representable".to_owned(),
            )),
        }
    }

    fn construct_value_expr(
        &self,
        ty: &MappedType,
        prefix: &str,
        err_ret: &str,
        depth: usize,
        slot: &mut usize,
    ) -> Result<(Vec<CAbiParam>, String, String), (&'static str, String)> {
        const MAX_DEPTH: usize = 8;
        if depth > MAX_DEPTH || *slot > 16 {
            return Err((R_BIND_EXTERN_TYPE, "value struct exceeds ABI flat-projection limit (16)".to_owned()));
        }
        match ty {
            MappedType::Unit => Ok((Vec::new(), String::new(), "()".to_owned())),
            MappedType::Scalar { rust, .. } => {
                let pname = format!("{prefix}_f{}", *slot);
                *slot += 1;
                let c_ty = scalar_c_param_type(rust);
                let dec = scalar_decode_expr(rust, &pname, err_ret);
                Ok((
                    vec![CAbiParam {
                        name: pname,
                        slime_ty: c_ty.to_owned(),
                        rust_ty: c_ty.to_owned(),
                        pointer_kind: None,
                    }],
                    String::new(),
                    dec,
                ))
            }
            MappedType::Enum { key, slime } => {
                let k = key.as_ref().ok_or((R_BIND_EXTERN_TYPE, format!("missing enum `{slime}`")))?;
                let el = self.enum_layouts.get(k).ok_or((R_BIND_EXTERN_TYPE, format!("enum `{slime}` layout unavailable")))?;
                if !el.is_unit_only {
                    return Err((R_BIND_EXTERN_TYPE, format!("payload enum `{slime}` cannot be flattened inline")));
                }
                let rpath = self.rust_type_path(key, slime)?;
                let pname = format!("{prefix}_f{}", *slot);
                *slot += 1;
                let arms = el
                    .variants
                    .iter()
                    .enumerate()
                    .map(|(i, v)| format!("{i}i32 => {rpath}::{}", v.rust_name))
                    .collect::<Vec<_>>()
                    .join(", ");
                let expr = format!("match {pname} {{ {arms}, _ => return {err_ret} }}");
                Ok((
                    vec![CAbiParam {
                        name: pname,
                        slime_ty: "i32".to_owned(),
                        rust_ty: "i32".to_owned(),
                        pointer_kind: None,
                    }],
                    String::new(),
                    expr,
                ))
            }
            MappedType::Array { elem, len } => {
                if *len > 8 {
                    return Err((R_BIND_EXTERN_TYPE, "array length exceeds ABI flat-projection limit (8)".to_owned()));
                }
                let mut params = Vec::new();
                let mut pre = String::new();
                let mut elems = Vec::with_capacity(*len);
                for _ in 0..*len {
                    let (ps, p, e) = self.construct_value_expr(elem, prefix, err_ret, depth + 1, slot)?;
                    params.extend(ps);
                    pre.push_str(&p);
                    elems.push(e);
                }
                Ok((params, pre, format!("[{}]", elems.join(", "))))
            }
            MappedType::ValueStruct { key, slime } => {
                let rpath = self.rust_type_path(key, slime)?;
                let k = key.as_ref().ok_or((R_BIND_EXTERN_TYPE, format!("missing struct `{slime}`")))?;
                let layout = self.struct_layouts.get(k).ok_or((R_BIND_EXTERN_TYPE, format!("struct `{slime}` layout unavailable")))?;
                match layout {
                    StructLayout::Unit => Ok((Vec::new(), String::new(), rpath)),
                    StructLayout::Plain(fields) => {
                        let mut params = Vec::new();
                        let mut pre = String::new();
                        let mut inits = Vec::with_capacity(fields.len());
                        for f in fields {
                            let (ps, p, e) = self.construct_value_expr(&f.ty, prefix, err_ret, depth + 1, slot)?;
                            params.extend(ps);
                            pre.push_str(&p);
                            inits.push(format!("{}: {e}", f.rust_name));
                        }
                        Ok((params, pre, format!("{rpath} {{ {} }}", inits.join(", "))))
                    }
                    StructLayout::Tuple(fields) => {
                        let mut params = Vec::new();
                        let mut pre = String::new();
                        let mut inits = Vec::with_capacity(fields.len());
                        for f in fields {
                            let (ps, p, e) = self.construct_value_expr(&f.ty, prefix, err_ret, depth + 1, slot)?;
                            params.extend(ps);
                            pre.push_str(&p);
                            inits.push(e);
                        }
                        Ok((params, pre, format!("{rpath}({})", inits.join(", "))))
                    }
                }
            }
            _ => Err((R_BIND_EXTERN_TYPE, "field type cannot be reconstructed from flat ABI scalars".to_owned())),
        }
    }

    fn emit_encode_value_checked(
        &self,
        ty: &MappedType,
        val_expr: &str,
        out: &mut EncodeOut<'_>,
        depth: usize,
    ) -> Result<(), (&'static str, String)> {
        if depth > 8 || out.slot > 16 {
            return Err((R_BIND_EXTERN_TYPE, "value return exceeds ABI flat-projection limit (16)".to_owned()));
        }
        match ty {
            MappedType::Unit => Ok(()),
            MappedType::Scalar { rust, .. } => {
                let pname = format!("{}_{}", out.prefix, out.slot);
                out.slot += 1;
                let out_ty = scalar_c_out_type(rust);
                out.params.push(CAbiParam {
                    name: pname.clone(),
                    slime_ty: format!("MutPtr<{out_ty}>"),
                    rust_ty: format!("*mut {out_ty}"),
                    pointer_kind: Some(PointerKind::MutPtr),
                });
                out.null_checks.push(format!("{pname}.is_null()"));
                out.writes.push(format!(
                    "unsafe {{ {pname}.write({}); }}",
                    scalar_encode_expr(rust, val_expr)
                ));
                Ok(())
            }
            MappedType::Enum { key, slime } => {
                let k = key.as_ref().ok_or((R_BIND_EXTERN_TYPE, format!("missing enum `{slime}`")))?;
                let el = self.enum_layouts.get(k).ok_or((R_BIND_EXTERN_TYPE, format!("enum `{slime}` layout unavailable")))?;
                if !el.is_unit_only {
                    return Err((R_BIND_EXTERN_TYPE, format!("payload enum `{slime}` cannot be flattened inline")));
                }
                let rpath = self.rust_type_path(key, slime)?;
                let pname = format!("{}_{}", out.prefix, out.slot);
                out.slot += 1;
                let arms = el
                    .variants
                    .iter()
                    .enumerate()
                    .map(|(vi, v)| format!("{rpath}::{} => {vi}i32", v.rust_name))
                    .collect::<Vec<_>>()
                    .join(", ");
                out.params.push(CAbiParam {
                    name: pname.clone(),
                    slime_ty: "MutPtr<i32>".to_owned(),
                    rust_ty: "*mut i32".to_owned(),
                    pointer_kind: Some(PointerKind::MutPtr),
                });
                out.null_checks.push(format!("{pname}.is_null()"));
                out.writes.push(format!(
                    "let __tag = match {val_expr} {{ {arms}, _ => return SLIME_ABI_ERR_INVALID_ARG }}; unsafe {{ {pname}.write(__tag); }}"
                ));
                Ok(())
            }
            MappedType::Array { elem, len } => {
                if *len > 8 {
                    return Err((R_BIND_EXTERN_TYPE, "array return exceeds ABI flat-projection limit (8)".to_owned()));
                }
                for i in 0..*len {
                    self.emit_encode_value_checked(elem, &format!("{val_expr}[{i}]"), out, depth + 1)?;
                }
                Ok(())
            }
            MappedType::ValueStruct { key, slime } => {
                let k = key.as_ref().ok_or((R_BIND_EXTERN_TYPE, format!("missing struct `{slime}`")))?;
                let layout = self.struct_layouts.get(k).ok_or((R_BIND_EXTERN_TYPE, format!("struct `{slime}` layout unavailable")))?;
                match layout {
                    StructLayout::Unit => Ok(()),
                    StructLayout::Plain(fields) | StructLayout::Tuple(fields) => {
                        for f in fields {
                            self.emit_encode_value_checked(&f.ty, &format!("{val_expr}.{}", f.rust_name), out, depth + 1)?;
                        }
                        Ok(())
                    }
                }
            }
            _ => Err((R_BIND_EXTERN_TYPE, "return field type is not flat value-representable".to_owned())),
        }
    }

    fn emit_le_encode_stmts(
        &self,
        ty: &MappedType,
        val_expr: &str,
        buf_ident: &str,
        depth: usize,
        out: &mut Vec<String>,
    ) -> Result<(), (&'static str, String)> {
        if depth > 8 {
            return Err((R_BIND_EXTERN_TYPE, "enum payload nesting depth exceeded".to_owned()));
        }
        match ty {
            MappedType::Unit => Ok(()),
            MappedType::Scalar { rust, .. } => {
                out.push(format!("{buf_ident}.extend_from_slice(&{});", scalar_to_le_expr(rust, val_expr)));
                Ok(())
            }
            MappedType::Enum { key, slime } => {
                let k = key.as_ref().ok_or((R_BIND_EXTERN_TYPE, format!("missing enum `{slime}`")))?;
                let el = self.enum_layouts.get(k).ok_or((R_BIND_EXTERN_TYPE, format!("enum `{slime}` layout unavailable")))?;
                if !el.is_unit_only {
                    return Err((R_BIND_EXTERN_TYPE, format!("nested payload enum `{slime}` not yet auto-encoded")));
                }
                let rpath = self.rust_type_path(key, slime)?;
                let arms = el
                    .variants
                    .iter()
                    .enumerate()
                    .map(|(vi, v)| format!("{rpath}::{} => {vi}i32", v.rust_name))
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push(format!(
                    "{buf_ident}.extend_from_slice(&(match {val_expr} {{ {arms}, _ => return SLIME_ABI_ERR_INVALID_ARG }}).to_le_bytes());"
                ));
                Ok(())
            }
            MappedType::Array { elem, len } => {
                if *len > 8 {
                    return Err((R_BIND_EXTERN_TYPE, "array payload length exceeds 8".to_owned()));
                }
                for i in 0..*len {
                    self.emit_le_encode_stmts(elem, &format!("{val_expr}[{i}]"), buf_ident, depth + 1, out)?;
                }
                Ok(())
            }
            MappedType::ValueStruct { key, slime } => {
                let k = key.as_ref().ok_or((R_BIND_EXTERN_TYPE, format!("missing struct `{slime}`")))?;
                let layout = self.struct_layouts.get(k).ok_or((R_BIND_EXTERN_TYPE, format!("struct `{slime}` layout unavailable")))?;
                match layout {
                    StructLayout::Unit => Ok(()),
                    StructLayout::Plain(fields) | StructLayout::Tuple(fields) => {
                        for f in fields {
                            self.emit_le_encode_stmts(&f.ty, &format!("{val_expr}.{}", f.rust_name), buf_ident, depth + 1, out)?;
                        }
                        Ok(())
                    }
                }
            }
            _ => Err((R_BIND_EXTERN_TYPE, "payload field type is not LE-serializable".to_owned())),
        }
    }

    fn emit_le_decode_expr(
        &self,
        ty: &MappedType,
        dec: &mut DecodeState<'_>,
        depth: usize,
    ) -> Result<String, (&'static str, String)> {
        if depth > 8 {
            return Err((R_BIND_EXTERN_TYPE, "enum payload nesting depth exceeded".to_owned()));
        }
        let (bytes_ident, off_ident, err_ret) = (dec.bytes, dec.off, dec.err_ret);
        match ty {
            MappedType::Unit => Ok("()".to_owned()),
            MappedType::Scalar { rust, .. } => {
                let len_expr = scalar_byte_len_expr(rust);
                let tmp = format!("__dec_{}", dec.seq);
                dec.seq += 1;
                dec.stmts.push(format!(
                    "let {tmp}_end = match {off_ident}.checked_add({len_expr}) {{ Some(e) if e <= {bytes_ident}.len() => e, _ => return {err_ret} }};"
                ));
                let slice = format!("{bytes_ident}[{off_ident}..{tmp}_end]");
                dec.stmts.push(format!("let {tmp} = {};", scalar_from_le_expr(rust, &slice, err_ret)));
                dec.stmts.push(format!("{off_ident} = {tmp}_end;"));
                Ok(tmp)
            }
            MappedType::Enum { key, slime } => {
                let k = key.as_ref().ok_or((R_BIND_EXTERN_TYPE, format!("missing enum `{slime}`")))?;
                let el = self.enum_layouts.get(k).ok_or((R_BIND_EXTERN_TYPE, format!("enum `{slime}` layout unavailable")))?;
                if !el.is_unit_only {
                    return Err((R_BIND_EXTERN_TYPE, format!("nested payload enum `{slime}` not yet auto-decoded")));
                }
                let rpath = self.rust_type_path(key, slime)?;
                let tmp = format!("__dec_{}", dec.seq);
                dec.seq += 1;
                dec.stmts.push(format!(
                    "let {tmp}_end = match {off_ident}.checked_add(4) {{ Some(e) if e <= {bytes_ident}.len() => e, _ => return {err_ret} }};"
                ));
                dec.stmts.push(format!(
                    "let {tmp}_tag = i32::from_le_bytes({bytes_ident}[{off_ident}..{tmp}_end].try_into().unwrap());"
                ));
                dec.stmts.push(format!("{off_ident} = {tmp}_end;"));
                let arms = el
                    .variants
                    .iter()
                    .enumerate()
                    .map(|(vi, v)| format!("{vi}i32 => {rpath}::{}", v.rust_name))
                    .collect::<Vec<_>>()
                    .join(", ");
                dec.stmts.push(format!("let {tmp} = match {tmp}_tag {{ {arms}, _ => return {err_ret} }};"));
                Ok(tmp)
            }
            MappedType::Array { elem, len } => {
                if *len > 8 {
                    return Err((R_BIND_EXTERN_TYPE, "array payload length exceeds 8".to_owned()));
                }
                let mut items = Vec::with_capacity(*len);
                for _ in 0..*len {
                    items.push(self.emit_le_decode_expr(elem, dec, depth + 1)?);
                }
                Ok(format!("[{}]", items.join(", ")))
            }
            MappedType::ValueStruct { key, slime } => {
                let rpath = self.rust_type_path(key, slime)?;
                let k = key.as_ref().ok_or((R_BIND_EXTERN_TYPE, format!("missing struct `{slime}`")))?;
                let layout = self.struct_layouts.get(k).ok_or((R_BIND_EXTERN_TYPE, format!("struct `{slime}` layout unavailable")))?;
                match layout {
                    StructLayout::Unit => Ok(rpath),
                    StructLayout::Plain(fields) => {
                        let mut inits = Vec::with_capacity(fields.len());
                        for f in fields {
                            let e = self.emit_le_decode_expr(&f.ty, dec, depth + 1)?;
                            inits.push(format!("{}: {e}", f.rust_name));
                        }
                        Ok(format!("{rpath} {{ {} }}", inits.join(", ")))
                    }
                    StructLayout::Tuple(fields) => {
                        let mut inits = Vec::with_capacity(fields.len());
                        for f in fields {
                            let e = self.emit_le_decode_expr(&f.ty, dec, depth + 1)?;
                            inits.push(e);
                        }
                        Ok(format!("{rpath}({})", inits.join(", ")))
                    }
                }
            }
            _ => Err((R_BIND_EXTERN_TYPE, "payload field type is not LE-deserializable".to_owned())),
        }
    }

    fn lower_sync_param(&self, p: &ParamSpec) -> Result<LoweredArg, (&'static str, String)> {
        let pname = &p.name;
        let err_ret = "SLIME_ABI_ERR_INVALID_ARG";
        match &p.ty {
            MappedType::Unit => Ok(LoweredArg {
                c_params: Vec::new(),
                prelude: String::new(),
                expr: match p.pass {
                    PassMode::ByValue => "()".to_owned(),
                    PassMode::Ref => "&()".to_owned(),
                    PassMode::MutRef => "&mut ()".to_owned(),
                },
                postlude: String::new(),
            }),
            MappedType::Scalar { rust, .. } => {
                if p.pass == PassMode::MutRef {
                    let out_ty = scalar_c_out_type(rust);
                    let expr = match rust.as_str() {
                        "bool" => format!("&mut {pname}_tmp"),
                        "char" => format!("&mut {pname}_tmp"),
                        _ => format!("unsafe {{ &mut *{pname} }}"),
                    };
                    let pre = match rust.as_str() {
                        "bool" => format!(
                            "if {pname}.is_null() {{ return SLIME_ABI_ERR_NULL_PTR; }} let mut {pname}_tmp = unsafe {{ *{pname} != 0 }};"
                        ),
                        "char" => format!(
                            "if {pname}.is_null() {{ return SLIME_ABI_ERR_NULL_PTR; }} if ({pname} as usize) % core::mem::align_of::<u32>() != 0 {{ return SLIME_ABI_ERR_INVALID_ALIGN; }} let mut {pname}_tmp = match char::from_u32(unsafe {{ *{pname} }}) {{ Some(c) => c, None => return SLIME_ABI_ERR_INVALID_UTF8 }};"
                        ),
                        _ => format!(
                            "if {pname}.is_null() {{ return SLIME_ABI_ERR_NULL_PTR; }} if ({pname} as usize) % core::mem::align_of::<{out_ty}>() != 0 {{ return SLIME_ABI_ERR_INVALID_ALIGN; }}"
                        ),
                    };
                    let post = match rust.as_str() {
                        "bool" => format!("unsafe {{ {pname}.write(u8::from({pname}_tmp)); }}"),
                        "char" => format!("unsafe {{ {pname}.write({pname}_tmp as u32); }}"),
                        _ => String::new(),
                    };
                    return Ok(LoweredArg {
                        c_params: vec![CAbiParam {
                            name: pname.clone(),
                            slime_ty: format!("MutPtr<{out_ty}>"),
                            rust_ty: format!("*mut {out_ty}"),
                            pointer_kind: Some(PointerKind::MutPtr),
                        }],
                        prelude: pre,
                        expr,
                        postlude: post,
                    });
                }
                let c_ty = scalar_c_param_type(rust);
                let dec_err = if rust == "char" { "SLIME_ABI_ERR_INVALID_UTF8" } else { err_ret };
                let dec = scalar_decode_expr(rust, pname, dec_err);
                let (pre, expr) = if p.pass == PassMode::Ref {
                    (format!("let {pname}_v = {dec};"), format!("&{pname}_v"))
                } else {
                    (format!("let {pname}_v = {dec};"), format!("{pname}_v"))
                };
                Ok(LoweredArg {
                    c_params: vec![CAbiParam {
                        name: pname.clone(),
                        slime_ty: c_ty.to_owned(),
                        rust_ty: c_ty.to_owned(),
                        pointer_kind: None,
                    }],
                    prelude: pre,
                    expr,
                    postlude: String::new(),
                })
            }
            MappedType::Str => Ok(LoweredArg {
                c_params: vec![
                    CAbiParam {
                        name: format!("{pname}_ptr"),
                        slime_ty: "Ptr<u8>".to_owned(),
                        rust_ty: "*const u8".to_owned(),
                        pointer_kind: Some(PointerKind::ConstPtr),
                    },
                    CAbiParam {
                        name: format!("{pname}_len"),
                        slime_ty: "usize".to_owned(),
                        rust_ty: "usize".to_owned(),
                        pointer_kind: None,
                    },
                ],
                prelude: format!(
                    "let {pname} = match unsafe {{ borrow_str({pname}_ptr, {pname}_len) }} {{ Ok(s) => s, Err(e) => return e }};"
                ),
                expr: pname.clone(),
                postlude: String::new(),
            }),
            MappedType::OwnedString => {
                if p.pass == PassMode::MutRef {
                    return Err((
                        R_BIND_EXTERN_TYPE,
                        "`&mut String` parameter requires explicit growable buffer glue".to_owned(),
                    ));
                }
                let expr = if p.pass == PassMode::Ref {
                    format!("&{pname}_own")
                } else {
                    format!("{pname}_own")
                };
                Ok(LoweredArg {
                    c_params: vec![
                        CAbiParam {
                            name: format!("{pname}_ptr"),
                            slime_ty: "Ptr<u8>".to_owned(),
                            rust_ty: "*const u8".to_owned(),
                            pointer_kind: Some(PointerKind::ConstPtr),
                        },
                        CAbiParam {
                            name: format!("{pname}_len"),
                            slime_ty: "usize".to_owned(),
                            rust_ty: "usize".to_owned(),
                            pointer_kind: None,
                        },
                    ],
                    prelude: format!(
                        "let {pname}_own = match unsafe {{ borrow_str({pname}_ptr, {pname}_len) }} {{ Ok(s) => s.to_owned(), Err(e) => return e }};"
                    ),
                    expr,
                    postlude: String::new(),
                })
            }
            MappedType::Slice { elem, mutable } => {
                let Some(rust) = is_supported_scalar_vec_elem(elem) else {
                    return Err((
                        R_BIND_EXTERN_TYPE,
                        "slice of non-scalar elements requires manual element marshaling".to_owned(),
                    ));
                };
                let c_elem = scalar_c_out_type(rust);
                let ptr_slime = if *mutable {
                    format!("MutPtr<{c_elem}>")
                } else {
                    format!("Ptr<{c_elem}>")
                };
                let ptr_rust = if *mutable {
                    format!("*mut {c_elem}")
                } else {
                    format!("*const {c_elem}")
                };
                let pk = if *mutable { PointerKind::MutPtr } else { PointerKind::ConstPtr };
                let c_params = vec![
                    CAbiParam {
                        name: format!("{pname}_ptr"),
                        slime_ty: ptr_slime,
                        rust_ty: ptr_rust,
                        pointer_kind: Some(pk),
                    },
                    CAbiParam {
                        name: format!("{pname}_len"),
                        slime_ty: "usize".to_owned(),
                        rust_ty: "usize".to_owned(),
                        pointer_kind: None,
                    },
                ];
                if is_direct_borrow_numeric(rust) {
                    let helper = if *mutable { "borrow_mut_slice" } else { "borrow_slice" };
                    Ok(LoweredArg {
                        c_params,
                        prelude: format!(
                            "let {pname} = match unsafe {{ {helper}({pname}_ptr, {pname}_len) }} {{ Ok(s) => s, Err(e) => return e }};"
                        ),
                        expr: pname.clone(),
                        postlude: String::new(),
                    })
                } else if rust == "bool" {
                    let helper = if *mutable { "borrow_mut_slice" } else { "borrow_slice" };
                    let pre = format!(
                        "let {pname}_raw = match unsafe {{ {helper}({pname}_ptr, {pname}_len) }} {{ Ok(s) => s, Err(e) => return e }};\n    \
                         let mut {pname}_vec = Vec::with_capacity({pname}_raw.len());\n    \
                         for &b in {pname}_raw.iter() {{ match b {{ 0 => {pname}_vec.push(false), 1 => {pname}_vec.push(true), _ => return SLIME_ABI_ERR_INVALID_ARG }} }}"
                    );
                    let post = if *mutable {
                        format!(
                            "for (dst, &src) in {pname}_raw.iter_mut().zip({pname}_vec.iter()) {{ *dst = u8::from(src); }}"
                        )
                    } else {
                        String::new()
                    };
                    let expr = if *mutable {
                        format!("&mut {pname}_vec[..]")
                    } else {
                        format!("&{pname}_vec[..]")
                    };
                    Ok(LoweredArg { c_params, prelude: pre, expr, postlude: post })
                } else {
                    let helper = if *mutable { "borrow_mut_slice" } else { "borrow_slice" };
                    let pre = format!(
                        "let {pname}_raw = match unsafe {{ {helper}({pname}_ptr, {pname}_len) }} {{ Ok(s) => s, Err(e) => return e }};\n    \
                         let mut {pname}_vec = Vec::with_capacity({pname}_raw.len());\n    \
                         for &u in {pname}_raw.iter() {{ match char::from_u32(u) {{ Some(c) => {pname}_vec.push(c), None => return SLIME_ABI_ERR_INVALID_UTF8 }} }}"
                    );
                    let post = if *mutable {
                        format!(
                            "for (dst, &src) in {pname}_raw.iter_mut().zip({pname}_vec.iter()) {{ *dst = src as u32; }}"
                        )
                    } else {
                        String::new()
                    };
                    let expr = if *mutable {
                        format!("&mut {pname}_vec[..]")
                    } else {
                        format!("&{pname}_vec[..]")
                    };
                    Ok(LoweredArg { c_params, prelude: pre, expr, postlude: post })
                }
            }
            MappedType::Vec { elem } => {
                if p.pass == PassMode::MutRef {
                    return Err((
                        R_BIND_EXTERN_TYPE,
                        "`&mut Vec<T>` parameter requires explicit growable buffer glue".to_owned(),
                    ));
                }
                let Some(rust) = is_supported_scalar_vec_elem(elem) else {
                    return Err((
                        R_BIND_EXTERN_TYPE,
                        "Vec of non-scalar elements requires manual element marshaling".to_owned(),
                    ));
                };
                let c_elem = scalar_c_out_type(rust);
                let c_params = vec![
                    CAbiParam {
                        name: format!("{pname}_ptr"),
                        slime_ty: format!("Ptr<{c_elem}>"),
                        rust_ty: format!("*const {c_elem}"),
                        pointer_kind: Some(PointerKind::ConstPtr),
                    },
                    CAbiParam {
                        name: format!("{pname}_len"),
                        slime_ty: "usize".to_owned(),
                        rust_ty: "usize".to_owned(),
                        pointer_kind: None,
                    },
                ];
                let pre = if is_direct_borrow_numeric(rust) {
                    format!(
                        "let {pname}_vec = match unsafe {{ borrow_slice({pname}_ptr, {pname}_len) }} {{ Ok(s) => s.to_vec(), Err(e) => return e }};"
                    )
                } else if rust == "bool" {
                    format!(
                        "let {pname}_raw = match unsafe {{ borrow_slice({pname}_ptr, {pname}_len) }} {{ Ok(s) => s, Err(e) => return e }};\n    \
                         let mut {pname}_vec = Vec::with_capacity({pname}_raw.len());\n    \
                         for &b in {pname}_raw.iter() {{ match b {{ 0 => {pname}_vec.push(false), 1 => {pname}_vec.push(true), _ => return SLIME_ABI_ERR_INVALID_ARG }} }}"
                    )
                } else {
                    format!(
                        "let {pname}_raw = match unsafe {{ borrow_slice({pname}_ptr, {pname}_len) }} {{ Ok(s) => s, Err(e) => return e }};\n    \
                         let mut {pname}_vec = Vec::with_capacity({pname}_raw.len());\n    \
                         for &u in {pname}_raw.iter() {{ match char::from_u32(u) {{ Some(c) => {pname}_vec.push(c), None => return SLIME_ABI_ERR_INVALID_UTF8 }} }}"
                    )
                };
                let expr = if p.pass == PassMode::Ref {
                    format!("&{pname}_vec")
                } else {
                    format!("{pname}_vec")
                };
                Ok(LoweredArg { c_params, prelude: pre, expr, postlude: String::new() })
            }
            MappedType::Array { elem, len } => {
                if p.pass == PassMode::MutRef {
                    return Err((R_BIND_EXTERN_TYPE, "`&mut [T; N]` parameter requires manual glue".to_owned()));
                }
                let mut slot = 0usize;
                let (c_params, pre, ctor) = self.construct_value_expr(&p.ty, pname, err_ret, 0, &mut slot)?;
                let _ = (elem, len);
                let expr = if p.pass == PassMode::Ref {
                    format!("&{pname}_val")
                } else {
                    format!("{pname}_val")
                };
                Ok(LoweredArg {
                    c_params,
                    prelude: format!("{pre}let {pname}_val = {ctor};"),
                    expr,
                    postlude: String::new(),
                })
            }
            MappedType::Handle { key, slime } => {
                let rpath = self.rust_type_path(key, slime)?;
                let pre = format!(
                    "if {pname}.is_null() {{ return SLIME_ABI_ERR_NULL_PTR; }}\n    \
                     if ({pname} as usize) % core::mem::align_of::<{rpath}>() != 0 {{ return SLIME_ABI_ERR_INVALID_ALIGN; }}"
                );
                let expr = match p.pass {
                    PassMode::Ref => format!("unsafe {{ &*({pname} as *const {rpath}) }}"),
                    PassMode::MutRef => format!("unsafe {{ &mut *({pname} as *mut {rpath}) }}"),
                    PassMode::ByValue => format!("*unsafe {{ Box::from_raw({pname} as *mut {rpath}) }}"),
                };
                Ok(LoweredArg {
                    c_params: vec![CAbiParam {
                        name: pname.clone(),
                        slime_ty: "MutPtr<u8>".to_owned(),
                        rust_ty: "*mut core::ffi::c_void".to_owned(),
                        pointer_kind: Some(PointerKind::MutPtr),
                    }],
                    prelude: pre,
                    expr,
                    postlude: String::new(),
                })
            }
            MappedType::ValueStruct { .. } => {
                if p.pass == PassMode::MutRef {
                    let mut flat = Vec::new();
                    self.flatten_value_fields(&p.ty, &format!("{pname}_val"), "", 0, &mut flat)?;
                    if flat.iter().any(|f| f.is_unit_enum) {
                        return Err((
                            R_BIND_EXTERN_TYPE,
                            "mutable value struct containing unit enum field requires explicit glue".to_owned(),
                        ));
                    }
                    let mut c_params = Vec::with_capacity(flat.len());
                    let mut pre_lines = Vec::with_capacity(flat.len() * 2 + 1);
                    let mut post_lines = Vec::with_capacity(flat.len());
                    let mut decode_vars = Vec::with_capacity(flat.len());
                    for (i, f) in flat.iter().enumerate() {
                        let fp = format!("{pname}_f{i}");
                        let out_ty = scalar_c_out_type(&f.scalar_rust);
                        c_params.push(CAbiParam {
                            name: fp.clone(),
                            slime_ty: format!("MutPtr<{out_ty}>"),
                            rust_ty: format!("*mut {out_ty}"),
                            pointer_kind: Some(PointerKind::MutPtr),
                        });
                        pre_lines.push(format!(
                            "if {fp}.is_null() {{ return SLIME_ABI_ERR_NULL_PTR; }} if ({fp} as usize) % core::mem::align_of::<{out_ty}>() != 0 {{ return SLIME_ABI_ERR_INVALID_ALIGN; }}"
                        ));
                        let raw_read = format!("unsafe {{ *{fp} }}");
                        let dec = match f.scalar_rust.as_str() {
                            "bool" => format!("({raw_read} != 0)"),
                            "char" => format!("match char::from_u32({raw_read}) {{ Some(c) => c, None => return SLIME_ABI_ERR_INVALID_UTF8 }}"),
                            _ => raw_read,
                        };
                        decode_vars.push((fp.clone(), dec));
                        post_lines.push(format!(
                            "unsafe {{ {fp}.write({}); }}",
                            scalar_encode_expr(&f.scalar_rust, &f.rust_access)
                        ));
                    }
                    let mut ctor_slot = 0usize;
                    let mut re_pre = String::new();
                    let ctor = self.construct_value_from_vars(&p.ty, &decode_vars, 0, &mut ctor_slot, &mut re_pre)?;
                    pre_lines.push(re_pre);
                    pre_lines.push(format!("let mut {pname}_val = {ctor};"));
                    return Ok(LoweredArg {
                        c_params,
                        prelude: pre_lines.join("\n    "),
                        expr: format!("&mut {pname}_val"),
                        postlude: post_lines.join("\n    "),
                    });
                }
                let mut slot = 0usize;
                let (c_params, pre, ctor) = self.construct_value_expr(&p.ty, pname, err_ret, 0, &mut slot)?;
                let expr = if p.pass == PassMode::Ref {
                    format!("&{pname}_val")
                } else {
                    format!("{pname}_val")
                };
                Ok(LoweredArg {
                    c_params,
                    prelude: format!("{pre}let {pname}_val = {ctor};"),
                    expr,
                    postlude: String::new(),
                })
            }
            MappedType::Enum { key, slime } => {
                let k = key.as_ref().ok_or((R_BIND_EXTERN_TYPE, format!("missing enum `{slime}`")))?;
                let el = self.enum_layouts.get(k).ok_or((R_BIND_EXTERN_TYPE, format!("enum `{slime}` layout unavailable")))?;
                let rpath = self.rust_type_path(key, slime)?;
                if el.is_unit_only {
                    if p.pass == PassMode::MutRef {
                        let dec_arms = el
                            .variants
                            .iter()
                            .enumerate()
                            .map(|(vi, v)| format!("{vi}i32 => {rpath}::{}", v.rust_name))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let enc_arms = el
                            .variants
                            .iter()
                            .enumerate()
                            .map(|(vi, v)| format!("{rpath}::{} => {vi}i32", v.rust_name))
                            .collect::<Vec<_>>()
                            .join(", ");
                        return Ok(LoweredArg {
                            c_params: vec![CAbiParam {
                                name: pname.clone(),
                                slime_ty: "MutPtr<i32>".to_owned(),
                                rust_ty: "*mut i32".to_owned(),
                                pointer_kind: Some(PointerKind::MutPtr),
                            }],
                            prelude: format!(
                                "if {pname}.is_null() {{ return SLIME_ABI_ERR_NULL_PTR; }}\n    \
                                 if ({pname} as usize) % core::mem::align_of::<i32>() != 0 {{ return SLIME_ABI_ERR_INVALID_ALIGN; }}\n    \
                                 let mut {pname}_val = match unsafe {{ *{pname} }} {{ {dec_arms}, _ => return {err_ret} }};"
                            ),
                            expr: format!("&mut {pname}_val"),
                            postlude: format!(
                                "let __wb_tag = match {pname}_val {{ {enc_arms}, _ => return {err_ret} }}; unsafe {{ {pname}.write(__wb_tag); }}"
                            ),
                        });
                    }
                    let arms = el
                        .variants
                        .iter()
                        .enumerate()
                        .map(|(vi, v)| format!("{vi}i32 => {rpath}::{}", v.rust_name))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let expr = if p.pass == PassMode::Ref {
                        format!("&{pname}_val")
                    } else {
                        format!("{pname}_val")
                    };
                    return Ok(LoweredArg {
                        c_params: vec![CAbiParam {
                            name: pname.clone(),
                            slime_ty: "i32".to_owned(),
                            rust_ty: "i32".to_owned(),
                            pointer_kind: None,
                        }],
                        prelude: format!(
                            "let {pname}_val = match {pname} {{ {arms}, _ => return {err_ret} }};"
                        ),
                        expr,
                        postlude: String::new(),
                    });
                }
                if p.pass == PassMode::MutRef {
                    return Err((R_BIND_EXTERN_TYPE, format!("`&mut {slime}` payload enum parameter requires manual glue")));
                }
                let mut arms = Vec::with_capacity(el.variants.len());
                for (vi, v) in el.variants.iter().enumerate() {
                    if v.fields.is_empty() {
                        arms.push(format!("{vi}i32 => {{ if {pname}_bytes.len() != 0 {{ return {err_ret}; }} {rpath}::{} }}", v.rust_name));
                    } else {
                        let mut stmts = vec![format!("let mut {pname}_off = 0usize;")];
                        let bytes_id = format!("{pname}_bytes");
                        let off_id = format!("{pname}_off");
                        let mut dec = DecodeState { bytes: &bytes_id, off: &off_id, err_ret, stmts: &mut stmts, seq: 0 };
                        let mut ctor_fields = Vec::with_capacity(v.fields.len());
                        for ft in &v.fields {
                            let e = self.emit_le_decode_expr(ft, &mut dec, 0)?;
                            ctor_fields.push(e);
                        }
                        stmts.push(format!("if {pname}_off != {pname}_bytes.len() {{ return {err_ret}; }}"));
                        if v.is_struct {
                            let pairs = v
                                .field_names
                                .iter()
                                .zip(ctor_fields.iter())
                                .map(|(fnm, val)| format!("{fnm}: {val}"))
                                .collect::<Vec<_>>()
                                .join(", ");
                            arms.push(format!(
                                "{vi}i32 => {{ {} {rpath}::{} {{ {pairs} }} }}",
                                stmts.join(" "),
                                v.rust_name
                            ));
                        } else {
                            arms.push(format!(
                                "{vi}i32 => {{ {} {rpath}::{}({}) }}",
                                stmts.join(" "),
                                v.rust_name,
                                ctor_fields.join(", ")
                            ));
                        }
                    }
                }
                let expr = if p.pass == PassMode::Ref {
                    format!("&{pname}_val")
                } else {
                    format!("{pname}_val")
                };
                Ok(LoweredArg {
                    c_params: vec![
                        CAbiParam {
                            name: format!("{pname}_tag"),
                            slime_ty: "i32".to_owned(),
                            rust_ty: "i32".to_owned(),
                            pointer_kind: None,
                        },
                        CAbiParam {
                            name: format!("{pname}_ptr"),
                            slime_ty: "Ptr<u8>".to_owned(),
                            rust_ty: "*const u8".to_owned(),
                            pointer_kind: Some(PointerKind::ConstPtr),
                        },
                        CAbiParam {
                            name: format!("{pname}_len"),
                            slime_ty: "usize".to_owned(),
                            rust_ty: "usize".to_owned(),
                            pointer_kind: None,
                        },
                    ],
                    prelude: format!(
                        "let {pname}_bytes = match unsafe {{ borrow_slice({pname}_ptr, {pname}_len) }} {{ Ok(b) => b, Err(e) => return e }};\n    \
                         let {pname}_val = match {pname}_tag {{ {}, _ => return {err_ret} }};",
                        arms.join(", ")
                    ),
                    expr,
                    postlude: String::new(),
                })
            }
            MappedType::Option(inner) => {
                if p.pass == PassMode::MutRef || matches!(inner.as_ref(), MappedType::Slice { mutable: true, .. }) {
                    return Err((R_BIND_EXTERN_TYPE, "mutable Option parameter requires explicit glue".to_owned()));
                }
                let inner_spec = ParamSpec {
                    name: format!("{pname}_inner"),
                    ty: (**inner).clone(),
                    pass: PassMode::ByValue,
                };
                let lowered = self.lower_sync_param(&inner_spec)?;
                if !lowered.postlude.is_empty() {
                    return Err((R_BIND_EXTERN_TYPE, "Option parameter with writeback requires explicit glue".to_owned()));
                }
                let mut c_params = vec![CAbiParam {
                    name: format!("{pname}_is_some"),
                    slime_ty: "u32".to_owned(),
                    rust_ty: "u32".to_owned(),
                    pointer_kind: None,
                }];
                c_params.extend(lowered.c_params);
                let expr = if p.pass == PassMode::Ref {
                    format!("&{pname}_opt")
                } else {
                    format!("{pname}_opt")
                };
                Ok(LoweredArg {
                    c_params,
                    prelude: format!(
                        "let {pname}_opt = if {pname}_is_some != 0 {{ {} Some({}) }} else {{ None }};",
                        lowered.prelude, lowered.expr
                    ),
                    expr,
                    postlude: String::new(),
                })
            }
            MappedType::Result(ok, err) => {
                if p.pass == PassMode::MutRef
                    || matches!(ok.as_ref(), MappedType::Slice { mutable: true, .. })
                    || matches!(err.as_ref(), MappedType::Slice { mutable: true, .. })
                {
                    return Err((R_BIND_EXTERN_TYPE, "mutable Result parameter requires explicit glue".to_owned()));
                }
                let ok_l = self.lower_sync_param(&ParamSpec {
                    name: format!("{pname}_ok"),
                    ty: (**ok).clone(),
                    pass: PassMode::ByValue,
                })?;
                let err_l = self.lower_sync_param(&ParamSpec {
                    name: format!("{pname}_err"),
                    ty: (**err).clone(),
                    pass: PassMode::ByValue,
                })?;
                let mut c_params = vec![CAbiParam {
                    name: format!("{pname}_is_ok"),
                    slime_ty: "u32".to_owned(),
                    rust_ty: "u32".to_owned(),
                    pointer_kind: None,
                }];
                c_params.extend(ok_l.c_params);
                c_params.extend(err_l.c_params);
                let expr = if p.pass == PassMode::Ref {
                    format!("&{pname}_res")
                } else {
                    format!("{pname}_res")
                };
                Ok(LoweredArg {
                    c_params,
                    prelude: format!(
                        "let {pname}_res = if {pname}_is_ok != 0 {{ {} Ok({}) }} else {{ {} Err({}) }};",
                        ok_l.prelude, ok_l.expr, err_l.prelude, err_l.expr
                    ),
                    expr,
                    postlude: String::new(),
                })
            }
            _ => Err((
                R_BIND_EXTERN_TYPE,
                "parameter type requires explicit C trampoline".to_owned(),
            )),
        }
    }

    fn construct_value_from_vars(
        &self,
        ty: &MappedType,
        vars: &[(String, String)],
        depth: usize,
        slot: &mut usize,
        pre: &mut String,
    ) -> Result<String, (&'static str, String)> {
        if depth > 8 {
            return Err((R_BIND_EXTERN_TYPE, "value struct nesting depth exceeded".to_owned()));
        }
        match ty {
            MappedType::Unit => Ok("()".to_owned()),
            MappedType::Scalar { .. } => {
                let (name, dec) = vars.get(*slot).ok_or((R_BIND_EXTERN_TYPE, "slot underflow".to_owned()))?;
                *slot += 1;
                let vname = format!("{name}_dv");
                let _ = writeln!(pre, "let {vname} = {dec};");
                Ok(vname)
            }
            MappedType::Enum { key, slime } => {
                let k = key.as_ref().ok_or((R_BIND_EXTERN_TYPE, format!("missing enum `{slime}`")))?;
                let el = self.enum_layouts.get(k).ok_or((R_BIND_EXTERN_TYPE, format!("enum `{slime}` layout unavailable")))?;
                let rpath = self.rust_type_path(key, slime)?;
                let (name, dec) = vars.get(*slot).ok_or((R_BIND_EXTERN_TYPE, "slot underflow".to_owned()))?;
                *slot += 1;
                let arms = el
                    .variants
                    .iter()
                    .enumerate()
                    .map(|(vi, v)| format!("{vi}i32 => {rpath}::{}", v.rust_name))
                    .collect::<Vec<_>>()
                    .join(", ");
                let vname = format!("{name}_ev");
                let _ = writeln!(pre, "let {vname} = match {dec} {{ {arms}, _ => return SLIME_ABI_ERR_INVALID_ARG }};");
                Ok(vname)
            }
            MappedType::Array { elem, len } => {
                let mut items = Vec::with_capacity(*len);
                for _ in 0..*len {
                    items.push(self.construct_value_from_vars(elem, vars, depth + 1, slot, pre)?);
                }
                Ok(format!("[{}]", items.join(", ")))
            }
            MappedType::ValueStruct { key, slime } => {
                let rpath = self.rust_type_path(key, slime)?;
                let k = key.as_ref().ok_or((R_BIND_EXTERN_TYPE, format!("missing struct `{slime}`")))?;
                let layout = self.struct_layouts.get(k).ok_or((R_BIND_EXTERN_TYPE, format!("struct `{slime}` layout unavailable")))?;
                match layout {
                    StructLayout::Unit => Ok(rpath),
                    StructLayout::Plain(fields) => {
                        let mut inits = Vec::with_capacity(fields.len());
                        for f in fields {
                            let e = self.construct_value_from_vars(&f.ty, vars, depth + 1, slot, pre)?;
                            inits.push(format!("{}: {e}", f.rust_name));
                        }
                        Ok(format!("{rpath} {{ {} }}", inits.join(", ")))
                    }
                    StructLayout::Tuple(fields) => {
                        let mut inits = Vec::with_capacity(fields.len());
                        for f in fields {
                            inits.push(self.construct_value_from_vars(&f.ty, vars, depth + 1, slot, pre)?);
                        }
                        Ok(format!("{rpath}({})", inits.join(", ")))
                    }
                }
            }
            _ => Err((R_BIND_EXTERN_TYPE, "mutable struct field not value-reconstructible".to_owned())),
        }
    }

    fn is_flat_value_ret(&self, ty: &MappedType) -> bool {
        let mut out_params = Vec::new();
        let mut nc = Vec::new();
        let mut wr = Vec::new();
        let mut out = EncodeOut { params: &mut out_params, null_checks: &mut nc, writes: &mut wr, prefix: "out", slot: 0 };
        self.emit_encode_value_checked(ty, "__v", &mut out, 0).is_ok()
    }

    fn owned_buf_info(&self, ty: &MappedType) -> Option<(FreeHelper, String)> {
        match ty {
            MappedType::OwnedString => Some((FreeHelper::Bytes, "v.into_bytes().into_boxed_slice()".to_owned())),
            MappedType::Vec { elem } => {
                let rust = is_supported_scalar_vec_elem(elem)?;
                let conv = match rust {
                    "bool" => "v.into_iter().map(u8::from).collect::<Vec<u8>>().into_boxed_slice()".to_owned(),
                    "char" => "v.into_iter().map(|c| c as u32).collect::<Vec<u32>>().into_boxed_slice()".to_owned(),
                    _ => "v.into_boxed_slice()".to_owned(),
                };
                Some((vec_free_helper(rust), conv))
            }
            _ => None,
        }
    }

    fn emit_async_serialize(&self, ty: &MappedType, val: &str) -> Result<String, (&'static str, String)> {
        match ty {
            MappedType::Unit => Ok("Vec::new()".to_owned()),
            MappedType::Scalar { rust, .. } => match rust.as_str() {
                "bool" => Ok(format!("vec![u8::from({val})]")),
                "char" => Ok(format!("({val} as u32).to_le_bytes().to_vec()")),
                _ => Ok(format!("{val}.to_le_bytes().to_vec()")),
            },
            MappedType::OwnedString => Ok(format!("{val}.into_bytes()")),
            MappedType::Handle { .. } => Ok(format!(
                "(Box::into_raw(Box::new({val})) as usize).to_le_bytes().to_vec()"
            )),
            MappedType::Vec { elem } => {
                let Some(rust) = is_supported_scalar_vec_elem(elem) else {
                    return Err((R_BIND_EXTERN_TYPE, "async Vec return requires scalar element type".to_owned()));
                };
                Ok(format!(
                    "{{ let mut __b = Vec::new(); for __e in {val} {{ __b.extend_from_slice(&{}); }} __b }}",
                    scalar_to_le_expr(rust, "__e")
                ))
            }
            MappedType::Enum { key, slime } => {
                let k = key.as_ref().ok_or((R_BIND_EXTERN_TYPE, format!("missing enum `{slime}`")))?;
                let el = self.enum_layouts.get(k).ok_or((R_BIND_EXTERN_TYPE, format!("enum `{slime}` layout unavailable")))?;
                let rpath = self.rust_type_path(key, slime)?;
                if el.is_unit_only {
                    let arms = el
                        .variants
                        .iter()
                        .enumerate()
                        .map(|(vi, v)| format!("{rpath}::{} => {vi}i32", v.rust_name))
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Ok(format!(
                        "(match {val} {{ {arms}, _ => -1i32 }}).to_le_bytes().to_vec()"
                    ));
                }
                let mut arms = Vec::with_capacity(el.variants.len());
                for (vi, v) in el.variants.iter().enumerate() {
                    let mut stmts = vec![format!("let mut __eb = ({vi}i32).to_le_bytes().to_vec();")];
                    if v.fields.is_empty() {
                        arms.push(format!("{rpath}::{} => {{ {} __eb }}", v.rust_name, stmts.join(" ")));
                    } else {
                        let binds = (0..v.fields.len()).map(|i| format!("__ev{i}")).collect::<Vec<_>>();
                        for (i, ft) in v.fields.iter().enumerate() {
                            self.emit_le_encode_stmts(ft, &binds[i], "__eb", 0, &mut stmts)?;
                        }
                        if v.is_struct {
                            let pat = v
                                .field_names
                                .iter()
                                .zip(binds.iter())
                                .map(|(fnm, bv)| format!("{fnm}: {bv}"))
                                .collect::<Vec<_>>()
                                .join(", ");
                            arms.push(format!(
                                "{rpath}::{} {{ {pat} }} => {{ {} __eb }}",
                                v.rust_name,
                                stmts.join(" ")
                            ));
                        } else {
                            arms.push(format!(
                                "{rpath}::{}({}) => {{ {} __eb }}",
                                v.rust_name,
                                binds.join(", "),
                                stmts.join(" ")
                            ));
                        }
                    }
                }
                Ok(format!("match {val} {{ {}, _ => Vec::new() }}", arms.join(", ")))
            }
            MappedType::ValueStruct { .. } => {
                let mut stmts = vec!["let mut __b = Vec::new();".to_owned()];
                self.emit_le_encode_stmts(ty, val, "__b", 0, &mut stmts)?;
                stmts.push("__b".to_owned());
                Ok(format!("{{ {} }}", stmts.join(" ")))
            }
            MappedType::Option(inner) => {
                let payload = self.emit_async_serialize(inner, "__v")?;
                Ok(format!(
                    "match {val} {{ Some(__v) => {{ let mut __b = vec![1u8]; __b.extend_from_slice(&{payload}); __b }}, None => vec![0u8] }}"
                ))
            }
            MappedType::Result(ok, err) => {
                let ok_p = self.emit_async_serialize(ok, "__v")?;
                let err_p = self.emit_async_serialize(err, "__e")?;
                Ok(format!(
                    "match {val} {{ Ok(__v) => {{ let mut __b = vec![1u8]; __b.extend_from_slice(&{ok_p}); __b }}, Err(__e) => {{ let mut __b = vec![0u8]; __b.extend_from_slice(&{err_p}); __b }} }}"
                ))
            }
            _ => Err((
                R_BIND_EXTERN_TYPE,
                "async return type requires explicit serialization trampoline".to_owned(),
            )),
        }
    }

    fn build_shim_call(
        &self,
        target: &str,
        params: &[ParamSpec],
        ret: &MappedType,
        is_async: bool,
        is_unsafe: bool,
    ) -> Result<BuiltShim, (&'static str, String)> {
        self.build_shim_call_with_expr(params, ret, is_async, move |args| {
            let call = format!("{target}({})", args.join(", "));
            if is_unsafe {
                format!("unsafe {{ {call} }}")
            } else {
                call
            }
        })
    }

    pub(super) fn build_shim_call_with_expr(
        &self,
        params: &[ParamSpec],
        ret: &MappedType,
        is_async: bool,
        build_call: impl FnOnce(&[String]) -> String,
    ) -> Result<BuiltShim, (&'static str, String)> {
        if is_async {
            let eff_ret = match ret {
                MappedType::Future(inner) => inner.as_ref(),
                other => other,
            };
            let needs_handle_cb = async_type_contains_handle(eff_ret);
            self.ensure_async_handles_send(eff_ret)?;
            let mut c_params = Vec::new();
            let mut preludes = Vec::new();
            let mut call_args = Vec::new();
            for p in params {
                if p.pass != PassMode::ByValue {
                    return Err((
                        R_BIND_EXTERN_TYPE,
                        "async function with borrowed reference parameter requires explicit copy/pin trampoline".to_owned(),
                    ));
                }
                match &p.ty {
                    MappedType::Scalar { .. }
                    | MappedType::ValueStruct { .. }
                    | MappedType::OwnedString
                    | MappedType::Vec { .. } => {
                        let lowered = self.lower_sync_param(p)?;
                        c_params.extend(lowered.c_params);
                        if !lowered.prelude.is_empty() {
                            preludes.push(lowered.prelude);
                        }
                        call_args.push(lowered.expr);
                    }
                    MappedType::Handle { key, slime } => {
                        if let Some(k) = key {
                            if !self.handle_is_send(k) {
                                return Err((
                                    R_BIND_EXTERN_TYPE,
                                    format!("async handle parameter `{slime}` is not Send"),
                                ));
                            }
                        }
                        let lowered = self.lower_sync_param(p)?;
                        c_params.extend(lowered.c_params);
                        if !lowered.prelude.is_empty() {
                            preludes.push(lowered.prelude);
                        }
                        call_args.push(lowered.expr);
                    }
                    MappedType::Enum { key, slime } => {
                        let k = key.as_ref().ok_or((R_BIND_EXTERN_TYPE, format!("missing enum `{slime}`")))?;
                        let el = self.enum_layouts.get(k).ok_or((R_BIND_EXTERN_TYPE, format!("enum `{slime}` unavailable")))?;
                        if !el.is_unit_only {
                            return Err((
                                R_BIND_EXTERN_TYPE,
                                "async function with payload enum parameter requires explicit trampoline".to_owned(),
                            ));
                        }
                        let lowered = self.lower_sync_param(p)?;
                        c_params.extend(lowered.c_params);
                        if !lowered.prelude.is_empty() {
                            preludes.push(lowered.prelude);
                        }
                        call_args.push(lowered.expr);
                    }
                    _ => {
                        return Err((
                            R_BIND_EXTERN_TYPE,
                            "async function requires Send value arguments (borrowed args need explicit trampoline)".to_owned(),
                        ));
                    }
                }
            }
            let ser = self.emit_async_serialize(eff_ret, "__out")?;
            c_params.push(CAbiParam {
                name: "cancel".to_owned(),
                slime_ty: "Ptr<u8>".to_owned(),
                rust_ty: "*const SlimeCancelToken".to_owned(),
                pointer_kind: Some(PointerKind::ConstPtr),
            });
            c_params.push(CAbiParam {
                name: "on_done".to_owned(),
                slime_ty: "Ptr<u8>".to_owned(),
                rust_ty: "SlimeCompletionFn".to_owned(),
                pointer_kind: Some(PointerKind::ConstPtr),
            });
            c_params.push(CAbiParam {
                name: "user_data".to_owned(),
                slime_ty: "MutPtr<u8>".to_owned(),
                rust_ty: "*mut core::ffi::c_void".to_owned(),
                pointer_kind: Some(PointerKind::MutPtr),
            });
            let rust_sig = c_params
                .iter()
                .map(|p| format!("{}: {}", p.name, p.rust_ty))
                .collect::<Vec<_>>()
                .join(", ");
            let cb_guard = if needs_handle_cb {
                "    if on_done.is_none() { return SLIME_ABI_ERR_NULL_PTR; }\n"
            } else {
                ""
            };
            let pre = if preludes.is_empty() {
                String::new()
            } else {
                format!("    {}\n", preludes.join("\n    "))
            };
            let raw_call = build_call(&call_args);
            let rust_code = format!(
                "#[no_mangle] pub extern \"C\" fn __SYM__({rust_sig}) -> i32 {{\n\
                 {cb_guard}{pre}\
                 \x20   let __cancel_addr = if cancel.is_null() {{ 0 }} else {{ cancel as usize }};\n\
                 \x20   let __slot = match reserve_async_slot(__cancel_addr) {{ Ok(s) => s, Err(e) => return e }};\n\
                 \x20   match catch_unwind(AssertUnwindSafe(|| {raw_call})) {{\n\
                 \x20       Ok(fut) => {{\n\
                 \x20           __slot.commit(async move {{ let __out = fut.await; {ser} }}, NEXT_TASK_ID.fetch_add(1, Ordering::Relaxed), __cancel_addr, on_done, None, user_data);\n\
                 \x20           SLIME_ABI_OK\n\
                 \x20       }}\n\
                 \x20       Err(_) => SLIME_ABI_ERR_PANIC,\n\
                 \x20   }}\n\
                 }}"
            );
            return Ok(BuiltShim {
                c_params,
                slime_ret: "i32",
                ret_pointer_kind: None,
                rust_code,
                free_helpers: Vec::new(),
            });
        }

        let mut c_params = Vec::new();
        let mut preludes = Vec::new();
        let mut postludes = Vec::new();
        let mut call_args = Vec::new();
        for p in params {
            let lowered = self.lower_sync_param(p)?;
            c_params.extend(lowered.c_params);
            if !lowered.prelude.is_empty() {
                preludes.push(lowered.prelude);
            }
            if !lowered.postlude.is_empty() {
                postludes.push(lowered.postlude);
            }
            call_args.push(lowered.expr);
        }
        let pre = if preludes.is_empty() {
            String::new()
        } else {
            format!("    {}\n", preludes.join("\n    "))
        };
        let post = if postludes.is_empty() {
            String::new()
        } else {
            format!("            {}\n", postludes.join("\n            "))
        };
        let raw_call = build_call(&call_args);

        // 1. Flat value returns (Unit, Scalar, ValueStruct, unit Enum, Array of flat values).
        if matches!(ret, MappedType::Unit) {
            let rust_sig = join_rust_params(&c_params);
            let rust_code = format!(
                "#[no_mangle] pub extern \"C\" fn __SYM__({rust_sig}) -> i32 {{\n\
                 {pre}\
                 \x20   match catch_unwind(AssertUnwindSafe(|| {raw_call})) {{\n\
                 \x20       Ok(()) => {{\n{post}            SLIME_ABI_OK\n        }}\n\
                 \x20       Err(_) => SLIME_ABI_ERR_PANIC,\n\
                 \x20   }}\n\
                 }}"
            );
            return Ok(BuiltShim { c_params, slime_ret: "i32", ret_pointer_kind: None, rust_code, free_helpers: Vec::new() });
        }
        if self.is_flat_value_ret(ret) {
            let mut null_checks = Vec::new();
            let mut writes = Vec::new();
            let mut out = EncodeOut { params: &mut c_params, null_checks: &mut null_checks, writes: &mut writes, prefix: "out_val", slot: 0 };
            self.emit_encode_value_checked(ret, "__val", &mut out, 0)?;
            let nc = if null_checks.is_empty() {
                String::new()
            } else {
                format!("    if {} {{ return SLIME_ABI_ERR_NULL_PTR; }}\n", null_checks.join(" || "))
            };
            let wr = writes.join("\n            ");
            let rust_sig = join_rust_params(&c_params);
            let rust_code = format!(
                "#[no_mangle] pub extern \"C\" fn __SYM__({rust_sig}) -> i32 {{\n\
                 {nc}{pre}\
                 \x20   match catch_unwind(AssertUnwindSafe(|| {raw_call})) {{\n\
                 \x20       Ok(__val) => {{\n{post}            {wr}\n            SLIME_ABI_OK\n        }}\n\
                 \x20       Err(_) => SLIME_ABI_ERR_PANIC,\n\
                 \x20   }}\n\
                 }}"
            );
            return Ok(BuiltShim { c_params, slime_ret: "i32", ret_pointer_kind: None, rust_code, free_helpers: Vec::new() });
        }

        // 2. Payload Enum return (canonical LE buffer encoding).
        if let MappedType::Enum { key, slime } = ret {
            let k = key.as_ref().ok_or((R_BIND_EXTERN_TYPE, format!("missing enum `{slime}`")))?;
            let el = self.enum_layouts.get(k).ok_or((R_BIND_EXTERN_TYPE, format!("enum `{slime}` layout unavailable")))?;
            let rpath = self.rust_type_path(key, slime)?;
            let mut arms = Vec::with_capacity(el.variants.len());
            for (vi, v) in el.variants.iter().enumerate() {
                if v.fields.is_empty() {
                    arms.push(format!("{rpath}::{} => ({vi}i32, Vec::new())", v.rust_name));
                } else {
                    let binds = (0..v.fields.len()).map(|i| format!("__ev{i}")).collect::<Vec<_>>();
                    let mut stmts = vec!["let mut __eb = Vec::new();".to_owned()];
                    for (i, ft) in v.fields.iter().enumerate() {
                        self.emit_le_encode_stmts(ft, &binds[i], "__eb", 0, &mut stmts)?;
                    }
                    if v.is_struct {
                        let pat = v
                            .field_names
                            .iter()
                            .zip(binds.iter())
                            .map(|(fnm, bv)| format!("{fnm}: {bv}"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        arms.push(format!(
                            "{rpath}::{} {{ {pat} }} => {{ {} ({vi}i32, __eb) }}",
                            v.rust_name,
                            stmts.join(" ")
                        ));
                    } else {
                        arms.push(format!(
                            "{rpath}::{}({}) => {{ {} ({vi}i32, __eb) }}",
                            v.rust_name,
                            binds.join(", "),
                            stmts.join(" ")
                        ));
                    }
                }
            }
            c_params.push(CAbiParam { name: "out_tag".to_owned(), slime_ty: "MutPtr<i32>".to_owned(), rust_ty: "*mut i32".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
            c_params.push(CAbiParam { name: "out_buf".to_owned(), slime_ty: "MutPtr<u8>".to_owned(), rust_ty: "*mut u8".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
            c_params.push(CAbiParam { name: "out_cap".to_owned(), slime_ty: "usize".to_owned(), rust_ty: "usize".to_owned(), pointer_kind: None });
            c_params.push(CAbiParam { name: "out_len".to_owned(), slime_ty: "MutPtr<usize>".to_owned(), rust_ty: "*mut usize".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
            let rust_sig = join_rust_params(&c_params);
            let rust_code = format!(
                "#[no_mangle] pub extern \"C\" fn __SYM__({rust_sig}) -> i32 {{\n\
                 \x20   if out_tag.is_null() || out_len.is_null() {{ return SLIME_ABI_ERR_NULL_PTR; }}\n\
                 {pre}\
                 \x20   match catch_unwind(AssertUnwindSafe(|| {raw_call})) {{\n\
                 \x20       Ok(__val) => {{\n\
                 {post}            let (__tag, __bytes) = match __val {{ {}, _ => return SLIME_ABI_ERR_INVALID_ARG }};\n\
                 \x20           unsafe {{ out_tag.write(__tag); out_len.write(__bytes.len()); }}\n\
                 \x20           if !__bytes.is_empty() {{\n\
                 \x20               if __bytes.len() > out_cap {{ return SLIME_ABI_ERR_BUFFER_TOO_SMALL; }}\n\
                 \x20               if out_buf.is_null() {{ return SLIME_ABI_ERR_NULL_PTR; }}\n\
                 \x20               unsafe {{ core::ptr::copy_nonoverlapping(__bytes.as_ptr(), out_buf, __bytes.len()); }}\n\
                 \x20           }}\n\
                 \x20           SLIME_ABI_OK\n\
                 \x20       }}\n\
                 \x20       Err(_) => SLIME_ABI_ERR_PANIC,\n\
                 \x20   }}\n\
                 }}",
                arms.join(", ")
            );
            return Ok(BuiltShim { c_params, slime_ret: "i32", ret_pointer_kind: None, rust_code, free_helpers: Vec::new() });
        }

        // 3. Handle return (`Box::into_raw(Box::new(v))` with panic-safe `out_status`).
        if let MappedType::Handle { .. } = ret {
            c_params.push(CAbiParam { name: "out_status".to_owned(), slime_ty: "MutPtr<i32>".to_owned(), rust_ty: "*mut i32".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
            let pre_ptr = rewrite_pre_err_to_null(&pre, "out_status");
            let post_ptr = rewrite_pre_err_to_null(&post, "out_status");
            let rust_sig = join_rust_params(&c_params);
            let rust_code = format!(
                "#[no_mangle] pub extern \"C\" fn __SYM__({rust_sig}) -> *mut core::ffi::c_void {{\n\
                 \x20   if out_status.is_null() {{ return core::ptr::null_mut(); }}\n\
                 {pre_ptr}\
                 \x20   match catch_unwind(AssertUnwindSafe(|| {raw_call})) {{\n\
                 \x20       Ok(__val) => {{\n{post_ptr}            unsafe {{ out_status.write(SLIME_ABI_OK); }}\n            Box::into_raw(Box::new(__val)) as *mut core::ffi::c_void\n        }}\n\
                 \x20       Err(_) => {{ unsafe {{ out_status.write(SLIME_ABI_ERR_PANIC); }} core::ptr::null_mut() }}\n\
                 \x20   }}\n\
                 }}"
            );
            return Ok(BuiltShim { c_params, slime_ret: "MutPtr<u8>", ret_pointer_kind: Some(PointerKind::MutPtr), rust_code, free_helpers: Vec::new() });
        }

        // 4. Owned String / Vec<scalar> buffer return (freed via emitted `*_free(ptr, len)`).
        if let Some((helper, box_expr)) = self.owned_buf_info(ret) {
            c_params.push(CAbiParam { name: "out_len".to_owned(), slime_ty: "MutPtr<usize>".to_owned(), rust_ty: "*mut usize".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
            c_params.push(CAbiParam { name: "out_status".to_owned(), slime_ty: "MutPtr<i32>".to_owned(), rust_ty: "*mut i32".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
            let pre_ptr = rewrite_pre_err_to_null(&pre, "out_status");
            let post_ptr = rewrite_pre_err_to_null(&post, "out_status");
            let rust_sig = join_rust_params(&c_params);
            let rust_code = format!(
                "#[no_mangle] pub extern \"C\" fn __SYM__({rust_sig}) -> *mut u8 {{\n\
                 \x20   if out_status.is_null() || out_len.is_null() {{ return core::ptr::null_mut(); }}\n\
                 {pre_ptr}\
                 \x20   match catch_unwind(AssertUnwindSafe(|| {raw_call})) {{\n\
                 \x20       Ok(v) => {{\n{post_ptr}            let __b = {box_expr};\n            let __len = __b.len();\n            unsafe {{ out_len.write(__len); out_status.write(SLIME_ABI_OK); }}\n            if __len == 0 {{ core::ptr::null_mut() }} else {{ Box::into_raw(__b) as *mut u8 }}\n        }}\n\
                 \x20       Err(_) => {{ unsafe {{ out_len.write(0); out_status.write(SLIME_ABI_ERR_PANIC); }} core::ptr::null_mut() }}\n\
                 \x20   }}\n\
                 }}"
            );
            return Ok(BuiltShim { c_params, slime_ret: "MutPtr<u8>", ret_pointer_kind: Some(PointerKind::MutPtr), rust_code, free_helpers: vec![helper] });
        }

        // 5. Option<T> return.
        if let MappedType::Option(inner) = ret {
            if self.is_flat_value_ret(inner) {
                c_params.push(CAbiParam { name: "out_is_some".to_owned(), slime_ty: "MutPtr<i32>".to_owned(), rust_ty: "*mut i32".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
                let mut null_checks = vec!["out_is_some.is_null()".to_owned()];
                let mut writes = Vec::new();
                let mut out = EncodeOut { params: &mut c_params, null_checks: &mut null_checks, writes: &mut writes, prefix: "out_val", slot: 0 };
                self.emit_encode_value_checked(inner, "__v", &mut out, 0)?;
                let rust_sig = join_rust_params(&c_params);
                let rust_code = format!(
                    "#[no_mangle] pub extern \"C\" fn __SYM__({rust_sig}) -> i32 {{\n\
                     \x20   if {} {{ return SLIME_ABI_ERR_NULL_PTR; }}\n\
                     {pre}\
                     \x20   match catch_unwind(AssertUnwindSafe(|| {raw_call})) {{\n\
                     \x20       Ok(Some(__v)) => {{\n{post}            unsafe {{ out_is_some.write(1); }}\n            {}\n            SLIME_ABI_OK\n        }}\n\
                     \x20       Ok(None) => {{\n{post}            unsafe {{ out_is_some.write(0); }}\n            SLIME_ABI_OK\n        }}\n\
                     \x20       Err(_) => SLIME_ABI_ERR_PANIC,\n\
                     \x20   }}\n\
                     }}",
                    null_checks.join(" || "),
                    writes.join("\n            ")
                );
                return Ok(BuiltShim { c_params, slime_ret: "i32", ret_pointer_kind: None, rust_code, free_helpers: Vec::new() });
            }
            if matches!(inner.as_ref(), MappedType::Handle { .. }) {
                c_params.push(CAbiParam { name: "out_status".to_owned(), slime_ty: "MutPtr<i32>".to_owned(), rust_ty: "*mut i32".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
                let pre_ptr = rewrite_pre_err_to_null(&pre, "out_status");
                let post_ptr = rewrite_pre_err_to_null(&post, "out_status");
                let rust_sig = join_rust_params(&c_params);
                let rust_code = format!(
                    "#[no_mangle] pub extern \"C\" fn __SYM__({rust_sig}) -> *mut core::ffi::c_void {{\n\
                     \x20   if out_status.is_null() {{ return core::ptr::null_mut(); }}\n\
                     {pre_ptr}\
                     \x20   match catch_unwind(AssertUnwindSafe(|| {raw_call})) {{\n\
                     \x20       Ok(Some(__v)) => {{\n{post_ptr}            unsafe {{ out_status.write(1); }}\n            Box::into_raw(Box::new(__v)) as *mut core::ffi::c_void\n        }}\n\
                     \x20       Ok(None) => {{\n{post_ptr}            unsafe {{ out_status.write(0); }}\n            core::ptr::null_mut()\n        }}\n\
                     \x20       Err(_) => {{ unsafe {{ out_status.write(SLIME_ABI_ERR_PANIC); }} core::ptr::null_mut() }}\n\
                     \x20   }}\n\
                     }}"
                );
                return Ok(BuiltShim { c_params, slime_ret: "MutPtr<u8>", ret_pointer_kind: Some(PointerKind::MutPtr), rust_code, free_helpers: Vec::new() });
            }
            if let Some((helper, box_expr)) = self.owned_buf_info(inner) {
                c_params.push(CAbiParam { name: "out_is_some".to_owned(), slime_ty: "MutPtr<i32>".to_owned(), rust_ty: "*mut i32".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
                c_params.push(CAbiParam { name: "out_len".to_owned(), slime_ty: "MutPtr<usize>".to_owned(), rust_ty: "*mut usize".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
                c_params.push(CAbiParam { name: "out_status".to_owned(), slime_ty: "MutPtr<i32>".to_owned(), rust_ty: "*mut i32".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
                let pre_ptr = rewrite_pre_err_to_null(&pre, "out_status");
                let post_ptr = rewrite_pre_err_to_null(&post, "out_status");
                let rust_sig = join_rust_params(&c_params);
                let rust_code = format!(
                    "#[no_mangle] pub extern \"C\" fn __SYM__({rust_sig}) -> *mut u8 {{\n\
                     \x20   if out_status.is_null() || out_is_some.is_null() || out_len.is_null() {{ return core::ptr::null_mut(); }}\n\
                     {pre_ptr}\
                     \x20   match catch_unwind(AssertUnwindSafe(|| {raw_call})) {{\n\
                     \x20       Ok(Some(v)) => {{\n{post_ptr}            let __b = {box_expr};\n            let __len = __b.len();\n            unsafe {{ out_is_some.write(1); out_len.write(__len); out_status.write(SLIME_ABI_OK); }}\n            if __len == 0 {{ core::ptr::null_mut() }} else {{ Box::into_raw(__b) as *mut u8 }}\n        }}\n\
                     \x20       Ok(None) => {{\n{post_ptr}            unsafe {{ out_is_some.write(0); out_len.write(0); out_status.write(SLIME_ABI_OK); }}\n            core::ptr::null_mut()\n        }}\n\
                     \x20       Err(_) => {{ unsafe {{ out_is_some.write(0); out_len.write(0); out_status.write(SLIME_ABI_ERR_PANIC); }} core::ptr::null_mut() }}\n\
                     \x20   }}\n\
                     }}"
                );
                return Ok(BuiltShim { c_params, slime_ret: "MutPtr<u8>", ret_pointer_kind: Some(PointerKind::MutPtr), rust_code, free_helpers: vec![helper] });
            }
        }

        // 6. Result<T, E> return.
        if let MappedType::Result(ok, err) = ret {
            let ok_flat = self.is_flat_value_ret(ok);
            let err_flat = self.is_flat_value_ret(err);
            let ok_handle = matches!(ok.as_ref(), MappedType::Handle { .. });
            let err_handle = matches!(err.as_ref(), MappedType::Handle { .. });
            let ok_buf = self.owned_buf_info(ok);
            let err_buf = self.owned_buf_info(err);

            if ok_flat && err_flat {
                c_params.push(CAbiParam { name: "out_is_ok".to_owned(), slime_ty: "MutPtr<i32>".to_owned(), rust_ty: "*mut i32".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
                let mut nc = vec!["out_is_ok.is_null()".to_owned()];
                let (mut ok_w, mut err_w) = (Vec::new(), Vec::new());
                let mut ok_out = EncodeOut { params: &mut c_params, null_checks: &mut nc, writes: &mut ok_w, prefix: "out_ok", slot: 0 };
                self.emit_encode_value_checked(ok, "__v", &mut ok_out, 0)?;
                let mut err_out = EncodeOut { params: &mut c_params, null_checks: &mut nc, writes: &mut err_w, prefix: "out_err", slot: 0 };
                self.emit_encode_value_checked(err, "__e", &mut err_out, 0)?;
                let rust_sig = join_rust_params(&c_params);
                let rust_code = format!(
                    "#[no_mangle] pub extern \"C\" fn __SYM__({rust_sig}) -> i32 {{\n\
                     \x20   if {} {{ return SLIME_ABI_ERR_NULL_PTR; }}\n\
                     {pre}\
                     \x20   match catch_unwind(AssertUnwindSafe(|| {raw_call})) {{\n\
                     \x20       Ok(Ok(__v)) => {{\n{post}            unsafe {{ out_is_ok.write(1); }}\n            {}\n            SLIME_ABI_OK\n        }}\n\
                     \x20       Ok(Err(__e)) => {{\n{post}            unsafe {{ out_is_ok.write(0); }}\n            {}\n            SLIME_ABI_OK\n        }}\n\
                     \x20       Err(_) => SLIME_ABI_ERR_PANIC,\n\
                     \x20   }}\n\
                     }}",
                    nc.join(" || "),
                    ok_w.join("\n            "),
                    err_w.join("\n            ")
                );
                return Ok(BuiltShim { c_params, slime_ret: "i32", ret_pointer_kind: None, rust_code, free_helpers: Vec::new() });
            }
            if ok_handle && err_flat {
                c_params.push(CAbiParam { name: "out_is_ok".to_owned(), slime_ty: "MutPtr<i32>".to_owned(), rust_ty: "*mut i32".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
                let mut nc = Vec::new();
                let mut err_w = Vec::new();
                let mut err_out = EncodeOut { params: &mut c_params, null_checks: &mut nc, writes: &mut err_w, prefix: "out_err", slot: 0 };
                self.emit_encode_value_checked(err, "__e", &mut err_out, 0)?;
                let nc_check = if nc.is_empty() { String::new() } else { format!(" || {}", nc.join(" || ")) };
                let pre_ptr = rewrite_pre_err_to_null(&pre, "out_is_ok");
                let post_ptr = rewrite_pre_err_to_null(&post, "out_is_ok");
                let rust_sig = join_rust_params(&c_params);
                let rust_code = format!(
                    "#[no_mangle] pub extern \"C\" fn __SYM__({rust_sig}) -> *mut core::ffi::c_void {{\n\
                     \x20   if out_is_ok.is_null(){nc_check} {{ return core::ptr::null_mut(); }}\n\
                     {pre_ptr}\
                     \x20   match catch_unwind(AssertUnwindSafe(|| {raw_call})) {{\n\
                     \x20       Ok(Ok(__v)) => {{\n{post_ptr}            unsafe {{ out_is_ok.write(1); }}\n            Box::into_raw(Box::new(__v)) as *mut core::ffi::c_void\n        }}\n\
                     \x20       Ok(Err(__e)) => {{\n{post_ptr}            unsafe {{ out_is_ok.write(0); }}\n            {}\n            core::ptr::null_mut()\n        }}\n\
                     \x20       Err(_) => {{ unsafe {{ out_is_ok.write(SLIME_ABI_ERR_PANIC); }} core::ptr::null_mut() }}\n\
                     \x20   }}\n\
                     }}",
                    rewrite_pre_err_to_null(&err_w.join("\n            "), "out_is_ok")
                );
                return Ok(BuiltShim { c_params, slime_ret: "MutPtr<u8>", ret_pointer_kind: Some(PointerKind::MutPtr), rust_code, free_helpers: Vec::new() });
            }
            if ok_flat && err_handle {
                c_params.push(CAbiParam { name: "out_is_ok".to_owned(), slime_ty: "MutPtr<i32>".to_owned(), rust_ty: "*mut i32".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
                let mut nc = Vec::new();
                let mut ok_w = Vec::new();
                let mut ok_out = EncodeOut { params: &mut c_params, null_checks: &mut nc, writes: &mut ok_w, prefix: "out_ok", slot: 0 };
                self.emit_encode_value_checked(ok, "__v", &mut ok_out, 0)?;
                let nc_check = if nc.is_empty() { String::new() } else { format!(" || {}", nc.join(" || ")) };
                let pre_ptr = rewrite_pre_err_to_null(&pre, "out_is_ok");
                let post_ptr = rewrite_pre_err_to_null(&post, "out_is_ok");
                let rust_sig = join_rust_params(&c_params);
                let rust_code = format!(
                    "#[no_mangle] pub extern \"C\" fn __SYM__({rust_sig}) -> *mut core::ffi::c_void {{\n\
                     \x20   if out_is_ok.is_null(){nc_check} {{ return core::ptr::null_mut(); }}\n\
                     {pre_ptr}\
                     \x20   match catch_unwind(AssertUnwindSafe(|| {raw_call})) {{\n\
                     \x20       Ok(Ok(__v)) => {{\n{post_ptr}            unsafe {{ out_is_ok.write(1); }}\n            {}\n            core::ptr::null_mut()\n        }}\n\
                     \x20       Ok(Err(__e)) => {{\n{post_ptr}            unsafe {{ out_is_ok.write(0); }}\n            Box::into_raw(Box::new(__e)) as *mut core::ffi::c_void\n        }}\n\
                     \x20       Err(_) => {{ unsafe {{ out_is_ok.write(SLIME_ABI_ERR_PANIC); }} core::ptr::null_mut() }}\n\
                     \x20   }}\n\
                     }}",
                    rewrite_pre_err_to_null(&ok_w.join("\n            "), "out_is_ok")
                );
                return Ok(BuiltShim { c_params, slime_ret: "MutPtr<u8>", ret_pointer_kind: Some(PointerKind::MutPtr), rust_code, free_helpers: Vec::new() });
            }
            if ok_handle && err_handle {
                c_params.push(CAbiParam { name: "out_is_ok".to_owned(), slime_ty: "MutPtr<i32>".to_owned(), rust_ty: "*mut i32".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
                let pre_ptr = rewrite_pre_err_to_null(&pre, "out_is_ok");
                let post_ptr = rewrite_pre_err_to_null(&post, "out_is_ok");
                let rust_sig = join_rust_params(&c_params);
                let rust_code = format!(
                    "#[no_mangle] pub extern \"C\" fn __SYM__({rust_sig}) -> *mut core::ffi::c_void {{\n\
                     \x20   if out_is_ok.is_null() {{ return core::ptr::null_mut(); }}\n\
                     {pre_ptr}\
                     \x20   match catch_unwind(AssertUnwindSafe(|| {raw_call})) {{\n\
                     \x20       Ok(Ok(__v)) => {{\n{post_ptr}            unsafe {{ out_is_ok.write(1); }}\n            Box::into_raw(Box::new(__v)) as *mut core::ffi::c_void\n        }}\n\
                     \x20       Ok(Err(__e)) => {{\n{post_ptr}            unsafe {{ out_is_ok.write(0); }}\n            Box::into_raw(Box::new(__e)) as *mut core::ffi::c_void\n        }}\n\
                     \x20       Err(_) => {{ unsafe {{ out_is_ok.write(SLIME_ABI_ERR_PANIC); }} core::ptr::null_mut() }}\n\
                     \x20   }}\n\
                     }}"
                );
                return Ok(BuiltShim { c_params, slime_ret: "MutPtr<u8>", ret_pointer_kind: Some(PointerKind::MutPtr), rust_code, free_helpers: Vec::new() });
            }
            if let (Some((helper, box_expr)), true) = (ok_buf.clone(), err_flat) {
                c_params.push(CAbiParam { name: "out_is_ok".to_owned(), slime_ty: "MutPtr<i32>".to_owned(), rust_ty: "*mut i32".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
                c_params.push(CAbiParam { name: "out_len".to_owned(), slime_ty: "MutPtr<usize>".to_owned(), rust_ty: "*mut usize".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
                c_params.push(CAbiParam { name: "out_status".to_owned(), slime_ty: "MutPtr<i32>".to_owned(), rust_ty: "*mut i32".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
                let mut nc = Vec::new();
                let mut err_w = Vec::new();
                let mut err_out = EncodeOut { params: &mut c_params, null_checks: &mut nc, writes: &mut err_w, prefix: "out_err", slot: 0 };
                self.emit_encode_value_checked(err, "__e", &mut err_out, 0)?;
                let nc_check = if nc.is_empty() { String::new() } else { format!(" || {}", nc.join(" || ")) };
                let pre_ptr = rewrite_pre_err_to_null(&pre, "out_status");
                let post_ptr = rewrite_pre_err_to_null(&post, "out_status");
                let rust_sig = join_rust_params(&c_params);
                let rust_code = format!(
                    "#[no_mangle] pub extern \"C\" fn __SYM__({rust_sig}) -> *mut u8 {{\n\
                     \x20   if out_status.is_null() || out_is_ok.is_null() || out_len.is_null(){nc_check} {{ return core::ptr::null_mut(); }}\n\
                     {pre_ptr}\
                     \x20   match catch_unwind(AssertUnwindSafe(|| {raw_call})) {{\n\
                     \x20       Ok(Ok(v)) => {{\n{post_ptr}            let __b = {box_expr};\n            let __len = __b.len();\n            unsafe {{ out_is_ok.write(1); out_len.write(__len); out_status.write(SLIME_ABI_OK); }}\n            if __len == 0 {{ core::ptr::null_mut() }} else {{ Box::into_raw(__b) as *mut u8 }}\n        }}\n\
                     \x20       Ok(Err(__e)) => {{\n{post_ptr}            unsafe {{ out_is_ok.write(0); out_len.write(0); out_status.write(SLIME_ABI_OK); }}\n            {}\n            core::ptr::null_mut()\n        }}\n\
                     \x20       Err(_) => {{ unsafe {{ out_is_ok.write(0); out_len.write(0); out_status.write(SLIME_ABI_ERR_PANIC); }} core::ptr::null_mut() }}\n\
                     \x20   }}\n\
                     }}",
                    rewrite_pre_err_to_null(&err_w.join("\n            "), "out_status")
                );
                return Ok(BuiltShim { c_params, slime_ret: "MutPtr<u8>", ret_pointer_kind: Some(PointerKind::MutPtr), rust_code, free_helpers: vec![helper] });
            }
            if let (true, Some((helper, box_expr))) = (ok_flat, err_buf) {
                c_params.push(CAbiParam { name: "out_is_ok".to_owned(), slime_ty: "MutPtr<i32>".to_owned(), rust_ty: "*mut i32".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
                c_params.push(CAbiParam { name: "out_len".to_owned(), slime_ty: "MutPtr<usize>".to_owned(), rust_ty: "*mut usize".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
                c_params.push(CAbiParam { name: "out_status".to_owned(), slime_ty: "MutPtr<i32>".to_owned(), rust_ty: "*mut i32".to_owned(), pointer_kind: Some(PointerKind::MutPtr) });
                let mut nc = Vec::new();
                let mut ok_w = Vec::new();
                let mut ok_out = EncodeOut { params: &mut c_params, null_checks: &mut nc, writes: &mut ok_w, prefix: "out_ok", slot: 0 };
                self.emit_encode_value_checked(ok, "__v", &mut ok_out, 0)?;
                let nc_check = if nc.is_empty() { String::new() } else { format!(" || {}", nc.join(" || ")) };
                let pre_ptr = rewrite_pre_err_to_null(&pre, "out_status");
                let post_ptr = rewrite_pre_err_to_null(&post, "out_status");
                let rust_sig = join_rust_params(&c_params);
                let rust_code = format!(
                    "#[no_mangle] pub extern \"C\" fn __SYM__({rust_sig}) -> *mut u8 {{\n\
                     \x20   if out_status.is_null() || out_is_ok.is_null() || out_len.is_null(){nc_check} {{ return core::ptr::null_mut(); }}\n\
                     {pre_ptr}\
                     \x20   match catch_unwind(AssertUnwindSafe(|| {raw_call})) {{\n\
                     \x20       Ok(Ok(__v)) => {{\n{post_ptr}            unsafe {{ out_is_ok.write(1); out_len.write(0); out_status.write(SLIME_ABI_OK); }}\n            {}\n            core::ptr::null_mut()\n        }}\n\
                     \x20       Ok(Err(v)) => {{\n{post_ptr}            let __b = {box_expr};\n            let __len = __b.len();\n            unsafe {{ out_is_ok.write(0); out_len.write(__len); out_status.write(SLIME_ABI_OK); }}\n            if __len == 0 {{ core::ptr::null_mut() }} else {{ Box::into_raw(__b) as *mut u8 }}\n        }}\n\
                     \x20       Err(_) => {{ unsafe {{ out_is_ok.write(0); out_len.write(0); out_status.write(SLIME_ABI_ERR_PANIC); }} core::ptr::null_mut() }}\n\
                     \x20   }}\n\
                     }}",
                    rewrite_pre_err_to_null(&ok_w.join("\n            "), "out_status")
                );
                return Ok(BuiltShim { c_params, slime_ret: "MutPtr<u8>", ret_pointer_kind: Some(PointerKind::MutPtr), rust_code, free_helpers: vec![helper] });
            }
        }

        Err((
            R_BIND_EXTERN_TYPE,
            format!("return type `{}` requires explicit C trampoline", ret.slime_name()),
        ))
    }
}

fn join_rust_params(params: &[CAbiParam]) -> String {
    params
        .iter()
        .map(|p| format!("{}: {}", p.name, p.rust_ty))
        .collect::<Vec<_>>()
        .join(", ")
}

fn rewrite_pre_err_to_null(pre: &str, status_ptr: &str) -> String {
    pre.replace("return e ", &format!("{{ unsafe {{ {status_ptr}.write(e); }} return core::ptr::null_mut(); }} "))
        .replace("return SLIME_ABI_ERR_NULL_PTR;", &format!("{{ unsafe {{ {status_ptr}.write(SLIME_ABI_ERR_NULL_PTR); }} return core::ptr::null_mut(); }}"))
        .replace("return SLIME_ABI_ERR_INVALID_ALIGN;", &format!("{{ unsafe {{ {status_ptr}.write(SLIME_ABI_ERR_INVALID_ALIGN); }} return core::ptr::null_mut(); }}"))
        .replace("return SLIME_ABI_ERR_INVALID_ARG", &format!("{{ unsafe {{ {status_ptr}.write(SLIME_ABI_ERR_INVALID_ARG); }} return core::ptr::null_mut(); }}"))
        .replace("return SLIME_ABI_ERR_INVALID_UTF8", &format!("{{ unsafe {{ {status_ptr}.write(SLIME_ABI_ERR_INVALID_UTF8); }} return core::ptr::null_mut(); }}"))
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
        | MappedType::ValueStruct { .. }
        | MappedType::Enum { .. }
        | MappedType::Handle { .. } => true,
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

fn is_rust_keyword(s: &str) -> bool {
    matches!(
        s,
        "as" | "break"
            | "const"
            | "continue"
            | "crate"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "Self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
            | "async"
            | "await"
            | "dyn"
            | "abstract"
            | "become"
            | "box"
            | "do"
            | "final"
            | "macro"
            | "override"
            | "priv"
            | "try"
            | "typeof"
            | "unsized"
            | "virtual"
            | "yield"
            | "gen"
    )
}

fn rust_ident(name: &str) -> String {
    if matches!(name, "self" | "Self" | "super" | "crate") {
        format!("{name}_")
    } else if is_rust_keyword(name) {
        format!("r#{name}")
    } else {
        name.to_owned()
    }
}

fn sanitize_param_ident(name: &str, idx: usize) -> String {
    let base = sanitize_ident(name);
    if base == "_" || base.starts_with("out_") || matches!(base.as_str(), "cancel" | "on_done" | "user_data") {
        format!("p{idx}")
    } else {
        format!("p{idx}_{base}")
    }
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
    if is_rust_keyword(&out) {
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
        enum Frame {
            Obj { map: HashMap<String, Json>, key: Option<String> },
            Arr(Vec<Json>),
        }
        const MAX_JSON_DEPTH: usize = 2048;
        let mut stack: Vec<Frame> = Vec::new();
        let mut expect_value = true;
        let mut cur_val: Option<Json> = None;

        loop {
            self.skip_ws();
            if expect_value {
                if stack.len() >= MAX_JSON_DEPTH {
                    return Err(format!("JSON nesting depth exceeded {MAX_JSON_DEPTH}"));
                }
                let &b = self
                    .bytes
                    .get(self.pos)
                    .ok_or_else(|| "unexpected EOF in JSON".to_owned())?;
                match b {
                    b'{' => {
                        self.pos += 1;
                        self.skip_ws();
                        if self.bytes.get(self.pos) == Some(&b'}') {
                            self.pos += 1;
                            cur_val = Some(Json::Obj(HashMap::new()));
                            expect_value = false;
                        } else {
                            if self.bytes.get(self.pos) != Some(&b'"') {
                                return Err(format!("expected object key string at {}", self.pos));
                            }
                            let key = self.parse_string()?;
                            self.skip_ws();
                            if self.bytes.get(self.pos) != Some(&b':') {
                                return Err(format!("expected ':' at {}", self.pos));
                            }
                            self.pos += 1;
                            stack.push(Frame::Obj { map: HashMap::new(), key: Some(key) });
                        }
                    }
                    b'[' => {
                        self.pos += 1;
                        self.skip_ws();
                        if self.bytes.get(self.pos) == Some(&b']') {
                            self.pos += 1;
                            cur_val = Some(Json::Arr(Vec::new()));
                            expect_value = false;
                        } else {
                            stack.push(Frame::Arr(Vec::new()));
                        }
                    }
                    b'"' => {
                        cur_val = Some(Json::Str(self.parse_string()?));
                        expect_value = false;
                    }
                    b't' => {
                        cur_val = Some(self.expect_kw(b"true", Json::Bool(true))?);
                        expect_value = false;
                    }
                    b'f' => {
                        cur_val = Some(self.expect_kw(b"false", Json::Bool(false))?);
                        expect_value = false;
                    }
                    b'n' => {
                        cur_val = Some(self.expect_kw(b"null", Json::Null)?);
                        expect_value = false;
                    }
                    b'-' | b'0'..=b'9' => {
                        cur_val = Some(self.parse_number()?);
                        expect_value = false;
                    }
                    other => return Err(format!("unexpected byte 0x{other:02x} at {}", self.pos)),
                }
                continue;
            }

            let val = cur_val.take().ok_or_else(|| "internal JSON parser state error".to_owned())?;
            let Some(frame) = stack.last_mut() else {
                return Ok(val);
            };
            match frame {
                Frame::Obj { map, key } => {
                    if let Some(k) = key.take() {
                        map.insert(k, val);
                    }
                    match self.bytes.get(self.pos) {
                        Some(b',') => {
                            self.pos += 1;
                            self.skip_ws();
                            if self.bytes.get(self.pos) != Some(&b'"') {
                                return Err(format!("expected object key string at {}", self.pos));
                            }
                            let next_key = self.parse_string()?;
                            self.skip_ws();
                            if self.bytes.get(self.pos) != Some(&b':') {
                                return Err(format!("expected ':' at {}", self.pos));
                            }
                            self.pos += 1;
                            *key = Some(next_key);
                            expect_value = true;
                        }
                        Some(b'}') => {
                            self.pos += 1;
                            if let Some(Frame::Obj { map, .. }) = stack.pop() {
                                cur_val = Some(Json::Obj(map));
                            }
                            expect_value = false;
                        }
                        _ => return Err(format!("expected ',' or '}}' at {}", self.pos)),
                    }
                }
                Frame::Arr(arr) => {
                    arr.push(val);
                    match self.bytes.get(self.pos) {
                        Some(b',') => {
                            self.pos += 1;
                            expect_value = true;
                        }
                        Some(b']') => {
                            self.pos += 1;
                            if let Some(Frame::Arr(arr)) = stack.pop() {
                                cur_val = Some(Json::Arr(arr));
                            }
                            expect_value = false;
                        }
                        _ => return Err(format!("expected ',' or ']' at {}", self.pos)),
                    }
                }
            }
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
