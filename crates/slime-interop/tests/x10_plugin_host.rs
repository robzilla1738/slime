//! Tests for X10 typed plugin manifests, trust separation, hot-replace compatibility,
//! and multi-host wrapper emitters (C11, JS/Browser Wasm ES module, Safe Rust).

use slime_interop::plugin_host::{
    check_hot_replace_compat, emit_plugin_host_c_header, emit_plugin_host_mjs,
    emit_plugin_host_rust_contract, PluginCapabilityGrant, PluginLimits, PluginManifest,
    PluginTrustTier,
};
use slime_interop::{AbiFunc, AbiParam, AbiType, ExportModule};

const VALID_SHA256: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn policy_module() -> ExportModule {
    let mut m = ExportModule::new("editor_policy");
    m.add_function(AbiFunc {
        name: "score_document".to_owned(),
        export_symbol: "slime_editor_policy_score_document".to_owned(),
        params: vec![
            AbiParam {
                name: "text".to_owned(),
                ty: AbiType::Slice {
                    elem: Box::new(AbiType::U8),
                    mutable: false,
                },
            },
            AbiParam {
                name: "max_line_len".to_owned(),
                ty: AbiType::U32,
            },
        ],
        ret: AbiType::U64,
        no_alloc: true,
        doc: Some("Scores an editor document deterministically.".to_owned()),
    });
    m
}

#[test]
fn manifest_enforces_limits_grants_and_separate_native_trust() {
    let m = policy_module();
    let limits = PluginLimits {
        max_memory_bytes: 128 * 1024,
        max_fuel: 50_000,
        max_wall_ms: 20,
        max_reentrancy_depth: 4,
    };
    let grants = vec![
        PluginCapabilityGrant::new("Editor", ["read_line", "emit_diag", "read_line"]),
        PluginCapabilityGrant::new("Clock", ["now_ns"]),
    ];

    let sandbox = PluginManifest::from_export_module(
        &m,
        "1.0.0",
        PluginTrustTier::WasmSandbox,
        None,
        None,
        limits,
        grants.clone(),
    )
    .expect("valid sandbox manifest");
    assert!(sandbox.grants_method("Editor", "read_line"));
    assert!(sandbox.grants_method("Editor", "emit_diag"));
    assert!(!sandbox.grants_method("Fs", "read_secret"));
    assert!(!sandbox.grants_method("Editor", "write_file"));
    assert_eq!(sandbox.grants[0].capability, "Clock");
    assert_eq!(sandbox.grants[1].methods, vec!["emit_diag", "read_line"]);

    let zero_mem = PluginLimits {
        max_memory_bytes: 0,
        ..limits
    };
    assert!(PluginManifest::from_export_module(
        &m,
        "1.0.0",
        PluginTrustTier::VmSandbox,
        None,
        None,
        zero_mem,
        vec![],
    )
    .is_err());

    // Native plugins fail without both explicit label and 64-hex SHA-256.
    assert!(PluginManifest::from_export_module(
        &m,
        "1.0.0",
        PluginTrustTier::NativeTrusted,
        None,
        Some(VALID_SHA256.to_owned()),
        limits,
        vec![],
    )
    .is_err());
    assert!(PluginManifest::from_export_module(
        &m,
        "1.0.0",
        PluginTrustTier::NativeTrusted,
        Some("   ".to_owned()),
        Some(VALID_SHA256.to_owned()),
        limits,
        vec![],
    )
    .is_err());
    assert!(PluginManifest::from_export_module(
        &m,
        "1.0.0",
        PluginTrustTier::NativeTrusted,
        Some("signed-local-plugin".to_owned()),
        Some("deadbeef".to_owned()),
        limits,
        vec![],
    )
    .is_err());

    let native = PluginManifest::from_export_module(
        &m,
        "1.0.0",
        PluginTrustTier::NativeTrusted,
        Some("signed-local-plugin".to_owned()),
        Some(VALID_SHA256.to_ascii_uppercase()),
        limits,
        vec![],
    )
    .expect("valid explicit native manifest");
    assert_eq!(native.sha256_hex.as_deref(), Some(VALID_SHA256));
    assert!(native.trust.is_native_trusted());

    // Bad grant identifier rejected.
    assert!(PluginManifest::from_export_module(
        &m,
        "1.0.0",
        PluginTrustTier::VmSandbox,
        None,
        None,
        limits,
        vec![PluginCapabilityGrant::new("Fs.secret", ["read"])],
    )
    .is_err());
}

#[test]
fn hot_replace_compat_rejects_breaks_trust_escalation_and_grant_expansion() {
    let base_mod = policy_module();
    let limits = PluginLimits::default();
    let base = PluginManifest::from_export_module(
        &base_mod,
        "1.0.0",
        PluginTrustTier::WasmSandbox,
        None,
        None,
        limits,
        vec![PluginCapabilityGrant::new("Editor", ["read_line"])],
    )
    .expect("valid manifest");

    // Compatible upgrade adding a new optional export while preserving old exports and grants.
    let mut upgraded_mod = policy_module();
    upgraded_mod.add_function(AbiFunc {
        name: "policy_version".to_owned(),
        export_symbol: "slime_editor_policy_policy_version".to_owned(),
        params: vec![],
        ret: AbiType::U32,
        no_alloc: true,
        doc: None,
    });
    let upgraded = PluginManifest::from_export_module(
        &upgraded_mod,
        "1.1.0",
        PluginTrustTier::WasmSandbox,
        None,
        None,
        limits,
        vec![PluginCapabilityGrant::new("Editor", ["read_line"])],
    )
    .expect("valid manifest");
    assert!(check_hot_replace_compat(&base, &upgraded).is_ok());

    // Reject sandbox -> native trust escalation.
    let escalated = PluginManifest::from_export_module(
        &base_mod,
        "1.1.0",
        PluginTrustTier::NativeTrusted,
        Some("escalated".to_owned()),
        Some(VALID_SHA256.to_owned()),
        limits,
        vec![PluginCapabilityGrant::new("Editor", ["read_line"])],
    )
    .expect("valid manifest");
    assert!(check_hot_replace_compat(&base, &escalated).is_err());

    // Reject silent capability expansion.
    let expanded = PluginManifest::from_export_module(
        &base_mod,
        "1.1.0",
        PluginTrustTier::WasmSandbox,
        None,
        None,
        limits,
        vec![
            PluginCapabilityGrant::new("Editor", ["read_line"]),
            PluginCapabilityGrant::new("Fs", ["read_secret"]),
        ],
    )
    .expect("valid manifest");
    assert!(check_hot_replace_compat(&base, &expanded).is_err());

    // Reject signature change.
    let mut broken_mod = policy_module();
    broken_mod.functions[0].ret = AbiType::I32;
    let broken = PluginManifest::from_export_module(
        &broken_mod,
        "2.0.0",
        PluginTrustTier::WasmSandbox,
        None,
        None,
        limits,
        vec![PluginCapabilityGrant::new("Editor", ["read_line"])],
    )
    .expect("valid manifest");
    assert!(check_hot_replace_compat(&base, &broken).is_err());

    // Reject raising resource limits or dropping @no_alloc.
    let raised = PluginManifest::from_export_module(
        &base_mod,
        "1.1.0",
        PluginTrustTier::WasmSandbox,
        None,
        None,
        PluginLimits {
            max_fuel: limits.max_fuel + 1,
            ..limits
        },
        vec![PluginCapabilityGrant::new("Editor", ["read_line"])],
    )
    .expect("valid manifest");
    assert!(check_hot_replace_compat(&base, &raised).is_err());

    let mut alloc_mod = policy_module();
    alloc_mod.functions[0].no_alloc = false;
    let dropped_no_alloc = PluginManifest::from_export_module(
        &alloc_mod,
        "1.1.0",
        PluginTrustTier::WasmSandbox,
        None,
        None,
        limits,
        vec![PluginCapabilityGrant::new("Editor", ["read_line"])],
    )
    .expect("valid manifest");
    assert!(check_hot_replace_compat(&base, &dropped_no_alloc).is_err());

    // Reject changing trust_label or digest across native_trusted reload.
    let nat_a = PluginManifest::from_export_module(
        &base_mod,
        "1.0.0",
        PluginTrustTier::NativeTrusted,
        Some("trusted-a".to_owned()),
        Some(VALID_SHA256.to_owned()),
        limits,
        vec![],
    )
    .expect("valid manifest");
    let nat_b = PluginManifest::from_export_module(
        &base_mod,
        "1.0.1",
        PluginTrustTier::NativeTrusted,
        Some("trusted-b".to_owned()),
        Some(VALID_SHA256.to_owned()),
        limits,
        vec![],
    )
    .expect("valid manifest");
    assert!(check_hot_replace_compat(&nat_a, &nat_b).is_err());
}

#[test]
fn emitters_produce_deterministic_json_c11_mjs_and_rust_contracts() {
    let m = policy_module();
    let limits = PluginLimits {
        max_memory_bytes: 256 * 1024,
        max_fuel: 100_000,
        max_wall_ms: 15,
        max_reentrancy_depth: 6,
    };
    let manifest = PluginManifest::from_export_module(
        &m,
        "1.0.0",
        PluginTrustTier::WasmSandbox,
        None,
        Some(VALID_SHA256.to_owned()),
        limits,
        vec![PluginCapabilityGrant::new("Editor", ["emit_diag"])],
    )
    .expect("valid manifest");

    let json_a = manifest.to_manifest_json();
    let json_b = manifest.to_manifest_json();
    assert_eq!(json_a, json_b);
    assert!(json_a.contains("\"trust\": \"wasm_sandbox\""));
    assert!(json_a.contains("\"capability\": \"Editor\""));
    assert!(json_a.contains("\"emit_diag\""));
    assert!(json_a.contains(&manifest.abi_digest));

    let c_hdr = emit_plugin_host_c_header(&m, &manifest).expect("emit c header");
    assert!(c_hdr.contains("SLIME_PLUGIN_HOST_EDITOR_POLICY_H"));
    assert!(c_hdr.contains("slime_plugin_has_grant"));
    assert!(c_hdr.contains("slime_plugin_hot_replace"));
    assert!(c_hdr.contains("slime_native_plugin_register"));
    assert!(c_hdr.contains("slime_native_plugin_call_fast"));
    assert!(c_hdr.contains("{ \"Editor\", \"emit_diag\" }"));

    let mjs = emit_plugin_host_mjs(&m, &manifest).expect("emit mjs host");
    assert!(mjs.contains("const MAX_WASM_PAGES = 4;"));
    assert!(mjs.contains("MISSING_CAPABILITY"));
    assert!(mjs.contains("FUEL_EXHAUSTED"));
    assert!(mjs.contains("CANCELLED"));
    assert!(mjs.contains("replaceModule"));
    assert!(mjs.contains("getRecords"));

    let rs_sandbox = emit_plugin_host_rust_contract(&m, &manifest).expect("emit rust contract");
    assert!(rs_sandbox.contains("#![forbid(unsafe_code)]"));
    assert!(rs_sandbox.contains("(\"Editor\", \"emit_diag\")"));
    assert!(rs_sandbox.contains("pub fn is_grant_declared"));

    let native = PluginManifest::from_export_module(
        &m,
        "1.0.0\"; pub const INJECTED: u32 = 1; //",
        PluginTrustTier::NativeTrusted,
        Some("local\"trusted".to_owned()),
        Some(VALID_SHA256.to_owned()),
        limits,
        vec![],
    )
    .expect("valid manifest");
    let rs_native = emit_plugin_host_rust_contract(&m, &native).expect("emit native rust contract");
    assert!(!rs_native.contains("#![forbid(unsafe_code)]"));
    assert!(rs_native.contains("PLUGIN_VERSION: &str = \"1.0.0\\\"; pub const INJECTED: u32 = 1; //\""));
    assert!(rs_native.contains("NATIVE_TRUST_LABEL: &str = \"local\\\"trusted\""));
    assert!(rs_native.contains(VALID_SHA256));
    assert!(c_hdr.contains("char sha256_hex[65];"));
    assert!(c_hdr.contains("uint8_t active_call;"));
    assert!(mjs.contains("NATIVE_TRUST_DENIED"));
    assert!(mjs.contains("WebAssembly.Module.imports(mod)"));
    assert!(mjs.contains("REQUIRED_EXPORTS"));
}
