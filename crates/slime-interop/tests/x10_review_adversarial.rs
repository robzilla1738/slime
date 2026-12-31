//! Blind adversarial tests for X10 plugin manifests and host emitters (`slime_interop::plugin_host`).

use slime_interop::plugin_host::{
    check_hot_replace_compat, emit_plugin_host_c_header, emit_plugin_host_mjs,
    emit_plugin_host_rust_contract, PluginCapabilityGrant, PluginLimits, PluginManifest,
    PluginTrustTier,
};
use slime_interop::{AbiFunc, AbiParam, AbiType, ExportModule};

const VALID_SHA_A: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const VALID_SHA_B: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

fn policy_module() -> ExportModule {
    let mut m = ExportModule::new("editor_policy");
    m.add_function(AbiFunc {
        name: "score".to_owned(),
        export_symbol: "slime_editor_policy_score".to_owned(),
        params: vec![AbiParam {
            name: "x".to_owned(),
            ty: AbiType::I64,
        }],
        ret: AbiType::I64,
        no_alloc: true,
        doc: None,
    });
    m
}

#[test]
fn rust_contract_rejects_or_escapes_version_code_injection() {
    let m = policy_module();
    let payload = "1.0.0\"; pub const PWNED: u32 = 1; //";
    let res = PluginManifest::from_export_module(
        &m,
        payload,
        PluginTrustTier::WasmSandbox,
        None,
        None,
        PluginLimits::default(),
        vec![],
    );
    if let Ok(manifest) = res {
        let rs = emit_plugin_host_rust_contract(&m, &manifest).expect("emit rust");
        assert!(
            rs.contains("pub const PLUGIN_VERSION: &str = \"1.0.0\\\"; pub const PWNED: u32 = 1; //\";"),
            "unescaped version enabled Rust code injection:\n{rs}"
        );
    }
}

#[test]
fn hot_replace_compat_blocks_limit_escalation_no_alloc_regression_and_native_signer_swap() {
    let m = policy_module();
    let limits = PluginLimits {
        max_memory_bytes: 64 * 1024,
        max_fuel: 10_000,
        max_wall_ms: 10,
        max_reentrancy_depth: 2,
    };
    let base = PluginManifest::from_export_module(
        &m,
        "1.0.0",
        PluginTrustTier::WasmSandbox,
        None,
        None,
        limits,
        vec![PluginCapabilityGrant::new("Editor", ["read"])],
    )
    .expect("base manifest");

    // 1. Silent memory limit increase.
    let more_mem = PluginManifest::from_export_module(
        &m,
        "1.0.1",
        PluginTrustTier::WasmSandbox,
        None,
        None,
        PluginLimits {
            max_memory_bytes: u64::MAX,
            ..limits
        },
        vec![PluginCapabilityGrant::new("Editor", ["read"])],
    )
    .expect("more_mem manifest");
    assert!(
        check_hot_replace_compat(&base, &more_mem).is_err(),
        "hot replace must not silently escalate max_memory_bytes"
    );

    // 2. no_alloc regression on preserved export.
    let mut alloc_m = policy_module();
    alloc_m.functions[0].no_alloc = false;
    let alloc_manifest = PluginManifest::from_export_module(
        &alloc_m,
        "1.0.2",
        PluginTrustTier::WasmSandbox,
        None,
        None,
        limits,
        vec![PluginCapabilityGrant::new("Editor", ["read"])],
    )
    .expect("alloc manifest");
    assert!(
        check_hot_replace_compat(&base, &alloc_manifest).is_err(),
        "hot replace must not silently drop @no_alloc guarantee"
    );

    // 3. NativeTrusted signer/label swap.
    let nat_a = PluginManifest::from_export_module(
        &m,
        "1.0.0",
        PluginTrustTier::NativeTrusted,
        Some("signer-a".to_owned()),
        Some(VALID_SHA_A.to_owned()),
        limits,
        vec![],
    )
    .expect("nat_a");
    let nat_b = PluginManifest::from_export_module(
        &m,
        "1.0.1",
        PluginTrustTier::NativeTrusted,
        Some("signer-b".to_owned()),
        Some(VALID_SHA_B.to_owned()),
        limits,
        vec![],
    )
    .expect("nat_b");
    assert!(
        check_hot_replace_compat(&nat_a, &nat_b).is_err(),
        "hot replace must not silently swap native trust_label"
    );
}

#[test]
fn emitted_mjs_and_c_header_enforce_trust_tier_compat_and_safe_sha_copy() {
    let m = policy_module();
    let limits = PluginLimits::default();
    let wasm = PluginManifest::from_export_module(
        &m,
        "1.0.0",
        PluginTrustTier::WasmSandbox,
        None,
        Some(VALID_SHA_A.to_owned()),
        limits,
        vec![PluginCapabilityGrant::new("Editor", ["read"])],
    )
    .expect("wasm manifest");
    let mjs = emit_plugin_host_mjs(&m, &wasm).expect("emit mjs");
    assert!(
        mjs.contains("WebAssembly.Module.imports"),
        "emitted .mjs host must validate module imports against declared grants"
    );
    assert!(
        mjs.contains("Number.isInteger") || mjs.contains("maxPages < 1"),
        "emitted .mjs host must reject 0 / NaN maxPages"
    );

    let c_hdr = emit_plugin_host_c_header(&m, &wasm).expect("emit c header");
    assert!(
        c_hdr.contains("char sha256_hex[65]"),
        "slime_native_plugin_register must copy SHA-256 bytes instead of retaining raw caller pointer"
    );
    assert!(
        c_hdr.contains("active") || c_hdr.contains("reentrancy_depth > 0"),
        "slime_plugin_hot_replace must refuse replacement while instance is active/reentering"
    );
}
