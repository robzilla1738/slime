//! Baseline proof & B04 verification for a 95,000-line dev module:
//! - instant start (`< 100 ms` from verified MIR to first line executing)
//! - single-function live swap (`< 40 ms` at 95,000 lines under VerifyMode::Full)

use std::time::Instant;

use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_mir::{
    BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator, Type,
};
use slime_vm::Value;

/// Build a synthetic verified MIR module representing ~95,000 lines of Slime:
/// 1,900 functions * ~50 MIR statements (~50 source lines equivalent each).
fn build_95k_line_module(func_count: usize, stmts_per_fn: usize) -> Module {
    let mut m = Module::new("scale_95k");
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

#[test]
#[ignore = "baseline measurement; run explicitly with --ignored --nocapture"]
fn baseline_95k_eager_start_and_hot_swap_latency() {
    let func_count = 1_900;
    let stmts_per_fn = 24; // ~48 assigns + locals = ~50 lines per fn => ~95,000 lines
    let mut m = build_95k_line_module(func_count, stmts_per_fn);
    let verify_t0 = Instant::now();
    slime_mir::verify_all(&mut m).expect("verify 95k");
    let verify_ms = verify_t0.elapsed().as_secs_f64() * 1000.0;

    let start_t0 = Instant::now();
    let mut jit = LiveSession::new(
        m.clone(),
        JitOptions {
            verify_mode: VerifyMode::Full,
            ..Default::default()
        },
    )
    .expect("eager LiveSession::new");
    let first = jit.call_by_name("fn_0", vec![Value::I32(10)]).expect("call fn_0");
    let start_ms = start_t0.elapsed().as_secs_f64() * 1000.0;
    let expected_sum: i32 = (0..stmts_per_fn).map(|si| (si % 7) as i32).sum();
    assert_eq!(first, Value::I32(10 + expected_sum));

    // Structural edit on a single function (replace body with a loop-free multiply+add).
    let span = m.functions[100].span;
    let mut edited = Function::new("fn_100", Type::I32, span);
    edited.id = m.functions[100].id;
    let x = edited.add_param("x", Type::I32, false, span);
    let r = edited.add_local("r", Type::I32, false, span);
    let bb = edited.add_block();
    edited.block_mut(bb).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedMul,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::I32(3)),
        },
        span,
    });
    edited.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span,
    });

    let rep = jit.hot_swap_function(edited).expect("hot_swap_function");
    assert_eq!(jit.call_by_name("fn_100", vec![Value::I32(7)]).expect("call patched"), Value::I32(21));

    // Scalar-only edit (should reuse machine code).
    let mut edited2 = Function::new("fn_100", Type::I32, span);
    edited2.id = m.functions[100].id;
    let x2 = edited2.add_param("x", Type::I32, false, span);
    let r2 = edited2.add_local("r", Type::I32, false, span);
    let bb2 = edited2.add_block();
    edited2.block_mut(bb2).push(Statement::Assign {
        place: Place::local(r2),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedMul,
            lhs: Operand::copy_local(x2),
            rhs: Operand::Const(ConstValue::I32(5)),
        },
        span,
    });
    edited2.block_mut(bb2).set_term(Terminator::Return {
        value: Operand::copy_local(r2),
        span,
    });
    let rep2 = jit.hot_swap_function(edited2).expect("scalar hot_swap_function");
    assert_eq!(jit.call_by_name("fn_100", vec![Value::I32(7)]).expect("call patched 2"), Value::I32(35));

    eprintln!(
        "BASELINE 95k: funcs={func_count} verify_all={verify_ms:.2}ms eager_start={start_ms:.2}ms \
         swap_struct_total={:.2}ms (verify={:.2}ms compile={:.2}ms swap={:.2}ms reused={}) \
         swap_scalar_total={:.2}ms (verify={:.2}ms compile={:.2}ms swap={:.2}ms reused={})",
        rep.total_time.as_secs_f64() * 1000.0,
        rep.verify_time.as_secs_f64() * 1000.0,
        rep.compile_time.as_secs_f64() * 1000.0,
        rep.swap_time.as_secs_f64() * 1000.0,
        rep.reused_code,
        rep2.total_time.as_secs_f64() * 1000.0,
        rep2.verify_time.as_secs_f64() * 1000.0,
        rep2.compile_time.as_secs_f64() * 1000.0,
        rep2.swap_time.as_secs_f64() * 1000.0,
        rep2.reused_code,
    );
}
