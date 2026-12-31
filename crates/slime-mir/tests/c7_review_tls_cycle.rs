//! A shared recursive client stays reachable by public fallback roots only
//! when no explicit server or entry-point roots override them.
use slime_mir::{
    shake::reachable_functions, tree_shake, ConstValue, FuncId, Function, Module, Operand, Span,
    Statement, Terminator, Type,
};

fn node(module: &mut Module, name: &str, public: bool) -> FuncId {
    let mut f = Function::new(name, Type::Unit, Span::synthetic());
    f.is_pub = public;
    let b = f.add_block();
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: Span::synthetic(),
    });
    module.add_function(f)
}

fn edge(module: &mut Module, src: FuncId, dst: FuncId, tls: bool) {
    let span = Span::synthetic();
    let f = &mut module.functions[src.index()];
    let b = f.entry_block;
    if tls {
        f.block_mut(b).push(Statement::CapabilityCall {
            cap: "Tls".into(),
            method: "connect".into(),
            args: vec![],
            dst: None,
            span,
        });
    }
    let next = f.add_block();
    f.block_mut(next).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span,
    });
    f.block_mut(b).set_term(Terminator::Call {
        callee: Operand::FuncRef(dst),
        args: vec![],
        dst: None,
        next,
        span,
    });
}

#[test]
fn recursive_client_with_fallback_roots_and_server_override() {
    let mut m = Module::new("tls_graph");
    node(&mut m, "dead", false);
    let server = node(&mut m, "main", false);
    let a = node(&mut m, "client", true);
    let b = node(&mut m, "indirect", false);
    edge(&mut m, a, b, false);
    edge(&mut m, b, a, true);
    for (entries, roots, expected, tls) in [
        (vec![], vec![], vec![server, a, b], true),
        (vec![server], vec![], vec![server], false),
        (vec![a], vec![server], vec![server], false),
        (vec![server], vec![b, a, b], vec![a, b], true),
    ] {
        m.entry_points = entries;
        let borrowed: Vec<_> = reachable_functions(&m, &roots).collect();
        assert_eq!(borrowed.iter().map(|f| f.id).collect::<Vec<_>>(), expected);
        let (trimmed, _) = tree_shake(&m, &roots);
        assert_eq!(borrowed.len(), trimmed.functions.len());
        for (old, new) in borrowed.iter().zip(&trimmed.functions) {
            assert!(std::ptr::eq(*old, &m.functions[old.id.index()]));
            assert_eq!(old.name, new.name);
        }
        assert_eq!(
            borrowed
                .iter()
                .flat_map(|f| &f.blocks)
                .flat_map(|b| &b.stmts)
                .any(|s| matches!(s,Statement::CapabilityCall{cap,..} if cap=="Tls")),
            tls
        );
    }
}
