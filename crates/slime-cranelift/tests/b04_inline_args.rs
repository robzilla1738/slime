//! B04 regression tests for inline (`<= 8` words) and spilled (`> 8` words)
//! isolated tiered call argument buffers, including aggregate parameters.

use slime_cranelift::{JitOptions, TieredOptions, TieredSession, VerifyMode};
use slime_mir::{
    verify_all, BinOp, FieldDef, Function, Module, Operand, Place, Rvalue, Span, Statement,
    StructDef, StructId, Terminator, Type,
};
use slime_vm::{NullCapabilities, Value, Vm};

fn build_sum_fn(name: &str, count: usize, struct_id: Option<StructId>) -> Module {
    let mut m = Module::new(name);
    let sp = Span::synthetic();
    if let Some(sid) = struct_id {
        m.add_struct(StructDef {
            id: sid,
            name: "Pair".into(),
            fields: vec![
                FieldDef { name: "a".into(), ty: Type::I64, default_value: None, span: sp },
                FieldDef { name: "b".into(), ty: Type::I64, default_value: None, span: sp },
            ],
            is_copy: true,
            is_world: false,
            span: sp,
        });
    }
    let mut f = Function::new("entry", Type::I64, sp);
    f.is_pub = true;
    let mut params = Vec::new();
    for i in 0..count {
        let ty = match (i, struct_id) {
            (0, Some(sid)) => Type::Struct(sid),
            _ => Type::I64,
        };
        params.push(f.add_param(format!("p{i}"), ty, false, sp));
    }
    let acc = f.add_local("acc", Type::I64, true, sp);
    let bb = f.add_block();
    if struct_id.is_some() {
        let f0 = f.add_local("f0", Type::I64, false, sp);
        let f1 = f.add_local("f1", Type::I64, false, sp);
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(f0),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(params[0]).field(0))),
            span: sp,
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(f1),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(params[0]).field(1))),
            span: sp,
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(acc),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(f0),
                rhs: Operand::copy_local(f1),
            },
            span: sp,
        });
    } else if let Some(&p0) = params.first() {
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(acc),
            rvalue: Rvalue::Use(Operand::copy_local(p0)),
            span: sp,
        });
    } else {
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(acc),
            rvalue: Rvalue::Use(Operand::Const(slime_mir::ConstValue::I64(42))),
            span: sp,
        });
    }
    for &p in params.iter().skip(1) {
        let next = f.add_local("next", Type::I64, false, sp);
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(next),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(acc),
                rhs: Operand::copy_local(p),
            },
            span: sp,
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(acc),
            rvalue: Rvalue::Use(Operand::copy_local(next)),
            span: sp,
        });
    }
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(acc),
        span: sp,
    });
    m.add_function(f);
    verify_all(&mut m).expect("valid module");
    m
}

#[test]
fn inline_and_spilled_arg_buffers_match_vm() {
    for (count, with_agg) in [(0, false), (1, false), (8, false), (9, false), (12, false), (8, true), (10, true)] {
        let m = build_sum_fn(
            &format!("args_{count}_{with_agg}"),
            count,
            with_agg.then_some(StructId(0)),
        );
        let args: Vec<Value> = (0..count)
            .map(|i| {
                let v = (i as i64 + 1) * 10;
                if i == 0 && with_agg {
                    Value::Struct {
                        id: StructId(0),
                        fields: vec![Value::I64(v), Value::I64(3)],
                    }
                } else {
                    Value::I64(v)
                }
            })
            .collect();
        let mut vm = Vm::new(&m);
        let want = vm
            .call_by_name_with_caps("entry", args.clone(), &mut NullCapabilities, None)
            .expect("vm result");
        let mut tiered = TieredSession::new_verified(
            m,
            TieredOptions {
                call_threshold: 1,
                jit_options: JitOptions {
                    verify_mode: VerifyMode::Full,
                    ..JitOptions::default()
                },
                ..TieredOptions::default()
            },
        )
        .expect("tiered session");
        // Warm to trigger compilation, then invoke isolated JIT call path.
        for _ in 0..3 {
            let got = tiered
                .call_by_name_with_caps("entry", args.clone(), &mut NullCapabilities)
                .expect("tiered result");
            assert_eq!(got, want, "count={count} with_agg={with_agg}");
        }
        assert!(tiered.stats().jit_calls >= 1, "expected JIT call for count={count} with_agg={with_agg}");
    }
}
