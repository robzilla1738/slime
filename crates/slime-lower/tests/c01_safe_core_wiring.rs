//! Wave 2E C01 wiring test verifying `runtime/slime-rt-c/slime_safe_core.slime`
//! compiles through HIR/check/MIR, satisfies `slime_mir::trusted` contracts, and
//! matches `slime_rt.h`/`slime_primitives.h` with zero C TCB or host capability calls.

use std::fs;
use std::path::Path;

use slime_diagnostics::FileId;
use slime_mir::trusted::{
    audit_mir_module, parse_inventory_str, verify_safe_core_contract, verify_safe_core_exports,
    SAFE_CORE_SLIME_PATH, TRUSTED_INVENTORY_PATH,
};
use slime_syntax::Edition;
use slime_vm::{NullCapabilities, Value, Vm};

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/")
        .parent()
        .expect("repo root")
}

#[test]
fn safe_core_slime_compiles_matches_c_headers_and_runs_zero_tcb() {
    let root = repo_root();
    let safe_src = fs::read_to_string(root.join(SAFE_CORE_SLIME_PATH)).expect("read safe_core");
    let slime_rt_h =
        fs::read_to_string(root.join("runtime/slime-rt-c/slime_rt.h")).expect("read slime_rt.h");
    let slime_prims_h = fs::read_to_string(root.join("runtime/slime-rt-c/slime_primitives.h"))
        .expect("read slime_primitives.h");
    let inventory_text = fs::read_to_string(root.join(TRUSTED_INVENTORY_PATH)).expect("inventory");

    let report = verify_safe_core_contract(&safe_src, &slime_rt_h, &slime_prims_h)
        .expect("safe_core contract must match C headers");
    assert!(report.trap_codes_checked >= 17);
    assert!(report.prim_statuses_checked >= 20);
    assert_eq!(report.required_fns_checked, 17);

    let parsed = slime_syntax::parse_with_edition(FileId(0), &safe_src, Edition::V05);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    let check = slime_check::check_module(&hir);
    assert!(!check.diagnostics.has_errors(), "{:?}", check.diagnostics);
    let mir = slime_lower::lower_to_mir("slime_safe_core", &hir, &check).expect("MIR lowering");

    let fn_names: Vec<&str> = mir.functions.iter().map(|f| f.name.as_str()).collect();
    verify_safe_core_exports(&fn_names).expect("all required safe-core functions present in MIR");

    let inventory = parse_inventory_str(&inventory_text).expect("parse trusted inventory");
    let audit = audit_mir_module("slime_safe_core", &mir, &inventory).expect("audit safe_core");
    assert!(
        audit.unregistered_externs.is_empty()
            && audit.trusted_primitives.iter().all(|e| e.tier == "core_tcb"),
        "pure safe_core may only reach baseline core_tcb trap/frame symbols (zero host_capability/sys_primitive): {:?}",
        audit.trusted_primitives
    );

    let mut vm = Vm::new(&mir);
    let fid = |name: &str| mir.func_by_name(name).expect(name).id;
    assert_eq!(
        vm.call(fid("is_pow2"), vec![Value::U64(64)], &mut NullCapabilities, None)
            .expect("is_pow2"),
        Value::Bool(true)
    );
    assert_eq!(
        vm.call(
            fid("prim_status_trap_code"),
            vec![Value::U32(18)],
            &mut NullCapabilities,
            None
        )
        .expect("prim_status_trap_code"),
        Value::I32(10)
    );
    assert_eq!(
        vm.call(
            fid("range_valid"),
            vec![Value::U64(0), Value::U64(4)],
            &mut NullCapabilities,
            None
        )
        .expect("range_valid"),
        Value::Bool(false)
    );

    // Negative controls: missing function, unsafe marker, and drifted trap code must fail closed.
    assert!(verify_safe_core_exports(&["is_pow2"]).is_err());
    let poisoned = format!("@!trusted\n{safe_src}");
    assert!(verify_safe_core_contract(&poisoned, &slime_rt_h, &slime_prims_h).is_err());
    let drifted = safe_src.replace("4 => \"GENERATION\"", "4 => \"WRONG\"");
    assert!(verify_safe_core_contract(&drifted, &slime_rt_h, &slime_prims_h).is_err());
}
