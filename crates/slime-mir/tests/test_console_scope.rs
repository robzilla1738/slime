//! A symbol resembling a test must never gain test privileges by name.
use slime_mir::{ConstValue, Function, Module, Operand, Span, Terminator, Type, verify_module};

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
    module.functions[id.index()].needs.insert("Console");
    verify_module(&module).expect("explicit grant");
}
