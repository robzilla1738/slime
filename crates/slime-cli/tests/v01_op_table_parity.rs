//! Cross-backend parity and check-vs-build regression tests driven by the
//! single authoritative MIR operation table (V01).
//!
//! Every `test_ref` in `crates/slime-mir/src/ops/{table_defs,table}.rs` resolves
//! to a real `#[test]` function in this file, a crate integration test, or a
//! `conformance/table.toml` row.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_mir::ops::table::{BINOP_TABLE, CAST_TABLE, UNOP_TABLE};
use slime_mir::*;
use slime_vm::{NullCapabilities, Value, Vm};

fn add_binop_fn(m: &mut Module, name: &str, op: BinOp, lt: Type, rt: Type, ret: Type) -> FuncId {
    let span = Span::synthetic();
    let id = FuncId(m.functions.len() as u32);
    let mut f = Function::new(name, ret.clone(), span);
    f.id = id;
    f.is_pub = true;
    f.param_count = 2;
    let l = f.add_local("l", lt, false, span);
    let r = f.add_local("r", rt, false, span);
    let out = f.add_local("out", ret, true, span);
    let b = f.add_block();
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op,
            lhs: Operand::Copy(Place::local(l)),
            rhs: Operand::Copy(Place::local(r)),
        },
        span,
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(out)),
        span,
    });
    m.functions.push(f);
    id
}

fn add_unop_fn(m: &mut Module, name: &str, op: UnOp, ty: Type, ret: Type) -> FuncId {
    let span = Span::synthetic();
    let id = FuncId(m.functions.len() as u32);
    let mut f = Function::new(name, ret.clone(), span);
    f.id = id;
    f.is_pub = true;
    f.param_count = 1;
    let x = f.add_local("x", ty, false, span);
    let out = f.add_local("out", ret, true, span);
    let b = f.add_block();
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::UnaryOp {
            op,
            operand: Operand::Copy(Place::local(x)),
        },
        span,
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(out)),
        span,
    });
    m.functions.push(f);
    id
}

fn add_cast_fn(m: &mut Module, name: &str, kind: CastKind) -> FuncId {
    let (src, dst) = slime_mir::ops::table::cast_type_rule(kind);
    let span = Span::synthetic();
    let id = FuncId(m.functions.len() as u32);
    let mut f = Function::new(name, dst.clone(), span);
    f.id = id;
    f.is_pub = true;
    f.param_count = 1;
    let x = f.add_local("x", src, false, span);
    let out = f.add_local("out", dst, true, span);
    let b = f.add_block();
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Cast {
            kind,
            operand: Operand::Copy(Place::local(x)),
        },
        span,
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(out)),
        span,
    });
    m.functions.push(f);
    id
}

fn emit_to_u64_bits(f: &mut Function, b: BlockId, r: LocalId, ty: &Type, tag: &str) -> LocalId {
    let span = Span::synthetic();
    let bits = f.add_local(format!("b_{tag}"), Type::U64, true, span);
    match ty {
        Type::U64 => f.block_mut(b).push(Statement::Assign {
            place: Place::local(bits),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(r))),
            span,
        }),
        Type::I64 => f.block_mut(b).push(Statement::Assign {
            place: Place::local(bits),
            rvalue: Rvalue::Cast {
                kind: CastKind::I64ToU64Wrap,
                operand: Operand::Copy(Place::local(r)),
            },
            span,
        }),
        Type::I32 => {
            let w = f.add_local(format!("w_{tag}"), Type::U32, true, span);
            f.block_mut(b).push(Statement::Assign {
                place: Place::local(w),
                rvalue: Rvalue::Cast {
                    kind: CastKind::I32ToU32Wrap,
                    operand: Operand::Copy(Place::local(r)),
                },
                span,
            });
            f.block_mut(b).push(Statement::Assign {
                place: Place::local(bits),
                rvalue: Rvalue::Cast {
                    kind: CastKind::U32ToU64,
                    operand: Operand::Copy(Place::local(w)),
                },
                span,
            });
        }
        Type::U32 => f.block_mut(b).push(Statement::Assign {
            place: Place::local(bits),
            rvalue: Rvalue::Cast {
                kind: CastKind::U32ToU64,
                operand: Operand::Copy(Place::local(r)),
            },
            span,
        }),
        Type::F32 => {
            let w = f.add_local(format!("w_{tag}"), Type::U32, true, span);
            f.block_mut(b).push(Statement::Assign {
                place: Place::local(w),
                rvalue: Rvalue::Cast {
                    kind: CastKind::F32ToBits,
                    operand: Operand::Copy(Place::local(r)),
                },
                span,
            });
            f.block_mut(b).push(Statement::Assign {
                place: Place::local(bits),
                rvalue: Rvalue::Cast {
                    kind: CastKind::U32ToU64,
                    operand: Operand::Copy(Place::local(w)),
                },
                span,
            });
        }
        Type::F64 => f.block_mut(b).push(Statement::Assign {
            place: Place::local(bits),
            rvalue: Rvalue::Cast {
                kind: CastKind::F64ToBits,
                operand: Operand::Copy(Place::local(r)),
            },
            span,
        }),
        Type::Bool => {
            let w = f.add_local(format!("w_{tag}"), Type::U32, true, span);
            f.block_mut(b).push(Statement::Assign {
                place: Place::local(w),
                rvalue: Rvalue::Cast {
                    kind: CastKind::BoolToU32,
                    operand: Operand::Copy(Place::local(r)),
                },
                span,
            });
            f.block_mut(b).push(Statement::Assign {
                place: Place::local(bits),
                rvalue: Rvalue::Cast {
                    kind: CastKind::U32ToU64,
                    operand: Operand::Copy(Place::local(w)),
                },
                span,
            });
        }
        other => panic!("unexpected scalar return type {other:?}"),
    }
    bits
}

fn add_u64_wrapper(m: &mut Module, name: &str, callee: FuncId, args: Vec<Operand>, ret_ty: Type) -> FuncId {
    let span = Span::synthetic();
    let id = FuncId(m.functions.len() as u32);
    let mut f = Function::new(name, Type::U64, span);
    f.id = id;
    f.is_pub = true;
    let r = f.add_local("r", ret_ty.clone(), true, span);
    let b0 = f.add_block();
    let b1 = f.add_block();
    f.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args,
        dst: Some(Place::local(r)),
        next: b1,
        span,
    });
    let bits = emit_to_u64_bits(&mut f, b1, r, &ret_ty, "0");
    f.block_mut(b1).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(bits)),
        span,
    });
    m.functions.push(f);
    id
}

fn add_vec_lane_wrapper(
    m: &mut Module,
    name: &str,
    callee: FuncId,
    args: Vec<Operand>,
    ret_ty: Type,
    lane: u32,
) -> FuncId {
    let span = Span::synthetic();
    let id = FuncId(m.functions.len() as u32);
    let mut f = Function::new(name, Type::U64, span);
    f.id = id;
    f.is_pub = true;
    let v = f.add_local("v", ret_ty, true, span);
    let elem = f.add_local("e", Type::F32, true, span);
    let b0 = f.add_block();
    let b1 = f.add_block();
    f.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args,
        dst: Some(Place::local(v)),
        next: b1,
        span,
    });
    f.block_mut(b1).push(Statement::Assign {
        place: Place::local(elem),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: v,
            projections: vec![Projection::Field(lane)],
        })),
        span,
    });
    let bits = emit_to_u64_bits(&mut f, b1, elem, &Type::F32, "lane");
    f.block_mut(b1).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(bits)),
        span,
    });
    m.functions.push(f);
    id
}

fn add_mat4_col_lane_wrapper(
    m: &mut Module,
    name: &str,
    callee: FuncId,
    args: Vec<Operand>,
    mv_fn: FuncId,
    col: usize,
    row: u32,
) -> FuncId {
    let span = Span::synthetic();
    let id = FuncId(m.functions.len() as u32);
    let mut f = Function::new(name, Type::U64, span);
    f.id = id;
    f.is_pub = true;
    let mat = f.add_local("mat", Type::Mat4, true, span);
    let vec = f.add_local("vec", Type::Vec4, true, span);
    let elem = f.add_local("e", Type::F32, true, span);
    let mut basis = [0.0f32; 4];
    basis[col] = 1.0;
    let b0 = f.add_block();
    let b1 = f.add_block();
    let b2 = f.add_block();
    f.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args,
        dst: Some(Place::local(mat)),
        next: b1,
        span,
    });
    f.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(mv_fn),
        args: vec![Operand::Copy(Place::local(mat)), c_op(ConstValue::Vec4(basis))],
        dst: Some(Place::local(vec)),
        next: b2,
        span,
    });
    f.block_mut(b2).push(Statement::Assign {
        place: Place::local(elem),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: vec,
            projections: vec![Projection::Field(row)],
        })),
        span,
    });
    let bits = emit_to_u64_bits(&mut f, b2, elem, &Type::F32, "lane");
    f.block_mut(b2).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(bits)),
        span,
    });
    m.functions.push(f);
    id
}

fn c_op(v: ConstValue) -> Operand {
    Operand::Const(v)
}

fn mat4_const(vals: [f32; 16]) -> Operand {
    Operand::Const(ConstValue::Mat4(vals))
}

struct ParitySnapshot {
    covered_binops: BTreeSet<usize>,
    covered_unops: BTreeSet<usize>,
    covered_casts: BTreeSet<usize>,
    vm: BTreeMap<String, u64>,
    jit: BTreeMap<String, u64>,
    native: BTreeMap<String, u64>,
    wasm: BTreeMap<String, u64>,
}

fn snapshot() -> &'static ParitySnapshot {
    static SNAP: OnceLock<ParitySnapshot> = OnceLock::new();
    SNAP.get_or_init(build_and_run_snapshot)
}

fn build_and_run_snapshot() -> ParitySnapshot {
    let mut covered_binops = BTreeSet::new();
    let mut covered_unops = BTreeSet::new();
    let mut covered_casts = BTreeSet::new();
    let mut m = Module::new("v01_op_table_parity");
    let mut cases: Vec<(String, FuncId)> = Vec::new();

    fn reg(m: &mut Module, cases: &mut Vec<(String, FuncId)>, key: &str, callee: FuncId, args: Vec<Operand>, ret: Type) {
        let wid = add_u64_wrapper(m, &format!("w_{key}"), callee, args, ret);
        cases.push((key.to_owned(), wid));
    }
    fn reg_vec(m: &mut Module, cases: &mut Vec<(String, FuncId)>, key: &str, callee: FuncId, args: Vec<Operand>, ret: Type, lanes: u32) {
        for lane in 0..lanes {
            let wid = add_vec_lane_wrapper(m, &format!("w_{key}_{lane}"), callee, args.clone(), ret.clone(), lane);
            cases.push((format!("{key}_{lane}"), wid));
        }
    }

    // Integer BinOps
    for op in [
        BinOp::CheckedAdd, BinOp::CheckedSub, BinOp::CheckedMul,
        BinOp::CheckedDiv, BinOp::CheckedRem,
        BinOp::WrapAdd, BinOp::WrapSub, BinOp::WrapMul,
        BinOp::SatAdd, BinOp::SatSub, BinOp::SatMul,
        BinOp::BitAnd, BinOp::BitOr, BinOp::BitXor,
    ] {
        covered_binops.insert(op as usize);
        let fid = add_binop_fn(&mut m, &format!("b_{op:?}_i32"), op, Type::I32, Type::I32, Type::I32);
        reg(&mut m, &mut cases, &format!("{op:?}_17_5"), fid, vec![c_op(ConstValue::I32(17)), c_op(ConstValue::I32(5))], Type::I32);
        if matches!(op, BinOp::WrapAdd | BinOp::SatAdd) {
            reg(&mut m, &mut cases, &format!("{op:?}_max_3"), fid, vec![c_op(ConstValue::I32(i32::MAX)), c_op(ConstValue::I32(3))], Type::I32);
        }
        if matches!(op, BinOp::WrapSub | BinOp::SatSub) {
            reg(&mut m, &mut cases, &format!("{op:?}_min_3"), fid, vec![c_op(ConstValue::I32(i32::MIN)), c_op(ConstValue::I32(3))], Type::I32);
        }
        if matches!(op, BinOp::WrapMul | BinOp::SatMul) {
            reg(&mut m, &mut cases, &format!("{op:?}_max_neg2"), fid, vec![c_op(ConstValue::I32(i32::MAX)), c_op(ConstValue::I32(-2))], Type::I32);
        }
    }
    for op in [BinOp::Shl, BinOp::Shr] {
        covered_binops.insert(op as usize);
        let fid = add_binop_fn(&mut m, &format!("b_{op:?}_i32"), op, Type::I32, Type::U32, Type::I32);
        reg(&mut m, &mut cases, &format!("{op:?}_neg12_2"), fid, vec![c_op(ConstValue::I32(-12)), c_op(ConstValue::U32(2))], Type::I32);
    }

    // Float BinOps
    for op in [
        BinOp::FAdd, BinOp::FSub, BinOp::FMul, BinOp::FDiv,
        BinOp::FRem, BinOp::FMin, BinOp::FMax, BinOp::FPow, BinOp::FAtan2,
    ] {
        covered_binops.insert(op as usize);
        let fid = add_binop_fn(&mut m, &format!("b_{op:?}_f64"), op, Type::F64, Type::F64, Type::F64);
        reg(&mut m, &mut cases, &format!("{op:?}_175_05"), fid, vec![c_op(ConstValue::F64(1.75)), c_op(ConstValue::F64(0.5))], Type::F64);
        reg(&mut m, &mut cases, &format!("{op:?}_nz_pz"), fid, vec![c_op(ConstValue::F64(-0.0)), c_op(ConstValue::F64(0.0))], Type::F64);
        if matches!(op, BinOp::FAdd | BinOp::FSub | BinOp::FMul | BinOp::FDiv | BinOp::FRem | BinOp::FMin | BinOp::FMax) {
            reg(&mut m, &mut cases, &format!("{op:?}_nan_nan"), fid, vec![c_op(ConstValue::F64(f64::NAN)), c_op(ConstValue::F64(f64::NAN))], Type::F64);
        }
        if matches!(op, BinOp::FMin | BinOp::FMax) {
            reg(&mut m, &mut cases, &format!("{op:?}_nan_3"), fid, vec![c_op(ConstValue::F64(f64::NAN)), c_op(ConstValue::F64(3.0))], Type::F64);
        }
    }

    // Cmp & Bool BinOps
    for op in [BinOp::Eq, BinOp::Ne, BinOp::Lt, BinOp::Le, BinOp::Gt, BinOp::Ge] {
        covered_binops.insert(op as usize);
        let fi = add_binop_fn(&mut m, &format!("b_{op:?}_i32"), op, Type::I32, Type::I32, Type::Bool);
        reg(&mut m, &mut cases, &format!("{op:?}_i32"), fi, vec![c_op(ConstValue::I32(-3)), c_op(ConstValue::I32(4))], Type::Bool);
        let ff = add_binop_fn(&mut m, &format!("b_{op:?}_f64"), op, Type::F64, Type::F64, Type::Bool);
        reg(&mut m, &mut cases, &format!("{op:?}_nan"), ff, vec![c_op(ConstValue::F64(f64::NAN)), c_op(ConstValue::F64(1.0))], Type::Bool);
    }
    for op in [BinOp::And, BinOp::Or] {
        covered_binops.insert(op as usize);
        let fb = add_binop_fn(&mut m, &format!("b_{op:?}_bool"), op, Type::Bool, Type::Bool, Type::Bool);
        reg(&mut m, &mut cases, &format!("{op:?}_tf"), fb, vec![c_op(ConstValue::Bool(true)), c_op(ConstValue::Bool(false))], Type::Bool);
    }

    // Vec / Mat BinOps and UnOps — every lane verified on ALL 4 backends.
    for op in [BinOp::VecAdd, BinOp::VecSub, BinOp::VecMul, BinOp::VecDiv] {
        covered_binops.insert(op as usize);
        let fid = add_binop_fn(&mut m, &format!("b_{op:?}_v2"), op, Type::Vec2, Type::Vec2, Type::Vec2);
        reg_vec(&mut m, &mut cases, &format!("{op:?}_v2"), fid, vec![c_op(ConstValue::Vec2([6.0, -8.0])), c_op(ConstValue::Vec2([2.0, 4.0]))], Type::Vec2, 2);
    }
    covered_binops.insert(BinOp::VecScale as usize);
    let fscale = add_binop_fn(&mut m, "b_VecScale_v2", BinOp::VecScale, Type::Vec2, Type::F32, Type::Vec2);
    reg_vec(&mut m, &mut cases, "VecScale_v2", fscale, vec![c_op(ConstValue::Vec2([1.5, -2.5])), c_op(ConstValue::F32(2.0))], Type::Vec2, 2);
    covered_binops.insert(BinOp::VecDot as usize);
    let fdot = add_binop_fn(&mut m, "b_VecDot_v2", BinOp::VecDot, Type::Vec2, Type::Vec2, Type::F32);
    reg(&mut m, &mut cases, "VecDot_v2", fdot, vec![c_op(ConstValue::Vec2([1.5, -2.0])), c_op(ConstValue::Vec2([3.0, 4.0]))], Type::F32);
    covered_binops.insert(BinOp::VecCross as usize);
    let fcross = add_binop_fn(&mut m, "b_VecCross_v3", BinOp::VecCross, Type::Vec3, Type::Vec3, Type::Vec3);
    reg_vec(&mut m, &mut cases, "VecCross_v3", fcross, vec![c_op(ConstValue::Vec3([1.0, 0.0, 0.0])), c_op(ConstValue::Vec3([0.0, 1.0, 0.0]))], Type::Vec3, 3);
    // Column-major scale(2,3,4,1) + translate(10,20,30)
    let mat_a = [
        2.0, 0.0, 0.0, 0.0,
        0.0, 3.0, 0.0, 0.0,
        0.0, 0.0, 4.0, 0.0,
        10.0, 20.0, 30.0, 1.0,
    ];
    let mat_b = [
        1.0, 0.0, 0.0, 0.0,
        0.0, 1.0, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        1.0, 2.0, 3.0, 1.0,
    ];
    covered_binops.insert(BinOp::MatVecMul as usize);
    let fmv = add_binop_fn(&mut m, "b_MatVecMul", BinOp::MatVecMul, Type::Mat4, Type::Vec4, Type::Vec4);
    reg_vec(&mut m, &mut cases, "MatVecMul", fmv, vec![mat4_const(mat_a), c_op(ConstValue::Vec4([1.0, 2.0, 3.0, 1.0]))], Type::Vec4, 4);
    covered_binops.insert(BinOp::MatMul as usize);
    let fmm = add_binop_fn(&mut m, "b_MatMul", BinOp::MatMul, Type::Mat4, Type::Mat4, Type::Mat4);
    for col in 0..4usize {
        for row in 0..4u32 {
            let idx = col * 4 + row as usize;
            let wid = add_mat4_col_lane_wrapper(
                &mut m,
                &format!("w_MatMul_{idx}"),
                fmm,
                vec![mat4_const(mat_a), mat4_const(mat_b)],
                fmv,
                col,
                row,
            );
            cases.push((format!("MatMul_{idx}"), wid));
        }
    }

    // Scalar & Vector UnOps
    for op in [UnOp::CheckedNeg, UnOp::WrapNeg, UnOp::BitNot] {
        covered_unops.insert(op as usize);
        let fid = add_unop_fn(&mut m, &format!("u_{op:?}_i32"), op, Type::I32, Type::I32);
        reg(&mut m, &mut cases, &format!("{op:?}_neg42"), fid, vec![c_op(ConstValue::I32(-42))], Type::I32);
    }
    covered_unops.insert(UnOp::Not as usize);
    let fnot = add_unop_fn(&mut m, "u_Not", UnOp::Not, Type::Bool, Type::Bool);
    reg(&mut m, &mut cases, "Not_true", fnot, vec![c_op(ConstValue::Bool(true))], Type::Bool);
    for op in [UnOp::CountOnes, UnOp::LeadingZeros, UnOp::TrailingZeros] {
        covered_unops.insert(op as usize);
        let fid = add_unop_fn(&mut m, &format!("u_{op:?}_u32"), op, Type::U32, Type::U32);
        reg(&mut m, &mut cases, &format!("{op:?}_u32"), fid, vec![c_op(ConstValue::U32(0x00f0_0100))], Type::U32);
    }
    for op in [
        UnOp::FNeg, UnOp::FExp, UnOp::FLog, UnOp::FLog2, UnOp::FTan,
        UnOp::FAbs, UnOp::FSqrt, UnOp::FFloor, UnOp::FCeil, UnOp::FRound,
        UnOp::FSin, UnOp::FCos,
    ] {
        covered_unops.insert(op as usize);
        let fid = add_unop_fn(&mut m, &format!("u_{op:?}_f64"), op, Type::F64, Type::F64);
        reg(&mut m, &mut cases, &format!("{op:?}_125"), fid, vec![c_op(ConstValue::F64(1.25))], Type::F64);
        if matches!(op, UnOp::FRound) {
            reg(&mut m, &mut cases, "FRound_neg25", fid, vec![c_op(ConstValue::F64(-2.5))], Type::F64);
        }
        if matches!(op, UnOp::FSqrt | UnOp::FFloor | UnOp::FCeil | UnOp::FRound) {
            reg(&mut m, &mut cases, &format!("{op:?}_nan"), fid, vec![c_op(ConstValue::F64(f64::NAN))], Type::F64);
        }
    }
    covered_unops.insert(UnOp::VecNeg as usize);
    let fvneg = add_unop_fn(&mut m, "u_VecNeg_v2", UnOp::VecNeg, Type::Vec2, Type::Vec2);
    reg_vec(&mut m, &mut cases, "VecNeg_v2", fvneg, vec![c_op(ConstValue::Vec2([1.0, -2.0]))], Type::Vec2, 2);
    covered_unops.insert(UnOp::VecLen as usize);
    let fvlen = add_unop_fn(&mut m, "u_VecLen_v2", UnOp::VecLen, Type::Vec2, Type::F32);
    reg(&mut m, &mut cases, "VecLen_v2", fvlen, vec![c_op(ConstValue::Vec2([3.0, 4.0]))], Type::F32);
    covered_unops.insert(UnOp::VecNormalize as usize);
    let fvnorm = add_unop_fn(&mut m, "u_VecNorm_v2", UnOp::VecNormalize, Type::Vec2, Type::Vec2);
    reg_vec(&mut m, &mut cases, "VecNorm_zero", fvnorm, vec![c_op(ConstValue::Vec2([0.0, 0.0]))], Type::Vec2, 2);
    reg_vec(&mut m, &mut cases, "VecNorm_34", fvnorm, vec![c_op(ConstValue::Vec2([3.0, 4.0]))], Type::Vec2, 2);

    // Every CastKind (34/34)
    macro_rules! add_all_casts {
        ($(($variant:ident, $($rest:tt)*)),* $(,)?) => {
            $(
                covered_casts.insert(CastKind::$variant as usize);
                let (src, dst) = slime_mir::ops::table::cast_type_rule(CastKind::$variant);
                let fid = add_cast_fn(&mut m, &format!("c_{:?}", CastKind::$variant), CastKind::$variant);
                let arg = match src {
                    Type::I32 => ConstValue::I32(12),
                    Type::I64 => ConstValue::I64(123),
                    Type::U32 => ConstValue::U32(7),
                    Type::U64 => ConstValue::U64(99),
                    Type::F32 => ConstValue::F32(3.5),
                    Type::F64 => ConstValue::F64(9.25),
                    Type::Bool => ConstValue::Bool(true),
                    other => panic!("unexpected cast src {other:?}"),
                };
                reg(&mut m, &mut cases, &format!("cast_{:?}", CastKind::$variant), fid, vec![c_op(arg)], dst);
            )*
        };
    }
    slime_mir::for_each_cast!(add_all_casts);
    // Also test negative-zero / fractional truncation on F64ToU32Checked
    let f64_u32 = m.func_by_name("c_F64ToU32Checked").expect("fn").id;
    reg(&mut m, &mut cases, "F64ToU32_neg0", f64_u32, vec![c_op(ConstValue::F64(-0.0))], Type::U32);
    reg(&mut m, &mut cases, "F64ToU32_posfrac", f64_u32, vec![c_op(ConstValue::F64(42.9))], Type::U32);

    // Mark wrappers as entry points for Wasm/native.
    for &(_, wid) in &cases {
        m.entry_points.push(wid);
    }
    verify_module(&m).expect("verify parity module");

    // 1. VM
    let mut vm_inst = Vm::new(&m);
    let mut caps = NullCapabilities;
    let mut vm = BTreeMap::new();
    for (k, wid) in &cases {
        let Value::U64(bits) = vm_inst.call(*wid, vec![], &mut caps, None).unwrap_or_else(|e| panic!("vm {k}: {e:?}")) else {
            panic!("vm {k}: expected U64");
        };
        vm.insert(k.clone(), bits);
    }

    // 2. Cranelift JIT
    let mut jit_inst = LiveSession::new(m.clone(), JitOptions::default()).expect("jit init");
    let mut jit = BTreeMap::new();
    for (k, _) in &cases {
        let Value::U64(bits) = jit_inst.call_by_name(&format!("w_{k}"), vec![]).unwrap_or_else(|e| panic!("jit {k}: {e:?}")) else {
            panic!("jit {k}: expected U64");
        };
        jit.insert(k.clone(), bits);
    }

    // 3. Native LLVM (main calls every wrapper and prints one u64 line per case)
    let tmp = std::env::temp_dir().join(format!("slime-v01-parity-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let mut m_native = m.clone();
    let span = Span::synthetic();
    let main_id = FuncId(m_native.functions.len() as u32);
    let mut main = Function::new("main", Type::I32, span);
    main.id = main_id;
    main.is_pub = true;
    let mut cur = main.add_block();
    for (i, (_, wid)) in cases.iter().enumerate() {
        let res = main.add_local(format!("r{i}"), Type::U64, true, span);
        let next = main.add_block();
        main.block_mut(cur).set_term(Terminator::Call {
            callee: Operand::FuncRef(*wid),
            args: vec![],
            dst: Some(Place::local(res)),
            next,
            span,
        });
        main.block_mut(next).push(Statement::Print {
            format: PrintFormat::Unsigned,
            value: Some(Operand::Copy(Place::local(res))),
            newline: true,
            span,
        });
        cur = next;
    }
    main.block_mut(cur).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span,
    });
    m_native.functions.push(main);
    m_native.entry_points.push(main_id);
    verify_module(&m_native).expect("verify native parity");

    let exe: PathBuf = tmp.join("parity_native");
    let native_opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O2, ..Default::default() };
    let native_ir = emit_module(&m_native, &native_opts).expect("emit native IR");
    compile_native(&native_ir.llvm_ir, &exe, &native_opts, None).expect("compile native");
    let native_out = Command::new(&exe).output().expect("run native");
    assert!(native_out.status.success(), "native exited {:?}\nstderr={}", native_out.status, String::from_utf8_lossy(&native_out.stderr));
    let native_lines: Vec<u64> = String::from_utf8_lossy(&native_out.stdout)
        .lines()
        .map(|l| l.trim().parse().expect("parse native u64"))
        .collect();
    assert_eq!(native_lines.len(), cases.len(), "native line count mismatch");
    let native: BTreeMap<String, u64> = cases.iter().zip(native_lines).map(|((k, _), v)| (k.clone(), v)).collect();

    // 4. Freestanding Wasm32 via Node
    let wasm_exports: Vec<String> = cases.iter().map(|(k, _)| format!("w_{k}")).collect();
    let wasm_opts = CodegenOptions { target: Target::Wasm32, opt_level: OptLevel::O2, wasm_exports: wasm_exports.clone(), ..Default::default() };
    let wasm_ir = emit_module(&m, &wasm_opts).expect("emit wasm32 IR");
    let wasm_path = tmp.join("parity.wasm");
    compile_wasm(&wasm_ir.llvm_ir, &wasm_path, &wasm_opts).expect("compile wasm32");
    let names_json = format!("[{}]", wasm_exports.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(","));
    let node_js = format!(
        "const fs=require('fs');(async()=>{{const bytes=fs.readFileSync(process.argv[1]);const {{instance}}=await WebAssembly.instantiate(bytes,{{}});for(const n of {names_json}){{console.log(BigInt.asUintN(64,instance.exports[n]()).toString());}}}})();"
    );
    let node_out = Command::new("node").args(["-e", &node_js, wasm_path.to_str().expect("utf8")]).output().expect("run node");
    assert!(node_out.status.success(), "node wasm failed: {}", String::from_utf8_lossy(&node_out.stderr));
    let wasm_lines: Vec<u64> = String::from_utf8_lossy(&node_out.stdout)
        .lines()
        .map(|l| l.trim().parse().expect("parse wasm u64"))
        .collect();
    assert_eq!(wasm_lines.len(), cases.len(), "wasm line count mismatch");
    let wasm: BTreeMap<String, u64> = cases.iter().zip(wasm_lines).map(|((k, _), v)| (k.clone(), v)).collect();

    let _ = fs::remove_dir_all(&tmp);
    ParitySnapshot { covered_binops, covered_unops, covered_casts, vm, jit, native, wasm }
}

fn assert_bits_all4(key: &str, expected: u64) {
    let s = snapshot();
    assert_eq!(s.vm[key], expected, "vm mismatch for {key}");
    assert_eq!(s.jit[key], expected, "jit mismatch for {key}");
    assert_eq!(s.native[key], expected, "native mismatch for {key}");
    assert_eq!(s.wasm[key], expected, "wasm mismatch for {key}");
}

fn assert_parity_all4(key: &str) {
    let s = snapshot();
    let v = s.vm[key];
    assert_eq!(s.jit[key], v, "jit mismatch for {key}");
    assert_eq!(s.native[key], v, "native mismatch for {key}");
    assert_eq!(s.wasm[key], v, "wasm mismatch for {key}");
}

fn i32_bits(x: i32) -> u64 {
    x as u32 as u64
}

fn f32_bits(x: f32) -> u64 {
    x.to_bits() as u64
}

fn f64_bits(x: f64) -> u64 {
    x.to_bits()
}

#[test]
fn binop_checked_arith() {
    assert_bits_all4("CheckedAdd_17_5", i32_bits(22));
    assert_bits_all4("CheckedSub_17_5", i32_bits(12));
    assert_bits_all4("CheckedMul_17_5", i32_bits(85));
}

#[test]
fn binop_div_rem_shifts() {
    assert_bits_all4("CheckedDiv_17_5", i32_bits(3));
    assert_bits_all4("CheckedRem_17_5", i32_bits(2));
    assert_bits_all4("Shl_neg12_2", i32_bits(-48));
    assert_bits_all4("Shr_neg12_2", i32_bits(-3));
}

#[test]
fn binop_wrap_sat_bit() {
    assert_bits_all4("WrapAdd_17_5", i32_bits(22));
    assert_bits_all4("WrapAdd_max_3", i32_bits(i32::MAX.wrapping_add(3)));
    assert_bits_all4("WrapSub_min_3", i32_bits(i32::MIN.wrapping_sub(3)));
    assert_bits_all4("WrapMul_max_neg2", i32_bits(i32::MAX.wrapping_mul(-2)));
    assert_bits_all4("SatAdd_max_3", i32_bits(i32::MAX));
    assert_bits_all4("SatSub_min_3", i32_bits(i32::MIN));
    assert_bits_all4("SatMul_max_neg2", i32_bits(i32::MIN));
    assert_bits_all4("BitAnd_17_5", i32_bits(17 & 5));
    assert_bits_all4("BitOr_17_5", i32_bits(17 | 5));
    assert_bits_all4("BitXor_17_5", i32_bits(17 ^ 5));
}

#[test]
fn binop_float_ops() {
    assert_bits_all4("FAdd_175_05", f64_bits(2.25));
    assert_bits_all4("FSub_175_05", f64_bits(1.25));
    assert_bits_all4("FMul_175_05", f64_bits(0.875));
    assert_bits_all4("FDiv_175_05", f64_bits(3.5));
    assert_bits_all4("FRem_175_05", f64_bits(0.25));
    assert_bits_all4("FMin_175_05", f64_bits(0.5));
    assert_bits_all4("FMax_175_05", f64_bits(1.75));
    assert_bits_all4("FMin_nz_pz", f64_bits(-0.0));
    assert_bits_all4("FMax_nz_pz", f64_bits(0.0));
    assert_bits_all4("FMin_nan_3", f64_bits(3.0));
    assert_bits_all4("FMax_nan_3", f64_bits(3.0));
    let qnan = f64::from_bits(0x7ff8_0000_0000_0000).to_bits();
    for op in ["FAdd", "FSub", "FMul", "FDiv", "FRem", "FMin", "FMax"] {
        assert_bits_all4(&format!("{op}_nan_nan"), qnan);
    }
    assert_parity_all4("FPow_175_05");
    assert_parity_all4("FAtan2_175_05");
}

#[test]
fn cmp_bool_ops() {
    assert_bits_all4("Eq_i32", 0);
    assert_bits_all4("Ne_i32", 1);
    assert_bits_all4("Lt_i32", 1);
    assert_bits_all4("Le_i32", 1);
    assert_bits_all4("Gt_i32", 0);
    assert_bits_all4("Ge_i32", 0);
    assert_bits_all4("Eq_nan", 0);
    assert_bits_all4("Ne_nan", 1);
    assert_bits_all4("Lt_nan", 0);
    assert_bits_all4("Le_nan", 0);
    assert_bits_all4("Gt_nan", 0);
    assert_bits_all4("Ge_nan", 0);
    assert_bits_all4("And_tf", 0);
    assert_bits_all4("Or_tf", 1);
}

#[test]
fn vec_mat_ops() {
    assert_bits_all4("VecAdd_v2_0", f32_bits(8.0));
    assert_bits_all4("VecAdd_v2_1", f32_bits(-4.0));
    assert_bits_all4("VecSub_v2_0", f32_bits(4.0));
    assert_bits_all4("VecSub_v2_1", f32_bits(-12.0));
    assert_bits_all4("VecMul_v2_0", f32_bits(12.0));
    assert_bits_all4("VecMul_v2_1", f32_bits(-32.0));
    assert_bits_all4("VecDiv_v2_0", f32_bits(3.0));
    assert_bits_all4("VecDiv_v2_1", f32_bits(-2.0));
    assert_bits_all4("VecScale_v2_0", f32_bits(3.0));
    assert_bits_all4("VecScale_v2_1", f32_bits(-5.0));
    assert_bits_all4("VecDot_v2", f32_bits(-3.5));
    assert_bits_all4("VecCross_v3_0", f32_bits(0.0));
    assert_bits_all4("VecCross_v3_1", f32_bits(0.0));
    assert_bits_all4("VecCross_v3_2", f32_bits(1.0));
    // mat_a * (1, 2, 3, 1) = (2+10, 6+20, 12+30, 1) = (12, 26, 42, 1)
    for (i, exp) in [12.0f32, 26.0, 42.0, 1.0].into_iter().enumerate() {
        assert_bits_all4(&format!("MatVecMul_{i}"), f32_bits(exp));
    }
    // mat_a * mat_b = scale(2,3,4,1) with translate(2*1+10, 3*2+20, 4*3+30) = (12, 26, 42, 1)
    let exp_mm = [
        2.0f32, 0.0, 0.0, 0.0,
        0.0, 3.0, 0.0, 0.0,
        0.0, 0.0, 4.0, 0.0,
        12.0, 26.0, 42.0, 1.0,
    ];
    for (i, exp) in exp_mm.into_iter().enumerate() {
        assert_bits_all4(&format!("MatMul_{i}"), f32_bits(exp));
    }
    assert_bits_all4("VecNeg_v2_0", f32_bits(-1.0));
    assert_bits_all4("VecNeg_v2_1", f32_bits(2.0));
    assert_bits_all4("VecLen_v2", f32_bits(5.0));
    assert_bits_all4("VecNorm_zero_0", f32_bits(0.0));
    assert_bits_all4("VecNorm_zero_1", f32_bits(0.0));
    assert_bits_all4("VecNorm_34_0", f32_bits(0.6));
    assert_bits_all4("VecNorm_34_1", f32_bits(0.8));
}

#[test]
fn unop_scalar_ops() {
    assert_bits_all4("CheckedNeg_neg42", i32_bits(42));
    assert_bits_all4("WrapNeg_neg42", i32_bits(42));
    assert_bits_all4("BitNot_neg42", i32_bits(!(-42)));
    assert_bits_all4("Not_true", 0);
    assert_bits_all4("CountOnes_u32", 5);
    assert_bits_all4("LeadingZeros_u32", 8);
    assert_bits_all4("TrailingZeros_u32", 8);
    assert_bits_all4("FNeg_125", f64_bits(-1.25));
}

#[test]
fn unop_float_math() {
    assert_bits_all4("FAbs_125", f64_bits(1.25));
    assert_bits_all4("FFloor_125", f64_bits(1.0));
    assert_bits_all4("FCeil_125", f64_bits(2.0));
    assert_bits_all4("FRound_125", f64_bits(1.0));
    assert_bits_all4("FRound_neg25", f64_bits(-3.0));
    let qnan = 0x7ff8_0000_0000_0000u64;
    for op in ["FSqrt", "FFloor", "FCeil", "FRound"] {
        assert_bits_all4(&format!("{op}_nan"), qnan);
    }
    for op in ["FExp", "FLog", "FLog2", "FTan", "FSqrt", "FSin", "FCos"] {
        assert_parity_all4(&format!("{op}_125"));
    }
}

#[test]
fn cast_all_ops() {
    assert_bits_all4("cast_I32ToI64", 12);
    assert_bits_all4("cast_I64ToI32Checked", 123);
    assert_bits_all4("cast_I64ToI32Trunc", 123);
    assert_bits_all4("cast_U32ToU64", 7);
    assert_bits_all4("cast_U32ToI64", 7);
    assert_bits_all4("cast_U64ToU32Checked", 99);
    assert_bits_all4("cast_I64ToU64Checked", 123);
    assert_bits_all4("cast_U64ToI64Checked", 99);
    assert_bits_all4("cast_I32ToU32Checked", 12);
    assert_bits_all4("cast_U32ToI32Checked", 7);
    assert_bits_all4("cast_I32ToU32Wrap", 12);
    assert_bits_all4("cast_U32ToI32Wrap", 7);
    assert_bits_all4("cast_I32ToF32", f32_bits(12.0));
    assert_bits_all4("cast_I32ToF64", f64_bits(12.0));
    assert_bits_all4("cast_I64ToF32", f32_bits(123.0));
    assert_bits_all4("cast_U64ToF32", f32_bits(99.0));
    assert_bits_all4("cast_U64ToF64", f64_bits(99.0));
    assert_bits_all4("cast_I64ToF64", f64_bits(123.0));
    assert_bits_all4("cast_U32ToF32", f32_bits(7.0));
    assert_bits_all4("cast_U32ToF64", f64_bits(7.0));
    assert_bits_all4("cast_F32ToF64", f64_bits(3.5));
    assert_bits_all4("cast_F64ToF32", f32_bits(9.25));
    assert_bits_all4("cast_I64ToU64Wrap", 123);
    assert_bits_all4("cast_U64ToI64Wrap", 99);
    assert_bits_all4("cast_F32ToBits", f32_bits(3.5));
    assert_bits_all4("cast_F64ToBits", f64_bits(9.25));
    assert_bits_all4("cast_BitsToF32", f32_bits(f32::from_bits(7)));
    assert_bits_all4("cast_BitsToF64", f64_bits(f64::from_bits(99)));
    assert_bits_all4("cast_BoolToU32", 1);
    assert_bits_all4("cast_U32ToBool", 1);
}

#[test]
fn cast_float_to_int() {
    assert_bits_all4("cast_F32ToI32Checked", 3);
    assert_bits_all4("cast_F32ToU32Checked", 3);
    assert_bits_all4("cast_F64ToU32Checked", 9);
    assert_bits_all4("cast_F64ToI64Checked", 9);
    assert_bits_all4("F64ToU32_neg0", 0);
    assert_bits_all4("F64ToU32_posfrac", 42);
}

#[test]
fn all_98_binop_unop_cast_ops_covered() {
    let s = snapshot();
    assert_eq!(s.covered_binops.len(), BINOP_TABLE.len());
    assert_eq!(s.covered_unops.len(), UNOP_TABLE.len());
    assert_eq!(s.covered_casts.len(), CAST_TABLE.len());
}

#[test]
fn checked_arith_and_cast_traps() {
    let span = Span::synthetic();
    let mut m = Module::new("v01_traps");
    let mut trap_cases: Vec<(String, FuncId, TrapCode)> = Vec::new();

    let add_trap_bin = |m: &mut Module, name: &str, op: BinOp, lt: Type, rt: Type, ret: Type, l: ConstValue, r: ConstValue| -> FuncId {
        let f = add_binop_fn(m, &format!("op_{name}"), op, lt, rt, ret.clone());
        add_u64_wrapper(m, name, f, vec![c_op(l), c_op(r)], ret)
    };
    let add_trap_un = |m: &mut Module, name: &str, op: UnOp, ty: Type, x: ConstValue| -> FuncId {
        let f = add_unop_fn(m, &format!("op_{name}"), op, ty.clone(), ty.clone());
        add_u64_wrapper(m, name, f, vec![c_op(x)], ty)
    };
    let add_trap_cast = |m: &mut Module, name: &str, kind: CastKind, x: ConstValue| -> FuncId {
        let (_, dst) = slime_mir::ops::table::cast_type_rule(kind);
        let f = add_cast_fn(m, &format!("op_{name}"), kind);
        add_u64_wrapper(m, name, f, vec![c_op(x)], dst)
    };

    trap_cases.push(("t_add_ovf".into(), add_trap_bin(&mut m, "t_add_ovf", BinOp::CheckedAdd, Type::I32, Type::I32, Type::I32, ConstValue::I32(i32::MAX), ConstValue::I32(1)), TrapCode::IntegerOverflow));
    trap_cases.push(("t_sub_ovf".into(), add_trap_bin(&mut m, "t_sub_ovf", BinOp::CheckedSub, Type::I32, Type::I32, Type::I32, ConstValue::I32(i32::MIN), ConstValue::I32(1)), TrapCode::IntegerOverflow));
    trap_cases.push(("t_mul_ovf".into(), add_trap_bin(&mut m, "t_mul_ovf", BinOp::CheckedMul, Type::I32, Type::I32, Type::I32, ConstValue::I32(i32::MAX), ConstValue::I32(2)), TrapCode::IntegerOverflow));
    trap_cases.push(("t_div_z".into(), add_trap_bin(&mut m, "t_div_z", BinOp::CheckedDiv, Type::I32, Type::I32, Type::I32, ConstValue::I32(10), ConstValue::I32(0)), TrapCode::DivideByZero));
    trap_cases.push(("t_div_ovf".into(), add_trap_bin(&mut m, "t_div_ovf", BinOp::CheckedDiv, Type::I32, Type::I32, Type::I32, ConstValue::I32(i32::MIN), ConstValue::I32(-1)), TrapCode::IntegerOverflow));
    trap_cases.push(("t_rem_z".into(), add_trap_bin(&mut m, "t_rem_z", BinOp::CheckedRem, Type::I32, Type::I32, Type::I32, ConstValue::I32(10), ConstValue::I32(0)), TrapCode::DivideByZero));
    trap_cases.push(("t_rem_ovf".into(), add_trap_bin(&mut m, "t_rem_ovf", BinOp::CheckedRem, Type::I32, Type::I32, Type::I32, ConstValue::I32(i32::MIN), ConstValue::I32(-1)), TrapCode::IntegerOverflow));
    trap_cases.push(("t_shl_oob".into(), add_trap_bin(&mut m, "t_shl_oob", BinOp::Shl, Type::U32, Type::U32, Type::U32, ConstValue::U32(1), ConstValue::U32(32)), TrapCode::IntegerOverflow));
    trap_cases.push(("t_shr_oob".into(), add_trap_bin(&mut m, "t_shr_oob", BinOp::Shr, Type::U32, Type::U32, Type::U32, ConstValue::U32(1), ConstValue::U32(32)), TrapCode::IntegerOverflow));
    trap_cases.push(("t_neg_ovf".into(), add_trap_un(&mut m, "t_neg_ovf", UnOp::CheckedNeg, Type::I32, ConstValue::I32(i32::MIN)), TrapCode::IntegerOverflow));
    trap_cases.push(("t_i64_i32".into(), add_trap_cast(&mut m, "t_i64_i32", CastKind::I64ToI32Checked, ConstValue::I64(i64::from(i32::MAX) + 1)), TrapCode::IntegerOverflow));
    trap_cases.push(("t_f32_i32_nan".into(), add_trap_cast(&mut m, "t_f32_i32_nan", CastKind::F32ToI32Checked, ConstValue::F32(f32::NAN)), TrapCode::IntegerOverflow));
    trap_cases.push(("t_f64_u32_neg".into(), add_trap_cast(&mut m, "t_f64_u32_neg", CastKind::F64ToU32Checked, ConstValue::F64(-1.0)), TrapCode::IntegerOverflow));

    for (_, fid, _) in &trap_cases {
        m.entry_points.push(*fid);
    }
    verify_module(&m).expect("verify trap module");

    // 1. VM & 2. Cranelift JIT
    let mut vm = Vm::new(&m);
    let mut caps = NullCapabilities;
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit traps");
    for (name, fid, expected) in &trap_cases {
        let vm_trap = match vm.call(*fid, vec![], &mut caps, None) {
            Err(slime_vm::VmError::Trap { code, .. }) => code,
            other => panic!("vm {name}: expected trap {expected:?}, got {other:?}"),
        };
        assert_eq!(vm_trap, *expected, "vm trap mismatch for {name}");
        let jit_trap = match jit.call_by_name(name, vec![]) {
            Err(slime_cranelift::CraneliftError::Trap { code, .. }) => code,
            other => panic!("jit {name}: expected trap {expected:?}, got {other:?}"),
        };
        assert_eq!(jit_trap, *expected, "jit trap mismatch for {name}");
    }

    // 3. Wasm32 (checks __slime_trap_code global on every trap)
    let tmp = std::env::temp_dir().join(format!("slime-v01-traps-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let exports: Vec<String> = trap_cases.iter().map(|(n, _, _)| n.clone()).collect();
    let wasm_opts = CodegenOptions { target: Target::Wasm32, opt_level: OptLevel::O2, wasm_exports: exports.clone(), ..Default::default() };
    let wasm_ir = emit_module(&m, &wasm_opts).expect("emit wasm traps");
    let wasm_path = tmp.join("traps.wasm");
    compile_wasm(&wasm_ir.llvm_ir, &wasm_path, &wasm_opts).expect("compile wasm traps");
    let names_json = format!("[{}]", exports.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(","));
    let node_js = format!(
        "const fs=require('fs');(async()=>{{const bytes=fs.readFileSync(process.argv[1]);const {{instance}}=await WebAssembly.instantiate(bytes,{{}});const mem=instance.exports.memory;const ptr=instance.exports.__slime_trap_code.value;const out=[];for(const n of {names_json}){{try{{instance.exports[n]();out.push('NO_TRAP');}}catch(_){{out.push(new DataView(mem.buffer).getInt32(ptr,true));}}}}console.log(out.join(','));}})();"
    );
    let node_out = Command::new("node").args(["-e", &node_js, wasm_path.to_str().expect("utf8")]).output().expect("run wasm traps");
    assert!(node_out.status.success(), "wasm trap runner failed: {}", String::from_utf8_lossy(&node_out.stderr));
    let wasm_codes: Vec<i32> = String::from_utf8_lossy(&node_out.stdout)
        .trim()
        .split(',')
        .map(|s| s.parse().expect("numeric trap code"))
        .collect();
    for ((name, _, expected), got) in trap_cases.iter().zip(wasm_codes) {
        assert_eq!(got, *expected as i32, "wasm trap mismatch for {name}");
    }

    // 4. Native LLVM (one small binary per representative trap class + exit code 100 + code)
    for (name, fid, expected) in trap_cases.iter().take(4).chain(trap_cases.iter().skip(10).take(1)) {
        let mut mn = m.clone();
        let main_id = FuncId(mn.functions.len() as u32);
        let mut main = Function::new("main", Type::I32, span);
        main.id = main_id;
        main.is_pub = true;
        let b0 = main.add_block();
        let b1 = main.add_block();
        main.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(*fid),
            args: vec![],
            dst: None,
            next: b1,
            span,
        });
        main.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
        mn.functions.push(main);
        mn.entry_points = vec![main_id];
        let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O2, ..Default::default() };
        let ir = emit_module(&mn, &opts).expect("emit native trap");
        let exe = tmp.join(name);
        compile_native(&ir.llvm_ir, &exe, &opts, None).expect("compile native trap");
        let out = Command::new(&exe).output().expect("run native trap");
        assert_eq!(out.status.code(), Some(100 + *expected as i32), "native trap exit mismatch for {name}");
    }

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn check_vs_build_round2_regressions() {
    let bin = env!("CARGO_BIN_EXE_slime");
    let tmp = std::env::temp_dir().join(format!("slime-v01-r2-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");

    // 1. Called extern "c" without library must fail `slime check --target jit` with E_JIT_SHARED_LIBRARY.
    let f1 = tmp.join("called_extern.slime");
    let p1 = f1.to_str().expect("utf8 path");
    fs::write(&f1, "@!trusted\nextern \"c\" fn slime_missing_sym(x: i32) -> i32\npub fn main() { let _ = slime_missing_sym(1i32) }\n").expect("write f1");
    let c1 = Command::new(bin).args(["check", p1, "--target", "jit"]).output().expect("run check f1");
    assert!(!c1.status.success(), "called unbacked extern must fail check --target jit");
    let c1_err = String::from_utf8_lossy(&c1.stderr);
    assert!(c1_err.contains("E_JIT_SHARED_LIBRARY"), "expected E_JIT_SHARED_LIBRARY, got:\n{c1_err}");
    let r1 = Command::new(bin).args(["run", p1, "--backend", "jit"]).output().expect("run jit f1");
    assert!(!r1.status.success(), "called unbacked extern must fail run --backend jit");
    assert!(String::from_utf8_lossy(&r1.stderr).contains("E_JIT_SHARED_LIBRARY"));

    // 2. Dead helper calling unbacked extern "c" passes both check --target jit and run --backend jit.
    let f2 = tmp.join("dead_extern.slime");
    let p2 = f2.to_str().expect("utf8 path");
    fs::write(&f2, "@!trusted\nextern \"c\" fn slime_missing_sym(x: i32) -> i32\nfn dead() -> i32 { slime_missing_sym(1i32) }\npub fn main() { assert 1i32 == 1i32 }\n").expect("write f2");
    let c2 = Command::new(bin).args(["check", p2, "--target", "jit"]).output().expect("run check f2");
    assert!(c2.status.success(), "dead unbacked extern must pass check --target jit:\n{}", String::from_utf8_lossy(&c2.stderr));
    let r2 = Command::new(bin).args(["run", p2, "--backend", "jit"]).output().expect("run jit f2");
    assert!(r2.status.success(), "dead unbacked extern must pass run --backend jit:\n{}", String::from_utf8_lossy(&r2.stderr));

    // 3. User `pub fn` with non-ABI type fails `slime check --target web [--release]` with E0611.
    let f3 = tmp.join("non_abi_pub.slime");
    let p3 = f3.to_str().expect("utf8 path");
    fs::write(&f3, "pub fn consume(v: Vec<i32>) -> i32 { v.len().to_i32() }\npub fn main() { let mut v: Vec<i32> = Vec.new(); v.push(42i32); assert consume(v) == 1i32 }\n").expect("write f3");
    for args in [
        vec!["check", p3, "--target", "web"],
        vec!["check", p3, "--target", "web", "--release"],
    ] {
        let out = Command::new(bin).args(&args).output().expect("run check f3");
        assert!(!out.status.success(), "{args:?} must fail E0611");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("E0611"), "expected E0611 for {args:?}, got:\n{err}");
    }

    // 4. `par for` over `u64` range passes check AND release wasm32 build (no undefined __multi3).
    let f4 = tmp.join("par_for_u64.slime");
    let out4 = tmp.join("out4");
    let p4 = f4.to_str().expect("utf8 path");
    let o4 = out4.to_str().expect("utf8 out4");
    fs::write(&f4, "pub fn main() { let total: u64 = par for i in 1u64..5u64 { i }; assert total == 10u64 }\n").expect("write f4");
    let c4 = Command::new(bin).args(["check", p4, "--target", "web", "--release"]).output().expect("run check f4");
    assert!(c4.status.success(), "par_for_u64 check failed:\n{}", String::from_utf8_lossy(&c4.stderr));
    let b4 = Command::new(bin).args(["build", p4, "--target", "web", "--release", "--out", o4]).output().expect("run build f4");
    assert!(b4.status.success(), "par_for_u64 wasm build failed:\n{}", String::from_utf8_lossy(&b4.stderr));

    let _ = fs::remove_dir_all(&tmp);
}
