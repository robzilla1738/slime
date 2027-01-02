//! Independent blind adversarial cross-backend parity tests for V01.
//! Verifies literal expected answers, bit-exact IEEE-754 / NaN / signed-zero /
//! rounding behavior, trap precedence, and checked-op trap codes across
//! VM, Cranelift JIT, LLVM Native (O3), and LLVM Wasm32 (release).

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_mir::{
    BasicBlock, BinOp, BlockId, CastKind, ConstValue, FuncId, Function, LocalDecl, LocalId, Module,
    Operand, Place, Rvalue, Span, Statement, Terminator, TrapCode, Type, UnOp,
};
use slime_vm::{NullCapabilities, Value, Vm, VmError};

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

fn temp_dir(prefix: &str) -> PathBuf {
    let n = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn local(id: u32, ty: Type, name: &str) -> LocalDecl {
    LocalDecl {
        id: LocalId(id),
        is_temporary: false,
        name: name.into(),
        ty,
        mutable: true,
        span: Span::synthetic(),
    }
}

fn mk_fn(id: u32, name: &str, locals: Vec<LocalDecl>, param_count: usize, ret_ty: Type, stmts: Vec<Statement>, ret_op: Operand) -> Function {
    Function {
        id: FuncId(id),
        name: name.into(),
        locals,
        param_count,
        param_takes: Vec::new(),
        carried_transfer: Vec::new(),
        ret_ty,
        blocks: vec![BasicBlock {
            id: BlockId(0),
            stmts,
            terminator: Terminator::Return {
                value: ret_op,
                span: Span::synthetic(),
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
        gpu_io: Vec::new(),
        span: Span::synthetic(),
        lexical_scopes: Vec::new(),
        return_loan_shared_mask: 0,
        return_loan_mut_mask: 0,
        is_fast_math: false,
        extern_c: None,
        intrinsic: None,
    }
}

fn run_vm_jit_native_wasm_source(label: &str, src: &str, expected_trap: Option<TrapCode>) {
    let (hir, check) = slime_lower::compile_source(src).unwrap_or_else(|e| panic!("{label}: check failed: {e:?}"));
    let mir = slime_lower::lower_to_mir(label, &hir, &check).unwrap_or_else(|e| panic!("{label}: lower failed: {e:?}"));
    let dir = temp_dir(&format!("v01_par_{label}"));

    let main_id = mir.func_by_name("main").expect("main fn").id;
    let mut caps = NullCapabilities;
    // VM
    let mut vm = Vm::new(&mir);
    let vm_res = vm.call(main_id, Vec::new(), &mut caps, None);
    // Cranelift JIT
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default())
        .unwrap_or_else(|e| panic!("{label}: jit compile failed: {e:?}"));
    let jit_res = jit.call(main_id, Vec::new(), &mut caps);
    // LLVM Native
    let native_bin = dir.join(label);
    let native_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let native_ir = emit_module(&mir, &native_opts)
        .unwrap_or_else(|e| panic!("{label}: native emit failed: {e:?}"));
    compile_native(&native_ir.llvm_ir, &native_bin, &native_opts, None)
        .unwrap_or_else(|e| panic!("{label}: native compile failed: {e:?}"));
    let native_out = Command::new(&native_bin).output().expect("run native");
    // LLVM Wasm32
    let wasm_path = dir.join(format!("{label}.wasm"));
    let wasm_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        wasm_exports: vec!["main".into()],
        ..CodegenOptions::default()
    };
    let wasm_ir = emit_module(&mir, &wasm_opts)
        .unwrap_or_else(|e| panic!("{label}: wasm emit failed: {e:?}"));
    compile_wasm(&wasm_ir.llvm_ir, &wasm_path, &wasm_opts)
        .unwrap_or_else(|e| panic!("{label}: wasm compile failed: {e:?}"));
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let wasm_out = Command::new("node")
        .current_dir(&repo_root)
        .arg("conformance/wasm_runner.mjs")
        .arg(&wasm_path)
        .arg("main")
        .output()
        .expect("run wasm");

    match expected_trap {
        None => {
            assert!(vm_res.is_ok(), "{label}: vm unexpected err: {vm_res:?}");
            assert!(jit_res.is_ok(), "{label}: jit unexpected err: {jit_res:?}");
            assert!(
                native_out.status.success(),
                "{label}: native failed: {:?} {}",
                native_out.status,
                String::from_utf8_lossy(&native_out.stderr)
            );
            assert!(
                wasm_out.status.success(),
                "{label}: wasm failed: {:?} {}",
                wasm_out.status,
                String::from_utf8_lossy(&wasm_out.stderr)
            );
        }
        Some(expected) => {
            match vm_res {
                Err(VmError::Trap { code, .. }) => assert_eq!(code, expected, "{label}: vm trap mismatch"),
                other => panic!("{label}: vm expected trap {expected:?}, got {other:?}"),
            }
            match jit_res {
                Err(slime_cranelift::CraneliftError::Trap { code, .. }) => {
                    assert_eq!(code, expected, "{label}: jit trap mismatch")
                }
                other => panic!("{label}: jit expected trap {expected:?}, got {other:?}"),
            }
            let nerr = String::from_utf8_lossy(&native_out.stderr);
            let nwant = format!("trap {} ({})", expected.as_str(), expected as u32);
            assert!(
                !native_out.status.success() && (nerr.contains(&nwant) || nerr.contains(expected.short_name())),
                "{label}: native expected trap `{nwant}` (or {}), got status={:?} stderr={nerr}",
                expected.short_name(),
                native_out.status
            );
            let werr = String::from_utf8_lossy(&wasm_out.stderr);
            let want = format!("trap code {}", expected as u32);
            assert!(
                !wasm_out.status.success() && werr.contains(&want),
                "{label}: wasm expected `{want}`, got status={:?} stderr={werr}",
                wasm_out.status
            );
        }
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn blind_nan_round_abs_sqrt_frem_fmin_fmax_bit_parity_across_all_4_backends() {
    let s = Span::synthetic();
    let mut m = Module::new("v01_float_edges");
    let f32_unops = [
        ("fabs_f32", UnOp::FAbs),
        ("fneg_f32", UnOp::FNeg),
        ("fsqrt_f32", UnOp::FSqrt),
        ("ffloor_f32", UnOp::FFloor),
        ("fceil_f32", UnOp::FCeil),
        ("fround_f32", UnOp::FRound),
    ];
    let f64_unops = [
        ("fabs_f64", UnOp::FAbs),
        ("fneg_f64", UnOp::FNeg),
        ("fsqrt_f64", UnOp::FSqrt),
        ("ffloor_f64", UnOp::FFloor),
        ("fceil_f64", UnOp::FCeil),
        ("fround_f64", UnOp::FRound),
    ];
    let f32_binops = [
        ("fadd_f32", BinOp::FAdd),
        ("fsub_f32", BinOp::FSub),
        ("fmul_f32", BinOp::FMul),
        ("fdiv_f32", BinOp::FDiv),
        ("frem_f32", BinOp::FRem),
        ("fmin_f32", BinOp::FMin),
        ("fmax_f32", BinOp::FMax),
    ];
    let f64_binops = [
        ("fadd_f64", BinOp::FAdd),
        ("fsub_f64", BinOp::FSub),
        ("fmul_f64", BinOp::FMul),
        ("fdiv_f64", BinOp::FDiv),
        ("frem_f64", BinOp::FRem),
        ("fmin_f64", BinOp::FMin),
        ("fmax_f64", BinOp::FMax),
    ];

    let add_u = |m: &mut Module, name: &str, op: UnOp, fty: Type, bty: Type, from_b: CastKind, to_b: CastKind| {
        let id = m.functions.len() as u32;
        m.functions.push(mk_fn(
            id,
            name,
            vec![local(0, bty.clone(), "xb"), local(1, fty.clone(), "x"), local(2, fty, "y"), local(3, bty.clone(), "r")],
            1,
            bty,
            vec![
                Statement::Assign { place: Place::local(LocalId(1)), rvalue: Rvalue::Cast { kind: from_b, operand: Operand::Copy(Place::local(LocalId(0))) }, span: s },
                Statement::Assign { place: Place::local(LocalId(2)), rvalue: Rvalue::UnaryOp { op, operand: Operand::Copy(Place::local(LocalId(1))) }, span: s },
                Statement::Assign { place: Place::local(LocalId(3)), rvalue: Rvalue::Cast { kind: to_b, operand: Operand::Copy(Place::local(LocalId(2))) }, span: s },
            ],
            Operand::Copy(Place::local(LocalId(3))),
        ));
    };
    let add_b = |m: &mut Module, name: &str, op: BinOp, fty: Type, bty: Type, from_b: CastKind, to_b: CastKind| {
        let id = m.functions.len() as u32;
        m.functions.push(mk_fn(
            id,
            name,
            vec![
                local(0, bty.clone(), "ab"),
                local(1, bty.clone(), "bb"),
                local(2, fty.clone(), "a"),
                local(3, fty.clone(), "b"),
                local(4, fty, "y"),
                local(5, bty.clone(), "r"),
            ],
            2,
            bty,
            vec![
                Statement::Assign { place: Place::local(LocalId(2)), rvalue: Rvalue::Cast { kind: from_b, operand: Operand::Copy(Place::local(LocalId(0))) }, span: s },
                Statement::Assign { place: Place::local(LocalId(3)), rvalue: Rvalue::Cast { kind: from_b, operand: Operand::Copy(Place::local(LocalId(1))) }, span: s },
                Statement::Assign { place: Place::local(LocalId(4)), rvalue: Rvalue::BinaryOp { op, lhs: Operand::Copy(Place::local(LocalId(2))), rhs: Operand::Copy(Place::local(LocalId(3))) }, span: s },
                Statement::Assign { place: Place::local(LocalId(5)), rvalue: Rvalue::Cast { kind: to_b, operand: Operand::Copy(Place::local(LocalId(4))) }, span: s },
            ],
            Operand::Copy(Place::local(LocalId(5))),
        ));
    };

    for (n, op) in f32_unops { add_u(&mut m, n, op, Type::F32, Type::U32, CastKind::BitsToF32, CastKind::F32ToBits); }
    for (n, op) in f64_unops { add_u(&mut m, n, op, Type::F64, Type::U64, CastKind::BitsToF64, CastKind::F64ToBits); }
    for (n, op) in f32_binops { add_b(&mut m, n, op, Type::F32, Type::U32, CastKind::BitsToF32, CastKind::F32ToBits); }
    for (n, op) in f64_binops { add_b(&mut m, n, op, Type::F64, Type::U64, CastKind::BitsToF64, CastKind::F64ToBits); }

    let f32_vals: &[u32] = &[
        0.0f32.to_bits(),
        (-0.0f32).to_bits(),
        0.5f32.to_bits(),
        (-0.5f32).to_bits(),
        1.5f32.to_bits(),
        (-1.5f32).to_bits(),
        2.5f32.to_bits(),
        (-1.0f32).to_bits(),
        f32::INFINITY.to_bits(),
        f32::NEG_INFINITY.to_bits(),
        0x7fc0_1234u32,
        0xffc0_5678u32,
        1u32,
    ];
    let f64_vals: &[u64] = &[
        0.0f64.to_bits(),
        (-0.0f64).to_bits(),
        0.5f64.to_bits(),
        (-0.5f64).to_bits(),
        1.5f64.to_bits(),
        (-1.5f64).to_bits(),
        2.5f64.to_bits(),
        (-1.0f64).to_bits(),
        f64::INFINITY.to_bits(),
        f64::NEG_INFINITY.to_bits(),
        0x7ff8_1234_5678_9abcu64,
        0xfff8_0001_0000_0001u64,
        1u64,
    ];

    let mut caps = NullCapabilities;
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit compile");

    for (name, _) in f32_unops {
        let fid = m.func_by_name(name).expect("fn").id;
        for &x in f32_vals {
            let v = match vm.call(fid, vec![Value::U32(x)], &mut caps, None).expect("vm") { Value::U32(u) => u, o => panic!("{o:?}") };
            let j = match jit.call(fid, vec![Value::U32(x)], &mut caps).expect("jit") { Value::U32(u) => u, o => panic!("{o:?}") };
            assert_eq!(v, j, "{name}(0x{x:08x}): vm=0x{v:08x} jit=0x{j:08x}");
            if name == "fround_f32" {
                let want = if f32::from_bits(x).is_nan() { 0x7fc0_0000u32 } else { f32::from_bits(x).round().to_bits() };
                assert_eq!(v, want, "{name}(0x{x:08x}): got 0x{v:08x} want 0x{want:08x}");
            }
            if name == "fsqrt_f32" && x == (-0.0f32).to_bits() {
                assert_eq!(v, (-0.0f32).to_bits(), "fsqrt_f32(-0.0) must preserve -0.0");
            }
            if name == "fabs_f32" && x == 0xffc0_5678u32 {
                assert_eq!(v & 0x8000_0000, 0, "fabs_f32(-NaN) must clear sign bit");
            }
        }
    }
    for (name, _) in f64_unops {
        let fid = m.func_by_name(name).expect("fn").id;
        for &x in f64_vals {
            let v = match vm.call(fid, vec![Value::U64(x)], &mut caps, None).expect("vm") { Value::U64(u) => u, o => panic!("{o:?}") };
            let j = match jit.call(fid, vec![Value::U64(x)], &mut caps).expect("jit") { Value::U64(u) => u, o => panic!("{o:?}") };
            assert_eq!(v, j, "{name}(0x{x:016x}): vm=0x{v:016x} jit=0x{j:016x}");
            if name == "fround_f64" {
                let want = if f64::from_bits(x).is_nan() { 0x7ff8_0000_0000_0000u64 } else { f64::from_bits(x).round().to_bits() };
                assert_eq!(v, want, "{name}(0x{x:016x}): got 0x{v:016x} want 0x{want:016x}");
            }
        }
    }
    for (name, _) in f32_binops {
        let fid = m.func_by_name(name).expect("fn").id;
        for &a in f32_vals {
            for &b in &[0.0f32.to_bits(), (-0.0f32).to_bits(), (-1.0f32).to_bits(), 0x7fc0_1234u32, 0xffc0_5678u32] {
                let v = match vm.call(fid, vec![Value::U32(a), Value::U32(b)], &mut caps, None).expect("vm") { Value::U32(u) => u, o => panic!("{o:?}") };
                let j = match jit.call(fid, vec![Value::U32(a), Value::U32(b)], &mut caps).expect("jit") { Value::U32(u) => u, o => panic!("{o:?}") };
                assert_eq!(v, j, "{name}(0x{a:08x}, 0x{b:08x}): vm=0x{v:08x} jit=0x{j:08x}");
            }
        }
    }
    for (name, _) in f64_binops {
        let fid = m.func_by_name(name).expect("fn").id;
        for &a in f64_vals {
            for &b in &[0.0f64.to_bits(), (-0.0f64).to_bits(), (-1.0f64).to_bits(), 0x7ff8_1234_5678_9abcu64, 0xfff8_0001_0000_0001u64] {
                let v = match vm.call(fid, vec![Value::U64(a), Value::U64(b)], &mut caps, None).expect("vm") { Value::U64(u) => u, o => panic!("{o:?}") };
                let j = match jit.call(fid, vec![Value::U64(a), Value::U64(b)], &mut caps).expect("jit") { Value::U64(u) => u, o => panic!("{o:?}") };
                assert_eq!(v, j, "{name}(0x{a:016x}, 0x{b:016x}): vm=0x{v:016x} jit=0x{j:016x}");
            }
        }
    }

    // Native + Wasm32 bit-exact verification via C harness / Node WebAssembly.
    let dir = temp_dir("v01_float_edges");
    let native_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let native_ir = emit_module(&m, &native_opts).expect("emit native IR");
    let mut c_src = String::from("#include <stdint.h>\n#include <stdio.h>\n");
    for (n, _) in f32_unops { c_src.push_str(&format!("extern uint32_t {n}(uint32_t);\n")); }
    for (n, _) in f64_unops { c_src.push_str(&format!("extern uint64_t {n}(uint64_t);\n")); }
    for (n, _) in f32_binops { c_src.push_str(&format!("extern uint32_t {n}(uint32_t, uint32_t);\n")); }
    for (n, _) in f64_binops { c_src.push_str(&format!("extern uint64_t {n}(uint64_t, uint64_t);\n")); }
    c_src.push_str("int main(void) {\n");
    let mut expected_lines = Vec::new();
    for (n, _) in f32_unops {
        let fid = m.func_by_name(n).expect("fn").id;
        for &x in f32_vals {
            let v = match vm.call(fid, vec![Value::U32(x)], &mut caps, None).expect("vm") { Value::U32(u) => u, o => panic!("{o:?}") };
            expected_lines.push(format!("{n}:0x{v:08x}"));
            c_src.push_str(&format!("  printf(\"{n}:0x%08x\\n\", {n}({x}u));\n"));
        }
    }
    for (n, _) in f64_unops {
        let fid = m.func_by_name(n).expect("fn").id;
        for &x in f64_vals {
            let v = match vm.call(fid, vec![Value::U64(x)], &mut caps, None).expect("vm") { Value::U64(u) => u, o => panic!("{o:?}") };
            expected_lines.push(format!("{n}:0x{v:016x}"));
            c_src.push_str(&format!("  printf(\"{n}:0x%016llx\\n\", (unsigned long long){n}({x}ULL));\n"));
        }
    }
    for (n, _) in f32_binops {
        let fid = m.func_by_name(n).expect("fn").id;
        for &a in f32_vals {
            for &b in &[0.0f32.to_bits(), (-0.0f32).to_bits(), (-1.0f32).to_bits(), 0x7fc0_1234u32, 0xffc0_5678u32] {
                let v = match vm.call(fid, vec![Value::U32(a), Value::U32(b)], &mut caps, None).expect("vm") { Value::U32(u) => u, o => panic!("{o:?}") };
                expected_lines.push(format!("{n}:0x{v:08x}"));
                c_src.push_str(&format!("  printf(\"{n}:0x%08x\\n\", {n}({a}u, {b}u));\n"));
            }
        }
    }
    for (n, _) in f64_binops {
        let fid = m.func_by_name(n).expect("fn").id;
        for &a in f64_vals {
            for &b in &[0.0f64.to_bits(), (-0.0f64).to_bits(), (-1.0f64).to_bits(), 0x7ff8_1234_5678_9abcu64, 0xfff8_0001_0000_0001u64] {
                let v = match vm.call(fid, vec![Value::U64(a), Value::U64(b)], &mut caps, None).expect("vm") { Value::U64(u) => u, o => panic!("{o:?}") };
                expected_lines.push(format!("{n}:0x{v:016x}"));
                c_src.push_str(&format!("  printf(\"{n}:0x%016llx\\n\", (unsigned long long){n}({a}ULL, {b}ULL));\n"));
            }
        }
    }
    c_src.push_str("  return 0;\n}\n");
    let bin = dir.join("edges_native");
    compile_native(&native_ir.llvm_ir, &bin, &native_opts, Some(&c_src)).expect("compile native edges");
    let nout = Command::new(&bin).output().expect("run edges_native");
    assert!(nout.status.success());
    let nlines: Vec<String> = String::from_utf8_lossy(&nout.stdout).lines().map(str::to_owned).collect();
    assert_eq!(nlines.len(), expected_lines.len());
    for (i, (got, want)) in nlines.iter().zip(&expected_lines).enumerate() {
        assert_eq!(got, want, "native mismatch at line {i}");
    }

    let wasm_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        wasm_exports: m.functions.iter().map(|f| f.name.clone()).collect(),
        ..CodegenOptions::default()
    };
    let wasm_ir = emit_module(&m, &wasm_opts).expect("emit wasm IR");
    let wasm_path = dir.join("edges.wasm");
    compile_wasm(&wasm_ir.llvm_ir, &wasm_path, &wasm_opts).expect("compile wasm");
    let mut js = String::from(
        "import fs from 'node:fs';\n\
         const bytes = fs.readFileSync(process.argv[2]);\n\
         const { instance } = await WebAssembly.instantiate(bytes, {});\n\
         const e = instance.exports;\n\
         const h32 = (x) => '0x' + (x >>> 0).toString(16).padStart(8, '0');\n\
         const h64 = (x) => '0x' + BigInt.asUintN(64, x).toString(16).padStart(16, '0');\n",
    );
    for (n, _) in f32_unops {
        for &x in f32_vals { js.push_str(&format!("console.log('{n}:' + h32(e.{n}({x})));\n")); }
    }
    for (n, _) in f64_unops {
        for &x in f64_vals { js.push_str(&format!("console.log('{n}:' + h64(e.{n}({x}n)));\n")); }
    }
    for (n, _) in f32_binops {
        for &a in f32_vals {
            for &b in &[0.0f32.to_bits(), (-0.0f32).to_bits(), (-1.0f32).to_bits(), 0x7fc0_1234u32, 0xffc0_5678u32] {
                js.push_str(&format!("console.log('{n}:' + h32(e.{n}({a}, {b})));\n"));
            }
        }
    }
    for (n, _) in f64_binops {
        for &a in f64_vals {
            for &b in &[0.0f64.to_bits(), (-0.0f64).to_bits(), (-1.0f64).to_bits(), 0x7ff8_1234_5678_9abcu64, 0xfff8_0001_0000_0001u64] {
                js.push_str(&format!("console.log('{n}:' + h64(e.{n}({a}n, {b}n)));\n"));
            }
        }
    }
    let js_path = dir.join("run.mjs");
    fs::write(&js_path, js).expect("write js");
    let wout = Command::new("node").arg(&js_path).arg(&wasm_path).output().expect("run wasm edges");
    assert!(wout.status.success(), "wasm js failed: {}", String::from_utf8_lossy(&wout.stderr));
    let wlines: Vec<String> = String::from_utf8_lossy(&wout.stdout).lines().map(str::to_owned).collect();
    assert_eq!(wlines.len(), expected_lines.len());
    for (i, (got, want)) in wlines.iter().zip(&expected_lines).enumerate() {
        assert_eq!(got, want, "wasm mismatch at line {i}");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn blind_trap_precedence_and_checked_op_traps_match_all_4_backends() {
    // 1. Assign evaluates rvalue before place: arr[oob] = 1 / 0 -> DivideByZero (2).
    run_vm_jit_native_wasm_source(
        "assign_order",
        "pub fn main() {\n    let mut a: [i32; 2] = [1i32, 2i32]\n    let z: i32 = 0i32\n    let i: usize = 9usize\n    a[i] = 1i32 / z\n}\n",
        Some(TrapCode::DivideByZero),
    );
    // 2. BinaryOp evaluates lhs before rhs.
    run_vm_jit_native_wasm_source(
        "binop_lhs_first",
        "pub fn main() {\n    let a: [i32; 2] = [1i32, 2i32]\n    let z: i32 = 0i32\n    let i: usize = 9usize\n    let _ = (1i32 / z) + a[i]\n}\n",
        Some(TrapCode::DivideByZero),
    );
    // `slime-lower` (`expr_ops.rs` + `may_change_place`) evaluates `lhs` (`a[i]`)
    // into a temp before lowering the trapping `rhs` (`1i32 / z`), so strict
    // left-to-right order traps OutOfBounds (3) across all 4 backends.
    run_vm_jit_native_wasm_source(
        "binop_rhs_after_oob",
        "pub fn main() {\n    let a: [i32; 2] = [1i32, 2i32]\n    let z: i32 = 0i32\n    let i: usize = 9usize\n    let _ = a[i] + (1i32 / z)\n}\n",
        Some(TrapCode::OutOfBounds),
    );
    // 3. Checked signed MIN / -1 and MIN % -1 -> IntegerOverflow (1).
    run_vm_jit_native_wasm_source(
        "i32_min_div",
        "pub fn main() {\n    let x: i32 = -2147483648i32\n    let y: i32 = -1i32\n    let _ = x / y\n}\n",
        Some(TrapCode::IntegerOverflow),
    );
    run_vm_jit_native_wasm_source(
        "i64_min_rem",
        "pub fn main() {\n    let x: i64 = -9223372036854775807i64 - 1i64\n    let y: i64 = -1i64\n    let _ = x % y\n}\n",
        Some(TrapCode::IntegerOverflow),
    );
    // 4. Checked shift >= bit width -> IntegerOverflow (1).
    run_vm_jit_native_wasm_source(
        "u32_shl_32",
        "pub fn main() {\n    let x: u32 = 1u32\n    let s: u32 = 32u32\n    let _ = x << s\n}\n",
        Some(TrapCode::IntegerOverflow),
    );
    // 5. Checked float->u32 enforces domain [0, 2^32) before truncation: both -1.0 and -0.9 trap IntegerOverflow (1).
    run_vm_jit_native_wasm_source(
        "f64_to_u32_neg1",
        "pub fn main() {\n    let x: f64 = -1.0f64\n    let _ = x.to_u32()\n}\n",
        Some(TrapCode::IntegerOverflow),
    );
    run_vm_jit_native_wasm_source(
        "f64_to_u32_neg_frac",
        "pub fn main() {\n    let x: f64 = -0.9f64\n    let _ = x.to_u32()\n}\n",
        Some(TrapCode::IntegerOverflow),
    );
    // 6. Saturating mul (Complex op) clamps without trapping.
    run_vm_jit_native_wasm_source(
        "sat_mul_bounds",
        "pub fn main() -> i32 {\n    let a: i32 = 100000i32\n    let b: i32 = 100000i32\n    assert a.saturating_mul(b) == 2147483647i32\n    let c: i32 = -100000i32\n    assert c.saturating_mul(b) == -2147483648i32\n    let d: u32 = 4000000000u32\n    assert d.saturating_mul(2u32) == 4294967295u32\n    0i32\n}\n",
        None,
    );
    // 7. Removed handle lookup yields None and aliased pair_mut traps AliasedPairMut (9) across all 4 backends.
    run_vm_jit_native_wasm_source(
        "table_stale_handle_none",
        "pub fn main() -> i32 {\n    let mut t: table<i32> = table.new()\n    let h = t.insert(7i32)\n    let _ = t.remove(h)\n    match t.get(h) {\n        None => 0i32,\n        Some(_) => { assert false; 1i32 },\n    }\n}\n",
        None,
    );
    run_vm_jit_native_wasm_source(
        "table_aliased_pair_mut",
        "pub fn main() {\n    let mut t: table<i32> = table.new()\n    let h = t.insert(7i32)\n    t.pair_mut(h, h, |mut a, mut b| { a = b })\n}\n",
        Some(TrapCode::AliasedPairMut),
    );
}

#[test]
fn blind_net_wait_wasm_marked_partial_not_silently_supported() {
    let spec = slime_mir::ops::table::intrinsic_spec(&slime_mir::MirIntrinsic::NetWait {
        elem_ty: Type::I32,
    });
    match spec.backends.get(slime_mir::BackendKind::LlvmWasm32) {
        slime_mir::ops::table::BackendSupport::Partial(note) => {
            assert!(note.contains("unreachable") && note.contains("MissingCapability"));
        }
        other => panic!("expected documented Partial status for NetWait on LlvmWasm32, got {other:?}"),
    }
}

#[test]
fn blind_multicolumn_table_get_mut_rejected_with_e0426_at_check_and_emit() {
    let s = Span::synthetic();
    let mut m = Module::new("v01_tbl_get_mut");
    let sid = m.add_struct(slime_mir::StructDef {
        id: slime_mir::StructId(0),
        name: "Row".into(),
        fields: vec![
            slime_mir::FieldDef { name: "a".into(), ty: Type::I32, span: s, default_value: None },
            slime_mir::FieldDef { name: "b".into(), ty: Type::I32, span: s, default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: s,
    });
    let elem = m.add_table_type("Row", Type::Struct(sid));
    let tid = m.add_table("rows", elem);
    let mut f = mk_fn(
        0,
        "main",
        vec![
            local(0, Type::Unit, "ret"),
            local(1, Type::Table(elem), "tbl"),
            local(2, Type::Handle(tid), "h"),
            local(3, Type::Ref { mutable: true, inner: Box::new(Type::Struct(sid)) }, "r"),
        ],
        0,
        Type::Unit,
        vec![
            Statement::Assign {
                place: Place::local(LocalId(1)),
                rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(1)) },
                span: s,
            },
            Statement::Assign {
                place: Place::local(LocalId(2)),
                rvalue: Rvalue::TableInsert {
                    table: Place::local(LocalId(1)),
                    value: Operand::Const(ConstValue::Unit),
                },
                span: s,
            },
            Statement::Assign {
                place: Place::local(LocalId(3)),
                rvalue: Rvalue::TableGetMut {
                    table: Place::local(LocalId(1)),
                    handle: Operand::Copy(Place::local(LocalId(2))),
                },
                span: s,
            },
        ],
        Operand::Const(ConstValue::Unit),
    );
    f.locals[0].mutable = true;
    m.functions.push(f);
    m.entry_points.push(FuncId(0));

    for backend in [slime_mir::BackendKind::LlvmNative, slime_mir::BackendKind::LlvmWasm32] {
        let errs = slime_mir::ops::check_module_backend_ops(&m, backend)
            .expect_err("LLVM check must reject multi-column TableGetMut");
        assert!(
            errs.iter().any(|d| d.code == "E0426" && d.message.contains("TableGetMut")),
            "expected E0426 for {backend:?}, got {errs:?}"
        );
    }
    let emit_err = emit_module(
        &m,
        &CodegenOptions { target: Target::Native, ..CodegenOptions::default() },
    )
    .expect_err("LLVM emit_module must reject multi-column TableGetMut");
    assert!(
        emit_err.message.contains("E0426"),
        "expected E0426 in emit_module error, got: {}",
        emit_err.message
    );
}
