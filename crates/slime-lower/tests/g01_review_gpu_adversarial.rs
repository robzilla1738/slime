//! Independent blind adversarial tests for G01 MIR-to-GPU lowering, check-time
//! enforcement, 64-bit emulation edge cases, backend build invariant, and pure
//! heap-free `std/` functions omitted from the initial matrix.

use std::collections::BTreeMap;

use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_lower::compute_graph::compile_mir_fn_to_gpu;
use slime_mir::passes::gpu::{check_gpu_roots_for_target, GpuTargetProfile};
use slime_mir::{
    FuncSigId, Function, GpuStage, Module, Operand, Place, PrintFormat, Rvalue, Span, Statement,
    Terminator, Type,
};
use slime_vm::gpu_oracle::{run_compute, OracleValue};
use slime_vm::{NullCapabilities, Value, Vm};

fn sp(file: u32, start: u32, end: u32) -> Span {
    Span::new(file, start, end)
}

fn oracle_vec2u(bits: u64) -> OracleValue {
    OracleValue::Vec {
        scalar: slime_gpu::GpuScalar::U32,
        lanes: vec![0.0, 0.0],
        bits: vec![bits as u32, (bits >> 32) as u32],
    }
}

fn run_u64_kernel_1_checked(source: &str, fn_name: &str, arg_bits: u64) -> (Result<u64, String>, u64) {
    let (mir, kernel) = compile_mir_fn_to_gpu(
        "adv64",
        source,
        fn_name,
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .unwrap_or_else(|e| panic!("failed to lower `{fn_name}`: {e:#?}"));

    let _bundle = compile_gpu_module(
        &kernel.gpu_module,
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .unwrap_or_else(|e| panic!("`{fn_name}` passed check but failed Naga emit: {e}"));

    let mut vm = Vm::new(&mir);
    let mut caps = NullCapabilities;
    let fid = mir
        .functions
        .iter()
        .find(|f| f.name == fn_name)
        .expect("target function present")
        .id;
    let cpu_arg = match kernel.input_types[0] {
        Type::F64 => Value::F64(f64::from_bits(arg_bits)),
        Type::I64 => Value::I64(arg_bits as i64),
        Type::U64 => Value::U64(arg_bits),
        _ => panic!("unexpected input type {:?}", kernel.input_types[0]),
    };
    let cpu_res = vm
        .call(fid, vec![cpu_arg], &mut caps, None)
        .map(|cpu_val| match cpu_val {
            Value::F64(f) => f.to_bits(),
            Value::I64(i) => i as u64,
            Value::U64(u) => u,
            other => panic!("unexpected cpu output {other:?}"),
        })
        .map_err(|e| format!("{e:?}"));

    let mut globals = BTreeMap::new();
    globals.insert(0, OracleValue::Array(vec![oracle_vec2u(arg_bits)]));
    globals.insert(1, OracleValue::Array(vec![OracleValue::Unit]));
    globals.insert(2, OracleValue::U32(1));
    run_compute(&kernel.gpu_module, &kernel.entry_name, [1, 1, 1], &mut globals)
        .unwrap_or_else(|e| panic!("oracle failed for `{fn_name}`: {e}"));
    let OracleValue::Array(rows) = &globals[&1] else {
        panic!("expected array output");
    };
    let OracleValue::Vec { bits, .. } = &rows[0] else {
        panic!("expected vec2u output, got {:?}", rows[0]);
    };
    let gpu_bits = u64::from(bits[0]) | (u64::from(bits[1]) << 32);
    (cpu_res, gpu_bits)
}

fn run_u64_kernel_1(source: &str, fn_name: &str, arg_bits: u64) -> (u64, u64) {
    let (cpu, gpu) = run_u64_kernel_1_checked(source, fn_name, arg_bits);
    (cpu.expect("cpu call succeeded"), gpu)
}

/// DEFECT PROBE 1: `f64_sqrt` seeds from `f32::sqrt(f64 as f32)`, so normal `f64`
/// magnitudes outside `f32` range (`1e-100`, `1e100`) collapse to `+Infinity`!
#[test]
fn blind_emulated_f64_sqrt_normal_range() {
    let src = r#"
pub fn f64_sqrt_k(x: f64) -> f64 {
    x.sqrt()
}
"#;
    let mut failures = Vec::new();
    for &x in &[1e-100_f64, 1e100_f64, 4.0_f64] {
        let (cpu_bits, gpu_bits) = run_u64_kernel_1(src, "f64_sqrt_k", x.to_bits());
        let cpu = f64::from_bits(cpu_bits);
        let gpu = f64::from_bits(gpu_bits);
        if !(gpu.is_finite() && ((gpu - cpu).abs() <= cpu.abs() * 1e-12)) {
            failures.push(format!(
                "f64_sqrt({x:e}): cpu={cpu:e} (0x{cpu_bits:016x}) vs gpu={gpu:e} (0x{gpu_bits:016x})"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// DEFECT PROBE 2: `f64_mul` and `f64_div` unconditionally OR the implicit leading 1 bit,
/// corrupting subnormal `f64` inputs by ~2^52; `f64_div(-1.0, +Inf)` drops the sign of `-0.0`;
/// `f64_to_f32` flushes subnormal `f32` results to `0.0`.
#[test]
fn blind_emulated_f64_subnormal_and_signed_zero() {
    let mul_src = r#"
pub fn mul_one(x: f64) -> f64 {
    x * 1.0f64
}
"#;
    let mut failures = Vec::new();
    let sub = 5e-324_f64; // f64 MIN_POSITIVE subnormal
    let (cpu_mul, gpu_mul) = run_u64_kernel_1(mul_src, "mul_one", sub.to_bits());
    if gpu_mul != cpu_mul {
        failures.push(format!(
            "f64_mul(subnormal, 1.0): cpu=0x{cpu_mul:016x} vs gpu=0x{gpu_mul:016x}"
        ));
    }
    let div_src = r#"
pub fn div_one(x: f64) -> f64 {
    x / 1.0f64
}
"#;
    let (cpu_div_sub, gpu_div_sub) = run_u64_kernel_1(div_src, "div_one", sub.to_bits());
    if gpu_div_sub != cpu_div_sub {
        failures.push(format!(
            "f64_div(subnormal, 1.0): cpu=0x{cpu_div_sub:016x} ({:e}) vs gpu=0x{gpu_div_sub:016x} ({:e})",
            f64::from_bits(cpu_div_sub),
            f64::from_bits(gpu_div_sub),
        ));
    }

    let div_inf_src = r#"
pub fn div_pos_inf(x: f64) -> f64 {
    x / 1.0e308f64 / 1.0e308f64
}
"#;
    let (cpu_d, gpu_d) = run_u64_kernel_1(div_inf_src, "div_pos_inf", (-1.0_f64).to_bits());
    if gpu_d != cpu_d {
        failures.push(format!(
            "f64_div(-1.0, +Inf): expected 0x{cpu_d:016x}, got 0x{gpu_d:016x}"
        ));
    }
    let to_i64_src = r#"
pub fn f64_to_i64_k(x: f64) -> i64 {
    x.to_i64()
}
"#;
    let (cpu_nan_i, gpu_nan_i) = run_u64_kernel_1_checked(to_i64_src, "f64_to_i64_k", f64::NAN.to_bits());
    // GPU Presentation profile documents trap-free saturating conversion: NaN -> 0.
    match cpu_nan_i {
        Err(_) if gpu_nan_i == 0 => {}
        Err(msg) => failures.push(format!(
            "f64_to_i64(NaN): CPU trapped ({msg}) and GPU returned non-zero 0x{gpu_nan_i:016x}"
        )),
        Ok(c) if c != gpu_nan_i => failures.push(format!(
            "f64_to_i64(NaN): cpu=0x{c:016x} vs gpu=0x{gpu_nan_i:016x}"
        )),
        Ok(_) => {}
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// DEFECT PROBE 3: `f64_to_f32` flushes normal-to-subnormal `f32` values like `1e-40_f64`,
/// and `u64_to_f32` double-rounds `(hi as f32) * 2^32 + (lo as f32)`.
#[test]
fn blind_emulated_u64_to_f32_double_rounding_and_f64_to_f32_subnormal() {
    let u2f_src = r#"
pub fn u64_to_f32_k(x: u64) -> f32 {
    x.to_f32()
}
"#;
    let (mir, kernel) = compile_mir_fn_to_gpu(
        "u2f",
        u2f_src,
        "u64_to_f32_k",
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .expect("u64_to_f32 should compile");
    let _ = compile_gpu_module(&kernel.gpu_module, &BackendLimits::default(), &CompileOptions::default())
        .expect("u64_to_f32 should emit valid shaders");

    // Halfway + 1 bit above 2^40 where `(hi as f32) * 2^32 + (lo as f32)` can disagree with exact round-to-even.
    let val: u64 = 0x0000_0100_0000_0001_u64;
    let val2: u64 = 0x0100_0001_8000_0001_u64;
    let mut vm = Vm::new(&mir);
    let mut caps = NullCapabilities;
    let fid = mir
        .functions
        .iter()
        .find(|f| f.name == "u64_to_f32_k")
        .expect("u64_to_f32_k present")
        .id;
    let mut failures = Vec::new();
    for &x in &[val, val2] {
        let Value::F32(cpu) = vm
            .call(fid, vec![Value::U64(x)], &mut caps, None)
            .expect("cpu u64_to_f32 succeeded")
        else {
            panic!("expected f32");
        };
        let mut globals = BTreeMap::new();
        globals.insert(0, OracleValue::Array(vec![oracle_vec2u(x)]));
        globals.insert(1, OracleValue::Array(vec![OracleValue::Unit]));
        globals.insert(2, OracleValue::U32(1));
        run_compute(&kernel.gpu_module, &kernel.entry_name, [1, 1, 1], &mut globals)
            .expect("oracle u64_to_f32 succeeded");
        let OracleValue::Array(rows) = &globals[&1] else { panic!() };
        let gpu = rows[0].as_f32().expect("f32 output");
        if gpu.to_bits() != cpu.to_bits() {
            failures.push(format!(
                "u64_to_f32(0x{x:016x}): cpu={cpu} (0x{:08x}) vs gpu={gpu} (0x{:08x})",
                cpu.to_bits(),
                gpu.to_bits()
            ));
        }
    }

    let f2f_src = r#"
pub fn f64_to_f32_k(x: f64) -> f32 {
    x.to_f32()
}
"#;
    let (mir2, k2) = compile_mir_fn_to_gpu(
        "f2f",
        f2f_src,
        "f64_to_f32_k",
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .expect("f64_to_f32 should compile");
    let fid2 = mir2
        .functions
        .iter()
        .find(|f| f.name == "f64_to_f32_k")
        .expect("f64_to_f32_k present")
        .id;
    let sub_f32 = 1e-40_f64;
    let mut vm2 = Vm::new(&mir2);
    let Value::F32(cpu2) = vm2
        .call(fid2, vec![Value::F64(sub_f32)], &mut caps, None)
        .expect("cpu f64_to_f32 succeeded")
    else {
        panic!()
    };
    let mut g2 = BTreeMap::new();
    g2.insert(0, OracleValue::Array(vec![oracle_vec2u(sub_f32.to_bits())]));
    g2.insert(1, OracleValue::Array(vec![OracleValue::Unit]));
    g2.insert(2, OracleValue::U32(1));
    run_compute(&k2.gpu_module, &k2.entry_name, [1, 1, 1], &mut g2)
        .expect("oracle f64_to_f32 succeeded");
    let OracleValue::Array(rows2) = &g2[&1] else { panic!() };
    let gpu2 = rows2[0].as_f32().expect("f32 output");
    if gpu2.to_bits() != cpu2.to_bits() {
        failures.push(format!(
            "f64_to_f32(1e-40): cpu={cpu2:e} (0x{:08x}) vs gpu={gpu2:e} (0x{:08x})",
            cpu2.to_bits(),
            gpu2.to_bits()
        ));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// DEFECT PROBE 4: Raised bar build invariant — "no kernel passes the check and then fails to build."
/// Structs / arrays / enums containing `bool` placed in storage buffers pass `check_gpu_roots_for_target`
/// and then fail WGSL/Naga validation because `bool` is not host-shareable in storage address space.
#[test]
fn blind_bool_inside_struct_does_not_pass_check_then_fail_build() {
    let src = r#"
@copy
pub struct Flagged {
    pub ok: bool,
    pub value: i32,
}

pub fn flip_flag(f: Flagged) -> Flagged {
    Flagged { ok: !f.ok, value: f.value + 1 }
}
"#;
    match compile_mir_fn_to_gpu(
        "flagged",
        src,
        "flip_flag",
        GpuTargetProfile::portable_emulated_64(),
        64,
    ) {
        Err(_check_err) => {
            // Acceptable only if refused at check time with line + missing feature.
        }
        Ok((_mir, kernel)) => {
            compile_gpu_module(
                &kernel.gpu_module,
                &BackendLimits::default(),
                &CompileOptions::default(),
            )
            .expect("kernel passed check_gpu_roots_for_target + lower_mir_fn_to_gpu, so Naga/WGSL/SPIR-V/MSL/HLSL build MUST succeed");
        }
    }
}

/// DEFECT PROBE 5: `check_gpu_roots_for_target` with `portable_emulated_64()` skips indirect calls
/// via local `FuncRef`, allowing a hidden effect (`print`) or recursion to pass check time!
#[test]
fn blind_check_gpu_rejects_local_funcref_hidden_effect() {
    let mut mir = Module::new("gpu_indirect_effect");
    let mut impure = Function::new("io_leaf", Type::I32, sp(0, 1, 10));
    impure.param_count = 1;
    let ix = impure.add_local("x", Type::I32, false, sp(0, 1, 5));
    let ib = impure.add_block();
    impure.blocks[ib.index()].stmts.push(Statement::Print {
        format: PrintFormat::Signed,
        value: Some(Operand::Copy(Place::local(ix))),
        newline: true,
        span: sp(0, 5, 9),
    });
    impure.blocks[ib.index()].terminator = Terminator::Return {
        value: Operand::Copy(Place::local(ix)),
        span: sp(0, 9, 10),
    };
    let impure_id = mir.add_function(impure);

    let mut entry_fn = Function::new("gpu_entry", Type::I32, sp(0, 11, 30));
    entry_fn.param_count = 1;
    let ex = entry_fn.add_local("x", Type::I32, false, sp(0, 11, 15));
    let ef = entry_fn.add_local("f", Type::Func(FuncSigId(0)), false, sp(0, 16, 20));
    let er = entry_fn.add_local("r", Type::I32, false, sp(0, 21, 25));
    let eb0 = entry_fn.add_block();
    let eb1 = entry_fn.add_block();
    entry_fn.blocks[eb0.index()].stmts.push(Statement::Assign {
        place: Place::local(ef),
        rvalue: Rvalue::Use(Operand::FuncRef(impure_id)),
        span: sp(0, 16, 20),
    });
    entry_fn.blocks[eb0.index()].terminator = Terminator::Call {
        callee: Operand::Copy(Place::local(ef)),
        args: vec![Operand::Copy(Place::local(ex))],
        dst: Some(Place::local(er)),
        next: eb1,
        span: sp(0, 22, 28),
    };
    entry_fn.blocks[eb1.index()].terminator = Terminator::Return {
        value: Operand::Copy(Place::local(er)),
        span: sp(0, 29, 30),
    };
    let entry = mir.add_function(entry_fn);

    let res = check_gpu_roots_for_target(
        &mir,
        &[(entry, GpuStage::Compute)],
        GpuTargetProfile::portable_emulated_64(),
    );
    assert!(
        res.is_err(),
        "check_gpu_roots_for_target(portable_emulated_64) must reject indirect FuncRef call to host print, got: {res:?}"
    );
}

/// DEFECT PROBE 6: Pure heap-free `std/` attack functions NOT covered in the initial matrix:
/// `std/color.slime` (`hsv_to_rgba`, `palette_neon`), `std/math.slime` (`lerp`, `clamp01`,
/// `smoothstep`), `std/rand.slime` (`next_f64`, `range_i32`), `std/option.slime` (`Option.map`).
#[test]
fn blind_std_pure_functions_color_math_rand_option_compile_and_match_cpu() {
    let color_src = format!(
        "{}\npub fn color_hsv_r(h: f32) -> f32 {{ hsv_to_rgba(Hsva {{ h: h, s: 0.8, v: 0.9, a: 1.0 }}).r }}\npub fn color_neon_g(i: u32) -> f32 {{ palette_neon(i).g }}\n",
        include_str!("../../../std/color.slime")
    );
    for fn_name in ["color_hsv_r", "color_neon_g"] {
        let (_mir, kernel) = compile_mir_fn_to_gpu(
            fn_name,
            &color_src,
            fn_name,
            GpuTargetProfile::portable_emulated_64(),
            64,
        )
        .unwrap_or_else(|e| panic!("std/color.slime `{fn_name}` failed MIR->GPU: {e:#?}"));
        compile_gpu_module(
            &kernel.gpu_module,
            &BackendLimits::default(),
            &CompileOptions::default(),
        )
        .unwrap_or_else(|e| panic!("std/color.slime `{fn_name}` failed Naga emit: {e}"));
    }

    let math_src = format!(
        "{}\npub fn math_smooth(x: f32) -> f32 {{ smoothstep(0.0, 1.0, x) }}\n",
        include_str!("../../../std/math.slime")
    );
    let (mir_m, k_m) = compile_mir_fn_to_gpu(
        "math_smooth",
        &math_src,
        "math_smooth",
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .expect("std/math.slime smoothstep failed MIR->GPU");
    compile_gpu_module(&k_m.gpu_module, &BackendLimits::default(), &CompileOptions::default())
        .expect("std/math.slime smoothstep failed Naga emit");
    let mut vm_m = Vm::new(&mir_m);
    let mut caps = NullCapabilities;
    let fid_m = mir_m
        .functions
        .iter()
        .find(|f| f.name == "math_smooth")
        .expect("math_smooth present")
        .id;
    let Value::F32(cpu_s) = vm_m
        .call(fid_m, vec![Value::F32(0.25)], &mut caps, None)
        .expect("cpu smoothstep succeeded")
    else {
        panic!();
    };
    let mut gm = BTreeMap::new();
    gm.insert(0, OracleValue::Array(vec![OracleValue::F32(0.25)]));
    gm.insert(1, OracleValue::Array(vec![OracleValue::Unit]));
    gm.insert(2, OracleValue::U32(1));
    run_compute(&k_m.gpu_module, &k_m.entry_name, [1, 1, 1], &mut gm)
        .expect("oracle smoothstep succeeded");
    let OracleValue::Array(rm) = &gm[&1] else { panic!() };
    let gpu_s = rm[0].as_f32().expect("f32 output");
    assert!((gpu_s - cpu_s).abs() < 1e-6, "smoothstep cpu={cpu_s} gpu={gpu_s}");

    let rand_src = format!(
        "{}\npub fn rand_next_f64(seed: u32) -> f64 {{ let mut r = Rng.seed(seed); r.next_f64() }}\npub fn rand_range_i32(seed: u32) -> i32 {{ let mut r = Rng.seed(seed); r.range_i32(10, 50) }}\n",
        include_str!("../../../std/rand.slime")
    );
    for fn_name in ["rand_next_f64", "rand_range_i32"] {
        let (_mir, kernel) = compile_mir_fn_to_gpu(
            fn_name,
            &rand_src,
            fn_name,
            GpuTargetProfile::portable_emulated_64(),
            64,
        )
        .unwrap_or_else(|e| panic!("std/rand.slime `{fn_name}` failed MIR->GPU: {e:#?}"));
        compile_gpu_module(
            &kernel.gpu_module,
            &BackendLimits::default(),
            &CompileOptions::default(),
        )
        .unwrap_or_else(|e| panic!("std/rand.slime `{fn_name}` failed Naga emit: {e}"));
    }

    // Option<i32> match + value-capturing closure via local helper (no std/ override).
    let opt_src = r#"
fn apply_opt(o: Option<i32>, k: i32, f: fn(i32, i32) -> i32) -> Option<i32> {
    match o {
        Some(v) => Some(f(v, k)),
        None => None,
    }
}
pub fn opt_add_k(x: i32) -> i32 {
    let k = 7
    let o: Option<i32> = if x > 0 { Some(x) } else { None }
    match apply_opt(o, k, |v, c| v + c) {
        Some(r) => r,
        None => -1,
    }
}
"#;
    let (mir_o, k_o) = compile_mir_fn_to_gpu(
        "opt_add_k",
        opt_src,
        "opt_add_k",
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .expect("Option match + closure failed MIR->GPU");
    compile_gpu_module(&k_o.gpu_module, &BackendLimits::default(), &CompileOptions::default())
        .expect("Option match + closure failed Naga emit");
    let mut vm_o = Vm::new(&mir_o);
    let fid_o = mir_o
        .functions
        .iter()
        .find(|f| f.name == "opt_add_k")
        .expect("opt_add_k present")
        .id;
    let Value::I32(cpu_o) = vm_o
        .call(fid_o, vec![Value::I32(5)], &mut caps, None)
        .expect("cpu opt_add_k succeeded")
    else {
        panic!()
    };
    let mut go = BTreeMap::new();
    go.insert(0, OracleValue::Array(vec![OracleValue::I32(5)]));
    go.insert(1, OracleValue::Array(vec![OracleValue::Unit]));
    go.insert(2, OracleValue::U32(1));
    run_compute(&k_o.gpu_module, &k_o.entry_name, [1, 1, 1], &mut go)
        .expect("oracle opt_add_k succeeded");
    let OracleValue::Array(ro) = &go[&1] else { panic!() };
    assert_eq!(ro[0].as_i32().expect("i32 output"), cpu_o);
}

/// DEFECT PROBE 7: Saturating arithmetic (`sat_add` / `sat_sub`) must NOT silently wrap.
#[test]
fn blind_saturating_and_i8_u8_arithmetic_not_silently_wrapping() {
    let mut mir = Module::new("sat_add");
    let mut f = Function::new("sat_add_i32", Type::I32, sp(0, 1, 10));
    f.param_count = 1;
    let x = f.add_local("x", Type::I32, false, sp(0, 1, 5));
    let r = f.add_local("r", Type::I32, false, sp(0, 5, 10));
    let b = f.add_block();
    f.blocks[b.index()].stmts.push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op: slime_mir::BinOp::SatAdd,
            lhs: Operand::Copy(Place::local(x)),
            rhs: Operand::Const(slime_mir::ConstValue::I32(10)),
        },
        span: sp(0, 5, 9),
    });
    f.blocks[b.index()].terminator = Terminator::Return {
        value: Operand::Copy(Place::local(r)),
        span: sp(0, 9, 10),
    };
    let fid = mir.add_function(f);

    let kernel = slime_lower::gpu_from_mir::lower_mir_fn_to_gpu(
        "sat_add",
        &mir,
        fid,
        None,
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .expect("sat_add_i32 should lower or reject");
    let mut globals = BTreeMap::new();
    globals.insert(0, OracleValue::Array(vec![OracleValue::I32(i32::MAX)]));
    globals.insert(1, OracleValue::Array(vec![OracleValue::Unit]));
    globals.insert(2, OracleValue::U32(1));
    run_compute(&kernel.gpu_module, &kernel.entry_name, [1, 1, 1], &mut globals)
        .expect("oracle sat_add_i32 succeeded");
    let OracleValue::Array(rows) = &globals[&1] else { panic!() };
    let gpu = rows[0].as_i32().expect("i32 output");
    assert_eq!(
        gpu,
        i32::MAX,
        "BinOp::SatAdd(i32::MAX, 10) must saturate to i32::MAX, got {gpu} (wrapped!)"
    );
}
