//! A TLS capability in an unrelated client must not affect a server-only run.
use slime_mir::{
    tree_shake, ConstValue, FuncId, Function, Module, Operand, Span, Statement, Terminator, Type,
};

fn add(m: &mut Module, name: &str, target: Option<FuncId>, tls: bool) -> FuncId {
    let span = Span::synthetic();
    let mut f = Function::new(name, Type::Unit, span);
    let mut bb = f.add_block();
    if tls {
        f.block_mut(bb).push(Statement::CapabilityCall {
            cap: "Tls".to_owned(),
            method: "connect".to_owned(),
            args: vec![],
            dst: None,
            span,
        });
    }
    if let Some(callee) = target {
        let next = f.add_block();
        f.block_mut(bb).set_term(Terminator::Call {
            callee: Operand::FuncRef(callee),
            args: vec![],
            dst: None,
            next,
            span,
        });
        bb = next;
    }
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span,
    });
    m.add_function(f)
}

#[test]
fn root_selection_and_nested_tls_match_full_shake() {
    let mut m = Module::new("clients");
    let local = add(&mut m, "local", None, false);
    let tls = add(&mut m, "tls", None, true);
    let remote = add(&mut m, "remote", Some(tls), false);
    let server = add(&mut m, "server", Some(local), false);
    let client = add(&mut m, "client", Some(remote), false);
    m.entry_points = vec![server];
    for (roots, names) in [
        (vec![], vec!["local", "server"]),
        (vec![server, server], vec!["local", "server"]),
        (vec![client], vec!["tls", "remote", "client"]),
        (
            vec![client, server],
            vec!["local", "tls", "remote", "server", "client"],
        ),
        (vec![FuncId(u32::MAX)], vec![]),
    ] {
        let (shaken, _) = tree_shake(&m, &roots);
        let actual: Vec<_> = shaken.functions.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(actual, names);
        let live = slime_mir::shake::reachable_functions(&m, &roots);
        let borrowed = live
            .map(|f| {
                assert!(std::ptr::eq(f, &m.functions[f.id.index()]));
                f.name.as_str()
            })
            .collect::<Vec<_>>();
        assert_eq!(borrowed, names);
        let uses_tls = shaken
            .functions
            .iter()
            .flat_map(|f| &f.blocks)
            .flat_map(|b| &b.stmts)
            .any(|s| matches!(s,Statement::CapabilityCall{cap,..} if cap=="Tls"));
        assert_eq!(uses_tls, roots.contains(&client));
    }
}
