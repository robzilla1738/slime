//! Proof-first baseline controls and defect proofs for G03 (native CPU compute target).
#![cfg(all(unix, any(target_arch = "aarch64", target_arch = "x86_64")))]

use slime_llvm::emit::compute::{supports_native_simd, Batch, Buffer};
use slime_llvm::emit::{emit_module, emit_module_with_compute};
use slime_llvm::{resolve_target_cpu, CodegenOptions, OptLevel, Target, TargetCpu};
use slime_mir::{
    BinOp, BuildProfile, FieldDef, Function, Module, Operand, Place, Rvalue, Span, Statement,
    StructDef, StructId, Terminator, Type,
};
use std::fs;
use std::process::Command;

fn sp() -> Span {
    Span::new(0, 0, 1)
}

fn two_input_binop_module(name: &str, ty: Type, op: BinOp, chain_add: bool) -> (Module, Vec<Batch>) {
    let mut m = Module::new(name);
    let mut f = Function::new(name, ty.clone(), sp());
    f.is_pub = true;
    let x = f.add_param("x", ty.clone(), false, sp());
    let y = f.add_param("y", ty.clone(), false, sp());
    let t = f.add_local("t", ty.clone(), false, sp());
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(t),
        rvalue: Rvalue::BinaryOp {
            op,
            lhs: Operand::copy_local(x),
            rhs: Operand::copy_local(y),
        },
        span: sp(),
    });
    let ret_local = if chain_add {
        let out = f.add_local("out", ty.clone(), false, sp());
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FAdd,
                lhs: Operand::copy_local(t),
                rhs: Operand::copy_local(x),
            },
            span: sp(),
        });
        out
    } else {
        t
    };
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(ret_local),
        span: sp(),
    });
    m.add_function(f);
    let elem_bytes = match ty {
        Type::F64 | Type::I64 | Type::U64 => 8,
        _ => 4,
    };
    let bufs = (0..3)
        .map(|_| Buffer {
            stride: elem_bytes,
            fields: std::iter::once(0..elem_bytes).collect(),
        })
        .collect();
    let batches = vec![Batch {
        function: name.to_owned(),
        symbol: format!("slime_map_{name}"),
        buffers: bufs,
        simd: true,
    }];
    (m, batches)
}

#[test]
fn control_baseline_f32_two_input_map_emits_w128_and_scalar_guard() {
    let (m, batches) = two_input_binop_module("chain", Type::F32, BinOp::FMul, true);
    let f = m.func_by_name("chain").expect("chain fn");
    assert!(supports_native_simd(f, &batches[0].buffers));

    for triple in ["arm64-apple-darwin", "x86_64-unknown-linux-gnu"] {
        let opts = CodegenOptions {
            target: Target::Native,
            native_triple: triple.to_owned(),
            target_cpu: TargetCpu::Generic,
            simd128: true,
            profile: BuildProfile::Release,
            ..CodegenOptions::default()
        };
        let emitted = emit_module_with_compute(&m, &opts, None, &batches).expect("emit");
        assert!(emitted.llvm_ir.contains("define i32 @slime_map_chain_simd("));
        assert!(emitted.llvm_ir.contains("<4 x float>"));
        assert!(emitted.llvm_ir.contains("llvm.loop.vectorize.enable\", i1 false"));
    }
}

#[test]
fn control_x86_64_v3_reports_avx2_feature_in_resolved_cpu() {
    let resolved = resolve_target_cpu(
        Target::Native,
        TargetCpu::X86_64V3,
        "x86_64-unknown-linux-gnu",
        true,
    );
    assert!(
        resolved.features.iter().any(|f| f == "+avx2"),
        "expected +avx2 in {resolved:?}"
    );
    assert!(
        resolved.features.iter().any(|f| f == "+fma"),
        "expected +fma in {resolved:?}"
    );
}

#[test]
fn proof_x86_64_v3_currently_emits_no_256bit_ymm_variant() {
    let (m, batches) = two_input_binop_module("chain", Type::F32, BinOp::FMul, true);
    let opts = CodegenOptions {
        target: Target::Native,
        native_triple: "x86_64-unknown-linux-gnu".to_owned(),
        target_cpu: TargetCpu::X86_64V3,
        simd128: true,
        opt_level: OptLevel::O3,
        profile: BuildProfile::Release,
        ..CodegenOptions::default()
    };
    let emitted = emit_module_with_compute(&m, &opts, None, &batches).expect("emit v3");
    assert!(
        emitted.llvm_ir.contains("<8 x float>"),
        "expected 256-bit <8 x float> vector IR for x86-64-v3 (AVX2), got only 128-bit:\n{}",
        emitted
            .llvm_ir
            .lines()
            .filter(|l| l.contains("vector") || l.contains("float>"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn proof_i32_checked_and_f64_maps_currently_rejected_by_native_simd() {
    let (m_i32, b_i32) = two_input_binop_module("iadd_chk", Type::I32, BinOp::CheckedAdd, false);
    let (m_f64, b_f64) = two_input_binop_module("fadd64", Type::F64, BinOp::FAdd, false);
    assert!(
        supports_native_simd(m_i32.func_by_name("iadd_chk").expect("iadd_chk fn"), &b_i32[0].buffers),
        "native SIMD should support checked i32 addition with overflow trapping"
    );
    assert!(
        supports_native_simd(m_f64.func_by_name("fadd64").expect("fadd64 fn"), &b_f64[0].buffers),
        "native SIMD should support f64 pointwise arithmetic"
    );
}

#[test]
fn proof_columns_retain_mut_on_x86_64_eval_loop_vectorization() {
    let mut m = Module::new("col_vec_x86");
    let sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Particle".into(),
        fields: vec![
            FieldDef { name: "x".into(), ty: Type::F32, default_value: None, span: sp() },
            FieldDef { name: "v".into(), ty: Type::F32, default_value: None, span: sp() },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let etid = m.add_table_type("Particle", Type::Struct(sid));
    let mut cb = Function::new("step", Type::Bool, sp());
    let row = cb.add_param(
        "r",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::Struct(sid)),
        },
        false,
        sp(),
    );
    let x = cb.add_local("x", Type::F32, false, sp());
    let v = cb.add_local("v", Type::F32, false, sp());
    let nx = cb.add_local("nx", Type::F32, false, sp());
    let keep = cb.add_local("keep", Type::Bool, false, sp());
    let bb = cb.add_block();
    cb.block_mut(bb).push(Statement::Assign {
        place: Place::local(x),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(row).deref().field(0))),
        span: sp(),
    });
    cb.block_mut(bb).push(Statement::Assign {
        place: Place::local(v),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(row).deref().field(1))),
        span: sp(),
    });
    cb.block_mut(bb).push(Statement::Assign {
        place: Place::local(nx),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FAdd,
            lhs: Operand::copy_local(x),
            rhs: Operand::copy_local(v),
        },
        span: sp(),
    });
    cb.block_mut(bb).push(Statement::Assign {
        place: Place::local(row).deref().field(0),
        rvalue: Rvalue::Use(Operand::copy_local(nx)),
        span: sp(),
    });
    cb.block_mut(bb).push(Statement::Assign {
        place: Place::local(keep),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Gt,
            lhs: Operand::copy_local(nx),
            rhs: Operand::Const(slime_mir::ConstValue::F32(0.0)),
        },
        span: sp(),
    });
    cb.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(keep),
        span: sp(),
    });
    let cb_id = m.add_function(cb);

    let mut run = Function::new("run", Type::U32, sp());
    run.is_pub = true;
    let cols = run.add_param(
        "c",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::Columns(etid)),
        },
        false,
        sp(),
    );
    let len = run.add_local("len", Type::U32, false, sp());
    let rbb = run.add_block();
    run.block_mut(rbb).push(Statement::ColumnsRetainMut {
        columns: Place::local(cols).deref(),
        callback: cb_id,
        extra_args: vec![],
        span: sp(),
    });
    run.block_mut(rbb).push(Statement::Assign {
        place: Place::local(len),
        rvalue: Rvalue::ColumnsLen {
            columns: Place::local(cols).deref(),
        },
        span: sp(),
    });
    run.block_mut(rbb).set_term(Terminator::Return {
        value: Operand::copy_local(len),
        span: sp(),
    });
    m.add_function(run);

    let opts = CodegenOptions {
        target: Target::Native,
        native_triple: "x86_64-unknown-linux-gnu".to_owned(),
        target_cpu: TargetCpu::X86_64V3,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit x86 columns");
    let dir = std::env::temp_dir().join(format!("slime_g03_col_x86_{}", std::process::id()));
    fs::create_dir_all(&dir).expect("mkdir");
    let ll = dir.join("in.ll");
    let opt_ll = dir.join("opt.ll");
    fs::write(&ll, &emitted.llvm_ir).expect("write ir");
    let out = Command::new("clang")
        .args(["-target", "x86_64-unknown-linux-gnu", "-march=x86-64-v3", "-O3", "-S", "-emit-llvm", "-x", "ir", "-Wno-override-module"])
        .arg(&ll)
        .arg("-o")
        .arg(&opt_ll)
        .output()
        .expect("clang");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let opt_ir = fs::read_to_string(&opt_ll).expect("read opt ir");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        opt_ir.contains("vector.body") || opt_ir.contains("<8 x float>") || opt_ir.contains("<4 x float>"),
        "expected x86-64-v3 columns.retain_mut eval loop to vectorize"
    );
}
