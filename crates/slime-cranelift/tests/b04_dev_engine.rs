//! Comprehensive B04 verification suite:
//! - instant start across 5 project sizes (up to 95,000 lines, < 100 ms start) + steady parity vs JIT
//! - mid-loop VM -> JIT OSR across switch points with exact VM/JIT/oracle parity
//! - parallel multi-core compilation & content-addressed code cache hits/invalidation
//! - 1,000-test isolation (globals, stdout, collection trace, providers, traps) + exact rebuild count
//! - 95,000-line single-function live hot-swap (< 40 ms)
//! - 100,000 random edits patched vs clean build (0 differences)
//! - preserved oracle mode (0 JIT compilations)

use std::sync::Arc;
use std::time::Instant;

use slime_cranelift::{
    ContentCodeCache, CraneliftError, JitOptions, LiveSession, TieredOptions, TieredSession,
    VerifyMode,
};
use slime_mir::{
    BinOp, ConstValue, FieldDef, Function, GlobalDef, GlobalId, Module, Operand, Place, Rvalue,
    Span, Statement, StructDef, StructId, Terminator, TrapCode, Type,
};
use slime_vm::{CapabilityProvider, NullCapabilities, Value, Vm, VmConfig};

fn build_sized_module(func_count: usize, stmts_per_fn: usize) -> Module {
    let mut m = Module::new("scale");
    for fi in 0..func_count {
        let span = Span::new(0, (fi * 1000) as u32, (fi * 1000 + 500) as u32);
        let mut f = Function::new(format!("fn_{fi}"), Type::I32, span);
        f.is_pub = fi == 0;
        let x = f.add_param("x", Type::I32, false, span);
        let acc = f.add_local("acc", Type::I32, true, span);
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(acc),
            rvalue: Rvalue::Use(Operand::copy_local(x)),
            span,
        });
        for si in 0..stmts_per_fn {
            let step = f.add_local(format!("t_{si}"), Type::I32, false, span);
            f.block_mut(bb).push(Statement::Assign {
                place: Place::local(step),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::CheckedAdd,
                    lhs: Operand::copy_local(acc),
                    rhs: Operand::Const(ConstValue::I32(((fi + si) % 7) as i32)),
                },
                span,
            });
            f.block_mut(bb).push(Statement::Assign {
                place: Place::local(acc),
                rvalue: Rvalue::Use(Operand::copy_local(step)),
                span,
            });
        }
        f.block_mut(bb).set_term(Terminator::Return {
            value: Operand::copy_local(acc),
            span,
        });
        m.add_function(f);
    }
    m
}

fn build_loop_sum_module() -> Module {
    let mut m = Module::new("loop_osr");
    let sp = Span::new(0, 10, 20);
    let g_hits = m.add_global(GlobalDef {
        id: GlobalId(0),
        name: "g_hits".into(),
        ty: Type::I64,
        init: ConstValue::I64(10),
        is_param: false,
        is_mut: true,
        span: sp,
    });
    // fn sum_loop(n: i64, seed: i64) -> i64
    let mut f = Function::new("sum_loop", Type::I64, sp);
    f.is_pub = true;
    let n = f.add_param("n", Type::I64, false, sp);
    let seed = f.add_param("seed", Type::I64, false, sp);
    let i = f.add_local("i", Type::I64, true, sp);
    let acc = f.add_local("acc", Type::I64, true, sp);
    let cond = f.add_local("cond", Type::Bool, false, sp);
    let next_i = f.add_local("next_i", Type::I64, false, sp);
    let next_acc = f.add_local("next_acc", Type::I64, false, sp);
    let gv = f.add_local("gv", Type::I64, false, sp);
    let g_next = f.add_local("g_next", Type::I64, false, sp);
    let b_entry = f.add_block();
    let b_header = f.add_block();
    let b_body = f.add_block();
    let b_exit = f.add_block();

    f.block_mut(b_entry).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(0))),
        span: sp,
    });
    f.block_mut(b_entry).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Use(Operand::copy_local(seed)),
        span: sp,
    });
    f.block_mut(b_entry).set_term(Terminator::Goto(b_header));

    f.block_mut(b_header).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(i),
            rhs: Operand::copy_local(n),
        },
        span: sp,
    });
    f.block_mut(b_header).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_body,
        else_block: b_exit,
        span: sp,
    });

    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(next_acc),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(acc),
            rhs: Operand::copy_local(i),
        },
        span: sp,
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Use(Operand::copy_local(next_acc)),
        span: sp,
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(next_i),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::I64(1)),
        },
        span: sp,
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::copy_local(next_i)),
        span: sp,
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(gv),
        rvalue: Rvalue::ReadGlobal(g_hits),
        span: sp,
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(g_next),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(gv),
            rhs: Operand::Const(ConstValue::I64(1)),
        },
        span: sp,
    });
    f.block_mut(b_body).push(Statement::WriteGlobal {
        global: g_hits,
        value: Operand::copy_local(g_next),
        span: sp,
    });
    f.block_mut(b_body).set_term(Terminator::Goto(b_header));

    f.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(gv),
        rvalue: Rvalue::ReadGlobal(g_hits),
        span: sp,
    });
    f.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(next_acc),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(acc),
            rhs: Operand::copy_local(gv),
        },
        span: sp,
    });
    f.block_mut(b_exit).set_term(Terminator::Return {
        value: Operand::copy_local(next_acc),
        span: sp,
    });
    m.add_function(f);

    // Helper calling sum_loop for nested-call + call-tiering tests.
    let mut wrap = Function::new("call_sum", Type::I64, sp);
    wrap.is_pub = true;
    let wn = wrap.add_param("n", Type::I64, false, sp);
    let wr = wrap.add_local("r", Type::I64, false, sp);
    let wb0 = wrap.add_block();
    let wb1 = wrap.add_block();
    wrap.block_mut(wb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(0)),
        args: vec![Operand::copy_local(wn), Operand::Const(ConstValue::I64(3))],
        dst: Some(Place::local(wr)),
        next: wb1,
        span: sp,
    });
    wrap.block_mut(wb1).set_term(Terminator::Return {
        value: Operand::copy_local(wr),
        span: sp,
    });
    m.add_function(wrap);

    // Mid-loop trap test: divides 100 by (limit - i), trapping with DivideByZero when i == limit.
    let trap_sp = Span::new(0, 77, 88);
    let mut trap_fn = Function::new("trap_mid_loop", Type::I64, sp);
    let lim = trap_fn.add_param("lim", Type::I64, false, sp);
    let ti = trap_fn.add_local("ti", Type::I64, true, sp);
    let denom = trap_fn.add_local("denom", Type::I64, false, sp);
    let q = trap_fn.add_local("q", Type::I64, true, sp);
    let tb0 = trap_fn.add_block();
    let tb_h = trap_fn.add_block();
    let tb_b = trap_fn.add_block();
    let tb_e = trap_fn.add_block();
    let tcond = trap_fn.add_local("tcond", Type::Bool, false, sp);
    trap_fn.block_mut(tb0).push(Statement::Assign {
        place: Place::local(ti),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(0))),
        span: sp,
    });
    trap_fn.block_mut(tb0).push(Statement::Assign {
        place: Place::local(q),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(0))),
        span: sp,
    });
    trap_fn.block_mut(tb0).set_term(Terminator::Goto(tb_h));
    trap_fn.block_mut(tb_h).push(Statement::Assign {
        place: Place::local(tcond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Le,
            lhs: Operand::copy_local(ti),
            rhs: Operand::copy_local(lim),
        },
        span: sp,
    });
    trap_fn.block_mut(tb_h).set_term(Terminator::Branch {
        cond: Operand::copy_local(tcond),
        then_block: tb_b,
        else_block: tb_e,
        span: sp,
    });
    trap_fn.block_mut(tb_b).push(Statement::Assign {
        place: Place::local(denom),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedSub,
            lhs: Operand::copy_local(lim),
            rhs: Operand::copy_local(ti),
        },
        span: sp,
    });
    trap_fn.block_mut(tb_b).push(Statement::Assign {
        place: Place::local(q),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedDiv,
            lhs: Operand::Const(ConstValue::I64(100)),
            rhs: Operand::copy_local(denom),
        },
        span: trap_sp,
    });
    let tni = trap_fn.add_local("tni", Type::I64, false, sp);
    trap_fn.block_mut(tb_b).push(Statement::Assign {
        place: Place::local(tni),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(ti),
            rhs: Operand::Const(ConstValue::I64(1)),
        },
        span: sp,
    });
    trap_fn.block_mut(tb_b).push(Statement::Assign {
        place: Place::local(ti),
        rvalue: Rvalue::Use(Operand::copy_local(tni)),
        span: sp,
    });
    trap_fn.block_mut(tb_b).set_term(Terminator::Goto(tb_h));
    trap_fn.block_mut(tb_e).set_term(Terminator::Return {
        value: Operand::copy_local(q),
        span: sp,
    });
    m.add_function(trap_fn);

    slime_mir::verify_all(&mut m).expect("verify loop module");
    m
}

#[test]
fn tiered_osr_mid_loop_switch_points_and_oracle_parity() {
    let m = build_loop_sum_module();
    let mut oracle_vm = Vm::new(&m);
    let expected_sum = oracle_vm
        .call_by_name("sum_loop", vec![Value::I64(400), Value::I64(5)])
        .expect("vm sum_loop");
    // Analytical oracle: 5 + sum(0..400) + (10 + 400) = 5 + 79800 + 410 = 80215
    assert_eq!(expected_sum, Value::I64(80_215));

    let mut live_jit = LiveSession::new(m.clone(), JitOptions::default()).expect("live jit");
    let jit_sum = live_jit
        .call_by_name("sum_loop", vec![Value::I64(400), Value::I64(5)])
        .expect("jit sum_loop");
    assert_eq!(jit_sum, expected_sum);

    // Sweep OSR switch thresholds across edge values and confirm mid-loop transfer matches oracle.
    for threshold in [1u64, 2, 5, 16, 64, 257] {
        let mut tiered = TieredSession::new_verified(
            m.clone(),
            TieredOptions {
                call_threshold: 0,
                osr_threshold: threshold,
                compile_threads: 2,
                ..TieredOptions::default()
            },
        )
        .expect("tiered session");
        let got = tiered
            .call_by_name("sum_loop", vec![Value::I64(400), Value::I64(5)])
            .unwrap_or_else(|e| panic!("threshold={threshold} failed: {e}"));
        assert_eq!(got, expected_sum, "OSR mismatch at threshold={threshold}");
        assert!(
            tiered.stats().osr_entries >= 1,
            "expected mid-loop OSR entry at threshold={threshold}: {:?}",
            tiered.stats()
        );
        // Nested call triggers OSR inside callee and resumes outer caller cleanly.
        let nested = tiered
            .call_by_name("call_sum", vec![Value::I64(400)])
            .expect("nested call_sum");
        assert_eq!(nested, Value::I64(80_213));
    }

    // Mid-loop trap after OSR switch preserves exact TrapCode and source span.
    let mut tiered_trap = TieredSession::new_verified(
        m.clone(),
        TieredOptions {
            call_threshold: 0,
            osr_threshold: 10,
            ..TieredOptions::default()
        },
    )
    .expect("tiered trap session");
    let err = tiered_trap
        .call_by_name("trap_mid_loop", vec![Value::I64(80)])
        .expect_err("expected mid-loop div-by-zero");
    assert!(
        matches!(err, slime_vm::VmError::Trap { code: TrapCode::DivideByZero, span, .. } if span == Span::new(0, 77, 88)),
        "unexpected mid-loop trap: {err:?}"
    );
    assert!(tiered_trap.stats().osr_entries >= 1);

    // Oracle mode runs strictly in the VM with zero JIT compilations.
    let mut oracle_tiered = TieredSession::new_verified(
        m,
        TieredOptions {
            oracle_mode: true,
            call_threshold: 1,
            osr_threshold: 1,
            ..TieredOptions::default()
        },
    )
    .expect("oracle tiered");
    assert_eq!(
        oracle_tiered
            .call_by_name("sum_loop", vec![Value::I64(400), Value::I64(5)])
            .expect("oracle call"),
        expected_sum
    );
    assert_eq!(oracle_tiered.stats().compiled_functions, 0);
    assert_eq!(oracle_tiered.stats().jit_calls, 0);
    assert_eq!(oracle_tiered.stats().osr_entries, 0);

    // Shadow-verifier OSR with a struct aggregate local carried across the switch point.
    let mut sm = Module::new("osr_struct_shadow");
    let sp = Span::new(0, 1, 2);
    let sid = sm.add_struct(StructDef {
        id: StructId(0),
        name: "Acc".into(),
        fields: vec![
            FieldDef { name: "i".into(), ty: Type::I64, span: sp, default_value: None },
            FieldDef { name: "s".into(), ty: Type::I64, span: sp, default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp,
    });
    let mut sf = Function::new("struct_loop", Type::I64, sp);
    let sn = sf.add_param("n", Type::I64, false, sp);
    let st = sf.add_local("st", Type::Struct(sid), true, sp);
    let sc = sf.add_local("sc", Type::Bool, false, sp);
    let sni = sf.add_local("sni", Type::I64, false, sp);
    let sns = sf.add_local("sns", Type::I64, false, sp);
    let se = sf.add_block();
    let sh = sf.add_block();
    let sb = sf.add_block();
    let sx = sf.add_block();
    sf.block_mut(se).push(Statement::Assign {
        place: Place::local(st),
        rvalue: Rvalue::Aggregate {
            kind: slime_mir::AggregateKind::Struct(sid),
            operands: vec![
                Operand::Const(ConstValue::I64(0)),
                Operand::Const(ConstValue::I64(3)),
            ],
        },
        span: sp,
    });
    sf.block_mut(se).set_term(Terminator::Goto(sh));
    sf.block_mut(sh).push(Statement::Assign {
        place: Place::local(sc),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::Copy(Place::local(st).field(0)),
            rhs: Operand::copy_local(sn),
        },
        span: sp,
    });
    sf.block_mut(sh).set_term(Terminator::Branch {
        cond: Operand::copy_local(sc),
        then_block: sb,
        else_block: sx,
        span: sp,
    });
    sf.block_mut(sb).push(Statement::Assign {
        place: Place::local(sns),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(st).field(1)),
            rhs: Operand::Copy(Place::local(st).field(0)),
        },
        span: sp,
    });
    sf.block_mut(sb).push(Statement::Assign {
        place: Place::local(sni),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(st).field(0)),
            rhs: Operand::Const(ConstValue::I64(1)),
        },
        span: sp,
    });
    sf.block_mut(sb).push(Statement::Assign {
        place: Place::local(st).field(0),
        rvalue: Rvalue::Use(Operand::copy_local(sni)),
        span: sp,
    });
    sf.block_mut(sb).push(Statement::Assign {
        place: Place::local(st).field(1),
        rvalue: Rvalue::Use(Operand::copy_local(sns)),
        span: sp,
    });
    sf.block_mut(sb).set_term(Terminator::Goto(sh));
    sf.block_mut(sx).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(st).field(1)),
        span: sp,
    });
    sm.add_function(sf);
    slime_mir::verify_all(&mut sm).expect("verify struct loop");
    let mut shadow_tiered = TieredSession::new_verified(
        sm,
        TieredOptions {
            call_threshold: 0,
            osr_threshold: 4,
            jit_options: JitOptions {
                verify_mode: VerifyMode::Full,
                verify_memory: true,
                opt_level: "none",
                max_call_depth: 512,
            },
            ..TieredOptions::default()
        },
    )
    .expect("shadow tiered");
    // Analytical: 3 + sum(0..50) = 3 + 1225 = 1228
    assert_eq!(
        shadow_tiered
            .call_by_name("struct_loop", vec![Value::I64(50)])
            .expect("shadow struct OSR"),
        Value::I64(1228)
    );
    assert!(shadow_tiered.stats().osr_entries >= 1);
}

#[test]
fn five_project_sizes_instant_start_and_steady_parity() {
    let sizes = [
        (100, 24),   // ~5,000 lines
        (300, 24),   // ~15,000 lines
        (700, 24),   // ~35,000 lines
        (1_300, 24), // ~65,000 lines
        (1_900, 24), // ~95,000 lines
    ];
    let mut start_95k_ms = 0.0;
    for (func_count, stmts) in sizes {
        let mut m = build_sized_module(func_count, stmts);
        slime_mir::verify_all(&mut m).expect("verify sized module");
        let expected_sum: i32 = (0..stmts).map(|si| (si % 7) as i32).sum();

        let t0 = Instant::now();
        let mut tiered = TieredSession::new_verified(
            m.clone(),
            TieredOptions {
                call_threshold: 2,
                osr_threshold: 0,
                ..TieredOptions::default()
            },
        )
        .expect("tiered start");
        let first = tiered
            .call_by_name("fn_0", vec![Value::I32(10)])
            .expect("first line");
        let start_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(first, Value::I32(10 + expected_sum));
        // With call_threshold=2, the first cold call must stay in VM.
        assert_eq!(tiered.compiled_count(), 0, "first cold call must start in VM");
        eprintln!("SIZE funcs={func_count}: tiered_first_line={start_ms:.3}ms");
        if func_count == 1_900 {
            start_95k_ms = start_ms;
            assert!(
                start_ms < 100.0,
                "95k-line first line exceeded 100 ms: {start_ms:.2} ms"
            );
            // Warm up `fn_0` to prove hot call transitions to native JIT.
            for _ in 0..3 {
                assert_eq!(
                    tiered
                        .call_by_name("fn_0", vec![Value::I32(10)])
                        .expect("warm call"),
                    Value::I32(10 + expected_sum)
                );
            }
            assert!(tiered.is_compiled(slime_mir::FuncId(0)));
            assert!(tiered.stats().jit_calls >= 1);
            // Steady-state throughput comparison vs LiveSession JIT on identical pure hot loop.
            let mut loop_mod = Module::new("pure_steady");
            let sp = Span::synthetic();
            let mut pf = Function::new("pure_sum", Type::I64, sp);
            let pn = pf.add_param("n", Type::I64, false, sp);
            let ps = pf.add_param("seed", Type::I64, false, sp);
            let pi = pf.add_local("i", Type::I64, true, sp);
            let pacc = pf.add_local("acc", Type::I64, true, sp);
            let pcond = pf.add_local("cond", Type::Bool, false, sp);
            let pni = pf.add_local("ni", Type::I64, false, sp);
            let pna = pf.add_local("na", Type::I64, false, sp);
            let pe = pf.add_block();
            let ph = pf.add_block();
            let pb = pf.add_block();
            let px = pf.add_block();
            pf.block_mut(pe).push(Statement::Assign { place: Place::local(pi), rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(0))), span: sp });
            pf.block_mut(pe).push(Statement::Assign { place: Place::local(pacc), rvalue: Rvalue::Use(Operand::copy_local(ps)), span: sp });
            pf.block_mut(pe).set_term(Terminator::Goto(ph));
            pf.block_mut(ph).push(Statement::Assign { place: Place::local(pcond), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(pi), rhs: Operand::copy_local(pn) }, span: sp });
            pf.block_mut(ph).set_term(Terminator::Branch { cond: Operand::copy_local(pcond), then_block: pb, else_block: px, span: sp });
            pf.block_mut(pb).push(Statement::Assign { place: Place::local(pna), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(pacc), rhs: Operand::copy_local(pi) }, span: sp });
            pf.block_mut(pb).push(Statement::Assign { place: Place::local(pacc), rvalue: Rvalue::Use(Operand::copy_local(pna)), span: sp });
            pf.block_mut(pb).push(Statement::Assign { place: Place::local(pni), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(pi), rhs: Operand::Const(ConstValue::I64(1)) }, span: sp });
            pf.block_mut(pb).push(Statement::Assign { place: Place::local(pi), rvalue: Rvalue::Use(Operand::copy_local(pni)), span: sp });
            pf.block_mut(pb).set_term(Terminator::Goto(ph));
            pf.block_mut(px).set_term(Terminator::Return { value: Operand::copy_local(pacc), span: sp });
            loop_mod.add_function(pf);
            slime_mir::verify_all(&mut loop_mod).expect("verify pure loop");

            let mut jit_steady =
                LiveSession::new(loop_mod.clone(), JitOptions::default()).expect("jit steady");
            let mut tiered_steady = TieredSession::new_verified(
                loop_mod,
                TieredOptions {
                    call_threshold: 1,
                    osr_threshold: 0,
                    ..TieredOptions::default()
                },
            )
            .expect("tiered steady");
            // Warm both engines first.
            for _ in 0..5 {
                let _ = jit_steady.call_by_name("pure_sum", vec![Value::I64(20_000), Value::I64(1)]).expect("warm jit");
                let _ = tiered_steady.call_by_name("pure_sum", vec![Value::I64(20_000), Value::I64(1)]).expect("warm tiered");
            }
            let jt0 = Instant::now();
            let mut j_acc = 0i64;
            for iter in 0..50i64 {
                if let Value::I64(v) = jit_steady.call_by_name("pure_sum", vec![Value::I64(20_000), Value::I64(iter)]).expect("jit") {
                    j_acc = j_acc.wrapping_add(v);
                }
            }
            let jit_ms = jt0.elapsed().as_secs_f64() * 1000.0;
            let tt0 = Instant::now();
            let mut t_acc = 0i64;
            for iter in 0..50i64 {
                if let Value::I64(v) = tiered_steady.call_by_name("pure_sum", vec![Value::I64(20_000), Value::I64(iter)]).expect("tiered") {
                    t_acc = t_acc.wrapping_add(v);
                }
            }
            let tiered_ms = tt0.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(j_acc, t_acc);
            let ratio = tiered_ms / jit_ms;
            eprintln!("STEADY PARITY (50x 20k loop): jit={jit_ms:.2}ms tiered={tiered_ms:.2}ms ratio={ratio:.3}x");
            assert!(
                ratio <= 1.05,
                "tiered steady speed {tiered_ms:.2}ms exceeded 1.05x of JIT {jit_ms:.2}ms (ratio={ratio:.3}x)"
            );
        }
    }
    assert!(start_95k_ms > 0.0 && start_95k_ms < 100.0);
}

#[test]
fn parallel_compile_and_content_cache_reuse_and_invalidation() {
    let mut m = Module::new("cache_parallel");
    let sp = Span::synthetic();
    let mut prev_id = None;
    for i in 0..16u32 {
        let mut f = Function::new(format!("stage_{i}"), Type::I32, sp);
        let x = f.add_param("x", Type::I32, false, sp);
        let bb0 = f.add_block();
        if let Some(callee) = prev_id {
            let tmp = f.add_local("t", Type::I32, false, sp);
            let bb1 = f.add_block();
            f.block_mut(bb0).set_term(Terminator::Call {
                callee: Operand::FuncRef(callee),
                args: vec![Operand::copy_local(x)],
                dst: Some(Place::local(tmp)),
                next: bb1,
                span: sp,
            });
            f.block_mut(bb1).set_term(Terminator::Return {
                value: Operand::copy_local(tmp),
                span: sp,
            });
        } else {
            f.block_mut(bb0).set_term(Terminator::Return {
                value: Operand::copy_local(x),
                span: sp,
            });
        }
        prev_id = Some(m.add_function(f));
    }
    slime_mir::verify_all(&mut m).expect("verify chain");
    let root = prev_id.expect("root");
    let shared_cache = Arc::new(ContentCodeCache::default());

    let mut s1 = TieredSession::new_verified(
        m.clone(),
        TieredOptions {
            compile_threads: 4,
            cache: Arc::clone(&shared_cache),
            ..TieredOptions::default()
        },
    )
    .expect("s1");
    assert_eq!(s1.compile_reachable(root).expect("parallel compile"), 16);
    assert_eq!(s1.stats().cache_hits, 0);
    assert_eq!(shared_cache.stats().entries, 16);
    assert_eq!(s1.call(root, vec![Value::I32(42)], &mut NullCapabilities).expect("s1"), Value::I32(42));

    // Second session sharing the same content cache compiles 0 functions.
    let mut s2 = TieredSession::new_verified(
        m.clone(),
        TieredOptions {
            compile_threads: 4,
            cache: Arc::clone(&shared_cache),
            ..TieredOptions::default()
        },
    )
    .expect("s2");
    assert_eq!(s2.compile_reachable(root).expect("cached compile"), 0);
    assert_eq!(s2.stats().cache_hits, 16);
    assert_eq!(s2.call(root, vec![Value::I32(99)], &mut NullCapabilities).expect("s2"), Value::I32(99));

    // Explicit invalidation forces a fresh compilation.
    shared_cache.clear();
    assert_eq!(shared_cache.stats().entries, 0);
    s2.invalidate_all();
    assert_eq!(s2.compiled_count(), 0);
    assert_eq!(s2.compile_reachable(root).expect("recompiled"), 16);
    assert_eq!(s2.call(root, vec![Value::I32(7)], &mut NullCapabilities).expect("s2 after"), Value::I32(7));
}

#[test]
fn ninety_five_k_live_swap_under_40ms() {
    let mut m = build_sized_module(1_900, 24);
    slime_mir::verify_all(&mut m).expect("verify 95k");
    let mut jit = LiveSession::new(
        m.clone(),
        JitOptions {
            verify_mode: VerifyMode::Full,
            ..Default::default()
        },
    )
    .expect("eager 95k");
    let span = m.functions[100].span;
    let make_fn = |factor: i32, use_mul: bool| {
        let mut f = Function::new("fn_100", Type::I32, span);
        f.id = m.functions[100].id;
        let x = f.add_param("x", Type::I32, false, span);
        let r = f.add_local("r", Type::I32, false, span);
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(r),
            rvalue: Rvalue::BinaryOp {
                op: if use_mul { BinOp::CheckedMul } else { BinOp::CheckedAdd },
                lhs: Operand::copy_local(x),
                rhs: Operand::Const(ConstValue::I32(factor)),
            },
            span,
        });
        f.block_mut(bb).set_term(Terminator::Return {
            value: Operand::copy_local(r),
            span,
        });
        f
    };

    let rep_struct = jit.hot_swap_function(make_fn(3, true)).expect("struct swap");
    assert_eq!(jit.call_by_name("fn_100", vec![Value::I32(7)]).expect("patched"), Value::I32(21));
    let rep_scalar = jit.hot_swap_function(make_fn(5, true)).expect("scalar swap");
    assert_eq!(jit.call_by_name("fn_100", vec![Value::I32(7)]).expect("patched 2"), Value::I32(35));
    assert!(rep_scalar.reused_code);
    eprintln!(
        "95k SWAP: struct={:.2}ms (verify={:.2}ms compile={:.2}ms) scalar={:.2}ms (verify={:.2}ms compile={:.2}ms)",
        rep_struct.total_time.as_secs_f64() * 1000.0,
        rep_struct.verify_time.as_secs_f64() * 1000.0,
        rep_struct.compile_time.as_secs_f64() * 1000.0,
        rep_scalar.total_time.as_secs_f64() * 1000.0,
        rep_scalar.verify_time.as_secs_f64() * 1000.0,
        rep_scalar.compile_time.as_secs_f64() * 1000.0,
    );
    assert!(
        rep_struct.total_time.as_secs_f64() * 1000.0 < 40.0,
        "95k structural hot-swap exceeded 40 ms: {:?}",
        rep_struct.total_time
    );
    assert!(
        rep_scalar.total_time.as_secs_f64() * 1000.0 < 40.0,
        "95k scalar hot-swap exceeded 40 ms: {:?}",
        rep_scalar.total_time
    );
}

#[derive(Default)]
struct StatefulTestProvider {
    secret: i32,
}

impl CapabilityProvider for StatefulTestProvider {
    fn call(&mut self, _cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        if method == "bump" {
            let delta = match args.first() {
                Some(Value::I32(n)) => *n,
                _ => 1,
            };
            self.secret += delta;
        }
        Ok(Value::I32(self.secret))
    }
}

#[test]
fn thousand_tests_isolation_and_single_private_method_rebuild_count() {
    let sp = Span::synthetic();
    let make_suite = |private_bonus: i32| {
        let mut m = Module::new("suite_1000");
        let g = m.add_global(GlobalDef {
            id: GlobalId(0),
            name: "g_counter".into(),
            ty: Type::I32,
            init: ConstValue::I32(0),
            is_param: false,
            is_mut: true,
            span: sp,
        });
        let mut priv_fn = Function::new("private_method", Type::I32, sp);
        priv_fn.is_pub = false;
        let x = priv_fn.add_param("x", Type::I32, false, sp);
        let r = priv_fn.add_local("r", Type::I32, false, sp);
        let bb = priv_fn.add_block();
        priv_fn.block_mut(bb).push(Statement::Assign {
            place: Place::local(r),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(x),
                rhs: Operand::Const(ConstValue::I32(private_bonus)),
            },
            span: sp,
        });
        priv_fn.block_mut(bb).set_term(Terminator::Return {
            value: Operand::copy_local(r),
            span: sp,
        });
        let priv_id = m.add_function(priv_fn);

        // 1,000 test functions: each reads global (must be 0!), mutates global to 999,
        // calls provider bump(1) (must return 1 on fresh provider!), and calls private_method(i).
        for i in 0..1_000i32 {
            let mut t = Function::new(format!("__test_{i}"), Type::I32, sp);
            t.needs.insert("State");
            let gv = t.add_local("gv", Type::I32, false, sp);
            let pv = t.add_local("pv", Type::I32, false, sp);
            let mv = t.add_local("mv", Type::I32, false, sp);
            let s1 = t.add_local("s1", Type::I32, false, sp);
            let s2 = t.add_local("s2", Type::I32, false, sp);
            let b0 = t.add_block();
            let b1 = t.add_block();
            t.block_mut(b0).push(Statement::Assign {
                place: Place::local(gv),
                rvalue: Rvalue::ReadGlobal(g),
                span: sp,
            });
            t.block_mut(b0).push(Statement::WriteGlobal {
                global: g,
                value: Operand::Const(ConstValue::I32(999 + i)),
                span: sp,
            });
            t.block_mut(b0).push(Statement::CapabilityCall {
                cap: "State".into(),
                method: "bump".into(),
                args: vec![Operand::Const(ConstValue::I32(1))],
                dst: Some(Place::local(pv)),
                span: sp,
            });
            t.block_mut(b0).set_term(Terminator::Call {
                callee: Operand::FuncRef(priv_id),
                args: vec![Operand::Const(ConstValue::I32(i))],
                dst: Some(Place::local(mv)),
                next: b1,
                span: sp,
            });
            t.block_mut(b1).push(Statement::Assign {
                place: Place::local(s1),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::CheckedAdd,
                    lhs: Operand::copy_local(gv),
                    rhs: Operand::copy_local(pv),
                },
                span: sp,
            });
            t.block_mut(b1).push(Statement::Assign {
                place: Place::local(s2),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::CheckedAdd,
                    lhs: Operand::copy_local(s1),
                    rhs: Operand::copy_local(mv),
                },
                span: sp,
            });
            t.block_mut(b1).set_term(Terminator::Return {
                value: Operand::copy_local(s2),
                span: sp,
            });
            m.add_function(t);
        }
        (m, priv_id)
    };

    let (m0, priv_id) = make_suite(10);
    let mut session = LiveSession::new(
        m0.clone(),
        JitOptions {
            verify_mode: VerifyMode::Full,
            ..Default::default()
        },
    )
    .expect("compile 1000 tests");

    let run_all = |img: slime_cranelift::session::JitImage, bonus: i32| {
        for i in 0..1_000i32 {
            let mut inst = img.instantiate().expect("instantiate");
            if i == 0 {
                inst.trace_collections();
            }
            let mut provider = StatefulTestProvider::default();
            let got = inst
                .call(slime_mir::FuncId((i + 1) as u32), vec![], &mut provider)
                .expect("test call");
            // gv == 0 (isolated), pv == 1 (fresh provider), mv == i + bonus
            assert_eq!(got, Value::I32(1 + i + bonus), "isolation failure at test {i}");
            assert!(inst.take_stdout().is_empty());
        }
    };
    run_all(session.snapshot_image(), 10);

    // First scalar edit (10 -> 25) builds the parameterized template once (1 of 1,001 fns).
    let (m1, _) = make_suite(25);
    let rep_template = session
        .hot_swap_module_report(m1, || true)
        .expect("swap template")
        .expect("committed");
    assert_eq!(rep_template.changed_funcs, vec![priv_id]);
    assert_eq!(rep_template.rebuilt_funcs, vec![priv_id]);
    run_all(session.snapshot_image(), 25);

    // Second scalar edit (25 -> 40) reuses the compiled template: 0 functions rebuilt!
    let (m1b, _) = make_suite(40);
    let rep_scalar = session
        .hot_swap_module_report(m1b.clone(), || true)
        .expect("swap scalar")
        .expect("committed");
    assert_eq!(rep_scalar.changed_funcs, vec![priv_id]);
    assert_eq!(rep_scalar.rebuilt_funcs.len(), 0);
    assert_eq!(rep_scalar.literal_reused_funcs, vec![priv_id]);
    run_all(session.snapshot_image(), 40);

    // Change one private method structurally (add -> mul by 2): EXACTLY 1 function rebuilt!
    let mut m2 = m1b;
    let mut new_priv = Function::new("private_method", Type::I32, sp);
    new_priv.id = priv_id;
    let x = new_priv.add_param("x", Type::I32, false, sp);
    let r = new_priv.add_local("r", Type::I32, false, sp);
    let bb = new_priv.add_block();
    new_priv.block_mut(bb).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedMul,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::I32(2)),
        },
        span: sp,
    });
    new_priv.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp,
    });
    m2.functions[priv_id.index()] = new_priv;
    let rep_struct = session
        .hot_swap_module_report(m2.clone(), || true)
        .expect("swap struct")
        .expect("committed");
    assert_eq!(rep_struct.changed_funcs, vec![priv_id]);
    assert_eq!(rep_struct.rebuilt_funcs, vec![priv_id]);

    // Compare cached image against clean VM oracle on all 1,000 tests.
    let img = session.snapshot_image();
    let mut vm_mod = m2;
    slime_mir::verify_all(&mut vm_mod).expect("verify vm_mod");
    let vm_img = slime_vm::VmImage::new(&vm_mod);
    for i in 0..1_000i32 {
        let mut inst = img.instantiate().expect("instantiate");
        let mut jp = StatefulTestProvider::default();
        let got_jit = inst
            .call(slime_mir::FuncId((i + 1) as u32), vec![], &mut jp)
            .expect("jit");
        let mut vm = vm_img.instantiate();
        let mut vp = StatefulTestProvider::default();
        let got_vm = vm
            .call(slime_mir::FuncId((i + 1) as u32), vec![], &mut vp, None)
            .expect("vm");
        assert_eq!(got_jit, got_vm);
        assert_eq!(got_jit, Value::I32(1 + i * 2));
    }
}

#[test]
fn hundred_thousand_random_edits_match_clean_build() {
    let sp = Span::synthetic();
    let make_module = |k: i32, op: BinOp, struct_mode: bool| {
        let mut m = Module::new("edits_100k");
        let sid = m.add_struct(StructDef {
            id: StructId(0),
            name: "Pair".into(),
            fields: vec![
                FieldDef {
                    name: "a".into(),
                    ty: Type::I32,
                    span: sp,
                    default_value: None,
                },
                FieldDef {
                    name: "b".into(),
                    ty: Type::I32,
                    span: sp,
                    default_value: None,
                },
            ],
            is_copy: true,
            is_world: false,
            span: sp,
        });
        let _ = sid;
        let mut f = Function::new("target", Type::I32, sp);
        f.is_pub = true;
        let x = f.add_param("x", Type::I32, false, sp);
        let r = f.add_local("r", Type::I32, false, sp);
        let bb = f.add_block();
        if struct_mode {
            let neg = f.add_local("neg", Type::I32, false, sp);
            f.block_mut(bb).push(Statement::Assign {
                place: Place::local(neg),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::CheckedSub,
                    lhs: Operand::Const(ConstValue::I32(k)),
                    rhs: Operand::copy_local(x),
                },
                span: sp,
            });
            f.block_mut(bb).push(Statement::Assign {
                place: Place::local(r),
                rvalue: Rvalue::BinaryOp {
                    op,
                    lhs: Operand::copy_local(neg),
                    rhs: Operand::copy_local(x),
                },
                span: sp,
            });
        } else {
            f.block_mut(bb).push(Statement::Assign {
                place: Place::local(r),
                rvalue: Rvalue::BinaryOp {
                    op,
                    lhs: Operand::copy_local(x),
                    rhs: Operand::Const(ConstValue::I32(k)),
                },
                span: sp,
            });
        }
        f.block_mut(bb).set_term(Terminator::Return {
            value: Operand::copy_local(r),
            span: sp,
        });
        let fid = m.add_function(f);
        (m, fid)
    };

    let (base, fid) = make_module(1, BinOp::CheckedAdd, false);
    let mut patched = LiveSession::new(
        base,
        JitOptions {
            verify_mode: VerifyMode::Full,
            ..Default::default()
        },
    )
    .expect("session");

    let mut state = 0xfeed_face_b04c_0001u64;
    let mut next_u64 = || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };

    let mut last_valid = (1i32, BinOp::CheckedAdd, false);
    let mut structural_swaps = 0usize;
    let mut rejected_swaps = 0usize;
    let ops = [BinOp::CheckedAdd, BinOp::CheckedSub, BinOp::CheckedMul];

    for edit in 0..100_000usize {
        let roll = next_u64() % 100;
        if roll < 5 {
            // Invalid edit (signature mismatch or type error): must reject transactionally.
            let gen_before = patched.generation();
            let mut bad = make_module(0, BinOp::CheckedAdd, false).0.functions.pop().expect("fn");
            bad.id = fid;
            if roll % 2 == 0 {
                bad.ret_ty = Type::I64;
                assert!(matches!(
                    patched.hot_swap_function(bad),
                    Err(CraneliftError::SignatureMismatch { .. })
                ));
            } else {
                bad.blocks[0].terminator = Terminator::Return {
                    value: Operand::Const(ConstValue::Bool(true)),
                    span: sp,
                };
                assert!(matches!(
                    patched.hot_swap_function(bad),
                    Err(CraneliftError::Verify(_))
                ));
            }
            assert_eq!(patched.generation(), gen_before);
            rejected_swaps += 1;
        } else {
            let k = ((next_u64() % 200) as i32) - 100;
            let op = if roll < 95 {
                last_valid.1
            } else {
                ops[(next_u64() as usize) % ops.len()]
            };
            let struct_mode = if roll < 98 {
                last_valid.2
            } else {
                !last_valid.2
            };
            if op != last_valid.1 || struct_mode != last_valid.2 {
                structural_swaps += 1;
            }
            let (cand_mod, _) = make_module(k, op, struct_mode);
            let cand_fn = cand_mod.functions[fid.index()].clone();
            patched.hot_swap_function(cand_fn).expect("valid swap");
            last_valid = (k, op, struct_mode);
        }

        let x = ((next_u64() % 21) as i32) - 10;
        let got = patched
            .call_by_name("target", vec![Value::I32(x)])
            .expect("patched call");
        let (k, op, struct_mode) = last_valid;
        let expected_val = if struct_mode {
            let neg = k - x;
            match op {
                BinOp::CheckedAdd => neg + x,
                BinOp::CheckedSub => neg - x,
                _ => neg * x,
            }
        } else {
            match op {
                BinOp::CheckedAdd => x + k,
                BinOp::CheckedSub => x - k,
                _ => x * k,
            }
        };
        assert_eq!(got, Value::I32(expected_val), "mismatch at edit {edit} x={x} last_valid={last_valid:?}");
        // Periodically compare against a freshly built VM oracle on the exact same MIR.
        if edit % 5_000 == 0 {
            let (mut fresh_mod, _) = make_module(k, op, struct_mode);
            slime_mir::verify_all(&mut fresh_mod).expect("verify fresh");
            let mut vm = slime_vm::Vm::new(&fresh_mod);
            vm.config = VmConfig::default();
            let vm_got = vm.call_by_name("target", vec![Value::I32(x)]).expect("vm call");
            assert_eq!(got, vm_got, "patched vs clean mismatch at edit {edit}");
        }
    }
    assert!(
        patched.active_module_count() <= 2,
        "unbounded active bundles after 100k edits: {}",
        patched.active_module_count()
    );
    eprintln!(
        "100k EDITS: ok (structural_swaps={structural_swaps}, rejected={rejected_swaps}, active_bundles={})",
        patched.active_module_count()
    );
}

struct EchoCapProvider {
    seen: Option<Value>,
}

impl CapabilityProvider for EchoCapProvider {
    fn call(&mut self, _cap: &str, _method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        self.seen = args.first().cloned();
        Ok(Value::I64(1))
    }
}

fn build_cap_type_module(include_triple_first: bool) -> (Module, slime_mir::FuncId, Option<slime_mir::FuncId>) {
    let sp = Span::synthetic();
    let mut m = Module::new("cap_types");
    let pair_id = m.add_struct(StructDef {
        id: StructId(0),
        name: "PairI32".into(),
        fields: vec![
            FieldDef { name: "a".into(), ty: Type::I32, span: sp, default_value: None },
            FieldDef { name: "b".into(), ty: Type::I32, span: sp, default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp,
    });
    let triple_id = m.add_struct(StructDef {
        id: StructId(1),
        name: "TripleI64".into(),
        fields: vec![
            FieldDef { name: "x".into(), ty: Type::I64, span: sp, default_value: None },
            FieldDef { name: "y".into(), ty: Type::I64, span: sp, default_value: None },
            FieldDef { name: "z".into(), ty: Type::I64, span: sp, default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp,
    });

    let mut triple_fid = None;
    if include_triple_first {
        let mut ft = Function::new("send_triple", Type::I64, sp);
        ft.needs.insert("Echo");
        let t = ft.add_param("t", Type::Struct(triple_id), false, sp);
        let r = ft.add_local("r", Type::I64, false, sp);
        let bb = ft.add_block();
        ft.block_mut(bb).push(Statement::CapabilityCall {
            cap: "Echo".into(),
            method: "take".into(),
            args: vec![Operand::copy_local(t)],
            dst: Some(Place::local(r)),
            span: sp,
        });
        ft.block_mut(bb).set_term(Terminator::Return {
            value: Operand::copy_local(r),
            span: sp,
        });
        triple_fid = Some(m.add_function(ft));
    }

    let mut fp = Function::new("send_pair", Type::I64, sp);
    fp.needs.insert("Echo");
    let p = fp.add_param("p", Type::Struct(pair_id), false, sp);
    let r = fp.add_local("r", Type::I64, false, sp);
    let bb = fp.add_block();
    fp.block_mut(bb).push(Statement::CapabilityCall {
        cap: "Echo".into(),
        method: "take".into(),
        args: vec![Operand::copy_local(p)],
        dst: Some(Place::local(r)),
        span: sp,
    });
    fp.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp,
    });
    let pair_fid = m.add_function(fp);
    slime_mir::verify_all(&mut m).expect("verify cap_types");
    (m, pair_fid, triple_fid)
}

#[test]
fn round2_shared_cache_type_intern_isolation_stats_and_tx_swap() {
    // 1. Cross-session type_intern isolation (PairI32 vs TripleI64) + empty type_pool hit.
    let cache = Arc::new(ContentCodeCache::default());
    let (m1, pair_id_1, _) = build_cap_type_module(false);
    let (m2, pair_id_2, triple_id_2) = build_cap_type_module(true);
    let triple_id_2 = triple_id_2.expect("triple_id_2");
    let pair_val = Value::Struct {
        id: StructId(0),
        fields: vec![Value::I32(11), Value::I32(22)],
    };
    let triple_val = Value::Struct {
        id: StructId(1),
        fields: vec![Value::I64(101), Value::I64(202), Value::I64(303)],
    };

    let mut s1 = TieredSession::new_verified(
        m1.clone(),
        TieredOptions {
            call_threshold: 1,
            osr_threshold: 0,
            cache: Arc::clone(&cache),
            ..TieredOptions::default()
        },
    )
    .expect("s1");
    let mut cap1 = EchoCapProvider { seen: None };
    assert_eq!(s1.call(pair_id_1, vec![pair_val.clone()], &mut cap1).expect("s1 pair"), Value::I64(1));
    assert_eq!(cap1.seen, Some(pair_val.clone()));

    // Identical module with fresh empty type_pool hits cache and still populates type_pool.
    let mut s_same = TieredSession::new_verified(
        m1.clone(),
        TieredOptions {
            call_threshold: 1,
            osr_threshold: 0,
            cache: Arc::clone(&cache),
            ..TieredOptions::default()
        },
    )
    .expect("s_same");
    let mut cap_same = EchoCapProvider { seen: None };
    assert_eq!(s_same.compile_reachable(pair_id_1).expect("s_same compile"), 0);
    assert_eq!(s_same.call(pair_id_1, vec![pair_val.clone()], &mut cap_same).expect("s_same pair"), Value::I64(1));
    assert_eq!(cap_same.seen, Some(pair_val.clone()));

    // Different interning order: s2 interns TripleI64 -> 0 before looking up send_pair.
    let mut s2 = TieredSession::new_verified(
        m2.clone(),
        TieredOptions {
            call_threshold: 1,
            osr_threshold: 0,
            cache: Arc::clone(&cache),
            ..TieredOptions::default()
        },
    )
    .expect("s2");
    let mut cap2 = EchoCapProvider { seen: None };
    assert_eq!(s2.call(triple_id_2, vec![triple_val.clone()], &mut cap2).expect("s2 triple"), Value::I64(1));
    assert_eq!(cap2.seen, Some(triple_val.clone()));
    assert_eq!(s2.call(pair_id_2, vec![pair_val.clone()], &mut cap2).expect("s2 pair"), Value::I64(1));
    assert_eq!(cap2.seen, Some(pair_val.clone()), "type_intern collision corrupted PairI32");

    // Ordinary full-function JIT call must NOT increment osr_entries.
    assert_eq!(s1.stats().osr_entries, 0, "full JIT call incremented osr_entries: {:?}", s1.stats());
    assert!(s1.stats().jit_calls >= 1);

    // LiveSession::new_with_cache + hot_swap_function must not corrupt type_pool either.
    let live_cache = Arc::new(ContentCodeCache::default());
    let mut l1 = LiveSession::new_with_cache(m1.clone(), JitOptions::default(), Arc::clone(&live_cache)).expect("l1");
    let mut lcap = EchoCapProvider { seen: None };
    assert_eq!(l1.call_by_name_with_caps("send_pair", vec![pair_val.clone()], &mut lcap).expect("l1"), Value::I64(1));
    assert_eq!(lcap.seen, Some(pair_val.clone()));

    let mut l2 = LiveSession::new_with_cache(m2.clone(), JitOptions::default(), Arc::clone(&live_cache)).expect("l2");
    assert_eq!(l2.call_by_name_with_caps("send_triple", vec![triple_val.clone()], &mut lcap).expect("l2 triple"), Value::I64(1));
    assert_eq!(lcap.seen, Some(triple_val));
    let pair_cand = m2.functions[pair_id_2.index()].clone();
    l2.hot_swap_function(pair_cand).expect("l2 swap");
    assert_eq!(l2.call_by_name_with_caps("send_pair", vec![pair_val.clone()], &mut lcap).expect("l2 pair"), Value::I64(1));
    assert_eq!(lcap.seen, Some(pair_val), "LiveSession cache hit corrupted PairI32");

    // 2. Transactional TieredSession::hot_swap_function on compile failure (extern_fns/invalid).
    let mut m_tx = build_sized_module(2, 4);
    slime_mir::verify_all(&mut m_tx).expect("verify m_tx");
    let mut ts = TieredSession::new_verified(
        m_tx.clone(),
        TieredOptions {
            call_threshold: 1,
            osr_threshold: 0,
            ..TieredOptions::default()
        },
    )
    .expect("ts");
    let before_val = ts.call_by_name("fn_0", vec![Value::I32(10)]).expect("before swap");
    let before_gen = ts.stats().generation;
    let mut bad_fn = m_tx.functions[0].clone();
    bad_fn.blocks[0].stmts.push(Statement::Assign {
        place: Place::local(slime_mir::LocalId(0)),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(true))),
        span: Span::synthetic(),
    });
    assert!(ts.hot_swap_function(bad_fn).is_err());
    assert_eq!(ts.stats().generation, before_gen);
    assert!(ts.is_compiled(slime_mir::FuncId(0)));
    assert_eq!(ts.call_by_name("fn_0", vec![Value::I32(10)]).expect("after failed swap"), before_val);

    // 3. extern_fns guard: compile_reachable must refuse modules with extern_fns.
    let mut m_ext = build_sized_module(1, 2);
    m_ext.extern_fns.push(slime_mir::ExternFnDef {
        id: slime_mir::ExternFnId(0),
        symbol: "fake_sym".into(),
        library: None,
        params: vec![],
        param_is_mut_ptr: vec![],
        ret: Type::Unit,
    });
    let mut ts_ext = TieredSession::new_verified(m_ext, TieredOptions::default()).expect("ts_ext");
    assert!(ts_ext.compile_reachable(slime_mir::FuncId(0)).is_err());
}
