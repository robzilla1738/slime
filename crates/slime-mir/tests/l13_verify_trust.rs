//! Proof-first tests for L13 MIR trust-boundary verification.

use slime_mir::{
    verify_module, ExternArgMode, ExternFnDef, ExternFnId, Function, MirIntrinsic, Module,
    Operand, Span, Terminator, Type,
};

fn base_module_with_extern(symbol: &str, mut_ptr: bool) -> (Module, ExternFnId) {
    let mut module = Module::new("l13_trust");
    let eid = module.add_extern_fn(ExternFnDef {
        id: ExternFnId(0),
        symbol: symbol.to_owned(),
        library: None,
        params: vec![Type::U64],
        param_is_mut_ptr: vec![mut_ptr],
        ret: Type::Unit,
    });
    (module, eid)
}

#[test]
fn control_valid_extern_fn_and_extern_call_verify() {
    let (mut module, eid) = base_module_with_extern("slime_prim_noop", true);

    let mut decl = Function::new("slime_prim_noop", Type::Unit, Span::synthetic());
    decl.extern_c = Some(eid);
    decl.add_param("ptr", Type::U64, false, Span::synthetic());
    module.add_function(decl);

    let mut stub = Function::new("__slime_extcall_noop_0", Type::Unit, Span::synthetic());
    stub.add_param(
        "buf",
        Type::Slice {
            mutable: true,
            elem: Box::new(Type::U32),
        },
        false,
        Span::synthetic(),
    );
    stub.intrinsic = Some(MirIntrinsic::ExternCall {
        extern_id: eid,
        args: vec![ExternArgMode::Slice {
            mutable: true,
            elem: Type::U32,
            narrow_bits: Some(8),
            signed: false,
        }],
    });
    let entry = stub.add_block();
    stub.entry_block = entry;
    stub.block_mut(entry).set_term(Terminator::Return {
        value: Operand::Const(slime_mir::ConstValue::Unit),
        span: Span::synthetic(),
    });
    module.add_function(stub);

    assert!(
        verify_module(&module).is_ok(),
        "valid extern declaration and ExternCall stub must verify"
    );
}

#[test]
fn rejects_malformed_extern_symbol() {
    for bad in ["bad sym\n", ".", ".leading_dot"] {
        let (module, _eid) = base_module_with_extern(bad, false);
        let diags = verify_module(&module).expect_err("invalid symbol must fail");
        assert!(
            diags.iter().any(|d| d.code == "E_BAD_EXTERN_FN"),
            "expected E_BAD_EXTERN_FN for `{bad}`, got {diags:?}"
        );
    }
}

#[test]
fn rejects_direct_param_mismatch_and_non_u64_extern_ptr() {
    let mut module = Module::new("l13_direct_and_scalar");
    let eid_direct = module.add_extern_fn(ExternFnDef {
        id: ExternFnId(0),
        symbol: "c_direct".to_owned(),
        library: None,
        params: vec![Type::I32],
        param_is_mut_ptr: vec![false],
        ret: Type::Unit,
    });
    let mut stub_direct = Function::new("__slime_extcall_direct", Type::Unit, Span::synthetic());
    stub_direct.add_param("x", Type::F64, false, Span::synthetic());
    stub_direct.intrinsic = Some(MirIntrinsic::ExternCall {
        extern_id: eid_direct,
        args: vec![ExternArgMode::Direct],
    });
    module.add_function(stub_direct);

    let eid_bad_ptr = module.add_extern_fn(ExternFnDef {
        id: ExternFnId(1),
        symbol: "c_bad_ptr".to_owned(),
        library: None,
        params: vec![Type::F64],
        param_is_mut_ptr: vec![false],
        ret: Type::Unit,
    });
    let mut stub_slice = Function::new("__slime_extcall_slice_f64", Type::Unit, Span::synthetic());
    stub_slice.add_param(
        "buf",
        Type::Slice {
            mutable: false,
            elem: Box::new(Type::U32),
        },
        false,
        Span::synthetic(),
    );
    stub_slice.intrinsic = Some(MirIntrinsic::ExternCall {
        extern_id: eid_bad_ptr,
        args: vec![ExternArgMode::Slice {
            mutable: false,
            elem: Type::U32,
            narrow_bits: Some(8),
            signed: false,
        }],
    });
    module.add_function(stub_slice);

    let diags = verify_module(&module).expect_err("Direct mismatch and non-U64 Slice must fail");
    assert!(
        diags.iter().filter(|d| d.code == "E_BAD_EXTERN_FN").count() >= 2,
        "expected >=2 E_BAD_EXTERN_FN diagnostics, got {diags:?}"
    );
}

#[test]
fn rejects_dangling_and_mismatched_function_extern_c() {
    let (mut module, eid) = base_module_with_extern("c_fn", false);

    let mut dangling = Function::new("dangling", Type::Unit, Span::synthetic());
    dangling.extern_c = Some(ExternFnId(99));
    module.add_function(dangling);

    let mut wrong_sig = Function::new("c_fn", Type::I32, Span::synthetic());
    wrong_sig.extern_c = Some(eid);
    wrong_sig.add_param("a", Type::U64, false, Span::synthetic());
    module.add_function(wrong_sig);

    let diags = verify_module(&module).expect_err("dangling/mismatched extern_c must fail");
    assert!(
        diags.iter().filter(|d| d.code == "E_BAD_EXTERN_FN").count() >= 2,
        "expected at least 2 E_BAD_EXTERN_FN diagnostics, got {diags:?}"
    );
}

#[test]
fn rejects_extern_call_mut_ptr_downgrade_and_bad_slice_param() {
    let (mut module, eid) = base_module_with_extern("c_write", true);

    let mut stub = Function::new("__slime_extcall_c_write_0", Type::Unit, Span::synthetic());
    stub.add_param(
        "buf",
        Type::Slice {
            mutable: false,
            elem: Box::new(Type::U32),
        },
        false,
        Span::synthetic(),
    );
    stub.intrinsic = Some(MirIntrinsic::ExternCall {
        extern_id: eid,
        args: vec![ExternArgMode::Slice {
            mutable: false,
            elem: Type::U32,
            narrow_bits: Some(8),
            signed: false,
        }],
    });
    module.add_function(stub);

    let diags = verify_module(&module).expect_err("immutable slice to MutPtr must fail");
    assert!(
        diags
            .iter()
            .any(|d| d.code == "E_BAD_EXTERN_FN" && d.message.contains("MutPtr")),
        "expected E_BAD_EXTERN_FN mentioning MutPtr, got {diags:?}"
    );
}

#[test]
fn rejects_extern_call_scalar_ref_mismatch() {
    let (mut module, eid) = base_module_with_extern("c_scalar", true);

    let mut bad_ref = Function::new("__slime_extcall_bad_ref", Type::Unit, Span::synthetic());
    bad_ref.add_param(
        "p",
        Type::Ref {
            mutable: false,
            inner: Box::new(Type::U32),
        },
        false,
        Span::synthetic(),
    );
    bad_ref.intrinsic = Some(MirIntrinsic::ExternCall {
        extern_id: eid,
        args: vec![ExternArgMode::ScalarRef {
            mutable: true,
            elem: Type::U64,
            narrow_bits: None,
            signed: false,
        }],
    });
    module.add_function(bad_ref);

    let diags = verify_module(&module).expect_err("ScalarRef type/mutability mismatch must fail");
    assert!(
        diags
            .iter()
            .filter(|d| d.code == "E_BAD_EXTERN_FN")
            .count()
            >= 2,
        "expected >=2 E_BAD_EXTERN_FN diagnostics (mutability + inner type), got {diags:?}"
    );
}
