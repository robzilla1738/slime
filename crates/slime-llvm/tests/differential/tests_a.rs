use super::*;

#[test]
fn differential_arithmetic_and_traps_vm_native_wasm() {
    let mut m = build_arith_module();
    verify_all(&mut m).unwrap();

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["checked_add_i32".into(), "checked_div_i32".into(), "sat_wrap_mix".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    assert!(!w_em.llvm_ir.contains("unused_bloat_fn"), "tree-shaker must drop dead fn");
    assert!(!w_em.uses_allocator && !w_em.uses_tables, "pure arith must not pull allocator/tables");
    let wasm_path = temp_out("arith_diff.wasm");
    let w_art = compile_wasm(&w_em.llvm_ir, &wasm_path, &w_opts).unwrap();
    assert!(w_art.bytes < 2048, "arith wasm unexpectedly large: {} bytes", w_art.bytes);

    let mut vm = Vm::new(&m);

    // 1. Normal checked add & sat/wrap mix
    let vm_add = vm.call_by_name("checked_add_i32", vec![Value::I32(100), Value::I32(-37)]).unwrap();
    assert_eq!(vm_add, Value::I32(63));
    assert_eq!(run_wasm_export(&wasm_path, "checked_add_i32", &["100", "-37"], true), Ok("63".into()));
    let nat = run_native_harness(
        &m,
        r#"#include <stdio.h>
           extern int32_t checked_add_i32(int32_t, int32_t);
           int main(void) { printf("%d\n", checked_add_i32(100, -37)); return 0; }"#,
        "arith_ok",
    );
    assert_eq!(nat, Ok("63".into()));

    // 2. Overflow trap parity
    let vm_ovf = vm.call_by_name("checked_add_i32", vec![Value::I32(i32::MAX), Value::I32(1)]).unwrap_err();
    let VmError::Trap { code: vm_code, .. } = vm_ovf else { panic!("expected VM trap") };
    assert_eq!(vm_code, TrapCode::IntegerOverflow);
    assert_eq!(
        run_wasm_export(&wasm_path, "checked_add_i32", &["2147483647", "1"], true),
        Err(TrapCode::IntegerOverflow as u32)
    );
    let nat_ovf = run_native_harness(
        &m,
        r#"extern int32_t checked_add_i32(int32_t, int32_t);
           int main(void) { return checked_add_i32(2147483647, 1); }"#,
        "arith_ovf",
    );
    assert_eq!(nat_ovf, Err(100 + TrapCode::IntegerOverflow as i32));

    // 3. Div by zero & MIN / -1 parity
    assert_eq!(
        run_wasm_export(&wasm_path, "checked_div_i32", &["42", "0"], true),
        Err(TrapCode::DivideByZero as u32)
    );
    assert_eq!(
        run_wasm_export(&wasm_path, "checked_div_i32", &["-2147483648", "-1"], true),
        Err(TrapCode::IntegerOverflow as u32)
    );
    let nat_div0 = run_native_harness(
        &m,
        r#"extern int32_t checked_div_i32(int32_t, int32_t);
           int main(void) { return checked_div_i32(42, 0); }"#,
        "arith_div0",
    );
    assert_eq!(nat_div0, Err(100 + TrapCode::DivideByZero as i32));

    // 4. Saturating mul + wrap sub
    let vm_sat = vm.call_by_name("sat_wrap_mix", vec![Value::I32(1_000_000), Value::I32(10_000)]).unwrap();
    assert_eq!(vm_sat, Value::I32(i32::MAX - 10));
    assert_eq!(
        run_wasm_export(&wasm_path, "sat_wrap_mix", &["1000000", "10000"], true),
        Ok((i32::MAX - 10).to_string())
    );
    let _ = fs::remove_file(&wasm_path);
}

#[test]
fn differential_fibonacci_and_size_under_15kb() {
    let mut m = build_fib_module();
    verify_all(&mut m).unwrap();

    let mut vm = Vm::new(&m);
    let vm_res = vm.call_by_name("fib", vec![Value::I32(25)]).unwrap();
    assert_eq!(vm_res, Value::I32(75025));

    let nat = run_native_harness(
        &m,
        r#"#include <stdio.h>
           extern int32_t fib(int32_t);
           int main(void) { printf("%d\n", fib(25)); return 0; }"#,
        "fib_native",
    );
    assert_eq!(nat, Ok("75025".into()));

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::Unreachable,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["fib".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    let wasm_path = temp_out("fib.wasm");
    let w_art = compile_wasm(&w_em.llvm_ir, &wasm_path, &w_opts).unwrap();
    assert!(w_art.bytes < 15 * 1024, "fib.wasm must be <15 KB, got {} B", w_art.bytes);
    assert_eq!(run_wasm_export(&wasm_path, "fib", &["25"], false), Ok("75025".into()));
    eprintln!("[size] fib.wasm (freestanding, stripped, -Oz): {} bytes", w_art.bytes);
    let _ = fs::remove_file(&wasm_path);
}

#[test]
fn differential_structs_enums_loops_and_vec_compute_kernel() {
    let mut m = build_struct_enum_loop_module();
    verify_all(&mut m).unwrap();

    let mut vm = Vm::new(&m);
    let Value::I32(expected) = vm.call_by_name("run_seq", vec![Value::I32(10)]).unwrap() else {
        panic!("expected i32");
    };
    let nat = run_native_harness(
        &m,
        r#"#include <stdio.h>
           extern int32_t run_seq(int32_t);
           int main(void) { printf("%d\n", run_seq(10)); return 0; }"#,
        "struct_enum_loop",
    );
    assert_eq!(nat, Ok(expected.to_string()));

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::Unreachable,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["run_seq".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    let wasm_path = temp_out("struct_enum_loop.wasm");
    let w_art = compile_wasm(&w_em.llvm_ir, &wasm_path, &w_opts).unwrap();
    assert!(w_art.bytes < 15 * 1024);
    assert_eq!(run_wasm_export(&wasm_path, "run_seq", &["10"], false), Ok(expected.to_string()));
    let _ = fs::remove_file(&wasm_path);

    // Vec/Mat compute kernel
    let mut gm = build_vec_mat_kernel_module();
    verify_all(&mut gm).unwrap();
    let mut gvm = Vm::new(&gm);
    let Value::U32(g_expected) = gvm
        .call_by_name("vec_dot_step", vec![Value::F32(3.0), Value::F32(4.0), Value::F32(0.0)])
        .unwrap()
    else {
        panic!("expected u32");
    };
    assert_eq!(g_expected, 5800); // dot=5.0, cross=(0.8, -0.6, 0.0), sum=5.8 * 1000 = 5800

    let g_nat = run_native_harness(
        &gm,
        r#"#include <stdio.h>
           extern uint32_t vec_dot_step(float, float, float);
           int main(void) { printf("%u\n", vec_dot_step(3.0f, 4.0f, 0.0f)); return 0; }"#,
        "vec_kernel",
    );
    assert_eq!(g_nat, Ok(g_expected.to_string()));

    let gw_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::Unreachable,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["vec_dot_step".into()],
        ..Default::default()
    };
    let gw_em = emit_module(&gm, &gw_opts).unwrap();
    let g_wasm = temp_out("vec_kernel.wasm");
    let gw_art = compile_wasm(&gw_em.llvm_ir, &g_wasm, &gw_opts).unwrap();
    assert!(gw_art.bytes < 15 * 1024, "vec_kernel.wasm must be <15 KB, got {} B", gw_art.bytes);
    assert_eq!(
        run_wasm_export(&g_wasm, "vec_dot_step", &["3.0", "4.0", "0.0"], false),
        Ok(g_expected.to_string())
    );
    eprintln!("[size] vec_kernel.wasm (freestanding, stripped, -Oz): {} bytes", gw_art.bytes);
    let _ = fs::remove_file(&g_wasm);
}

#[test]
fn differential_soa_particle_physics_and_table_traps() {
    let mut m = build_particle_soa_module();
    verify_all(&mut m).unwrap();

    let mut vm = Vm::new(&m);
    let Value::I32(expected) = vm.call_by_name("sim_particles", vec![Value::I32(4)]).unwrap() else {
        panic!("expected i32");
    };
    // After 4 ticks (dt=0.25): p0 removed, h1/h2 swapped velocities so h1 now has vel=(8,6),
    // pos(h1) = (10,20) + 4*0.25*(8,6) = (18, 26) -> 2*100000 + 0*10000 + 180 + 260 = 200440!
    assert_eq!(expected, 200440);

    let nat = run_native_harness(
        &m,
        r#"#include <stdio.h>
           extern int32_t sim_particles(int32_t);
           int main(void) { printf("%d\n", sim_particles(4)); return 0; }"#,
        "particle_soa",
    );
    assert_eq!(nat, Ok(expected.to_string()));

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["sim_particles".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    let wasm_path = temp_out("particle_soa.wasm");
    let w_art = compile_wasm(&w_em.llvm_ir, &wasm_path, &w_opts).unwrap();
    assert!(w_art.bytes < 15 * 1024, "particle_soa.wasm should be <15 KB, got {} B", w_art.bytes);
    assert_eq!(run_wasm_export(&wasm_path, "sim_particles", &["4"], true), Ok(expected.to_string()));
    eprintln!("[size] particle_soa.wasm (full SoA table + retain_mut + pair_mut, stripped, -Oz): {} bytes", w_art.bytes);
    let _ = fs::remove_file(&wasm_path);

    // Stale handle trap parity across VM == Native == WASM!
    let mut sm = build_stale_trap_module();
    verify_all(&mut sm).unwrap();
    let mut svm = Vm::new(&sm);
    assert!(matches!(
        svm.call_by_name("hit_stale", vec![]),
        Err(VmError::Trap { code: TrapCode::StaleHandle, .. })
    ));
    let snat = run_native_harness(
        &sm,
        r#"extern int32_t hit_stale(void);
           int main(void) { return hit_stale(); }"#,
        "stale_trap",
    );
    assert_eq!(snat, Err(100 + TrapCode::StaleHandle as i32));
    let sw_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["hit_stale".into()],
        ..Default::default()
    };
    let sw_em = emit_module(&sm, &sw_opts).unwrap();
    let sw_path = temp_out("stale_trap.wasm");
    compile_wasm(&sw_em.llvm_ir, &sw_path, &sw_opts).unwrap();
    assert_eq!(
        run_wasm_export(&sw_path, "hit_stale", &[], true),
        Err(TrapCode::StaleHandle as u32)
    );
    let _ = fs::remove_file(&sw_path);

    // Aliased pair_mut trap parity across VM == Native == WASM!
    let mut am = build_pair_alias_trap_module();
    verify_all(&mut am).unwrap();
    let mut avm = Vm::new(&am);
    assert!(matches!(
        avm.call_by_name("hit_alias", vec![]),
        Err(VmError::Trap { code: TrapCode::AliasedPairMut, .. })
    ));
    let anat = run_native_harness(
        &am,
        r#"extern int32_t hit_alias(void);
           int main(void) { return hit_alias(); }"#,
        "alias_trap",
    );
    assert_eq!(anat, Err(100 + TrapCode::AliasedPairMut as i32));
    let aw_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["hit_alias".into()],
        ..Default::default()
    };
    let aw_em = emit_module(&am, &aw_opts).unwrap();
    let aw_path = temp_out("alias_trap.wasm");
    compile_wasm(&aw_em.llvm_ir, &aw_path, &aw_opts).unwrap();
    assert_eq!(
        run_wasm_export(&aw_path, "hit_alias", &[], true),
        Err(TrapCode::AliasedPairMut as u32)
    );
    let _ = fs::remove_file(&aw_path);
}

#[test]
fn differential_mat4_frem_shifts_and_float_cast_traps() {
    let mut m = Module::new("ext_diff");

    // mat4 * vec4 -> returns float bit pattern of y component (exact IEEE-754 bit equality!)
    let mut mv = Function::new("mat_vec_bits", Type::U32, sp(0, 1));
    mv.is_pub = true;
    mv.is_no_alloc = true;
    let tx = mv.add_param("tx", Type::F32, false, sp(0, 1));
    let ty = mv.add_param("ty", Type::F32, false, sp(0, 1));
    let mat = mv.add_local("mat", Type::Mat4, false, sp(0, 1));
    let v = mv.add_local("v", Type::Vec4, false, sp(0, 1));
    let r = mv.add_local("r", Type::Vec4, false, sp(0, 1));
    let ry = mv.add_local("ry", Type::F32, false, sp(0, 1));
    let b0 = mv.add_block();
    // Translation matrix (column-major): col0=(1,0,0,0), col1=(0,1,0,0), col2=(0,0,1,0), col3=(tx,ty,0,1)
    let mut comps = vec![
        Operand::Const(ConstValue::F32(1.0)),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::Const(ConstValue::F32(1.0)),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::Const(ConstValue::F32(1.0)),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::copy_local(tx),
        Operand::copy_local(ty),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::Const(ConstValue::F32(1.0)),
    ];
    let _ = &mut comps;
    mv.block_mut(b0).push(Statement::Assign {
        place: Place::local(mat),
        rvalue: Rvalue::Aggregate { kind: AggregateKind::Mat4, operands: comps },
        span: sp(0, 1),
    });
    mv.block_mut(b0).push(Statement::Assign {
        place: Place::local(v),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::Vec4([2.5, 3.25, 0.0, 1.0]))),
        span: sp(0, 1),
    });
    mv.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::MatVecMul,
            lhs: Operand::copy_local(mat),
            rhs: Operand::copy_local(v),
        },
        span: sp(0, 1),
    });
    mv.block_mut(b0).push(Statement::Assign {
        place: Place::local(ry),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(r).field(1))),
        span: sp(0, 1),
    });
    let scaled = mv.add_local("sc", Type::F32, false, sp(0, 1));
    let ri = mv.add_local("ri", Type::I32, false, sp(0, 1));
    let ru = mv.add_local("ru", Type::U32, false, sp(0, 1));
    mv.block_mut(b0).push(Statement::Assign {
        place: Place::local(scaled),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: Operand::copy_local(ry),
            rhs: Operand::Const(ConstValue::F32(4.0)),
        },
        span: sp(0, 1),
    });
    mv.block_mut(b0).push(Statement::Assign {
        place: Place::local(ri),
        rvalue: Rvalue::Cast { kind: CastKind::F32ToI32Checked, operand: Operand::copy_local(scaled) },
        span: sp(0, 1),
    });
    mv.block_mut(b0).push(Statement::Assign {
        place: Place::local(ru),
        rvalue: Rvalue::Cast { kind: CastKind::I32ToU32Wrap, operand: Operand::copy_local(ri) },
        span: sp(0, 1),
    });
    mv.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(ru), span: sp(0, 1) });
    let mv_id = m.add_function(mv);

    // Checked shift + checked f32->i32 cast + frem
    let mut sh = Function::new("checked_shl", Type::I32, sp(0, 1));
    sh.is_pub = true;
    let sv = sh.add_param("v", Type::I32, false, sp(0, 1));
    let amt = sh.add_param("amt", Type::U32, false, sp(0, 1));
    let out = sh.add_local("o", Type::I32, false, sp(0, 1));
    let b0 = sh.add_block();
    sh.block_mut(b0).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Shl,
            lhs: Operand::copy_local(sv),
            rhs: Operand::copy_local(amt),
        },
        span: sp(0, 1),
    });
    sh.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    let sh_id = m.add_function(sh);

    let mut fc = Function::new("f32_to_i32_chk", Type::I32, sp(0, 1));
    fc.is_pub = true;
    let fx = fc.add_param("x", Type::F32, false, sp(0, 1));
    let fo = fc.add_local("fo", Type::I32, false, sp(0, 1));
    let b0 = fc.add_block();
    fc.block_mut(b0).push(Statement::Assign {
        place: Place::local(fo),
        rvalue: Rvalue::Cast { kind: CastKind::F32ToI32Checked, operand: Operand::copy_local(fx) },
        span: sp(0, 1),
    });
    fc.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(fo), span: sp(0, 1) });
    let fc_id = m.add_function(fc);

    let mut fr = Function::new("frem_scaled", Type::I32, sp(0, 1));
    fr.is_pub = true;
    let a = fr.add_param("a", Type::F32, false, sp(0, 1));
    let b = fr.add_param("b", Type::F32, false, sp(0, 1));
    let rem = fr.add_local("rem", Type::F32, false, sp(0, 1));
    let sc = fr.add_local("sc", Type::F32, false, sp(0, 1));
    let res = fr.add_local("res", Type::I32, false, sp(0, 1));
    let b0 = fr.add_block();
    fr.block_mut(b0).push(Statement::Assign {
        place: Place::local(rem),
        rvalue: Rvalue::BinaryOp { op: BinOp::FRem, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) },
        span: sp(0, 1),
    });
    fr.block_mut(b0).push(Statement::Assign {
        place: Place::local(sc),
        rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(rem), rhs: Operand::Const(ConstValue::F32(10.0)) },
        span: sp(0, 1),
    });
    fr.block_mut(b0).push(Statement::Assign {
        place: Place::local(res),
        rvalue: Rvalue::Cast { kind: CastKind::F32ToI32Checked, operand: Operand::copy_local(sc) },
        span: sp(0, 1),
    });
    fr.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(res), span: sp(0, 1) });
    let fr_id = m.add_function(fr);

    m.entry_points = vec![mv_id, sh_id, fc_id, fr_id];
    verify_all(&mut m).unwrap();

    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("mat_vec_bits", vec![Value::F32(1.0), Value::F32(5.5)]).unwrap(), Value::U32(35)); // (3.25 + 5.5) * 4 = 35
    assert_eq!(vm.call_by_name("frem_scaled", vec![Value::F32(7.5), Value::F32(2.0)]).unwrap(), Value::I32(15));
    assert!(matches!(
        vm.call_by_name("checked_shl", vec![Value::I32(1), Value::U32(32)]),
        Err(VmError::Trap { code: TrapCode::IntegerOverflow, .. })
    ));
    assert!(matches!(
        vm.call_by_name("f32_to_i32_chk", vec![Value::F32(f32::NAN)]),
        Err(VmError::Trap { code: TrapCode::IntegerOverflow, .. })
    ));

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["mat_vec_bits".into(), "checked_shl".into(), "f32_to_i32_chk".into(), "frem_scaled".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    let wasm_path = temp_out("ext_diff.wasm");
    let w_art = compile_wasm(&w_em.llvm_ir, &wasm_path, &w_opts).unwrap();
    assert!(w_art.bytes < 15 * 1024);
    assert_eq!(run_wasm_export(&wasm_path, "mat_vec_bits", &["1.0", "5.5"], true), Ok("35".into()));
    assert_eq!(run_wasm_export(&wasm_path, "frem_scaled", &["7.5", "2.0"], true), Ok("15".into()));
    assert_eq!(run_wasm_export(&wasm_path, "checked_shl", &["1", "32"], true), Err(TrapCode::IntegerOverflow as u32));
    assert_eq!(run_wasm_export(&wasm_path, "f32_to_i32_chk", &["NaN"], true), Err(TrapCode::IntegerOverflow as u32));
    let _ = fs::remove_file(&wasm_path);

    let nat = run_native_harness(
        &m,
        r#"#include <stdio.h>
           #include <stdint.h>
           extern uint32_t mat_vec_bits(float, float);
           extern int32_t frem_scaled(float, float);
           int main(void) { printf("%u:%d\n", mat_vec_bits(1.0f, 5.5f), frem_scaled(7.5f, 2.0f)); return 0; }"#,
        "ext_ok",
    );
    assert_eq!(nat, Ok("35:15".into()));
    let nat_nan = run_native_harness(
        &m,
        r#"#include <math.h>
           extern int32_t f32_to_i32_chk(float);
           int main(void) { return f32_to_i32_chk(NAN); }"#,
        "ext_nan",
    );
    assert_eq!(nat_nan, Err(100 + TrapCode::IntegerOverflow as i32));
}

#[test]
fn wasm32_allocator_rejects_oversized_allocation_and_overflow_guards_present() {
    // Struct of 16 bytes * count 0x1000_0001 = 0x1_0000_0010 bytes (> 4294967288).
    // Previously `trunc i64 %bytes to i32` silently turned this into a 16-byte alloc!
    let mut m = Module::new("oom_guard");
    let big_id = m.add_struct(StructDef {
        id: StructId(0),
        name: "Chunk16".into(),
        fields: vec![FieldDef {
            name: "data".into(),
            ty: Type::Vec4,
            span: sp(0, 1),
            default_value: None,
        }],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let mut f = Function::new("alloc_huge", Type::I32, sp(0, 1));
    f.is_pub = true;
    let cnt = f.add_param("cnt", Type::U32, false, sp(0, 1));
    let ptr = f.add_local(
        "p",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::Struct(big_id)),
        },
        false,
        sp(0, 1),
    );
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(ptr),
        rvalue: Rvalue::Alloc {
            ty: Type::Struct(big_id),
            count: Operand::copy_local(cnt),
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(0, 1),
    });
    let fid = m.add_function(f);
    m.entry_points = vec![fid];
    verify_all(&mut m).unwrap();

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["alloc_huge".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    assert!(w_em.llvm_ir.contains("icmp ugt i64 %bytes, 4294967295"));
    assert!(w_em.llvm_ir.contains("icmp ugt i64 %end, 4294967296"));
    assert!(w_em.llvm_ir.contains("%rounded = add i64 %end, 65535"));
    assert!(w_em.llvm_ir.contains("%delta = sub i32 %required, %pages"));
    let wasm_path = temp_out("oom_guard.wasm");
    compile_wasm(&w_em.llvm_ir, &wasm_path, &w_opts).unwrap();

    // count = 0x1000_0001 -> 0x1_0000_0010 bytes -> must trap OutOfMemory (7), NOT succeed!
    assert_eq!(
        run_wasm_export(&wasm_path, "alloc_huge", &["268435457"], true),
        Err(TrapCode::OutOfMemory as u32)
    );
    // count = 0x0FFF_FFFF -> 0xFFFF_FFF0 bytes -> the nonzero heap base pushes the end beyond 4 GiB -> OutOfMemory (7)!
    assert_eq!(
        run_wasm_export(&wasm_path, "alloc_huge", &["268435455"], true),
        Err(TrapCode::OutOfMemory as u32)
    );
    // count = 0x0FFF_FFFF + 1 = 0x1000_0000 -> 0x1_0000_0000 bytes -> must trap OutOfMemory (7)!
    assert_eq!(
        run_wasm_export(&wasm_path, "alloc_huge", &["268435456"], true),
        Err(TrapCode::OutOfMemory as u32)
    );
    // Small valid count = 1 -> succeeds!
    assert_eq!(
        run_wasm_export(&wasm_path, "alloc_huge", &["1"], true),
        Ok("0".into())
    );
    let _ = fs::remove_file(&wasm_path);
}

#[test]
fn differential_nested_enums_unit_and_payload_vm_native_wasm() {
    // Reproduces the nested enum bug: unit-only CalcErr inside Result<i32, CalcErr>,
    // AND payload-bearing Result<i32, CalcErr> inside Option<Result<i32, CalcErr>>!
    let mut m = Module::new("nested_enums");
    let err_id = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "CalcErr".into(),
        variants: vec![
            VariantDef { name: "DivZero".into(), payload: vec![], span: sp(0, 1) },
            VariantDef { name: "Neg".into(), payload: vec![], span: sp(0, 1) },
        ],
        is_copy: true,
        span: sp(0, 1),
    });
    let res_id = m.add_enum(EnumDef {
        id: EnumId(1),
        name: "Res".into(),
        variants: vec![
            VariantDef { name: "Ok".into(), payload: vec![Type::I32], span: sp(0, 1) },
            VariantDef { name: "Err".into(), payload: vec![Type::Enum(err_id)], span: sp(0, 1) },
        ],
        is_copy: true,
        span: sp(0, 1),
    });
    let opt_id = m.add_enum(EnumDef {
        id: EnumId(2),
        name: "OptRes".into(),
        variants: vec![
            VariantDef { name: "None".into(), payload: vec![], span: sp(0, 1) },
            VariantDef { name: "Some".into(), payload: vec![Type::Enum(res_id)], span: sp(0, 1) },
        ],
        is_copy: true,
        span: sp(0, 1),
    });

    let mut f = Function::new("eval_nested_div", Type::I32, sp(0, 1));
    f.is_pub = true;
    f.is_no_alloc = true;
    let a = f.add_param("a", Type::I32, false, sp(0, 1));
    let b = f.add_param("b", Type::I32, false, sp(0, 1));
    let is_z = f.add_local("z", Type::Bool, false, sp(0, 1));
    let e_val = f.add_local("ev", Type::Enum(err_id), false, sp(0, 1));
    let r_val = f.add_local("rv", Type::Enum(res_id), false, sp(0, 1));
    let o_val = f.add_local("ov", Type::Enum(opt_id), false, sp(0, 1));
    let q = f.add_local("q", Type::I32, false, sp(0, 1));
    let otag = f.add_local("ot", Type::U32, false, sp(0, 1));
    let inner = f.add_local("in", Type::Enum(res_id), false, sp(0, 1));
    let rtag = f.add_local("rt", Type::U32, false, sp(0, 1));
    let ok_v = f.add_local("okv", Type::I32, false, sp(0, 1));
    let err_v = f.add_local("errv", Type::Enum(err_id), false, sp(0, 1));
    let etag = f.add_local("et", Type::U32, false, sp(0, 1));

    let b0 = f.add_block();
    let b_zero = f.add_block();
    let b_div = f.add_block();
    let b_wrap = f.add_block();
    let b_some = f.add_block();
    let b_ok = f.add_block();
    let b_err = f.add_block();
    let b_bad = f.add_block();
    let b_neg = f.add_block();
    let b_dz = f.add_block();

    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(is_z),
        rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(b), rhs: Operand::Const(ConstValue::I32(0)) },
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(is_z), then_block: b_zero, else_block: b_div, span: sp(0, 1) });

    f.block_mut(b_zero).push(Statement::Assign {
        place: Place::local(e_val),
        rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: err_id, variant: 0 }, operands: vec![] },
        span: sp(0, 1),
    });
    f.block_mut(b_zero).push(Statement::Assign {
        place: Place::local(r_val),
        rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: res_id, variant: 1 }, operands: vec![Operand::copy_local(e_val)] },
        span: sp(0, 1),
    });
    f.block_mut(b_zero).set_term(Terminator::Goto(b_wrap));

    f.block_mut(b_div).push(Statement::Assign {
        place: Place::local(q),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedDiv, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) },
        span: sp(0, 1),
    });
    f.block_mut(b_div).push(Statement::Assign {
        place: Place::local(r_val),
        rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: res_id, variant: 0 }, operands: vec![Operand::copy_local(q)] },
        span: sp(0, 1),
    });
    f.block_mut(b_div).set_term(Terminator::Goto(b_wrap));

    f.block_mut(b_wrap).push(Statement::Assign {
        place: Place::local(o_val),
        rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: opt_id, variant: 1 }, operands: vec![Operand::copy_local(r_val)] },
        span: sp(0, 1),
    });
    f.block_mut(b_wrap).push(Statement::Assign {
        place: Place::local(otag),
        rvalue: Rvalue::EnumTag(Place::local(o_val)),
        span: sp(0, 1),
    });
    f.block_mut(b_wrap).set_term(Terminator::SwitchInt {
        discr: Operand::copy_local(otag),
        targets: vec![(1, b_some)],
        otherwise: b_bad,
        span: sp(0, 1),
    });
    f.block_mut(b_bad).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(-99)), span: sp(0, 1) });

    f.block_mut(b_some).push(Statement::Assign {
        place: Place::local(inner),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(o_val).downcast(1).field(0))),
        span: sp(0, 1),
    });
    f.block_mut(b_some).push(Statement::Assign {
        place: Place::local(rtag),
        rvalue: Rvalue::EnumTag(Place::local(inner)),
        span: sp(0, 1),
    });
    f.block_mut(b_some).set_term(Terminator::SwitchInt {
        discr: Operand::copy_local(rtag),
        targets: vec![(0, b_ok), (1, b_err)],
        otherwise: b_bad,
        span: sp(0, 1),
    });

    f.block_mut(b_ok).push(Statement::Assign {
        place: Place::local(ok_v),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(inner).downcast(0).field(0))),
        span: sp(0, 1),
    });
    f.block_mut(b_ok).set_term(Terminator::Return { value: Operand::copy_local(ok_v), span: sp(0, 1) });

    f.block_mut(b_err).push(Statement::Assign {
        place: Place::local(err_v),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(inner).downcast(1).field(0))),
        span: sp(0, 1),
    });
    f.block_mut(b_err).push(Statement::Assign {
        place: Place::local(etag),
        rvalue: Rvalue::EnumTag(Place::local(err_v)),
        span: sp(0, 1),
    });
    f.block_mut(b_err).set_term(Terminator::SwitchInt {
        discr: Operand::copy_local(etag),
        targets: vec![(0, b_dz), (1, b_neg)],
        otherwise: b_bad,
        span: sp(0, 1),
    });
    f.block_mut(b_dz).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(-1)), span: sp(0, 1) });
    f.block_mut(b_neg).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(-2)), span: sp(0, 1) });

    let fid = m.add_function(f);
    m.entry_points = vec![fid];
    verify_all(&mut m).unwrap();

    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("eval_nested_div", vec![Value::I32(20), Value::I32(0)]).unwrap(), Value::I32(-1));
    assert_eq!(vm.call_by_name("eval_nested_div", vec![Value::I32(20), Value::I32(4)]).unwrap(), Value::I32(5));

    let nat = run_native_harness(
        &m,
        r#"#include <stdio.h>
           extern int32_t eval_nested_div(int32_t, int32_t);
           int main(void) { printf("%d:%d\n", eval_nested_div(20, 0), eval_nested_div(20, 4)); return 0; }"#,
        "nested_enums",
    );
    assert_eq!(nat, Ok("-1:5".into()));

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::Unreachable,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["eval_nested_div".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    assert!(w_em.llvm_ir.contains("%enum.E0 = type { i32 }"), "unit-only enum must be compact {{ i32 }}");
    assert!(w_em.llvm_ir.contains("%enum.E2 = type { i32, [2 x i64] }"), "outer enum wrapping payload enum must reserve 16 bytes");
    let wasm_path = temp_out("nested_enums.wasm");
    compile_wasm(&w_em.llvm_ir, &wasm_path, &w_opts).unwrap();
    assert_eq!(run_wasm_export(&wasm_path, "eval_nested_div", &["20", "0"], false), Ok("-1".into()));
    assert_eq!(run_wasm_export(&wasm_path, "eval_nested_div", &["20", "4"], false), Ok("5".into()));
    let _ = fs::remove_file(&wasm_path);
}

#[test]
fn export_aliases_native_and_wasm32() {
    let mut m = Module::new("alias_mod");
    let mut f = Function::new("kinetic_energy_x2", Type::I32, sp(0, 1));
    f.is_pub = false;
    f.is_no_alloc = true;
    let mass = f.add_param("mass", Type::I32, false, sp(0, 1));
    let vel = f.add_param("vel", Type::I32, false, sp(0, 1));
    let v2 = f.add_local("v2", Type::I32, false, sp(0, 1));
    let out = f.add_local("out", Type::I32, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(v2),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedMul,
            lhs: Operand::copy_local(vel),
            rhs: Operand::copy_local(vel),
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedMul,
            lhs: Operand::copy_local(mass),
            rhs: Operand::copy_local(v2),
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(0, 1),
    });
    m.add_function(f);
    verify_all(&mut m).unwrap();

    let aliases = vec![("kinetic_energy_x2".into(), "slime_kinetic_energy_x2".into())];
    let n_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        export_aliases: aliases.clone(),
        ..Default::default()
    };
    let n_em = emit_module(&m, &n_opts).unwrap();
    assert!(n_em.exported_functions.iter().any(|s| s == "slime_kinetic_energy_x2"));
    let n_exe = temp_out("export_alias_native");
    compile_native(
        &n_em.llvm_ir,
        &n_exe,
        &n_opts,
        Some(
            r#"#include <stdio.h>
               #include <stdint.h>
               extern int32_t slime_kinetic_energy_x2(int32_t, int32_t);
               int main(void) { printf("%d\n", slime_kinetic_energy_x2(3, 4)); return 0; }"#,
        ),
    )
    .unwrap();
    let n_out = Command::new(&n_exe).output().unwrap();
    let _ = fs::remove_file(&n_exe);
    assert!(n_out.status.success());
    assert_eq!(String::from_utf8_lossy(&n_out.stdout).trim(), "48");

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::Unreachable,
        tree_shake: true,
        strip_wasm: true,
        export_aliases: aliases,
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    let w_path = temp_out("export_alias.wasm");
    let w_art = compile_wasm(&w_em.llvm_ir, &w_path, &w_opts).unwrap();
    assert!(w_art.bytes < 1024, "aliased wasm should stay tiny: {} B", w_art.bytes);
    assert_eq!(
        run_wasm_export(&w_path, "slime_kinetic_energy_x2", &["3", "4"], false),
        Ok("48".into())
    );
    let _ = fs::remove_file(&w_path);

    // Unknown alias target must error loudly.
    let bad_opts = CodegenOptions {
        target: Target::Wasm32,
        tree_shake: true,
        export_aliases: vec![("does_not_exist".into(), "sym".into())],
        ..Default::default()
    };
    assert!(emit_module(&m, &bad_opts).is_err());
}

