//! An arithmetic return on one path cannot justify rewriting raw payloads on another.
use slime_llvm::{emit_module, CodegenOptions, Target};
use slime_mir::{
    verify_all, AggregateKind, BinOp, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};

fn branch_module(raw: bool) -> Module {
    let s = Span::synthetic();
    let result = Type::Tuple(vec![Type::F64, Type::F32]);
    let mut f = Function::new("branch_pair", result.clone(), s);
    f.is_pub = true;
    let first = f.add_param("first", Type::Bool, false, s);
    let x = f.add_param("x", Type::F64, false, s);
    let y = f.add_param("y", Type::F32, false, s);
    let t = f.add_local("t", Type::F64, true, s);
    let u = f.add_local("u", Type::F32, true, s);
    let out = f.add_local("out", result, true, s);
    let entry = f.add_block();
    let yes = f.add_block();
    let no = f.add_block();
    for (dst, src) in [(t, x), (u, y)] {
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(dst),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FDiv,
                lhs: Operand::copy_local(src),
                rhs: Operand::copy_local(src),
            },
            span: s,
        });
    }
    f.block_mut(entry).set_term(Terminator::Branch {
        cond: Operand::copy_local(first),
        then_block: yes,
        else_block: no,
        span: s,
    });
    for bb in [yes, no] {
        let last = if raw && bb == no { y } else { u };
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Tuple,
                operands: vec![Operand::copy_local(t), Operand::copy_local(last)],
            },
            span: s,
        });
        f.block_mut(bb).set_term(Terminator::Return {
            value: Operand::copy_local(out),
            span: s,
        });
    }
    let mut m = Module::new("branches");
    m.add_function(f);
    verify_all(&mut m).expect("valid mixed precision arithmetic and raw returns");
    m
}

#[test]
fn mixed_precision_raw_path_disables_deferral_for_the_entire_function() {
    for target in [Target::Native, Target::Wasm32] {
        for raw in [false, true] {
            let options = CodegenOptions {
                target,
                tree_shake: false,
                profile: slime_mir::BuildProfile::Release,
                ..CodegenOptions::default()
            };
            let ir = emit_module(&branch_module(raw), &options)
                .expect("lower mixed type tuple")
                .llvm_ir;
            let body = ir
                .split("define ")
                .find(|b| b.lines().next().is_some_and(|s| s.contains("branch_pair")))
                .expect("emitted body")
                .split("\n}")
                .next()
                .expect("function body");
            for (ty, mask) in [("float", "2139095040"), ("double", "9218868437227405312")] {
                let immediate = body.matches(&format!("fcmp uno {ty} ")).count();
                let deferred = body.matches(mask).count();
                let expected = if raw { (1, 0) } else { (0, 2) };
                assert_eq!(
                    (immediate, deferred),
                    expected,
                    "{target:?} raw={raw} {ty}\n{body}"
                );
            }
        }
    }
}
