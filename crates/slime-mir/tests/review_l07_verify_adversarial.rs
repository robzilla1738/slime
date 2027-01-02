//! Blind Phase-1 adversarial tests for MIR numeric verification (L07 review).
//!
//! Ensures `verify_module` rejects every malformed numeric `BinOp`, `UnOp`,
//! `CastKind`, vector/matrix aggregate, and destination type mismatch.

use slime_mir::verify::verify_module;
use slime_mir::{
    AggregateKind, BasicBlock, BinOp, BlockId, CastKind, ConstValue, FuncId, Function, LocalDecl,
    LocalId, Module, Operand, Place, Rvalue, Span, Statement, Terminator, Type, UnOp,
};

fn build_rvalue_module(params: Vec<Type>, ret_ty: Type, rvalue: Rvalue) -> Module {
    let span = Span::synthetic();
    let mut locals: Vec<LocalDecl> = params
        .iter()
        .enumerate()
        .map(|(i, ty)| LocalDecl {
            id: LocalId(i as u32),
            is_temporary: false,
            name: format!("p{i}"),
            ty: ty.clone(),
            mutable: false,
            span,
        })
        .collect();
    let out_id = LocalId(locals.len() as u32);
    locals.push(LocalDecl {
        id: out_id,
        is_temporary: false,
        name: "out".into(),
        ty: ret_ty.clone(),
        mutable: false,
        span,
    });
    let mut module = Module::new("mir_numeric_verify");
    module.functions.push(Function {
        id: FuncId(0),
        name: "f".into(),
        locals,
        param_count: params.len(),
        param_takes: vec![],
        carried_transfer: vec![],
        ret_ty,
        blocks: vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![Statement::Assign {
                place: Place::local(out_id),
                rvalue,
                span,
            }],
            terminator: Terminator::Return {
                value: Operand::Copy(Place::local(out_id)),
                span,
            },
        }],
        entry_block: BlockId(0),
        is_pub: true,
        is_no_alloc: true,
        step_budget: None,
        is_real_time: false,
        is_may_park: false,
        is_worker_blocking: false,
        is_world_ctor: false,
        is_step: false,
        is_render: false,
        gpu_stage: None,
        needs: Default::default(),
        narrow_views: Default::default(),
        narrow_local_shapes: Default::default(),
        secret_locals: Default::default(),
        call_cleanup: Default::default(),
        trap_cleanup: Default::default(),
        gpu_io: vec![],
        span,
        lexical_scopes: vec![],
        return_loan_shared_mask: 0,
        return_loan_mut_mask: 0,
        is_fast_math: false,
        extern_c: None,
        intrinsic: None,
    });
    module
}

fn p(i: u32) -> Operand {
    Operand::Copy(Place::local(LocalId(i)))
}

#[test]
fn rejects_mismatched_and_invalid_binops() {
    let invalid: &[(&str, Vec<Type>, Type, BinOp)] = &[
        ("checked_add i32+i64", vec![Type::I32, Type::I64], Type::I32, BinOp::CheckedAdd),
        ("checked_add i32+u32", vec![Type::I32, Type::U32], Type::I32, BinOp::CheckedAdd),
        ("checked_add f32+f32", vec![Type::F32, Type::F32], Type::F32, BinOp::CheckedAdd),
        ("wrap_add f64+f64", vec![Type::F64, Type::F64], Type::F64, BinOp::WrapAdd),
        ("sat_mul bool+bool", vec![Type::Bool, Type::Bool], Type::Bool, BinOp::SatMul),
        ("shl i32<<i32", vec![Type::I32, Type::I32], Type::I32, BinOp::Shl),
        ("shl u64<<u64", vec![Type::U64, Type::U64], Type::U64, BinOp::Shl),
        ("shr i64>>i64", vec![Type::I64, Type::I64], Type::I64, BinOp::Shr),
        ("fadd f32+f64", vec![Type::F32, Type::F64], Type::F32, BinOp::FAdd),
        ("fadd i32+i32", vec![Type::I32, Type::I32], Type::I32, BinOp::FAdd),
        ("frem i64%i64", vec![Type::I64, Type::I64], Type::I64, BinOp::FRem),
        ("vec_scale vec3*f64", vec![Type::Vec3, Type::F64], Type::Vec3, BinOp::VecScale),
        ("vec_cross vec2*vec2", vec![Type::Vec2, Type::Vec2], Type::Vec2, BinOp::VecCross),
        ("vec_dot vec2*vec3", vec![Type::Vec2, Type::Vec3], Type::F32, BinOp::VecDot),
        ("mat_vec mat4*vec3", vec![Type::Mat4, Type::Vec3], Type::Vec4, BinOp::MatVecMul),
        ("eq i32==u32", vec![Type::I32, Type::U32], Type::Bool, BinOp::Eq),
        ("lt f32<f64", vec![Type::F32, Type::F64], Type::Bool, BinOp::Lt),
        ("and u32&&u32", vec![Type::U32, Type::U32], Type::Bool, BinOp::And),
        ("dest width mismatch", vec![Type::I32, Type::I32], Type::I64, BinOp::CheckedAdd),
    ];
    for (label, params, ret_ty, op) in invalid {
        let m = build_rvalue_module(
            params.clone(),
            ret_ty.clone(),
            Rvalue::BinaryOp { op: *op, lhs: p(0), rhs: p(1) },
        );
        assert!(verify_module(&m).is_err(), "MIR verify accepted invalid case: {label}");
    }
}

#[test]
fn rejects_invalid_unops_and_casts() {
    let invalid_unops: &[(&str, Type, Type, UnOp)] = &[
        ("checked_neg u32", Type::U32, Type::U32, UnOp::CheckedNeg),
        ("checked_neg u64", Type::U64, Type::U64, UnOp::CheckedNeg),
        ("checked_neg f32", Type::F32, Type::F32, UnOp::CheckedNeg),
        ("wrap_neg f64", Type::F64, Type::F64, UnOp::WrapNeg),
        ("count_ones i32", Type::I32, Type::I32, UnOp::CountOnes),
        ("leading_zeros i64", Type::I64, Type::I64, UnOp::LeadingZeros),
        ("trailing_zeros i32", Type::I32, Type::I32, UnOp::TrailingZeros),
        ("bit_not f32", Type::F32, Type::F32, UnOp::BitNot),
        ("bit_not bool", Type::Bool, Type::Bool, UnOp::BitNot),
        ("fsqrt i32", Type::I32, Type::I32, UnOp::FSqrt),
        ("fneg i64", Type::I64, Type::I64, UnOp::FNeg),
        ("not u32", Type::U32, Type::Bool, UnOp::Not),
        ("vec_len f32", Type::F32, Type::F32, UnOp::VecLen),
    ];
    for (label, param, ret_ty, op) in invalid_unops {
        let m = build_rvalue_module(
            vec![param.clone()],
            ret_ty.clone(),
            Rvalue::UnaryOp { op: *op, operand: p(0) },
        );
        assert!(verify_module(&m).is_err(), "MIR verify accepted invalid unop: {label}");
    }

    let invalid_casts: &[(&str, Type, Type, CastKind)] = &[
        ("i64->i32 on i32", Type::I32, Type::I32, CastKind::I64ToI32Checked),
        ("f32_to_bits on f64", Type::F64, Type::U32, CastKind::F32ToBits),
        ("bits_to_f32 on u64", Type::U64, Type::F32, CastKind::BitsToF32),
        ("f64_to_bits on i64", Type::I64, Type::U64, CastKind::F64ToBits),
        ("bits_to_f64 on i64", Type::I64, Type::F64, CastKind::BitsToF64),
        ("bool_to_u32 on u32", Type::U32, Type::U32, CastKind::BoolToU32),
        ("u32_to_bool on i32", Type::I32, Type::Bool, CastKind::U32ToBool),
        ("f32_to_u32 into i32", Type::F32, Type::I32, CastKind::F32ToU32Checked),
        ("f64_to_i64 into u64", Type::F64, Type::U64, CastKind::F64ToI64Checked),
        ("u64_to_i64_wrap on i64", Type::I64, Type::I64, CastKind::U64ToI64Wrap),
        ("i64_to_u64_wrap on u64", Type::U64, Type::U64, CastKind::I64ToU64Wrap),
    ];
    for (label, param, ret_ty, kind) in invalid_casts {
        let m = build_rvalue_module(
            vec![param.clone()],
            ret_ty.clone(),
            Rvalue::Cast { kind: *kind, operand: p(0) },
        );
        assert!(verify_module(&m).is_err(), "MIR verify accepted invalid cast: {label}");
    }
}

#[test]
fn rejects_invalid_vector_matrix_and_static_bytes() {
    let bad_vec_elem = build_rvalue_module(
        vec![Type::F64, Type::F64],
        Type::Vec2,
        Rvalue::Aggregate { kind: AggregateKind::Vec2, operands: vec![p(0), p(1)] },
    );
    assert!(verify_module(&bad_vec_elem).is_err(), "Vec2 must reject F64 components");

    let bad_vec_arity = build_rvalue_module(
        vec![Type::F32, Type::F32],
        Type::Vec3,
        Rvalue::Aggregate { kind: AggregateKind::Vec3, operands: vec![p(0), p(1)] },
    );
    assert!(verify_module(&bad_vec_arity).is_err(), "Vec3 must reject 2 components");

    let bad_utf8 = build_rvalue_module(
        vec![],
        Type::Slice { mutable: false, elem: Box::new(Type::U32) },
        Rvalue::StaticBytes(vec![0xff, 0xfe]),
    );
    assert!(verify_module(&bad_utf8).is_err(), "StaticBytes without asset provenance must reject invalid UTF-8");

    let bad_subslice_bound = build_rvalue_module(
        vec![Type::Array(Box::new(Type::U32), 4)],
        Type::Slice { mutable: false, elem: Box::new(Type::U32) },
        Rvalue::Subslice {
            place: Place::local(LocalId(0)),
            start: Operand::Const(ConstValue::U32(0)),
            end: Operand::Const(ConstValue::U32(2)),
            mutable: false,
        },
    );
    assert!(verify_module(&bad_subslice_bound).is_err(), "Subslice must require u64 bounds");
}

#[test]
fn accepts_valid_numeric_control_module() {
    let ok = build_rvalue_module(
        vec![Type::I64, Type::U32],
        Type::I64,
        Rvalue::BinaryOp { op: BinOp::Shl, lhs: p(0), rhs: p(1) },
    );
    verify_module(&ok).expect("valid i64 << u32 must pass MIR verification");

    let ok_bool_ord = build_rvalue_module(
        vec![Type::Bool, Type::Bool],
        Type::Bool,
        Rvalue::BinaryOp { op: BinOp::Lt, lhs: p(0), rhs: p(1) },
    );
    verify_module(&ok_bool_ord).expect("bool ordering is accepted by is_ordered_scalar");
}
