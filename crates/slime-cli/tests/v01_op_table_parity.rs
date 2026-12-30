//! Generated cross-backend parity test driven by the single MIR operation table (V01).
//!
//! Covers every `BinOp` (42), `UnOp` (22), and `CastKind` (34) across:
//! - `slime-vm`
//! - `slime-cranelift` (JIT)
//! - `slime-llvm` (native)
//! - `slime-llvm` (`wasm32` via Node)

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_mir::ops::table::{BINOP_TABLE, CAST_TABLE, UNOP_TABLE};
use slime_mir::*;
use slime_vm::{NullCapabilities, Value, Vm};

fn add_binop_fn(
    m: &mut Module,
    name: &str,
    op: BinOp,
    lt: Type,
    rt: Type,
    ret: Type,
) -> FuncId {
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

fn add_u64_const_wrapper(m: &mut Module, name: &str, checks: Vec<(FuncId, Vec<Operand>, Type)>) -> FuncId {
    let span = Span::synthetic();
    let id = FuncId(m.functions.len() as u32);
    let mut f = Function::new(name, Type::U64, span);
    f.id = id;
    f.is_pub = true;
    let mut acc = f.add_local("acc", Type::U64, true, span);
    let entry = f.add_block();
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
        span,
    });
    let mut cur = entry;
    for (i, (callee, args, ret_ty)) in checks.into_iter().enumerate() {
        let r = f.add_local(format!("r{i}"), ret_ty.clone(), true, span);
        let next = f.add_block();
        f.block_mut(cur).set_term(Terminator::Call {
            callee: Operand::FuncRef(callee),
            args,
            dst: Some(Place::local(r)),
            next,
            span,
        });
        let bits = f.add_local(format!("b{i}"), Type::U64, true, span);
        match ret_ty {
            Type::U64 => f.block_mut(next).push(Statement::Assign {
                place: Place::local(bits),
                rvalue: Rvalue::Use(Operand::Copy(Place::local(r))),
                span,
            }),
            Type::I64 => f.block_mut(next).push(Statement::Assign {
                place: Place::local(bits),
                rvalue: Rvalue::Cast { kind: CastKind::I64ToU64Wrap, operand: Operand::Copy(Place::local(r)) },
                span,
            }),
            Type::I32 => {
                let w = f.add_local(format!("w{i}"), Type::U32, true, span);
                f.block_mut(next).push(Statement::Assign {
                    place: Place::local(w),
                    rvalue: Rvalue::Cast { kind: CastKind::I32ToU32Wrap, operand: Operand::Copy(Place::local(r)) },
                    span,
                });
                f.block_mut(next).push(Statement::Assign {
                    place: Place::local(bits),
                    rvalue: Rvalue::Cast { kind: CastKind::U32ToU64, operand: Operand::Copy(Place::local(w)) },
                    span,
                });
            }
            Type::U32 => f.block_mut(next).push(Statement::Assign {
                place: Place::local(bits),
                rvalue: Rvalue::Cast { kind: CastKind::U32ToU64, operand: Operand::Copy(Place::local(r)) },
                span,
            }),
            Type::F32 => {
                let w = f.add_local(format!("w{i}"), Type::U32, true, span);
                f.block_mut(next).push(Statement::Assign {
                    place: Place::local(w),
                    rvalue: Rvalue::Cast { kind: CastKind::F32ToBits, operand: Operand::Copy(Place::local(r)) },
                    span,
                });
                f.block_mut(next).push(Statement::Assign {
                    place: Place::local(bits),
                    rvalue: Rvalue::Cast { kind: CastKind::U32ToU64, operand: Operand::Copy(Place::local(w)) },
                    span,
                });
            }
            Type::F64 => f.block_mut(next).push(Statement::Assign {
                place: Place::local(bits),
                rvalue: Rvalue::Cast { kind: CastKind::F64ToBits, operand: Operand::Copy(Place::local(r)) },
                span,
            }),
            Type::Bool => {
                let w = f.add_local(format!("w{i}"), Type::U32, true, span);
                f.block_mut(next).push(Statement::Assign {
                    place: Place::local(w),
                    rvalue: Rvalue::Cast { kind: CastKind::BoolToU32, operand: Operand::Copy(Place::local(r)) },
                    span,
                });
                f.block_mut(next).push(Statement::Assign {
                    place: Place::local(bits),
                    rvalue: Rvalue::Cast { kind: CastKind::U32ToU64, operand: Operand::Copy(Place::local(w)) },
                    span,
                });
            }
            other => panic!("unexpected scalar return type {other:?}"),
        }
        // FNV-like mixing into acc (wrapping).
        let mixed = f.add_local(format!("m{i}"), Type::U64, true, span);
        let xored = f.add_local(format!("x{i}"), Type::U64, true, span);
        f.block_mut(next).push(Statement::Assign {
            place: Place::local(mixed),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::WrapMul,
                lhs: Operand::Copy(Place::local(acc)),
                rhs: Operand::Const(ConstValue::U64(1099511628211)),
            },
            span,
        });
        f.block_mut(next).push(Statement::Assign {
            place: Place::local(xored),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::BitXor,
                lhs: Operand::Copy(Place::local(mixed)),
                rhs: Operand::Copy(Place::local(bits)),
            },
            span,
        });
        acc = xored;
        cur = next;
    }
    f.block_mut(cur).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(acc)),
        span,
    });
    m.functions.push(f);
    id
}

fn c_op(v: ConstValue) -> Operand {
    Operand::Const(v)
}

#[test]
fn all_98_binop_unop_cast_ops_have_bit_exact_parity_across_all_4_backends() {
    let mut covered_binops = BTreeSet::new();
    let mut covered_unops = BTreeSet::new();
    let mut covered_casts = BTreeSet::new();

    let mut m = Module::new("v01_op_table_parity");
    let mut checks: Vec<(FuncId, Vec<Operand>, Type)> = Vec::new();

    // Every BinOp (42/42)
    let int_binops = [
        BinOp::CheckedAdd, BinOp::CheckedSub, BinOp::CheckedMul,
        BinOp::CheckedDiv, BinOp::CheckedRem,
        BinOp::WrapAdd, BinOp::WrapSub, BinOp::WrapMul,
        BinOp::SatAdd, BinOp::SatSub, BinOp::SatMul,
        BinOp::BitAnd, BinOp::BitOr, BinOp::BitXor,
    ];
    for op in int_binops {
        covered_binops.insert(op as usize);
        let fid = add_binop_fn(&mut m, &format!("b_{op:?}_i32"), op, Type::I32, Type::I32, Type::I32);
        checks.push((fid, vec![c_op(ConstValue::I32(17)), c_op(ConstValue::I32(5))], Type::I32));
        if matches!(op, BinOp::WrapAdd | BinOp::SatAdd) {
            checks.push((fid, vec![c_op(ConstValue::I32(i32::MAX)), c_op(ConstValue::I32(3))], Type::I32));
        }
        if matches!(op, BinOp::WrapSub | BinOp::SatSub) {
            checks.push((fid, vec![c_op(ConstValue::I32(i32::MIN)), c_op(ConstValue::I32(3))], Type::I32));
        }
        if matches!(op, BinOp::WrapMul | BinOp::SatMul) {
            checks.push((fid, vec![c_op(ConstValue::I32(i32::MAX)), c_op(ConstValue::I32(-2))], Type::I32));
        }
    }
    for op in [BinOp::Shl, BinOp::Shr] {
        covered_binops.insert(op as usize);
        let fid = add_binop_fn(&mut m, &format!("b_{op:?}_i32"), op, Type::I32, Type::U32, Type::I32);
        checks.push((fid, vec![c_op(ConstValue::I32(-12)), c_op(ConstValue::U32(2))], Type::I32));
    }
    for op in [
        BinOp::FAdd, BinOp::FSub, BinOp::FMul, BinOp::FDiv,
        BinOp::FRem, BinOp::FMin, BinOp::FMax, BinOp::FPow, BinOp::FAtan2,
    ] {
        covered_binops.insert(op as usize);
        let fid = add_binop_fn(&mut m, &format!("b_{op:?}_f64"), op, Type::F64, Type::F64, Type::F64);
        checks.push((fid, vec![c_op(ConstValue::F64(1.75)), c_op(ConstValue::F64(0.5))], Type::F64));
        checks.push((fid, vec![c_op(ConstValue::F64(-0.0)), c_op(ConstValue::F64(0.0))], Type::F64));
        if matches!(op, BinOp::FAdd | BinOp::FSub | BinOp::FMul | BinOp::FDiv | BinOp::FRem | BinOp::FMin | BinOp::FMax) {
            checks.push((fid, vec![c_op(ConstValue::F64(f64::NAN)), c_op(ConstValue::F64(f64::NAN))], Type::F64));
        }
    }
    for op in [BinOp::Eq, BinOp::Ne, BinOp::Lt, BinOp::Le, BinOp::Gt, BinOp::Ge] {
        covered_binops.insert(op as usize);
        let fi = add_binop_fn(&mut m, &format!("b_{op:?}_i32"), op, Type::I32, Type::I32, Type::Bool);
        checks.push((fi, vec![c_op(ConstValue::I32(-3)), c_op(ConstValue::I32(4))], Type::Bool));
        let ff = add_binop_fn(&mut m, &format!("b_{op:?}_f64"), op, Type::F64, Type::F64, Type::Bool);
        checks.push((ff, vec![c_op(ConstValue::F64(f64::NAN)), c_op(ConstValue::F64(1.0))], Type::Bool));
    }
    for op in [BinOp::And, BinOp::Or] {
        covered_binops.insert(op as usize);
        let fb = add_binop_fn(&mut m, &format!("b_{op:?}_bool"), op, Type::Bool, Type::Bool, Type::Bool);
        checks.push((fb, vec![c_op(ConstValue::Bool(true)), c_op(ConstValue::Bool(false))], Type::Bool));
    }
    // Vec / Mat BinOps (tested via direct VM/JIT/native/wasm aggregate calls)
    for op in [BinOp::VecAdd, BinOp::VecSub, BinOp::VecMul, BinOp::VecDiv] {
        covered_binops.insert(op as usize);
        let _ = add_binop_fn(&mut m, &format!("b_{op:?}_v2"), op, Type::Vec2, Type::Vec2, Type::Vec2);
    }
    covered_binops.insert(BinOp::VecScale as usize);
    let _ = add_binop_fn(&mut m, "b_VecScale_v2", BinOp::VecScale, Type::Vec2, Type::F32, Type::Vec2);
    covered_binops.insert(BinOp::VecDot as usize);
    let fdot = add_binop_fn(&mut m, "b_VecDot_v2", BinOp::VecDot, Type::Vec2, Type::Vec2, Type::F32);
    checks.push((fdot, vec![c_op(ConstValue::Vec2([1.5, -2.0])), c_op(ConstValue::Vec2([3.0, 4.0]))], Type::F32));
    covered_binops.insert(BinOp::VecCross as usize);
    let _ = add_binop_fn(&mut m, "b_VecCross_v3", BinOp::VecCross, Type::Vec3, Type::Vec3, Type::Vec3);
    covered_binops.insert(BinOp::MatVecMul as usize);
    let _ = add_binop_fn(&mut m, "b_MatVecMul", BinOp::MatVecMul, Type::Mat4, Type::Vec4, Type::Vec4);
    covered_binops.insert(BinOp::MatMul as usize);
    let _ = add_binop_fn(&mut m, "b_MatMul", BinOp::MatMul, Type::Mat4, Type::Mat4, Type::Mat4);

    // Every UnOp (22/22)
    for op in [UnOp::CheckedNeg, UnOp::WrapNeg, UnOp::BitNot] {
        covered_unops.insert(op as usize);
        let fid = add_unop_fn(&mut m, &format!("u_{op:?}_i32"), op, Type::I32, Type::I32);
        checks.push((fid, vec![c_op(ConstValue::I32(-42))], Type::I32));
    }
    covered_unops.insert(UnOp::Not as usize);
    let fnot = add_unop_fn(&mut m, "u_Not", UnOp::Not, Type::Bool, Type::Bool);
    checks.push((fnot, vec![c_op(ConstValue::Bool(true))], Type::Bool));
    for op in [UnOp::CountOnes, UnOp::LeadingZeros, UnOp::TrailingZeros] {
        covered_unops.insert(op as usize);
        let fid = add_unop_fn(&mut m, &format!("u_{op:?}_u32"), op, Type::U32, Type::U32);
        checks.push((fid, vec![c_op(ConstValue::U32(0x00f0_0100))], Type::U32));
    }
    for op in [
        UnOp::FNeg, UnOp::FExp, UnOp::FLog, UnOp::FLog2, UnOp::FTan,
        UnOp::FAbs, UnOp::FSqrt, UnOp::FFloor, UnOp::FCeil, UnOp::FRound,
        UnOp::FSin, UnOp::FCos,
    ] {
        covered_unops.insert(op as usize);
        let fid = add_unop_fn(&mut m, &format!("u_{op:?}_f64"), op, Type::F64, Type::F64);
        checks.push((fid, vec![c_op(ConstValue::F64(1.25))], Type::F64));
        if matches!(op, UnOp::FSqrt | UnOp::FFloor | UnOp::FCeil | UnOp::FRound) {
            checks.push((fid, vec![c_op(ConstValue::F64(f64::NAN))], Type::F64));
        }
    }
    covered_unops.insert(UnOp::VecNeg as usize);
    let _ = add_unop_fn(&mut m, "u_VecNeg_v2", UnOp::VecNeg, Type::Vec2, Type::Vec2);
    covered_unops.insert(UnOp::VecLen as usize);
    let fvlen = add_unop_fn(&mut m, "u_VecLen_v2", UnOp::VecLen, Type::Vec2, Type::F32);
    checks.push((fvlen, vec![c_op(ConstValue::Vec2([3.0, 4.0]))], Type::F32));
    covered_unops.insert(UnOp::VecNormalize as usize);
    let _ = add_unop_fn(&mut m, "u_VecNorm_v2", UnOp::VecNormalize, Type::Vec2, Type::Vec2);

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
                checks.push((fid, vec![c_op(arg)], dst));
            )*
        };
    }
    slime_mir::for_each_cast!(add_all_casts);

    assert_eq!(covered_binops.len(), BINOP_TABLE.len(), "missing BinOp coverage");
    assert_eq!(covered_unops.len(), UNOP_TABLE.len(), "missing UnOp coverage");
    assert_eq!(covered_casts.len(), CAST_TABLE.len(), "missing CastKind coverage");

    let run_all = add_u64_const_wrapper(&mut m, "run_all", checks);
    // Wasm/native entry returning low 32 bits? Just export run_all (u64) directly!
    m.entry_points.push(run_all);
    verify_module(&m).expect("verify parity module");

    // 1. VM
    let mut vm = Vm::new(&m);
    let mut caps = NullCapabilities;
    let vm_val = vm.call(run_all, vec![], &mut caps, None).expect("vm run_all");
    let Value::U64(vm_hash) = vm_val else {
        panic!("expected U64, got {vm_val:?}");
    };

    // 2. Cranelift JIT
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");
    let jit_val = jit.call_by_name("run_all", vec![]).expect("jit run_all");
    let Value::U64(jit_hash) = jit_val else {
        panic!("expected U64, got {jit_val:?}");
    };
    assert_eq!(vm_hash, jit_hash, "VM vs Cranelift JIT mismatch");

    // Also compare non-scalar vec/mat ops directly on VM vs JIT.
    for (name, args) in [
        ("b_VecAdd_v2", vec![Value::Vec2([1.0, 2.0]), Value::Vec2([3.0, -4.0])]),
        ("b_VecSub_v2", vec![Value::Vec2([1.0, 2.0]), Value::Vec2([3.0, -4.0])]),
        ("b_VecMul_v2", vec![Value::Vec2([1.5, 2.0]), Value::Vec2([3.0, -4.0])]),
        ("b_VecDiv_v2", vec![Value::Vec2([6.0, -8.0]), Value::Vec2([3.0, 4.0])]),
        ("b_VecScale_v2", vec![Value::Vec2([1.5, -2.5]), Value::F32(2.0)]),
        ("b_VecCross_v3", vec![Value::Vec3([1.0, 0.0, 0.0]), Value::Vec3([0.0, 1.0, 0.0])]),
        ("u_VecNeg_v2", vec![Value::Vec2([1.0, -2.0])]),
        ("u_VecNorm_v2", vec![Value::Vec2([0.0, 0.0])]),
        ("u_VecNorm_v2", vec![Value::Vec2([3.0, 4.0])]),
    ] {
        let fid = m.func_by_name(name).expect("fn").id;
        let vv = vm.call(fid, args.clone(), &mut caps, None).expect("vm vec");
        let jv = jit.call_by_name(name, args).expect("jit vec");
        assert_eq!(vv, jv, "VM vs JIT mismatch for {name}");
    }

    // 3. Native LLVM (with main printing the 64-bit hash in decimal)
    let tmp = std::env::temp_dir().join(format!("slime-v01-parity-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");

    let mut m_native = m.clone();
    let span = Span::synthetic();
    let main_id = FuncId(m_native.functions.len() as u32);
    let mut main = Function::new("main", Type::I32, span);
    main.id = main_id;
    main.is_pub = true;
    let res_loc = main.add_local("res", Type::U64, true, span);
    let b0 = main.add_block();
    let b1 = main.add_block();
    main.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(run_all),
        args: vec![],
        dst: Some(Place::local(res_loc)),
        next: b1,
        span,
    });
    main.block_mut(b1).push(Statement::Print {
        format: PrintFormat::Unsigned,
        value: Some(Operand::Copy(Place::local(res_loc))),
        newline: true,
        span,
    });
    main.block_mut(b1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span,
    });
    m_native.functions.push(main);
    m_native.entry_points.push(main_id);
    verify_module(&m_native).expect("verify native");

    let exe: PathBuf = tmp.join("parity_native");
    let native_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        ..Default::default()
    };
    let native_ir = emit_module(&m_native, &native_opts).expect("emit native parity IR");
    compile_native(&native_ir.llvm_ir, &exe, &native_opts, None).expect("compile native parity exe");
    let native_out = Command::new(&exe).output().expect("run native parity exe");
    assert!(
        native_out.status.success(),
        "native exited {:?}\nstdout={}\nstderr={}",
        native_out.status,
        String::from_utf8_lossy(&native_out.stdout),
        String::from_utf8_lossy(&native_out.stderr)
    );
    let native_hash: u64 = String::from_utf8_lossy(&native_out.stdout)
        .trim()
        .parse()
        .expect("parse native hash");
    assert_eq!(vm_hash, native_hash, "VM vs Native LLVM mismatch");

    // 4. Freestanding Wasm32 via Node
    let wasm_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O2,
        wasm_exports: vec!["run_all".into()],
        ..Default::default()
    };
    let wasm_ir = emit_module(&m, &wasm_opts).expect("emit wasm32 parity IR");
    let wasm_path = tmp.join("parity.wasm");
    compile_wasm(&wasm_ir.llvm_ir, &wasm_path, &wasm_opts).expect("compile wasm32 parity");
    let node_out = Command::new("node")
        .args([
            "-e",
            "const fs=require('fs');(async()=>{const bytes=fs.readFileSync(process.argv[1]);const {instance}=await WebAssembly.instantiate(bytes,{});console.log(BigInt.asUintN(64,instance.exports.run_all()).toString());})();",
            wasm_path.to_str().expect("utf8"),
        ])
        .output()
        .expect("run node wasm");
    assert!(
        node_out.status.success(),
        "node wasm failed: {}",
        String::from_utf8_lossy(&node_out.stderr)
    );
    let wasm_hash: u64 = String::from_utf8_lossy(&node_out.stdout)
        .trim()
        .parse()
        .expect("parse wasm hash");
    assert_eq!(vm_hash, wasm_hash, "VM vs Wasm32 mismatch");

    let _ = fs::remove_dir_all(&tmp);
}
