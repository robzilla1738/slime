//! End-to-end 4-backend bit-exact IEEE-754 math parity tests (T18).
//!
//! Verifies that `slime-vm`, `slime-cranelift`, `slime-llvm` (native), and
//! `slime-llvm` (freestanding `wasm32`) produce identical raw bit patterns
//! (including canonical quiet NaNs and `tan(1.0)`) for every wired op, with
//! zero host imports and zero `slime.musl.license` custom sections.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_mir::{
    BasicBlock, BinOp, BlockId, CastKind, FuncId, Function, LocalDecl, LocalId, Module, Operand,
    Place, Rvalue, Span, Statement, Terminator, Type, UnOp,
};
use slime_vm::{NullCapabilities, Value, Vm};

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

fn temp_dir(prefix: &str) -> PathBuf {
    let n = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{n}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    dir
}

fn local(id: u32, ty: Type, name: &str, span: Span) -> LocalDecl {
    LocalDecl {
        id: LocalId(id),
        is_temporary: false,
        name: name.into(),
        ty,
        mutable: false,
        span,
    }
}

fn push_unop(m: &mut Module, name: &str, op: UnOp, fty: Type, bty: Type, to_bits: CastKind) {
    let id = FuncId(m.functions.len() as u32);
    let s = Span::synthetic();
    let from_bits = if fty == Type::F32 {
        CastKind::BitsToF32
    } else {
        CastKind::BitsToF64
    };
    let locals = vec![
        local(0, bty.clone(), "xb", s),
        local(1, fty.clone(), "x", s),
        local(2, fty, "y", s),
        local(3, bty.clone(), "ret", s),
    ];
    let stmts = vec![
        Statement::Assign {
            place: Place::local(LocalId(1)),
            rvalue: Rvalue::Cast {
                kind: from_bits,
                operand: Operand::Copy(Place::local(LocalId(0))),
            },
            span: s,
        },
        Statement::Assign {
            place: Place::local(LocalId(2)),
            rvalue: Rvalue::UnaryOp {
                op,
                operand: Operand::Copy(Place::local(LocalId(1))),
            },
            span: s,
        },
        Statement::Assign {
            place: Place::local(LocalId(3)),
            rvalue: Rvalue::Cast {
                kind: to_bits,
                operand: Operand::Copy(Place::local(LocalId(2))),
            },
            span: s,
        },
    ];
    m.functions.push(Function {
        id,
        name: name.into(),
        locals,
        param_count: 1,
        param_takes: vec![],
        carried_transfer: vec![],
        ret_ty: bty,
        blocks: vec![BasicBlock {
            id: BlockId(0),
            stmts,
            terminator: Terminator::Return {
                value: Operand::Copy(Place::local(LocalId(3))),
                span: s,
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
        span: s,
        lexical_scopes: vec![],
        return_loan_shared_mask: 0,
        return_loan_mut_mask: 0,
        is_fast_math: false,
        extern_c: None,
        intrinsic: None,
    });
}

fn push_binop(m: &mut Module, name: &str, op: BinOp, fty: Type, bty: Type, to_bits: CastKind) {
    let id = FuncId(m.functions.len() as u32);
    let s = Span::synthetic();
    let from_bits = if fty == Type::F32 {
        CastKind::BitsToF32
    } else {
        CastKind::BitsToF64
    };
    let locals = vec![
        local(0, bty.clone(), "ab", s),
        local(1, bty.clone(), "bb", s),
        local(2, fty.clone(), "a", s),
        local(3, fty.clone(), "b", s),
        local(4, fty, "y", s),
        local(5, bty.clone(), "ret", s),
    ];
    let stmts = vec![
        Statement::Assign {
            place: Place::local(LocalId(2)),
            rvalue: Rvalue::Cast {
                kind: from_bits,
                operand: Operand::Copy(Place::local(LocalId(0))),
            },
            span: s,
        },
        Statement::Assign {
            place: Place::local(LocalId(3)),
            rvalue: Rvalue::Cast {
                kind: from_bits,
                operand: Operand::Copy(Place::local(LocalId(1))),
            },
            span: s,
        },
        Statement::Assign {
            place: Place::local(LocalId(4)),
            rvalue: Rvalue::BinaryOp {
                op,
                lhs: Operand::Copy(Place::local(LocalId(2))),
                rhs: Operand::Copy(Place::local(LocalId(3))),
            },
            span: s,
        },
        Statement::Assign {
            place: Place::local(LocalId(5)),
            rvalue: Rvalue::Cast {
                kind: to_bits,
                operand: Operand::Copy(Place::local(LocalId(4))),
            },
            span: s,
        },
    ];
    m.functions.push(Function {
        id,
        name: name.into(),
        locals,
        param_count: 2,
        param_takes: vec![],
        carried_transfer: vec![],
        ret_ty: bty,
        blocks: vec![BasicBlock {
            id: BlockId(0),
            stmts,
            terminator: Terminator::Return {
                value: Operand::Copy(Place::local(LocalId(5))),
                span: s,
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
        span: s,
        lexical_scopes: vec![],
        return_loan_shared_mask: 0,
        return_loan_mut_mask: 0,
        is_fast_math: false,
        extern_c: None,
        intrinsic: None,
    });
}

#[test]
fn t18_math_is_bit_exact_across_all_four_backends() {
    let mut m = Module::new("t18_math_parity");
    let unops = [
        ("sin", UnOp::FSin),
        ("cos", UnOp::FCos),
        ("tan", UnOp::FTan),
        ("exp", UnOp::FExp),
        ("log", UnOp::FLog),
        ("log2", UnOp::FLog2),
        ("sqrt", UnOp::FSqrt),
    ];
    let binops = [("atan2", BinOp::FAtan2), ("pow", BinOp::FPow)];
    for &(label, op) in &unops {
        push_unop(&mut m, &format!("{label}_f32"), op, Type::F32, Type::U32, CastKind::F32ToBits);
        push_unop(&mut m, &format!("{label}_f64"), op, Type::F64, Type::U64, CastKind::F64ToBits);
    }
    for &(label, op) in &binops {
        push_binop(&mut m, &format!("{label}_f32"), op, Type::F32, Type::U32, CastKind::F32ToBits);
        push_binop(&mut m, &format!("{label}_f64"), op, Type::F64, Type::U64, CastKind::F64ToBits);
    }

    let f32_inputs: Vec<u32> = [
        0.0f32.to_bits(),
        (-0.0f32).to_bits(),
        1.0f32.to_bits(),
        (-1.0f32).to_bits(),
        0.5f32.to_bits(),
        2.5f32.to_bits(),
        (-3.25f32).to_bits(),
        1000.0f32.to_bits(),
        2000.0f32.to_bits(),
        1.0e20f32.to_bits(),
        f32::MAX.to_bits(),
        f32::MIN_POSITIVE.to_bits(),
        1u32, // smallest subnormal
        f32::INFINITY.to_bits(),
        f32::NEG_INFINITY.to_bits(),
        0x7fc1_2345u32, // payload qNaN
        0xfff8_0001u32, // negative payload NaN
    ]
    .to_vec();
    let f64_inputs: Vec<u64> = [
        0.0f64.to_bits(),
        (-0.0f64).to_bits(),
        1.0f64.to_bits(),
        (-1.0f64).to_bits(),
        0.5f64.to_bits(),
        2.5f64.to_bits(),
        (-3.25f64).to_bits(),
        1.0e20f64.to_bits(),
        2000.0f64.to_bits(),
        1.0e100f64.to_bits(),
        f64::MAX.to_bits(),
        f64::MIN_POSITIVE.to_bits(),
        1u64, // smallest subnormal
        f64::INFINITY.to_bits(),
        f64::NEG_INFINITY.to_bits(),
        0x7ff8_1234_5678_9abcu64, // payload qNaN
        0xfff8_0000_0000_0001u64, // negative payload NaN
    ]
    .to_vec();

    // Compile Native LLVM + Wasm32 + Cranelift JIT.
    let dir = temp_dir("slime_t18_parity");
    let native_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let native_ir = emit_module(&m, &native_opts).expect("emit native LLVM IR");
    let mut harness = String::from("#include <stdint.h>\n#include <stdio.h>\n");
    for &(label, _) in &unops {
        harness.push_str(&format!("extern uint32_t {label}_f32(uint32_t);\n"));
        harness.push_str(&format!("extern uint64_t {label}_f64(uint64_t);\n"));
    }
    for &(label, _) in &binops {
        harness.push_str(&format!("extern uint32_t {label}_f32(uint32_t, uint32_t);\n"));
        harness.push_str(&format!("extern uint64_t {label}_f64(uint64_t, uint64_t);\n"));
    }
    harness.push_str("int main(void) {\n");
    for &(label, _) in &unops {
        for &x in &f32_inputs {
            harness.push_str(&format!("  printf(\"{label}_f32:%08x\\n\", {label}_f32({x}u));\n"));
        }
        for &x in &f64_inputs {
            harness.push_str(&format!("  printf(\"{label}_f64:%016llx\\n\", (unsigned long long){label}_f64({x}ULL));\n"));
        }
    }
    for &(label, _) in &binops {
        for &a in &f32_inputs {
            for &b in &[0.0f32.to_bits(), (-1.0f32).to_bits(), 2.5f32.to_bits(), 0.5f32.to_bits(), 0x7fc1_2345u32] {
                harness.push_str(&format!("  printf(\"{label}_f32:%08x\\n\", {label}_f32({a}u, {b}u));\n"));
            }
        }
        for &a in &f64_inputs {
            for &b in &[0.0f64.to_bits(), (-1.0f64).to_bits(), 2.5f64.to_bits(), 0.5f64.to_bits(), 0x7ff8_1234_5678_9abcu64] {
                harness.push_str(&format!("  printf(\"{label}_f64:%016llx\\n\", (unsigned long long){label}_f64({a}ULL, {b}ULL));\n"));
            }
        }
    }
    harness.push_str("  return 0;\n}\n");
    let native_bin = dir.join("parity_native");
    compile_native(&native_ir.llvm_ir, &native_bin, &native_opts, Some(&harness))
        .expect("compile native parity binary");
    let native_out = Command::new(&native_bin).output().expect("run native binary");
    assert!(native_out.status.success(), "native failed: {native_out:?}");
    let native_lines: Vec<String> = String::from_utf8(native_out.stdout)
        .expect("utf8")
        .lines()
        .map(str::to_owned)
        .collect();

    let wasm_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        strip_wasm: true,
        wasm_exports: m.functions.iter().map(|f| f.name.clone()).collect(),
        ..CodegenOptions::default()
    };
    let wasm_ir = emit_module(&m, &wasm_opts).expect("emit wasm LLVM IR");
    let wasm_path = dir.join("parity.wasm");
    compile_wasm(&wasm_ir.llvm_ir, &wasm_path, &wasm_opts).expect("compile wasm parity module");
    let js_path = dir.join("run.mjs");
    let f32_arr = format!("{f32_inputs:?}");
    let f64_arr = format!(
        "[{}]",
        f64_inputs.iter().map(|x| format!("{x}n")).collect::<Vec<_>>().join(",")
    );
    let b32_arr = format!(
        "{:?}",
        [0.0f32.to_bits(), (-1.0f32).to_bits(), 2.5f32.to_bits(), 0.5f32.to_bits(), 0x7fc1_2345u32]
    );
    let b64_arr = format!(
        "[{}]",
        [0.0f64.to_bits(), (-1.0f64).to_bits(), 2.5f64.to_bits(), 0.5f64.to_bits(), 0x7ff8_1234_5678_9abcu64]
            .iter()
            .map(|x| format!("{x}n"))
            .collect::<Vec<_>>()
            .join(",")
    );
    let js = format!(
        r#"
import fs from 'node:fs';
import assert from 'node:assert/strict';
const bytes = fs.readFileSync({wasm_path:?});
const mod = new WebAssembly.Module(bytes);
assert.equal(WebAssembly.Module.imports(mod).length, 0);
assert.equal(WebAssembly.Module.customSections(mod, 'slime.musl.license').length, 0);
const ex = new WebAssembly.Instance(mod).exports;
const f32 = {f32_arr};
const f64 = {f64_arr};
const b32 = {b32_arr};
const b64 = {b64_arr};
for (const op of ['sin','cos','tan','exp','log','log2','sqrt']) {{
  for (const x of f32) console.log(`${{op}}_f32:${{(ex[op+'_f32'](x)>>>0).toString(16).padStart(8,'0')}}`);
  for (const x of f64) console.log(`${{op}}_f64:${{BigInt.asUintN(64, ex[op+'_f64'](x)).toString(16).padStart(16,'0')}}`);
}}
for (const op of ['atan2','pow']) {{
  for (const a of f32) for (const b of b32) console.log(`${{op}}_f32:${{(ex[op+'_f32'](a,b)>>>0).toString(16).padStart(8,'0')}}`);
  for (const a of f64) for (const b of b64) console.log(`${{op}}_f64:${{BigInt.asUintN(64, ex[op+'_f64'](a,b)).toString(16).padStart(16,'0')}}`);
}}
"#
    );
    fs::write(&js_path, js).expect("write js");
    let wasm_out = Command::new("node").arg(&js_path).output().expect("run node");
    assert!(
        wasm_out.status.success(),
        "node failed: {}",
        String::from_utf8_lossy(&wasm_out.stderr)
    );
    let wasm_lines: Vec<String> = String::from_utf8(wasm_out.stdout)
        .expect("utf8")
        .lines()
        .map(str::to_owned)
        .collect();

    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("create JIT");
    let mut vm_lines = Vec::new();
    let mut jit_lines = Vec::new();
    for &(label, _) in &unops {
        let f32_id = m.func_by_name(&format!("{label}_f32")).expect("fn").id;
        for &x in &f32_inputs {
            let mut vm = Vm::new(&m);
            let Value::U32(vb) = vm.call(f32_id, vec![Value::U32(x)], &mut NullCapabilities, None).expect("vm") else { panic!() };
            let Value::U32(jb) = jit.call(f32_id, vec![Value::U32(x)], &mut NullCapabilities).expect("jit") else { panic!() };
            vm_lines.push(format!("{label}_f32:{vb:08x}"));
            jit_lines.push(format!("{label}_f32:{jb:08x}"));
        }
        let f64_id = m.func_by_name(&format!("{label}_f64")).expect("fn").id;
        for &x in &f64_inputs {
            let mut vm = Vm::new(&m);
            let Value::U64(vb) = vm.call(f64_id, vec![Value::U64(x)], &mut NullCapabilities, None).expect("vm") else { panic!() };
            let Value::U64(jb) = jit.call(f64_id, vec![Value::U64(x)], &mut NullCapabilities).expect("jit") else { panic!() };
            vm_lines.push(format!("{label}_f64:{vb:016x}"));
            jit_lines.push(format!("{label}_f64:{jb:016x}"));
        }
    }
    for &(label, _) in &binops {
        let f32_id = m.func_by_name(&format!("{label}_f32")).expect("fn").id;
        for &a in &f32_inputs {
            for &b in &[0.0f32.to_bits(), (-1.0f32).to_bits(), 2.5f32.to_bits(), 0.5f32.to_bits(), 0x7fc1_2345u32] {
                let mut vm = Vm::new(&m);
                let Value::U32(vb) = vm.call(f32_id, vec![Value::U32(a), Value::U32(b)], &mut NullCapabilities, None).expect("vm") else { panic!() };
                let Value::U32(jb) = jit.call(f32_id, vec![Value::U32(a), Value::U32(b)], &mut NullCapabilities).expect("jit") else { panic!() };
                vm_lines.push(format!("{label}_f32:{vb:08x}"));
                jit_lines.push(format!("{label}_f32:{jb:08x}"));
            }
        }
        let f64_id = m.func_by_name(&format!("{label}_f64")).expect("fn").id;
        for &a in &f64_inputs {
            for &b in &[0.0f64.to_bits(), (-1.0f64).to_bits(), 2.5f64.to_bits(), 0.5f64.to_bits(), 0x7ff8_1234_5678_9abcu64] {
                let mut vm = Vm::new(&m);
                let Value::U64(vb) = vm.call(f64_id, vec![Value::U64(a), Value::U64(b)], &mut NullCapabilities, None).expect("vm") else { panic!() };
                let Value::U64(jb) = jit.call(f64_id, vec![Value::U64(a), Value::U64(b)], &mut NullCapabilities).expect("jit") else { panic!() };
                vm_lines.push(format!("{label}_f64:{vb:016x}"));
                jit_lines.push(format!("{label}_f64:{jb:016x}"));
            }
        }
    }

    assert!(
        vm_lines.contains(&"tan_f64:3ff8eb245cbee3a6".to_owned()),
        "tan(1.0) must match correctly-rounded 0x3ff8eb245cbee3a6"
    );
    assert_eq!(jit_lines, vm_lines, "Cranelift JIT != VM");
    assert_eq!(native_lines, vm_lines, "Native LLVM != VM");
    assert_eq!(wasm_lines, vm_lines, "Wasm32 != VM");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fast_math_links_and_runs_all_math_functions() {
    let dir = temp_dir("slime_fast_math");
    let mut m = Module::new("fast_math");
    let unops = [
        ("sin", UnOp::FSin),
        ("cos", UnOp::FCos),
        ("tan", UnOp::FTan),
        ("exp", UnOp::FExp),
        ("log", UnOp::FLog),
        ("log2", UnOp::FLog2),
        ("sqrt", UnOp::FSqrt),
        ("round", UnOp::FRound),
    ];
    let binops = [("atan2", BinOp::FAtan2), ("pow", BinOp::FPow)];
    for &(label, op) in &unops {
        push_unop(&mut m, &format!("{label}_f32"), op, Type::F32, Type::U32, CastKind::F32ToBits);
        push_unop(&mut m, &format!("{label}_f64"), op, Type::F64, Type::U64, CastKind::F64ToBits);
    }
    for &(label, op) in &binops {
        push_binop(&mut m, &format!("{label}_f32"), op, Type::F32, Type::U32, CastKind::F32ToBits);
        push_binop(&mut m, &format!("{label}_f64"), op, Type::F64, Type::U64, CastKind::F64ToBits);
    }
    for (label, intr, fty, bty, to_bits) in [
        ("asin_f32", slime_mir::MirIntrinsic::FAsinF32, Type::F32, Type::U32, CastKind::F32ToBits),
        ("acos_f32", slime_mir::MirIntrinsic::FAcosF32, Type::F32, Type::U32, CastKind::F32ToBits),
        ("asin_f64", slime_mir::MirIntrinsic::FAsinF64, Type::F64, Type::U64, CastKind::F64ToBits),
        ("acos_f64", slime_mir::MirIntrinsic::FAcosF64, Type::F64, Type::U64, CastKind::F64ToBits),
    ] {
        let s = Span::synthetic();
        let mut f = Function::new(label.to_owned(), fty.clone(), s);
        f.add_param("x", fty.clone(), false, s);
        f.is_fast_math = true;
        f.intrinsic = Some(intr);
        let intr_id = m.add_function(f);
        let mut w = Function::new(format!("{label}_bits"), bty.clone(), s);
        w.is_pub = true;
        w.is_fast_math = true;
        let x = w.add_param("x", bty.clone(), false, s);
        let bb = w.add_block();
        w.entry_block = bb;
        let xf = LocalId(w.locals.len() as u32);
        w.locals.push(local(xf.0, fty.clone(), "xf", s));
        let yf = LocalId(w.locals.len() as u32);
        w.locals.push(local(yf.0, fty.clone(), "yf", s));
        let yb = LocalId(w.locals.len() as u32);
        w.locals.push(local(yb.0, bty.clone(), "yb", s));
        let from_bits = if fty == Type::F32 { CastKind::BitsToF32 } else { CastKind::BitsToF64 };
        w.block_mut(bb).push(Statement::Assign {
            place: Place::local(xf),
            rvalue: Rvalue::Cast { kind: from_bits, operand: Operand::copy_local(x) },
            span: s,
        });
        let cont = w.add_block();
        w.block_mut(bb).set_term(Terminator::Call {
            callee: Operand::FuncRef(intr_id),
            args: vec![Operand::copy_local(xf)],
            dst: Some(Place::local(yf)),
            next: cont,
            span: s,
        });
        w.block_mut(cont).push(Statement::Assign {
            place: Place::local(yb),
            rvalue: Rvalue::Cast { kind: to_bits, operand: Operand::copy_local(yf) },
            span: s,
        });
        w.block_mut(cont).set_term(Terminator::Return { value: Operand::copy_local(yb), span: s });
        m.add_function(w);
    }
    for f in &mut m.functions {
        f.is_fast_math = true;
    }
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(&m, &opts).expect("emit @fast_math LLVM IR");
    let mut c = String::from("#include <math.h>\n#include <stdint.h>\n#include <stdio.h>\n#include <string.h>\n");
    c.push_str("static float bf32(uint32_t b){float x;memcpy(&x,&b,4);return x;}\n");
    c.push_str("static double bf64(uint64_t b){double x;memcpy(&x,&b,8);return x;}\n");
    for &(label, _) in &unops {
        c.push_str(&format!("extern uint32_t {label}_f32(uint32_t); extern uint64_t {label}_f64(uint64_t);\n"));
    }
    for &(label, _) in &binops {
        c.push_str(&format!("extern uint32_t {label}_f32(uint32_t,uint32_t); extern uint64_t {label}_f64(uint64_t,uint64_t);\n"));
    }
    c.push_str("extern uint32_t asin_f32_bits(uint32_t); extern uint32_t acos_f32_bits(uint32_t);\n");
    c.push_str("extern uint64_t asin_f64_bits(uint64_t); extern uint64_t acos_f64_bits(uint64_t);\n");
    c.push_str("int main(void) {\n");
    c.push_str("  uint32_t x32 = 0x3ecccccdU, y32 = 0x3fa66666U, a32 = 0x44fa0000U;\n");
    c.push_str("  uint64_t x64 = 0x3fd999999999999aULL, y64 = 0x3ff4cccccccccccdULL, a64 = 0x409f400000000000ULL;\n");
    c.push_str("  int ok = 1;\n");
    for &(label, _) in &unops {
        c.push_str(&format!("  ok &= isfinite(bf32({label}_f32(x32))) && isfinite(bf64({label}_f64(x64)));\n"));
    }
    c.push_str("  ok &= isfinite(bf32(sin_f32(a32))) && isfinite(bf64(sin_f64(a64)));\n");
    for &(label, _) in &binops {
        c.push_str(&format!("  ok &= isfinite(bf32({label}_f32(x32,y32))) && isfinite(bf64({label}_f64(x64,y64)));\n"));
    }
    c.push_str("  ok &= isfinite(bf32(asin_f32_bits(x32))) && isfinite(bf32(acos_f32_bits(x32)));\n");
    c.push_str("  ok &= isfinite(bf64(asin_f64_bits(x64))) && isfinite(bf64(acos_f64_bits(x64)));\n");
    c.push_str("  return ok ? 0 : 1;\n}\n");
    let bin = compile_native(&ir.llvm_ir, &dir.join("fast_math_bin"), &opts, Some(&c))
        .expect("@fast_math native link must succeed for all math functions");
    let st = Command::new(&bin.path).status().expect("run fast_math binary");
    assert!(st.success(), "@fast_math math results must all be finite");
    let wasm_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        wasm_exports: m.functions.iter().filter(|f| f.is_pub).map(|f| f.name.clone()).collect(),
        ..Default::default()
    };
    let wasm_ir = emit_module(&m, &wasm_opts).expect("emit @fast_math wasm IR");
    compile_wasm(&wasm_ir.llvm_ir, &dir.join("fast_math.wasm"), &wasm_opts)
        .expect("@fast_math wasm32 link must succeed for all math functions");
    let _ = fs::remove_dir_all(&dir);
}
