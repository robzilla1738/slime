//! Independent blind adversarial tests for L13 MIR trust-boundary verifier.

use slime_mir::{
    verify_module, ExternArgMode, ExternFnDef, ExternFnId, Function, MirIntrinsic, Module,
    Operand, Span, Terminator, Type,
};

fn make_stub_module(
    ext: ExternFnDef,
    params: Vec<Type>,
    ret: Type,
    args: Vec<ExternArgMode>,
) -> Module {
    let mut m = Module::new("l13_review");
    let eid = m.add_extern_fn(ext);
    let mut f = Function::new("stub", ret, Span::synthetic());
    for (i, ty) in params.into_iter().enumerate() {
        f.add_param(format!("p{i}"), ty, false, Span::synthetic());
    }
    f.intrinsic = Some(MirIntrinsic::ExternCall {
        extern_id: eid,
        args,
    });
    let entry = f.add_block();
    f.entry_block = entry;
    f.block_mut(entry).set_term(Terminator::Return {
        value: Operand::Const(slime_mir::ConstValue::Unit),
        span: Span::synthetic(),
    });
    m.add_function(f);
    m
}

fn diags_of(m: &Module) -> Vec<slime_mir::MirDiagnostic> {
    verify_module(m).err().unwrap_or_default()
}

#[test]
fn rejects_empty_and_dot_extern_symbols() {
    for bad in ["", "."] {
        let mut m = Module::new("bad_sym");
        m.add_extern_fn(ExternFnDef {
            id: ExternFnId(0),
            symbol: bad.to_owned(),
            library: None,
            params: vec![],
            param_is_mut_ptr: vec![],
            ret: Type::Unit,
        });
        let diags = diags_of(&m);
        assert!(
            diags.iter().any(|d| d.code == "E_BAD_EXTERN_FN"),
            "symbol `{bad}` should be rejected with E_BAD_EXTERN_FN, got: {diags:?}"
        );
    }
}

#[test]
fn rejects_direct_mode_param_type_mismatch() {
    let m = make_stub_module(
        ExternFnDef {
            id: ExternFnId(0),
            symbol: "c_take_i32".to_owned(),
            library: None,
            params: vec![Type::I32],
            param_is_mut_ptr: vec![false],
            ret: Type::Unit,
        },
        vec![Type::I64],
        Type::Unit,
        vec![ExternArgMode::Direct],
    );
    let diags = diags_of(&m);
    assert!(
        diags.iter().any(|d| d.code == "E_BAD_EXTERN_FN"),
        "Direct arg I64 passed to I32 extern must be rejected, got: {diags:?}"
    );
}

#[test]
fn rejects_slice_and_scalar_ref_against_non_pointer_extern_param() {
    let m_slice = make_stub_module(
        ExternFnDef {
            id: ExternFnId(0),
            symbol: "c_take_scalar".to_owned(),
            library: None,
            params: vec![Type::I32],
            param_is_mut_ptr: vec![false],
            ret: Type::Unit,
        },
        vec![Type::Slice {
            mutable: false,
            elem: Box::new(Type::U32),
        }],
        Type::Unit,
        vec![ExternArgMode::Slice {
            mutable: false,
            elem: Type::U32,
            narrow_bits: Some(8),
            signed: false,
        }],
    );
    let diags_slice = diags_of(&m_slice);
    assert!(
        diags_slice.iter().any(|d| d.code == "E_BAD_EXTERN_FN"),
        "Slice arg targeting I32 extern param must be rejected, got: {diags_slice:?}"
    );

    let m_ref = make_stub_module(
        ExternFnDef {
            id: ExternFnId(0),
            symbol: "c_take_scalar_ref".to_owned(),
            library: None,
            params: vec![Type::F64],
            param_is_mut_ptr: vec![false],
            ret: Type::Unit,
        },
        vec![Type::Ref {
            mutable: false,
            inner: Box::new(Type::U32),
        }],
        Type::Unit,
        vec![ExternArgMode::ScalarRef {
            mutable: false,
            elem: Type::U32,
            narrow_bits: None,
            signed: false,
        }],
    );
    let diags_ref = diags_of(&m_ref);
    assert!(
        diags_ref.iter().any(|d| d.code == "E_BAD_EXTERN_FN"),
        "ScalarRef<U32> targeting F64 extern param must be rejected, got: {diags_ref:?}"
    );
}

#[test]
fn rejects_short_param_is_mut_ptr_metadata() {
    let m = make_stub_module(
        ExternFnDef {
            id: ExternFnId(0),
            symbol: "c_short_meta".to_owned(),
            library: None,
            params: vec![Type::U64],
            param_is_mut_ptr: vec![],
            ret: Type::Unit,
        },
        vec![Type::Slice {
            mutable: false,
            elem: Box::new(Type::U32),
        }],
        Type::Unit,
        vec![ExternArgMode::Slice {
            mutable: false,
            elem: Type::U32,
            narrow_bits: Some(8),
            signed: false,
        }],
    );
    let diags = diags_of(&m);
    assert!(
        diags.iter().any(|d| d.code == "E_BAD_EXTERN_FN"),
        "short param_is_mut_ptr vec must be rejected rather than defaulting to false, got: {diags:?}"
    );
}

#[test]
fn control_valid_direct_stub_verifies() {
    let m = make_stub_module(
        ExternFnDef {
            id: ExternFnId(0),
            symbol: "c_ok_i32".to_owned(),
            library: None,
            params: vec![Type::I32],
            param_is_mut_ptr: vec![false],
            ret: Type::Unit,
        },
        vec![Type::I32],
        Type::Unit,
        vec![ExternArgMode::Direct],
    );
    assert!(
        verify_module(&m).is_ok(),
        "valid extern stub should pass"
    );
}
