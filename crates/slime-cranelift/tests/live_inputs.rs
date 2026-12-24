//! Exact body comparisons, scalar input ownership, and transactional reuse.
use slime_cranelift::{CraneliftError, JitOptions, LiveSession, VerifyMode};
use slime_mir::{
    BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator, Type,
};
use slime_vm::Value;
use std::sync::Weak;

fn calculate(op: BinOp, first: i32, second: i32, span: Span) -> Function {
    let mut f = Function::new("calculate", Type::I32, span);
    f.is_no_alloc = true;
    let value = f.add_local("result", Type::I32, false, span);
    let block = f.add_block();
    f.block_mut(block).push(Statement::Assign {
        place: Place::local(value),
        rvalue: Rvalue::BinaryOp {
            op,
            lhs: Operand::Const(ConstValue::I32(first)),
            rhs: Operand::Const(ConstValue::I32(second)),
        },
        span,
    });
    f.block_mut(block).set_term(Terminator::Return {
        value: Operand::copy_local(value),
        span,
    });
    f
}

#[test]
fn pinned_edits_share_code_and_keep_distinct_inputs() {
    let mut m = Module::new("constants");
    let span = Span::synthetic();
    let mut edit = calculate(BinOp::CheckedSub, 0, 0, span);
    let id = m.add_function(edit.clone());
    let mut jit = LiveSession::new(
        m,
        JitOptions {
            verify_mode: VerifyMode::Full,
            ..Default::default()
        },
    )
    .expect("compile");
    let mut snapshots = Vec::new();
    let mut previous = None;
    for (a, b) in [(17, 17), (61, 11), (-8, 5), (0, -19)] {
        edit = calculate(BinOp::CheckedSub, a, b, span);
        edit.id = id;
        let report = jit.hot_swap_function(edit.clone()).expect("edit");
        assert_eq!(report.reused_code, previous.is_some());
        let bundle = jit.epoch_module_weak(id).expect("compiled bundle");
        if let Some(earlier) = previous.as_ref() {
            assert!(
                Weak::ptr_eq(earlier, &bundle),
                "scalar change rebuilt identical code"
            );
        }
        previous = Some(bundle);
        snapshots.push((jit.pin_epoch(), a - b));
    }
    let old = previous.expect("previous bundle");
    let generation = jit.generation();
    let mut malformed = edit.clone();
    let Statement::Assign {
        rvalue: Rvalue::BinaryOp { rhs, .. },
        ..
    } = &mut malformed.blocks[0].stmts[0]
    else {
        panic!("assignment")
    };
    *rhs = Operand::Const(ConstValue::U32(19));
    assert!(matches!(
        jit.hot_swap_function(malformed),
        Err(CraneliftError::Verify(_))
    ));
    assert_eq!(jit.generation(), generation);
    assert_eq!(
        jit.call_by_name("calculate", vec![]).expect("rollback"),
        Value::I32(19)
    );

    for (op, location) in [
        (BinOp::CheckedAdd, span),
        (BinOp::CheckedAdd, Span::new(0, 5, 8)),
    ] {
        let before = jit.epoch_module_weak(id).expect("old bundle");
        let mut changed = calculate(op, -8, 5, location);
        changed.id = id;
        let report = jit.hot_swap_function(changed).expect("structural edit");
        assert!(!report.reused_code);
        assert!(!Weak::ptr_eq(
            &before,
            &jit.epoch_module_weak(id).expect("new bundle")
        ));
        assert_eq!(
            jit.call_by_name("calculate", vec![]).expect("new result"),
            Value::I32(-3)
        );
    }
    drop(jit);
    std::thread::scope(|scope| {
        for (pin, expected) in snapshots {
            scope.spawn(move || {
                let got = LiveSession::invoke_stateless_in_epoch(&pin, 64, id, vec![])
                    .expect("pinned call");
                assert_eq!(got, Value::I32(expected));
            });
        }
    });
    assert!(
        old.upgrade().is_none(),
        "last snapshot leaked a code bundle"
    );
}

#[test]
fn live_float_literals_preserve_signed_zero_and_nan_bits() {
    let mut m = Module::new("bits");
    let span = Span::synthetic();
    let mut f = Function::new("value", Type::F32, span);
    let entry = f.add_block();
    let result = |bits| Terminator::Return {
        value: Operand::Const(ConstValue::F32(f32::from_bits(bits))),
        span,
    };
    f.block_mut(entry).set_term(result(0));
    f.id = m.add_function(f.clone());
    let mut jit = LiveSession::new(m, JitOptions::default()).expect("compile");
    for bits in [0x8000_0000, 0, 0x7fc0_1234, 0xffc0_4321, 1] {
        f.block_mut(entry).set_term(result(bits));
        jit.hot_swap_function(f.clone()).expect("edit");
        let value = jit.call_by_name("value", vec![]).expect("read");
        assert!(value.bit_eq(&Value::F32(f32::from_bits(bits))));
    }
}
