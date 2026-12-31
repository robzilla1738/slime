//! Typed plugin manifest, grant validation, hot-replace compatibility checks,
//! and multi-host wrapper emitters (C11, JS/Browser Wasm ES module, Safe Rust).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};

use crate::abi::{c_symbol_name, AbiError, ExportModule, TargetAbi};
use crate::c_emit::validate_c_names;

/// Execution domain and trust tier declared for a loadable Slime plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PluginTrustTier {
    /// Isolated WebAssembly sandbox with explicit capability imports and linear-memory ceiling.
    WasmSandbox,
    /// Isolated `slime-vm` sandbox with instruction fuel, memory budget, and grant allowlist.
    VmSandbox,
    /// Unsandboxed native plugin governed by a separately declared trust boundary and SHA-256.
    NativeTrusted,
}

impl PluginTrustTier {
    /// Canonical string identifier emitted in JSON manifests.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WasmSandbox => "wasm_sandbox",
            Self::VmSandbox => "vm_sandbox",
            Self::NativeTrusted => "native_trusted",
        }
    }

    /// True when the plugin executes outside a sandbox boundary.
    pub const fn is_native_trusted(self) -> bool {
        matches!(self, Self::NativeTrusted)
    }
}

/// Resource bounds enforced by a plugin host on one isolated instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PluginLimits {
    /// Maximum linear memory or reserved VM bytes.
    pub max_memory_bytes: u64,
    /// Maximum work/instruction fuel steps per call.
    pub max_fuel: u64,
    /// Soft wall-clock deadline hint in milliseconds for host watchdogs.
    pub max_wall_ms: u32,
    /// Maximum nested host->guest reentrancy depth (`0` disables reentrancy).
    pub max_reentrancy_depth: u32,
}

impl Default for PluginLimits {
    fn default() -> Self {
        Self {
            max_memory_bytes: 16 * 1024 * 1024,
            max_fuel: 1_000_000,
            max_wall_ms: 50,
            max_reentrancy_depth: 8,
        }
    }
}

impl PluginLimits {
    /// Validates resource bounds before emitting host code or manifests.
    pub fn validate(&self) -> Result<(), PluginManifestError> {
        if self.max_memory_bytes == 0 {
            return Err(PluginManifestError::Invalid("max_memory_bytes must be >= 1".into()));
        }
        if self.max_fuel == 0 {
            return Err(PluginManifestError::Invalid("max_fuel must be >= 1".into()));
        }
        if self.max_wall_ms == 0 {
            return Err(PluginManifestError::Invalid("max_wall_ms must be >= 1".into()));
        }
        Ok(())
    }
}

/// Explicit capability grant entry in a plugin manifest (default-deny).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginCapabilityGrant {
    /// Capability namespace (ASCII identifier).
    pub capability: String,
    /// Allowed method names within `capability`.
    pub methods: Vec<String>,
}

impl PluginCapabilityGrant {
    /// Constructs a sorted, deduplicated grant entry.
    pub fn new<I, S>(capability: impl Into<String>, methods: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let set: BTreeSet<String> = methods.into_iter().map(Into::into).collect();
        Self {
            capability: capability.into(),
            methods: set.into_iter().collect(),
        }
    }

    /// Returns `true` when `cap.method` is explicitly granted.
    pub fn allows(&self, cap: &str, method: &str) -> bool {
        self.capability == cap && self.methods.iter().any(|m| m == method)
    }
}

/// Exported function signature recorded in a [`PluginManifest`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginExportSig {
    /// Logical Slime function name.
    pub name: String,
    /// Exported C/Wasm symbol name.
    pub export_symbol: String,
    /// Debug-formatted ABI parameter types in declaration order.
    pub param_types: Vec<String>,
    /// Debug-formatted ABI return type.
    pub ret_type: String,
    /// Whether the export is verified `@no_alloc`.
    pub no_alloc: bool,
}

/// Typed, validated manifest describing a loadable Slime plugin package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginManifest {
    /// Plugin module name.
    pub name: String,
    /// Semantic or package version string.
    pub version: String,
    /// Trust tier (`wasm_sandbox`, `vm_sandbox`, or `native_trusted`).
    pub trust: PluginTrustTier,
    /// Separate trust-boundary label required for `native_trusted` plugins.
    pub trust_label: Option<String>,
    /// Verified lowercase 64-hex SHA-256 artifact digest when declared.
    pub sha256_hex: Option<String>,
    /// Hex-encoded `ExportModule::abi_digest` for `TargetAbi::NATIVE64`.
    pub abi_digest: String,
    /// Resource bounds enforced by the host.
    pub limits: PluginLimits,
    /// Sorted, deduplicated default-deny capability grants.
    pub grants: Vec<PluginCapabilityGrant>,
    /// Declared exported function signatures.
    pub exports: Vec<PluginExportSig>,
}

/// Validation or hot-replace compatibility error for [`PluginManifest`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginManifestError {
    /// Underlying ABI validation or identifier error.
    Abi(String),
    /// Invalid manifest field, limit, grant, or native trust metadata.
    Invalid(String),
    /// Incompatible hot-replace candidate (signature, trust escalation, or grant expansion).
    Incompatible(String),
}

impl fmt::Display for PluginManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Abi(msg) => write!(f, "plugin ABI error: {msg}"),
            Self::Invalid(msg) => write!(f, "invalid plugin manifest: {msg}"),
            Self::Incompatible(msg) => write!(f, "incompatible plugin update: {msg}"),
        }
    }
}

impl std::error::Error for PluginManifestError {}

impl From<AbiError> for PluginManifestError {
    fn from(err: AbiError) -> Self {
        Self::Abi(err.to_string())
    }
}

fn is_valid_ident(s: &str) -> bool {
    let mut bytes = s.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

impl PluginManifest {
    /// Builds and validates a plugin manifest directly from an [`ExportModule`].
    ///
    /// Native plugins (`PluginTrustTier::NativeTrusted`) are refused unless both
    /// a non-empty `trust_label` and a 64-hex `sha256_hex` digest are supplied.
    pub fn from_export_module(
        module: &ExportModule,
        version: impl Into<String>,
        trust: PluginTrustTier,
        trust_label: Option<String>,
        sha256_hex: Option<String>,
        limits: PluginLimits,
        grants: Vec<PluginCapabilityGrant>,
    ) -> Result<Self, PluginManifestError> {
        module.validate()?;
        validate_c_names(module)?;
        limits.validate()?;

        let version = version.into();
        if version.trim().is_empty() {
            return Err(PluginManifestError::Invalid("version must be non-empty".into()));
        }

        let norm_sha = match (trust, trust_label.as_deref(), sha256_hex.as_deref()) {
            (PluginTrustTier::NativeTrusted, Some(label), Some(digest)) => {
                if label.trim().is_empty() {
                    return Err(PluginManifestError::Invalid(
                        "native_trusted plugin requires non-empty trust_label".into(),
                    ));
                }
                if !is_sha256_hex(digest) {
                    return Err(PluginManifestError::Invalid(format!(
                        "native_trusted plugin requires 64-hex sha256_hex, got `{digest}`"
                    )));
                }
                Some(digest.to_ascii_lowercase())
            }
            (PluginTrustTier::NativeTrusted, _, _) => {
                return Err(PluginManifestError::Invalid(
                    "native_trusted plugin requires explicit trust_label and sha256_hex".into(),
                ));
            }
            (_, _, Some(digest)) => {
                if !is_sha256_hex(digest) {
                    return Err(PluginManifestError::Invalid(format!(
                        "sha256_hex must be 64 hex chars, got `{digest}`"
                    )));
                }
                Some(digest.to_ascii_lowercase())
            }
            (_, _, None) => None,
        };

        let mut grant_map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for g in grants {
            if !is_valid_ident(&g.capability) {
                return Err(PluginManifestError::Invalid(format!(
                    "invalid capability name `{}`",
                    g.capability
                )));
            }
            let entry = grant_map.entry(g.capability).or_default();
            for m in g.methods {
                if !is_valid_ident(&m) {
                    return Err(PluginManifestError::Invalid(format!(
                        "invalid capability method `{m}`"
                    )));
                }
                entry.insert(m);
            }
        }
        let sorted_grants = grant_map
            .into_iter()
            .map(|(capability, methods)| PluginCapabilityGrant {
                capability,
                methods: methods.into_iter().collect(),
            })
            .collect();

        let digest = module.abi_digest(TargetAbi::NATIVE64)?;
        let exports = module
            .functions
            .iter()
            .map(|f| PluginExportSig {
                name: f.name.clone(),
                export_symbol: f.export_symbol.clone(),
                param_types: f.params.iter().map(|p| format!("{:?}", p.ty)).collect(),
                ret_type: format!("{:?}", f.ret),
                no_alloc: f.no_alloc,
            })
            .collect();

        Ok(Self {
            name: module.name.clone(),
            version,
            trust,
            trust_label: trust_label.map(|s| s.trim().to_owned()),
            sha256_hex: norm_sha,
            abi_digest: format!("0x{digest:016x}"),
            limits,
            grants: sorted_grants,
            exports,
        })
    }

    /// Returns `true` if `cap.method` appears in the manifest grant list.
    pub fn grants_method(&self, cap: &str, method: &str) -> bool {
        self.grants.iter().any(|g| g.allows(cap, method))
    }

    /// Emits canonical deterministic JSON for offline verification and auditing.
    pub fn to_manifest_json(&self) -> String {
        let mut out = String::new();
        out.push_str("{\n");
        let _ = writeln!(out, "  \"name\": \"{}\",", json_escape(&self.name));
        let _ = writeln!(out, "  \"version\": \"{}\",", json_escape(&self.version));
        let _ = writeln!(out, "  \"trust\": \"{}\",", self.trust.as_str());
        match &self.trust_label {
            Some(label) => {
                let _ = writeln!(out, "  \"trust_label\": \"{}\",", json_escape(label));
            }
            None => out.push_str("  \"trust_label\": null,\n"),
        }
        match &self.sha256_hex {
            Some(digest) => {
                let _ = writeln!(out, "  \"sha256_hex\": \"{}\",", json_escape(digest));
            }
            None => out.push_str("  \"sha256_hex\": null,\n"),
        }
        let _ = writeln!(out, "  \"abi_digest\": \"{}\",", json_escape(&self.abi_digest));
        out.push_str("  \"limits\": {\n");
        let _ = writeln!(out, "    \"max_memory_bytes\": {},", self.limits.max_memory_bytes);
        let _ = writeln!(out, "    \"max_fuel\": {},", self.limits.max_fuel);
        let _ = writeln!(out, "    \"max_wall_ms\": {},", self.limits.max_wall_ms);
        let _ = writeln!(out, "    \"max_reentrancy_depth\": {}", self.limits.max_reentrancy_depth);
        out.push_str("  },\n");
        out.push_str("  \"grants\": [");
        for (i, g) in self.grants.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let methods = g
                .methods
                .iter()
                .map(|m| format!("\"{}\"", json_escape(m)))
                .collect::<Vec<_>>()
                .join(", ");
            let _ = write!(
                out,
                "\n    {{ \"capability\": \"{}\", \"methods\": [{methods}] }}",
                json_escape(&g.capability)
            );
        }
        if !self.grants.is_empty() {
            out.push('\n');
            out.push_str("  ");
        }
        out.push_str("],\n");
        out.push_str("  \"exports\": [");
        for (i, e) in self.exports.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let params = e
                .param_types
                .iter()
                .map(|p| format!("\"{}\"", json_escape(p)))
                .collect::<Vec<_>>()
                .join(", ");
            let _ = write!(
                out,
                "\n    {{ \"name\": \"{}\", \"export_symbol\": \"{}\", \"params\": [{params}], \"ret\": \"{}\", \"no_alloc\": {} }}",
                json_escape(&e.name),
                json_escape(&e.export_symbol),
                json_escape(&e.ret_type),
                e.no_alloc
            );
        }
        if !self.exports.is_empty() {
            out.push('\n');
            out.push_str("  ");
        }
        out.push_str("]\n}\n");
        out
    }
}

/// Validates that hot-replacing `old` with `new` preserves interface contracts,
/// never relaxes resource limits or `@no_alloc`, never expands grants, and never
/// silently escalates trust or swaps a native plugin's trust identity.
pub fn check_hot_replace_compat(
    old: &PluginManifest,
    new: &PluginManifest,
) -> Result<(), PluginManifestError> {
    if old.name != new.name {
        return Err(PluginManifestError::Incompatible(format!(
            "plugin name changed ({} -> {})",
            old.name, new.name
        )));
    }
    if !old.trust.is_native_trusted() && new.trust.is_native_trusted() {
        return Err(PluginManifestError::Incompatible(
            "hot replace may not escalate a sandboxed plugin to native_trusted".into(),
        ));
    }
    if old.trust.is_native_trusted()
        && new.trust.is_native_trusted()
        && (old.trust_label != new.trust_label || old.sha256_hex != new.sha256_hex)
    {
        return Err(PluginManifestError::Incompatible(
            "hot replace may not silently change native_trusted label or sha256_hex".into(),
        ));
    }
    if new.limits.max_memory_bytes > old.limits.max_memory_bytes
        || new.limits.max_fuel > old.limits.max_fuel
        || new.limits.max_wall_ms > old.limits.max_wall_ms
        || new.limits.max_reentrancy_depth > old.limits.max_reentrancy_depth
    {
        return Err(PluginManifestError::Incompatible(
            "hot replace may not raise resource limits".into(),
        ));
    }
    for old_exp in &old.exports {
        let Some(new_exp) = new.exports.iter().find(|e| e.name == old_exp.name) else {
            return Err(PluginManifestError::Incompatible(format!(
                "missing export `{}`",
                old_exp.name
            )));
        };
        if new_exp.export_symbol != old_exp.export_symbol
            || new_exp.param_types != old_exp.param_types
            || new_exp.ret_type != old_exp.ret_type
        {
            return Err(PluginManifestError::Incompatible(format!(
                "export `{}` signature changed",
                old_exp.name
            )));
        }
        if old_exp.no_alloc && !new_exp.no_alloc {
            return Err(PluginManifestError::Incompatible(format!(
                "export `{}` dropped @no_alloc guarantee",
                old_exp.name
            )));
        }
    }
    // Reject silent capability expansion during hot replacement.
    for ng in &new.grants {
        for method in &ng.methods {
            if !old.grants_method(&ng.capability, method) {
                return Err(PluginManifestError::Incompatible(format!(
                    "hot replace may not add undeclared grant `{}.{method}`",
                    ng.capability
                )));
            }
        }
    }
    Ok(())
}

/// Emits a self-contained C11 embedded plugin host header matching `manifest`.
pub fn emit_plugin_host_c_header(
    module: &ExportModule,
    manifest: &PluginManifest,
) -> Result<String, AbiError> {
    module.validate()?;
    validate_c_names(module)?;
    let prefix = c_symbol_name(&module.name);
    let upper = prefix.to_ascii_uppercase();
    let mut out = String::new();
    let _ = writeln!(out, "/* Generated embedded plugin host contract for `{}`. */", manifest.name);
    let _ = writeln!(out, "#ifndef SLIME_PLUGIN_HOST_{upper}_H");
    let _ = writeln!(out, "#define SLIME_PLUGIN_HOST_{upper}_H\n");
    out.push_str("#include <stddef.h>\n#include <stdint.h>\n\n");
    out.push_str("#ifdef __cplusplus\nextern \"C\" {\n#endif\n\n");
    let _ = writeln!(out, "#define SLIME_PLUGIN_{upper}_ABI_DIGEST \"{}\" ", manifest.abi_digest);
    let _ = writeln!(out, "#define SLIME_PLUGIN_{upper}_MAX_MEMORY_BYTES {}ULL", manifest.limits.max_memory_bytes);
    let _ = writeln!(out, "#define SLIME_PLUGIN_{upper}_MAX_FUEL {}ULL", manifest.limits.max_fuel);
    let _ = writeln!(out, "#define SLIME_PLUGIN_{upper}_MAX_WALL_MS {}u", manifest.limits.max_wall_ms);
    let _ = writeln!(out, "#define SLIME_PLUGIN_{upper}_MAX_REENTRANCY {}u", manifest.limits.max_reentrancy_depth);
    let _ = writeln!(out, "#define SLIME_PLUGIN_{upper}_TRUST_TIER {}u\n", trust_tier_code(manifest.trust));

    out.push_str(
        "typedef enum SlimePluginTrustTier {\n\
         \x20   SLIME_PLUGIN_TRUST_WASM_SANDBOX = 0,\n\
         \x20   SLIME_PLUGIN_TRUST_VM_SANDBOX = 1,\n\
         \x20   SLIME_PLUGIN_TRUST_NATIVE_EXPLICIT = 2\n\
         } SlimePluginTrustTier;\n\n\
         typedef enum SlimePluginStatus {\n\
         \x20   SLIME_PLUGIN_OK = 0,\n\
         \x20   SLIME_PLUGIN_ERR_CAP_DENIED = 14,\n\
         \x20   SLIME_PLUGIN_ERR_CANCELLED = 100,\n\
         \x20   SLIME_PLUGIN_ERR_FUEL = 101,\n\
         \x20   SLIME_PLUGIN_ERR_MEMORY = 102,\n\
         \x20   SLIME_PLUGIN_ERR_TRAP = 103,\n\
         \x20   SLIME_PLUGIN_ERR_RELOAD_ROLLBACK = 104,\n\
         \x20   SLIME_PLUGIN_ERR_NATIVE_TRUST = 105,\n\
         \x20   SLIME_PLUGIN_ERR_REENTRANCY = 106\n\
         } SlimePluginStatus;\n\n\
         typedef struct SlimePluginCallRecord {\n\
         \x20   uint64_t seq;\n\
         \x20   uint64_t instance_id;\n\
         \x20   uint64_t generation;\n\
         \x20   uint64_t fuel_used;\n\
         \x20   int32_t status;\n\
         \x20   uint8_t tainted;\n\
         \x20   const char *op;\n\
         } SlimePluginCallRecord;\n\n\
         typedef struct SlimePluginRecordLog {\n\
         \x20   SlimePluginCallRecord *entries;\n\
         \x20   size_t capacity;\n\
         \x20   size_t count;\n\
         \x20   size_t head;\n\
         \x20   uint64_t next_seq;\n\
         \x20   uint64_t dropped;\n\
         \x20   uint8_t tainted;\n\
         } SlimePluginRecordLog;\n\n\
         typedef int64_t (*SlimeNativePluginFn)(int64_t arg);\n\n\
         typedef struct SlimeNativePluginSlot {\n\
         \x20   const char *name;\n\
         \x20   const char *trust_label;\n\
         \x20   char sha256_hex[65];\n\
         \x20   SlimeNativePluginFn fn;\n\
         \x20   uint8_t verified;\n\
         } SlimeNativePluginSlot;\n\n\
         typedef struct SlimePluginGrant {\n\
         \x20   const char *capability;\n\
         \x20   const char *method;\n\
         } SlimePluginGrant;\n\n\
         typedef struct SlimePluginInstance {\n\
         \x20   uint64_t instance_id;\n\
         \x20   uint64_t generation;\n\
         \x20   uint64_t fuel_remaining;\n\
         \x20   uint64_t memory_used;\n\
         \x20   uint64_t memory_limit;\n\
         \x20   uint32_t reentrancy_depth;\n\
         \x20   uint32_t reentrancy_limit;\n\
         \x20   volatile int cancel_requested;\n\
         \x20   uint8_t active_call;\n\
         \x20   uint8_t faulted;\n\
         \x20   void *active_guest;\n\
         \x20   const SlimePluginGrant *grants;\n\
         \x20   size_t grant_count;\n\
         \x20   SlimePluginRecordLog *log;\n\
         } SlimePluginInstance;\n\n",
    );

    let flat_grants: Vec<(&str, &str)> = manifest
        .grants
        .iter()
        .flat_map(|g| g.methods.iter().map(move |m| (g.capability.as_str(), m.as_str())))
        .collect();
    let _ = writeln!(out, "#define SLIME_PLUGIN_{upper}_GRANT_COUNT {}u\n", flat_grants.len());
    if !flat_grants.is_empty() {
        let _ = writeln!(
            out,
            "static const SlimePluginGrant SLIME_PLUGIN_{upper}_GRANTS[{}] = {{",
            flat_grants.len()
        );
        for (cap, method) in &flat_grants {
            let _ = writeln!(out, "    {{ \"{cap}\", \"{method}\" }},");
        }
        out.push_str("};\n\n");
    }

    out.push_str(
        "static inline int slime_plugin_str_eq(const char *a, const char *b) {\n\
         \x20   if (!a || !b) return 0;\n\
         \x20   while (*a && *b) { if (*a != *b) return 0; ++a; ++b; }\n\
         \x20   return *a == *b;\n\
         }\n\n\
         static inline int slime_plugin_has_grant(\n\
         \x20   const SlimePluginInstance *inst, const char *cap, const char *method) {\n\
         \x20   if (!inst || !cap || !method) return 0;\n\
         \x20   for (size_t i = 0; i < inst->grant_count; ++i) {\n\
         \x20       if (slime_plugin_str_eq(inst->grants[i].capability, cap) &&\n\
         \x20           slime_plugin_str_eq(inst->grants[i].method, method)) return 1;\n\
         \x20   }\n\
         \x20   return 0;\n\
         }\n\n\
         static inline void slime_plugin_record(\n\
         \x20   SlimePluginRecordLog *log, uint64_t instance_id, uint64_t generation,\n\
         \x20   uint64_t fuel_used, int32_t status, uint8_t tainted, const char *op) {\n\
         \x20   if (!log) return;\n\
         \x20   if (tainted) log->tainted = 1;\n\
         \x20   uint64_t seq = ++log->next_seq;\n\
         \x20   if (log->capacity == 0 || !log->entries) { log->dropped++; return; }\n\
         \x20   size_t idx = log->head;\n\
         \x20   log->head = (log->head + 1) % log->capacity;\n\
         \x20   if (log->count < log->capacity) log->count++; else log->dropped++;\n\
         \x20   log->entries[idx].seq = seq;\n\
         \x20   log->entries[idx].instance_id = instance_id;\n\
         \x20   log->entries[idx].generation = generation;\n\
         \x20   log->entries[idx].fuel_used = fuel_used;\n\
         \x20   log->entries[idx].status = status;\n\
         \x20   log->entries[idx].tainted = tainted;\n\
         \x20   log->entries[idx].op = op;\n\
         }\n\n\
         static inline int32_t slime_plugin_hot_replace(\n\
         \x20   SlimePluginInstance *inst, void *candidate,\n\
         \x20   int32_t (*validate_and_init)(void *candidate)) {\n\
         \x20   if (!inst || !candidate || !validate_and_init || inst->active_call || inst->reentrancy_depth != 0u) return SLIME_PLUGIN_ERR_RELOAD_ROLLBACK;\n\
         \x20   int32_t rc = validate_and_init(candidate);\n\
         \x20   if (rc != SLIME_PLUGIN_OK) {\n\
         \x20       slime_plugin_record(inst->log, inst->instance_id, inst->generation, 0, SLIME_PLUGIN_ERR_RELOAD_ROLLBACK, 0, \"hot_replace_rollback\");\n\
         \x20       return SLIME_PLUGIN_ERR_RELOAD_ROLLBACK;\n\
         \x20   }\n\
         \x20   inst->active_guest = candidate;\n\
         \x20   inst->generation++;\n\
         \x20   inst->faulted = 0;\n\
         \x20   slime_plugin_record(inst->log, inst->instance_id, inst->generation, 0, SLIME_PLUGIN_OK, 0, \"hot_replace_commit\");\n\
         \x20   return SLIME_PLUGIN_OK;\n\
         }\n\n\
         static inline int slime_native_plugin_register(\n\
         \x20   SlimeNativePluginSlot *slot, const char *name, const char *trust_label,\n\
         \x20   const char *expected_sha256_hex, const char *artifact_sha256_hex,\n\
         \x20   SlimeNativePluginFn fn, int allow_boundary_taint) {\n\
         \x20   if (!slot || !name || !*name || !trust_label || !*trust_label ||\n\
         \x20       !expected_sha256_hex || !artifact_sha256_hex || !fn || !allow_boundary_taint)\n\
         \x20       return SLIME_PLUGIN_ERR_NATIVE_TRUST;\n\
         \x20   size_t len = 0;\n\
         \x20   while (expected_sha256_hex[len] && artifact_sha256_hex[len]) {\n\
         \x20       char a = expected_sha256_hex[len], b = artifact_sha256_hex[len];\n\
         \x20       if (a >= 'A' && a <= 'F') a = (char)(a - 'A' + 'a');\n\
         \x20       if (b >= 'A' && b <= 'F') b = (char)(b - 'A' + 'a');\n\
         \x20       if (!((a >= '0' && a <= '9') || (a >= 'a' && a <= 'f')) || a != b)\n\
         \x20           return SLIME_PLUGIN_ERR_NATIVE_TRUST;\n\
         \x20       len++;\n\
         \x20   }\n\
         \x20   if (len != 64 || expected_sha256_hex[len] || artifact_sha256_hex[len])\n\
         \x20       return SLIME_PLUGIN_ERR_NATIVE_TRUST;\n\
         \x20   for (size_t i = 0; i < 64; ++i) {\n\
         \x20       char c = artifact_sha256_hex[i];\n\
         \x20       if (c >= 'A' && c <= 'F') c = (char)(c - 'A' + 'a');\n\
         \x20       slot->sha256_hex[i] = c;\n\
         \x20   }\n\
         \x20   slot->sha256_hex[64] = '\\0';\n\
         \x20   slot->name = name;\n\
         \x20   slot->trust_label = trust_label;\n\
         \x20   slot->fn = fn;\n\
         \x20   slot->verified = 1;\n\
         \x20   return SLIME_PLUGIN_OK;\n\
         }\n\n\
         static inline int64_t slime_native_plugin_call_fast(const SlimeNativePluginSlot *slot, int64_t arg) {\n\
         \x20   return slot->fn(arg);\n\
         }\n\n",
    );

    out.push_str("#ifdef __cplusplus\n}\n#endif\n");
    let _ = writeln!(out, "#endif /* SLIME_PLUGIN_HOST_{upper}_H */");
    Ok(out)
}

/// Emits a zero-dependency ES module hosting a Wasm plugin with bounded memory,
/// default-deny capability imports, cooperative cancel, hot-swap rollback, and recording.
pub fn emit_plugin_host_mjs(
    module: &ExportModule,
    manifest: &PluginManifest,
) -> Result<String, AbiError> {
    module.validate()?;
    validate_c_names(module)?;
    let max_pages = (manifest.limits.max_memory_bytes.saturating_add(65_535) / 65_536).max(1);
    let manifest_json = manifest.to_manifest_json();
    let mut out = String::new();
    let _ = writeln!(out, "// Generated sandboxed Wasm plugin host for `{}`.", manifest.name);
    out.push_str("// Note: fuel/cancel tick at host-import boundaries; pure-compute Wasm loops\n");
    out.push_str("// require running the module in a Worker with terminate() watchdog enforcement.\n");
    let _ = writeln!(out, "export const PLUGIN_MANIFEST = {manifest_json};\n");
    let _ = write!(
        out,
        "const MAX_WASM_PAGES = {max_pages};\n\
         const ALLOWED_GRANTS = new Set(PLUGIN_MANIFEST.grants.flatMap((g) => g.methods.map((m) => `${{g.capability}}.${{m}}`)));\n\
         const REQUIRED_EXPORTS = PLUGIN_MANIFEST.exports.map((e) => e.export_symbol);\n\n\
         export class PluginHostError extends Error {{\n\
           constructor(code, message) {{\n\
             super(message);\n\
             this.code = code;\n\
           }}\n\
         }}\n\n\
         export async function createPluginInstance(wasmBytes, options = {{}}) {{\n\
           if (PLUGIN_MANIFEST.trust === \"native_trusted\") {{\n\
             throw new PluginHostError(\"NATIVE_TRUST_DENIED\", \"native_trusted plugins cannot run in createPluginInstance\");\n\
           }}\n\
           const rawMaxPages = options.maxPages ?? MAX_WASM_PAGES;\n\
           if (!Number.isInteger(rawMaxPages) || rawMaxPages < 1 || rawMaxPages > MAX_WASM_PAGES) {{\n\
             throw new PluginHostError(\"INVALID_LIMIT\", `maxPages must be an integer in 1..=${{MAX_WASM_PAGES}}`);\n\
           }}\n\
           const maxPages = rawMaxPages;\n\
           const instanceId = options.instanceId ?? 1;\n\
           const records = [];\n\
           let seq = 0;\n\
           let generation = 1;\n\
           let cancelled = false;\n\
           let fuelRemaining = options.maxFuel ?? PLUGIN_MANIFEST.limits.max_fuel;\n\
           const maxFuel = fuelRemaining;\n\
           const record = (kind, name, outcome, fuelUsed = 0, tainted = false) => {{\n\
             records.push({{ seq: ++seq, instanceId, generation, kind, name, outcome, fuelUsed, tainted }});\n\
             if (records.length > 8192) records.shift();\n\
           }};\n\
           const makeImports = (hostFns = {{}}) => {{\n\
             const env = {{}};\n\
             for (const key of Object.keys(hostFns)) {{\n\
               if (!ALLOWED_GRANTS.has(key)) {{\n\
                 record(\"capability_denied\", key, \"MISSING_CAPABILITY\");\n\
                 throw new PluginHostError(\"MISSING_CAPABILITY\", `undeclared host capability ${{key}}`);\n\
               }}\n\
               env[key] = (...args) => {{\n\
                 if (cancelled) throw new PluginHostError(\"CANCELLED\", \"cooperative cancel requested\");\n\
                 if (fuelRemaining-- <= 0) throw new PluginHostError(\"FUEL_EXHAUSTED\", \"fuel exhausted\");\n\
                 const res = hostFns[key](...args);\n\
                 record(\"capability\", key, \"ok\", maxFuel - fuelRemaining);\n\
                 return res;\n\
               }};\n\
             }}\n\
             return {{ env }};\n\
           }};\n\
           const inspectWasmMemories = (bytes, maxPages) => {{\n\
             const maxLimit = BigInt(maxPages);\n\
             const readLeb = (state, secEnd, maxBits) => {{\n\
               let result = 0n;\n\
               let shift = 0n;\n\
               while (true) {{\n\
                 if (state.pos >= secEnd || shift >= maxBits) {{\n\
                   throw new PluginHostError(\"INCOMPATIBLE_MODULE\", \"invalid wasm leb128 integer\");\n\
                 }}\n\
                 const b = bytes[state.pos++];\n\
                 if ((b & 0x80) === 0 && shift + 7n > maxBits) {{\n\
                   const maxByte = (1 << Number(maxBits - shift)) - 1;\n\
                   if (b > maxByte) {{\n\
                     throw new PluginHostError(\"INCOMPATIBLE_MODULE\", \"wasm leb128 integer overflow\");\n\
                   }}\n\
                 }}\n\
                 result |= BigInt(b & 0x7f) << shift;\n\
                 if ((b & 0x80) === 0) return result;\n\
                 shift += 7n;\n\
               }}\n\
             }};\n\
             const skipSignedLeb = (state, secEnd, maxBits) => {{\n\
               let shift = 0n;\n\
               while (true) {{\n\
                 if (state.pos >= secEnd || shift >= maxBits) {{\n\
                   throw new PluginHostError(\"INCOMPATIBLE_MODULE\", \"invalid wasm signed leb128 integer\");\n\
                 }}\n\
                 const b = bytes[state.pos++];\n\
                 shift += 7n;\n\
                 if ((b & 0x80) === 0) return;\n\
               }}\n\
             }};\n\
             const skipValType = (state, secEnd) => {{\n\
               if (state.pos >= secEnd) {{\n\
                 throw new PluginHostError(\"INCOMPATIBLE_MODULE\", \"truncated wasm value type\");\n\
               }}\n\
               const t = bytes[state.pos++];\n\
               if (t === 0x63 || t === 0x64) skipSignedLeb(state, secEnd, 33n);\n\
             }};\n\
             const readLimits = (state, secEnd, memLabel) => {{\n\
               const flags = readLeb(state, secEnd, 32n);\n\
               if (memLabel !== null) {{\n\
                 if ((flags & 0x02n) !== 0n) {{\n\
                   record(\"memory_denied\", memLabel, \"MEMORY_LIMIT_EXCEEDED\");\n\
                   throw new PluginHostError(\"MEMORY_LIMIT_EXCEEDED\", \"shared wasm memory is not permitted in sandbox\");\n\
                 }}\n\
                 if ((flags & 0x04n) !== 0n) {{\n\
                   record(\"memory_denied\", memLabel, \"MEMORY_LIMIT_EXCEEDED\");\n\
                   throw new PluginHostError(\"MEMORY_LIMIT_EXCEEDED\", \"memory64 is not supported in sandbox\");\n\
                 }}\n\
                 if ((flags & ~0x01n) !== 0n) {{\n\
                   record(\"memory_denied\", memLabel, \"MEMORY_LIMIT_EXCEEDED\");\n\
                   throw new PluginHostError(\"MEMORY_LIMIT_EXCEEDED\", `unsupported wasm memory flags 0x${{flags.toString(16)}}`);\n\
                 }}\n\
               }} else if ((flags & ~0x05n) !== 0n) {{\n\
                 throw new PluginHostError(\"INCOMPATIBLE_MODULE\", `unsupported wasm table flags 0x${{flags.toString(16)}}`);\n\
               }}\n\
               const hasMax = (flags & 0x01n) !== 0n;\n\
               const bits = (flags & 0x04n) !== 0n ? 64n : 32n;\n\
               const min = readLeb(state, secEnd, bits);\n\
               const max = hasMax ? readLeb(state, secEnd, bits) : null;\n\
               return {{ min, max }};\n\
             }};\n\
             const state = {{ pos: 8 }};\n\
             let importedMemory = false;\n\
             let importedMin = 0n;\n\
             let importedMax = null;\n\
             let hasInternalMemory = false;\n\
             let internalMaxTotal = 0n;\n\
             while (state.pos < bytes.length) {{\n\
               const secId = bytes[state.pos++];\n\
               const secLen = Number(readLeb(state, bytes.length, 32n));\n\
               const secEnd = state.pos + secLen;\n\
               if (secEnd > bytes.length) {{\n\
                 throw new PluginHostError(\"INCOMPATIBLE_MODULE\", \"truncated wasm section\");\n\
               }}\n\
               if (secId === 2) {{\n\
                 const count = Number(readLeb(state, secEnd, 32n));\n\
                 for (let i = 0; i < count; i++) {{\n\
                   const modLen = Number(readLeb(state, secEnd, 32n));\n\
                   if (state.pos + modLen > secEnd) throw new PluginHostError(\"INCOMPATIBLE_MODULE\", \"truncated wasm import module\");\n\
                   state.pos += modLen;\n\
                   const nameLen = Number(readLeb(state, secEnd, 32n));\n\
                   if (state.pos + nameLen > secEnd) throw new PluginHostError(\"INCOMPATIBLE_MODULE\", \"truncated wasm import name\");\n\
                   state.pos += nameLen;\n\
                   if (state.pos >= secEnd) throw new PluginHostError(\"INCOMPATIBLE_MODULE\", \"truncated wasm import kind\");\n\
                   const kind = bytes[state.pos++];\n\
                   if (kind === 0x00) {{\n\
                     readLeb(state, secEnd, 32n);\n\
                   }} else if (kind === 0x01) {{\n\
                     skipValType(state, secEnd);\n\
                     readLimits(state, secEnd, null);\n\
                   }} else if (kind === 0x02) {{\n\
                     const lim = readLimits(state, secEnd, \"import.memory\");\n\
                     if (importedMemory) {{\n\
                       record(\"memory_denied\", \"import.memory\", \"INCOMPATIBLE_MODULE\");\n\
                       throw new PluginHostError(\"INCOMPATIBLE_MODULE\", \"duplicate wasm memory import\");\n\
                     }}\n\
                     importedMemory = true;\n\
                     if (lim.min > maxLimit || (lim.max !== null && lim.min > lim.max)) {{\n\
                       record(\"memory_denied\", \"import.memory\", \"MEMORY_LIMIT_EXCEEDED\");\n\
                       throw new PluginHostError(\"MEMORY_LIMIT_EXCEEDED\", `imported wasm memory min ${{lim.min}} exceeds maxPages ${{maxLimit}}`);\n\
                     }}\n\
                     importedMin = lim.min;\n\
                     importedMax = lim.max;\n\
                   }} else if (kind === 0x03) {{\n\
                     skipValType(state, secEnd);\n\
                     if (state.pos >= secEnd) throw new PluginHostError(\"INCOMPATIBLE_MODULE\", \"truncated wasm global import\");\n\
                     state.pos += 1;\n\
                   }} else if (kind === 0x04) {{\n\
                     if (state.pos >= secEnd) throw new PluginHostError(\"INCOMPATIBLE_MODULE\", \"truncated wasm tag import\");\n\
                     state.pos += 1;\n\
                     readLeb(state, secEnd, 32n);\n\
                   }} else {{\n\
                     throw new PluginHostError(\"INCOMPATIBLE_MODULE\", `unsupported wasm import kind ${{kind}}`);\n\
                   }}\n\
                 }}\n\
                 if (state.pos !== secEnd) throw new PluginHostError(\"INCOMPATIBLE_MODULE\", \"trailing bytes in wasm import section\");\n\
               }} else if (secId === 5) {{\n\
                 const count = Number(readLeb(state, secEnd, 32n));\n\
                 if (count > 0) hasInternalMemory = true;\n\
                 for (let i = 0; i < count; i++) {{\n\
                   const lim = readLimits(state, secEnd, \"internal.memory\");\n\
                   if (lim.max === null) {{\n\
                     record(\"memory_denied\", \"internal.memory\", \"MEMORY_LIMIT_EXCEEDED\");\n\
                     throw new PluginHostError(\"MEMORY_LIMIT_EXCEEDED\", \"internal wasm memory must declare a maximum page limit\");\n\
                   }}\n\
                   if (lim.min > lim.max || lim.min > maxLimit || lim.max > maxLimit) {{\n\
                     record(\"memory_denied\", \"internal.memory\", \"MEMORY_LIMIT_EXCEEDED\");\n\
                     throw new PluginHostError(\"MEMORY_LIMIT_EXCEEDED\", `internal wasm memory limits (${{lim.min}}, ${{lim.max}}) exceed maxPages ${{maxLimit}}`);\n\
                   }}\n\
                   internalMaxTotal += lim.max;\n\
                   if (internalMaxTotal > maxLimit) {{\n\
                     record(\"memory_denied\", \"internal.memory\", \"MEMORY_LIMIT_EXCEEDED\");\n\
                     throw new PluginHostError(\"MEMORY_LIMIT_EXCEEDED\", `total internal wasm memory ${{internalMaxTotal}} exceeds maxPages ${{maxLimit}}`);\n\
                   }}\n\
                 }}\n\
                 if (state.pos !== secEnd) throw new PluginHostError(\"INCOMPATIBLE_MODULE\", \"trailing bytes in wasm memory section\");\n\
               }}\n\
               state.pos = secEnd;\n\
             }}\n\
             if (importedMemory && hasInternalMemory) {{\n\
               record(\"memory_denied\", \"internal.memory\", \"MEMORY_LIMIT_EXCEEDED\");\n\
               throw new PluginHostError(\"MEMORY_LIMIT_EXCEEDED\", \"module cannot combine imported and internal wasm memory\");\n\
             }}\n\
             return {{ importedMemory, importedMin, importedMax }};\n\
           }};\n\
           const instantiate = async (bytes, initFn) => {{\n\
             const raw = ArrayBuffer.isView(bytes)\n\
               ? new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength).slice()\n\
               : new Uint8Array(bytes).slice();\n\
             const imports = makeImports(options.hostFns);\n\
             const mod = await WebAssembly.compile(raw);\n\
             for (const imp of WebAssembly.Module.imports(mod)) {{\n\
               const id = `${{imp.module}}.${{imp.name}}`;\n\
               if (!(id === \"env.memory\" && imp.kind === \"memory\") && !ALLOWED_GRANTS.has(id)) {{\n\
                 record(\"capability_denied\", id, \"MISSING_CAPABILITY\");\n\
                 throw new PluginHostError(\"MISSING_CAPABILITY\", `undeclared wasm import ${{id}}`);\n\
               }}\n\
             }}\n\
             const memInfo = inspectWasmMemories(raw, maxPages);\n\
             const hostMax = memInfo.importedMax !== null && memInfo.importedMax < BigInt(maxPages) ? Number(memInfo.importedMax) : maxPages;\n\
             const hostInit = Math.min(hostMax, Math.max(1, Number(memInfo.importedMin)));\n\
             const memory = memInfo.importedMemory ? new WebAssembly.Memory({{ initial: hostInit, maximum: hostMax }}) : null;\n\
             if (memory) imports.env.memory = memory;\n\
             const modExports = new Map(WebAssembly.Module.exports(mod).map((e) => [e.name, e.kind]));\n\
             for (const sym of REQUIRED_EXPORTS) {{\n\
               if (modExports.get(sym) !== \"function\") {{\n\
                 throw new PluginHostError(\"INCOMPATIBLE_MODULE\", `missing required function export ${{sym}}`);\n\
               }}\n\
             }}\n\
             const inst = await WebAssembly.instantiate(mod, imports);\n\
             if (initFn) initFn(inst.exports);\n\
             const activeMemory = memory ?? (inst.exports.memory instanceof WebAssembly.Memory ? inst.exports.memory : null);\n\
             return {{ mod, inst, memory: activeMemory }};\n\
           }};\n\
           let active = await instantiate(wasmBytes, options.initFn);\n\
           return {{\n\
             instanceId,\n\
             get generation() {{ return generation; }},\n\
             get exports() {{ return active.inst.exports; }},\n\
             get memory() {{ return active.memory; }},\n\
             cancel() {{ cancelled = true; record(\"cancel\", \"host.cancel\", \"requested\"); }},\n\
             reset() {{ cancelled = false; fuelRemaining = maxFuel; }},\n\
             getRecords() {{ return records.slice(); }},\n\
             async replaceModule(nextBytes, initFn) {{\n\
               try {{\n\
                 const next = await instantiate(nextBytes, initFn);\n\
                 active = next;\n\
                 generation += 1;\n\
                 record(\"hot_replace\", \"replaceModule\", `committed:g${{generation}}`);\n\
                 return generation;\n\
               }} catch (err) {{\n\
                 record(\"hot_replace\", \"replaceModule\", `rollback:${{err.message}}`);\n\
                 throw err;\n\
               }}\n\
             }},\n\
           }};\n\
         }}\n"
    );
    Ok(out)
}

/// Emits a safe Rust plugin contract module matching `manifest`.
pub fn emit_plugin_host_rust_contract(
    module: &ExportModule,
    manifest: &PluginManifest,
) -> Result<String, AbiError> {
    module.validate()?;
    validate_c_names(module)?;
    let mut out = String::new();
    let _ = writeln!(out, "// Generated plugin contract for `{}`.", manifest.name);
    if !manifest.trust.is_native_trusted() {
        out.push_str("#![forbid(unsafe_code)]\n\n");
    }
    let _ = writeln!(out, "pub const PLUGIN_NAME: &str = \"{}\";", json_escape(&manifest.name));
    let _ = writeln!(out, "pub const PLUGIN_VERSION: &str = \"{}\";", json_escape(&manifest.version));
    let _ = writeln!(out, "pub const PLUGIN_TRUST_TIER: &str = \"{}\";", json_escape(manifest.trust.as_str()));
    let _ = writeln!(out, "pub const PLUGIN_ABI_DIGEST: &str = \"{}\";", json_escape(&manifest.abi_digest));
    let _ = writeln!(out, "pub const MAX_MEMORY_BYTES: u64 = {};", manifest.limits.max_memory_bytes);
    let _ = writeln!(out, "pub const MAX_FUEL: u64 = {};", manifest.limits.max_fuel);
    let _ = writeln!(out, "pub const MAX_WALL_MS: u32 = {};", manifest.limits.max_wall_ms);
    let _ = writeln!(out, "pub const MAX_REENTRANCY_DEPTH: u32 = {};", manifest.limits.max_reentrancy_depth);
    let flat_grants: Vec<String> = manifest
        .grants
        .iter()
        .flat_map(|g| {
            g.methods
                .iter()
                .map(move |m| format!("(\"{}\", \"{m}\")", g.capability))
        })
        .collect();
    let _ = writeln!(
        out,
        "pub const DECLARED_GRANTS: &[(&str, &str)] = &[{}];",
        flat_grants.join(", ")
    );
    if let Some(ref label) = manifest.trust_label {
        let _ = writeln!(
            out,
            "pub const NATIVE_TRUST_LABEL: &str = \"{}\";",
            json_escape(label)
        );
    }
    if let Some(ref sha) = manifest.sha256_hex {
        let _ = writeln!(out, "pub const PLUGIN_SHA256_HEX: &str = \"{}\";", sha);
    }
    out.push_str(
        "\npub fn is_grant_declared(cap: &str, method: &str) -> bool {\n\
         \x20   DECLARED_GRANTS.iter().any(|&(c, m)| c == cap && m == method)\n\
         }\n",
    );
    Ok(out)
}

fn trust_tier_code(tier: PluginTrustTier) -> u32 {
    match tier {
        PluginTrustTier::WasmSandbox => 0,
        PluginTrustTier::VmSandbox => 1,
        PluginTrustTier::NativeTrusted => 2,
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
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
    out
}
