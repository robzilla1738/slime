//! End-to-end verification tests for `check_gpu_for_target` wiring across
//! `slime-mir` (`check_gpu_for_target`, `verify_all_for_gpu_target`) and
//! `slime-lower` (`verify_mir_for_gpu_target`, `check_gpu_mir_for_target`,
//! `compile_pipeline_from_source_for_target`, `lower_mir_fn_to_gpu`), plus
//! regression controls for `mut self` writeback, `unsized_slice` check-time
//! refusal, local `FuncRef` recursion/hidden effects, and >64-block WGSL emission.

use std::collections::BTreeMap;

use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_lower::{
    check_gpu_mir_for_target, compile_mir_fn_to_gpu, compile_pipeline_from_source_for_target,
    compile_to_mir, verify_mir_for_gpu_target, PipelineLowerError,
};
use slime_mir::{
    check_gpu, check_gpu_for_target, verify_all_for_gpu_target, FuncSigId, Function, GlobalDef,
    GlobalId, GpuStage, Module, Operand, Place, PrintFormat, Rvalue, Span, Statement, Terminator,
    Type,
};
use slime_mir::passes::gpu::GpuTargetProfile;

fn sp(start: u32, end: u32) -> Span {
    Span::new(0, start, end)
}

#[test]
fn check_gpu_for_target_enforces_profile_on_cpu_gpu_and_gpu_functions() {
    // 1. `@cpu_gpu` f64 function: recorded in `mir.cpu_gpu_fns`, rejected by legacy_strict,
    //    accepted by portable_emulated_64 (and metal_apple via emulated f64).
    let src = r#"
@cpu_gpu
fn add_f64(x: f64) -> f64 {
    x + 1.5
}
"#;
    let mut mir = compile_to_mir("cpu_gpu_f64", src).expect("compiles to mir");
    assert_eq!(mir.cpu_gpu_fns.len(), 1, "expected @cpu_gpu fn recorded in mir.cpu_gpu_fns");

    let errs = check_gpu_mir_for_target(&mir, GpuTargetProfile::legacy_strict())
        .expect_err("legacy_strict must reject @cpu_gpu f64");
    assert!(
        errs.iter()
            .any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E_GPU_ILLEGAL_TYPE")
                && d.notes.iter().any(|n| n == "missing_feature=native_f64")),
        "expected E_GPU_ILLEGAL_TYPE + native_f64, got: {errs:?}"
    );

    check_gpu_mir_for_target(&mir, GpuTargetProfile::portable_emulated_64())
        .expect("portable_emulated_64 accepts @cpu_gpu f64");
    check_gpu_mir_for_target(&mir, GpuTargetProfile::metal_apple())
        .expect("metal_apple accepts @cpu_gpu f64 via emulation");

    // `verify_mir_for_gpu_target` and `verify_all_for_gpu_target` both enforce `profile`.
    let v_err = verify_mir_for_gpu_target(&mut mir.clone(), GpuTargetProfile::legacy_strict())
        .expect_err("verify_mir_for_gpu_target(legacy_strict) must reject @cpu_gpu f64");
    assert!(
        v_err.iter().any(|d| d.notes.iter().any(|n| n == "missing_feature=native_f64")),
        "got: {v_err:?}"
    );
    verify_mir_for_gpu_target(&mut mir, GpuTargetProfile::portable_emulated_64())
        .expect("verify_mir_for_gpu_target(portable_emulated_64) accepts @cpu_gpu f64");

    // Legacy `check_gpu` keeps its strict `@gpu`-only contract (does not fail on @cpu_gpu).
    check_gpu(&mir).expect("legacy check_gpu stays scoped to @gpu entries");
}

#[test]
fn check_gpu_for_target_rejects_effects_globals_alloc_slice_and_funcref_recursion() {
    // Host I/O, capability call, global write, unsized slice, and local FuncRef recursion.
    let mut m = Module::new("gpu_neg_controls");
    m.globals.push(GlobalDef {
        id: GlobalId(0),
        name: "g_counter".into(),
        ty: Type::I32,
        is_param: false,
        is_mut: true,
        init: slime_mir::ConstValue::I32(0),
        span: sp(0, 1),
    });

    // (a) WriteGlobal inside @cpu_gpu.
    let mut wg = Function::new("cpu_gpu_write_global", Type::Unit, sp(1, 10));
    let wb = wg.add_block();
    wg.blocks[wb.index()].stmts.push(Statement::WriteGlobal {
        global: GlobalId(0),
        value: Operand::Const(slime_mir::ConstValue::I32(1)),
        span: sp(2, 8),
    });
    wg.blocks[wb.index()].terminator = Terminator::Return {
        value: Operand::Const(slime_mir::ConstValue::Unit),
        span: sp(9, 10),
    };
    let wg_id = m.add_function(wg);
    m.cpu_gpu_fns.insert(wg_id);

    // (b) Capability call inside @gpu.
    let mut cap = Function::new("gpu_cap", Type::Unit, sp(11, 20));
    cap.gpu_stage = Some(GpuStage::Compute);
    let cb = cap.add_block();
    cap.blocks[cb.index()].stmts.push(Statement::CapabilityCall {
        cap: "Fs".into(),
        method: "read".into(),
        args: vec![],
        dst: None,
        span: sp(12, 18),
    });
    cap.blocks[cb.index()].terminator = Terminator::Return {
        value: Operand::Const(slime_mir::ConstValue::Unit),
        span: sp(19, 20),
    };
    let _cap_id = m.add_function(cap);

    // (c) Unsized slice param refused at check time (consistent with lower_mir_fn_to_gpu).
    let mut sl = Function::new("gpu_slice", Type::I32, sp(21, 30));
    sl.gpu_stage = Some(GpuStage::Compute);
    sl.param_count = 1;
    sl.add_local(
        "xs",
        Type::Slice {
            mutable: false,
            elem: Box::new(Type::I32),
        },
        false,
        sp(22, 26),
    );
    let sb = sl.add_block();
    sl.blocks[sb.index()].terminator = Terminator::Return {
        value: Operand::Const(slime_mir::ConstValue::I32(0)),
        span: sp(28, 30),
    };
    let _sl_id = m.add_function(sl);

    // (d) Indirect mutual recursion via local FuncRef.
    let mut rec_a = Function::new("rec_a", Type::I32, sp(31, 40));
    rec_a.gpu_stage = Some(GpuStage::Compute);
    let fa = rec_a.add_local("f", Type::Func(FuncSigId(0)), false, sp(32, 34));
    let ra = rec_a.add_local("r", Type::I32, false, sp(34, 36));
    let ab0 = rec_a.add_block();
    let ab1 = rec_a.add_block();
    let rec_a_id = m.add_function(rec_a);

    let mut rec_b = Function::new("rec_b", Type::I32, sp(41, 50));
    let fb = rec_b.add_local("f", Type::Func(FuncSigId(0)), false, sp(42, 44));
    let rb = rec_b.add_local("r", Type::I32, false, sp(44, 46));
    let bb0 = rec_b.add_block();
    let bb1 = rec_b.add_block();
    rec_b.blocks[bb0.index()].stmts.push(Statement::Assign {
        place: Place::local(fb),
        rvalue: Rvalue::Use(Operand::FuncRef(rec_a_id)),
        span: sp(45, 46),
    });
    rec_b.blocks[bb0.index()].terminator = Terminator::Call {
        callee: Operand::Copy(Place::local(fb)),
        args: vec![],
        dst: Some(Place::local(rb)),
        next: bb1,
        span: sp(46, 48),
    };
    rec_b.blocks[bb1.index()].terminator = Terminator::Return {
        value: Operand::Copy(Place::local(rb)),
        span: sp(49, 50),
    };
    let rec_b_id = m.add_function(rec_b);

    m.functions[rec_a_id.index()].blocks[ab0.index()].stmts.push(Statement::Assign {
        place: Place::local(fa),
        rvalue: Rvalue::Use(Operand::FuncRef(rec_b_id)),
        span: sp(35, 36),
    });
    m.functions[rec_a_id.index()].blocks[ab0.index()].terminator = Terminator::Call {
        callee: Operand::Copy(Place::local(fa)),
        args: vec![],
        dst: Some(Place::local(ra)),
        next: ab1,
        span: sp(36, 38),
    };
    m.functions[rec_a_id.index()].blocks[ab1.index()].terminator = Terminator::Return {
        value: Operand::Copy(Place::local(ra)),
        span: sp(39, 40),
    };

    // (e) Print stored via Rvalue::Aggregate FuncRef inside @gpu.
    let mut leaf_io = Function::new("leaf_io", Type::Unit, sp(51, 55));
    let lb = leaf_io.add_block();
    leaf_io.blocks[lb.index()].stmts.push(Statement::Print {
        format: PrintFormat::Signed,
        value: Some(Operand::Const(slime_mir::ConstValue::I32(7))),
        newline: true,
        span: sp(52, 54),
    });
    leaf_io.blocks[lb.index()].terminator = Terminator::Return {
        value: Operand::Const(slime_mir::ConstValue::Unit),
        span: sp(54, 55),
    };
    let leaf_io_id = m.add_function(leaf_io);

    let mut agg_cb = Function::new("agg_cb", Type::Unit, sp(56, 65));
    agg_cb.gpu_stage = Some(GpuStage::Compute);
    let tup = agg_cb.add_local("t", Type::Tuple(vec![Type::Func(FuncSigId(0))]), false, sp(57, 60));
    let cb0 = agg_cb.add_block();
    agg_cb.blocks[cb0.index()].stmts.push(Statement::Assign {
        place: Place::local(tup),
        rvalue: Rvalue::Aggregate {
            kind: slime_mir::AggregateKind::Tuple,
            operands: vec![Operand::FuncRef(leaf_io_id)],
        },
        span: sp(58, 62),
    });
    agg_cb.blocks[cb0.index()].terminator = Terminator::Return {
        value: Operand::Const(slime_mir::ConstValue::Unit),
        span: sp(63, 65),
    };
    let _agg_id = m.add_function(agg_cb);

    let diags = check_gpu_for_target(&m, GpuTargetProfile::portable_emulated_64())
        .expect_err("must reject all 5 violations");
    let has = |code: &str, feat: &str| {
        diags
            .iter()
            .any(|d| d.code == code && d.notes.iter().any(|n| n == feat))
    };
    assert!(has("E_GPU_EFFECT", "missing_feature=mutable_globals"), "{diags:?}");
    assert!(has("E_GPU_EFFECT", "missing_feature=capability:Fs"), "{diags:?}");
    assert!(has("E_GPU_ILLEGAL_TYPE", "missing_feature=unsized_slice"), "{diags:?}");
    assert!(has("E_GPU_RECURSION", "missing_feature=recursion"), "{diags:?}");
    assert!(has("E_GPU_EFFECT", "missing_feature=host_io"), "{diags:?}");

    // verify_all_for_gpu_target fails too.
    assert!(verify_all_for_gpu_target(&mut m, GpuTargetProfile::portable_emulated_64()).is_err());
}

#[test]
fn compile_pipeline_from_source_for_target_gates_before_lowering() {
    let src_f64 = r#"
@cpu_gpu
fn double64(x: f64) -> f64 { x * 2.0 }
fn map<A, B>(buf: A, f: B) -> A { buf }
fn run_pipe(xs: f64) -> f64 { map(xs, double64) }
"#;
    let err = compile_pipeline_from_source_for_target(
        "pipe_strict_f64",
        src_f64,
        "run_pipe",
        &BTreeMap::new(),
        GpuTargetProfile::legacy_strict(),
    );
    let Err(PipelineLowerError::Gpu(errs)) = err else {
        panic!("expected PipelineLowerError::Gpu under legacy_strict");
    };
    assert!(
        errs.iter()
            .any(|e| e.missing_feature.as_deref() == Some("native_f64") && e.line.is_some()),
        "expected native_f64 refusal with line number, got: {errs:?}"
    );

    // Positive control: pure f32 pipeline passes legacy_strict and emits all 4 backends.
    let src_f32 = r#"
@cpu_gpu
fn scale32(x: f32) -> f32 { x * 3.0f32 }
fn map<A, B>(buf: A, f: B) -> A { buf }
fn run_pipe(xs: f32) -> f32 { map(xs, scale32) }
"#;
    let pipe = compile_pipeline_from_source_for_target(
        "pipe_strict_f32",
        src_f32,
        "run_pipe",
        &BTreeMap::new(),
        GpuTargetProfile::legacy_strict(),
    )
    .expect("pure f32 pipeline passes legacy_strict");
    assert!(pipe.bundle.shaders.wgsl.contains("fn scale32_element("));
}

#[test]
fn mut_self_kernel_builds_all_backends_and_writes_back_mutation() {
    let audio_src = include_str!("../../../std/audio.slime");
    let (_, kernel) = compile_mir_fn_to_gpu(
        "osc_mut_self",
        audio_src,
        "Oscillator_next_sample",
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .expect("mut self method compiles via gpu_from_mir");
    let bundle = compile_gpu_module(
        &kernel.gpu_module,
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .expect("mut self method validates in Naga and emits WGSL/SPIR-V/MSL/HLSL");
    assert!(bundle.shaders.wgsl.contains("Oscillator_next_sample"));
    assert!(
        bundle.shaders.wgsl.contains("storage, read_write")
            && bundle.shaders.wgsl.contains("Oscillator_next_sample_input_0"),
        "expected read_write storage binding and writeback in WGSL:\n{}",
        bundle.shaders.wgsl
    );
    assert!(
        bundle.shaders.wgsl.contains("&_mut_arg_0_"),
        "expected mutable pointer argument passed to element fn in WGSL:\n{}",
        bundle.shaders.wgsl
    );
    assert!(bundle.shaders.msl.contains("kernel void"));
    assert!(!bundle.shaders.spirv_words.is_empty());
    assert!(!bundle.shaders.hlsl.is_empty());
}
