//! End-to-end LLVM IR attribute tests verifying Tarjan SCC call closure
//! matches recursion, mutual-recursion, caller-of-cycle, pure DAG, and
//! trapping-callee semantics.
#![allow(clippy::unwrap_used, missing_docs)]

use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target};
use slime_mir::{
    BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator,
    TrapCode, Type,
};

fn sp() -> Span {
    Span::synthetic()
}

fn fn_attr_group<'a>(ir: &'a str, fn_name: &str) -> &'a str {
    let needle = format!("@{fn_name}(");
    let line = ir
        .lines()
        .find(|l| l.starts_with("define ") && l.contains(&needle))
        .unwrap_or_else(|| panic!("missing function `{fn_name}` in IR:\n{ir}"));
    let (_, rest) = line.rsplit_once('#').expect("attribute group ref");
    let group_id = rest.split_whitespace().next().expect("group id");
    let prefix = format!("attributes #{group_id} = {{ ");
    ir.lines()
        .find(|l| l.starts_with(&prefix))
        .unwrap_or_else(|| panic!("missing {prefix} in IR:\n{ir}"))
}

#[test]
fn scc_closure_emits_sound_attrs_across_dag_cycles_and_callers() {
    let mut m = Module::new("r18_scc");

    // pure_leaf(x) = x + 1 (wrapping) -> pure acyclic
    let mut leaf = Function::new("pure_leaf", Type::I32, sp());
    leaf.is_pub = true;
    let lx = leaf.add_param("x", Type::I32, false, sp());
    let lr = leaf.add_local("r", Type::I32, false, sp());
    let lbb = leaf.add_block();
    leaf.entry_block = lbb;
    leaf.block_mut(lbb).push(Statement::Assign {
        place: Place::local(lr),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(lx),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(),
    });
    leaf.block_mut(lbb).set_term(Terminator::Return {
        value: Operand::copy_local(lr),
        span: sp(),
    });
    let leaf_id = m.add_function(leaf);

    // dag_caller(x) -> pure_leaf(x) -> pure acyclic
    let mut dag = Function::new("dag_caller", Type::I32, sp());
    dag.is_pub = true;
    let dx = dag.add_param("x", Type::I32, false, sp());
    let dr = dag.add_local("r", Type::I32, false, sp());
    let db0 = dag.add_block();
    let db1 = dag.add_block();
    dag.entry_block = db0;
    dag.block_mut(db0).set_term(Terminator::Call {
        callee: Operand::FuncRef(leaf_id),
        args: vec![Operand::copy_local(dx)],
        dst: Some(Place::local(dr)),
        next: db1,
        span: sp(),
    });
    dag.block_mut(db1).set_term(Terminator::Return {
        value: Operand::copy_local(dr),
        span: sp(),
    });
    m.add_function(dag);

    // self_rec(x) -> self_rec(x) -> recursive, NOT willreturn / memory(none)
    let mut self_rec = Function::new("self_rec", Type::I32, sp());
    self_rec.is_pub = true;
    let sx = self_rec.add_param("x", Type::I32, false, sp());
    let sr = self_rec.add_local("r", Type::I32, false, sp());
    let sb0 = self_rec.add_block();
    let sb1 = self_rec.add_block();
    self_rec.entry_block = sb0;
    let self_rec_id = m.add_function(self_rec);
    m.functions[self_rec_id.index()].block_mut(sb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(self_rec_id),
        args: vec![Operand::copy_local(sx)],
        dst: Some(Place::local(sr)),
        next: sb1,
        span: sp(),
    });
    m.functions[self_rec_id.index()].block_mut(sb1).set_term(Terminator::Return {
        value: Operand::copy_local(sr),
        span: sp(),
    });

    // mut_a(x) -> mut_b(x), mut_b(x) -> mut_a(x), mut_caller(x) -> mut_a(x)
    let mut mut_a = Function::new("mut_a", Type::I32, sp());
    mut_a.is_pub = true;
    let ax = mut_a.add_param("x", Type::I32, false, sp());
    let ar = mut_a.add_local("r", Type::I32, false, sp());
    let ab0 = mut_a.add_block();
    let ab1 = mut_a.add_block();
    mut_a.entry_block = ab0;
    let mut_a_id = m.add_function(mut_a);

    let mut mut_b = Function::new("mut_b", Type::I32, sp());
    mut_b.is_pub = true;
    let bx = mut_b.add_param("x", Type::I32, false, sp());
    let br = mut_b.add_local("r", Type::I32, false, sp());
    let bb0 = mut_b.add_block();
    let bb1 = mut_b.add_block();
    mut_b.entry_block = bb0;
    let mut_b_id = m.add_function(mut_b);

    m.functions[mut_a_id.index()].block_mut(ab0).set_term(Terminator::Call {
        callee: Operand::FuncRef(mut_b_id),
        args: vec![Operand::copy_local(ax)],
        dst: Some(Place::local(ar)),
        next: ab1,
        span: sp(),
    });
    m.functions[mut_a_id.index()].block_mut(ab1).set_term(Terminator::Return {
        value: Operand::copy_local(ar),
        span: sp(),
    });
    m.functions[mut_b_id.index()].block_mut(bb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(mut_a_id),
        args: vec![Operand::copy_local(bx)],
        dst: Some(Place::local(br)),
        next: bb1,
        span: sp(),
    });
    m.functions[mut_b_id.index()].block_mut(bb1).set_term(Terminator::Return {
        value: Operand::copy_local(br),
        span: sp(),
    });

    let mut mut_caller = Function::new("mut_caller", Type::I32, sp());
    mut_caller.is_pub = true;
    let mcx = mut_caller.add_param("x", Type::I32, false, sp());
    let mcr = mut_caller.add_local("r", Type::I32, false, sp());
    let mcb0 = mut_caller.add_block();
    let mcb1 = mut_caller.add_block();
    mut_caller.entry_block = mcb0;
    mut_caller.block_mut(mcb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(mut_a_id),
        args: vec![Operand::copy_local(mcx)],
        dst: Some(Place::local(mcr)),
        next: mcb1,
        span: sp(),
    });
    mut_caller.block_mut(mcb1).set_term(Terminator::Return {
        value: Operand::copy_local(mcr),
        span: sp(),
    });
    m.add_function(mut_caller);

    // trap_leaf() traps; trap_caller() calls trap_leaf() -> neither is pure/willreturn.
    let mut trap_leaf = Function::new("trap_leaf", Type::I32, sp());
    trap_leaf.is_pub = true;
    let tb0 = trap_leaf.add_block();
    trap_leaf.entry_block = tb0;
    trap_leaf.block_mut(tb0).set_term(Terminator::Trap {
        code: TrapCode::IntegerOverflow,
        span: sp(),
    });
    let trap_leaf_id = m.add_function(trap_leaf);

    let mut trap_caller = Function::new("trap_caller", Type::I32, sp());
    trap_caller.is_pub = true;
    let tcr = trap_caller.add_local("r", Type::I32, false, sp());
    let tcb0 = trap_caller.add_block();
    let tcb1 = trap_caller.add_block();
    trap_caller.entry_block = tcb0;
    trap_caller.block_mut(tcb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(trap_leaf_id),
        args: vec![],
        dst: Some(Place::local(tcr)),
        next: tcb1,
        span: sp(),
    });
    trap_caller.block_mut(tcb1).set_term(Terminator::Return {
        value: Operand::copy_local(tcr),
        span: sp(),
    });
    m.add_function(trap_caller);

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        ..CodegenOptions::default()
    };
    let ir = emit_module(&m, &opts).expect("emit IR").llvm_ir;

    for pure in ["pure_leaf", "dag_caller"] {
        let attrs = fn_attr_group(&ir, pure);
        assert!(attrs.contains("memory(none)"), "{pure}: {attrs}");
        assert!(attrs.contains("willreturn"), "{pure}: {attrs}");
        assert!(attrs.contains("speculatable"), "{pure}: {attrs}");
        assert!(attrs.contains("nosync"), "{pure}: {attrs}");
    }
    for impure in ["self_rec", "mut_a", "mut_b", "mut_caller", "trap_leaf", "trap_caller"] {
        let attrs = fn_attr_group(&ir, impure);
        assert!(!attrs.contains("memory(none)"), "{impure}: {attrs}");
        assert!(!attrs.contains("willreturn"), "{impure}: {attrs}");
        assert!(!attrs.contains("speculatable"), "{impure}: {attrs}");
    }
}
