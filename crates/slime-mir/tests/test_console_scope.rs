//! A symbol resembling a test must never gain test privileges by name.
use slime_mir::{verify_module, ConstValue, Function, Module, Operand, Span, Terminator, Type};

#[test]
fn ordinary_export_cannot_impersonate_a_test() {
    let span = Span::synthetic();
    let mut module = Module::new("console_scope");
    let mut log = Function::new("log", Type::Unit, span);
    log.needs.insert("Console");
    let done = log.add_block();
    log.block_mut(done).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span,
    });
    let mut unused = log.clone();
    unused.name = "unused".into();
    module.add_function(unused);
    let target = module.add_function(log);
    let mut export = Function::new("__test_0_spoof", Type::Unit, span);
    export.is_pub = true;
    let start = export.add_block();
    let next = export.add_block();
    export.block_mut(start).set_term(Terminator::Call {
        callee: Operand::FuncRef(target),
        args: vec![],
        dst: None,
        next,
        span,
    });
    export.block_mut(next).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span,
    });
    let id = module.add_function(export);
    module.entry_points.push(id);
    let errors = verify_module(&module).expect_err("ordinary exports must declare Console");
    assert!(errors.iter().any(|e| e.code == "E_MISSING_CAPABILITY"));
    let mut tests = module.clone();
    tests.test_roots.insert(id);
    let (mut reduced, stats) = slime_mir::tree_shake(&tests, &[id]);
    assert_eq!(stats.funcs_before - stats.funcs_after, 1);
    assert_ne!(reduced.entry_points[0], id);
    verify_module(&reduced).expect("test grant survives renumbering");
    let helper = reduced.func_by_name("log").expect("retained helper").id;
    reduced.functions[helper.index()].needs.insert("Clock");
    let errors = verify_module(&reduced).expect_err("Clock requires its own grant");
    assert!(errors.iter().any(|e| e.code == "E_MISSING_CAPABILITY"));

    module.functions[id.index()].needs.insert("Console");
    verify_module(&module).expect("explicit grant");
}
