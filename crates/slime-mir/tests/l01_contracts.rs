//! Independent MIR contract controls: unknown indirect facts and mutation rejection.

use slime_mir::semantics::{
    infer_mir_contract, verify_semantic_contracts, AllocationFact, Certainty, FactOrigin,
    SuspensionFact,
};
use slime_mir::{
    BlockId, ConstValue, Function, Module, Operand, Span, Statement, Terminator,
    TrapCode, Type,
};

fn call_with_indirect_target() -> Module {
    let span = Span::new(0, 0, 20);
    let mut module = Module::new("indirect");
    let mut func = Function::new("caller", Type::Unit, span);
    func.add_param("f", Type::I64, false, span);
    let call_block = func.add_block();
    let ret_block = func.add_block();
    func.block_mut(call_block).set_term(Terminator::Call {
        callee: Operand::copy_local(slime_mir::LocalId(0)),
        args: Vec::new(),
        dst: None,
        next: BlockId(1),
        span,
    });
    func.block_mut(ret_block).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span,
    });
    module.add_function(func);
    module
}

#[test]
fn unknown_indirect_call_facts_stay_unknown() {
    let module = call_with_indirect_target();
    let contract = infer_mir_contract(&module, &module.functions[0]);
    assert_eq!(contract.allocation.value, AllocationFact::Unknown);
    assert_eq!(contract.allocation.certainty, Certainty::Unknown);
    assert_eq!(contract.possible_suspension.value, SuspensionFact::Unknown);
    assert_eq!(contract.possible_suspension.certainty, Certainty::Unknown);
    assert!(contract.trap_behavior.iter().any(|fact| {
        fact.value == "unknown" && fact.certainty == Certainty::Unknown
    }));
    assert!(contract.writes.iter().any(|fact| {
        fact.value == "unknown" && fact.certainty == Certainty::Unknown
    }));
    assert!(verify_semantic_contracts(&module, std::slice::from_ref(&contract)).is_ok());
}

fn direct_facts_module() -> Module {
    let span = Span::new(0, 10, 80);
    let mut module = Module::new("direct");
    let mut func = Function::new("work", Type::Unit, span);
    func.is_pub = true;
    func.needs.insert("Clock");
    let block = func.add_block();
    func.block_mut(block).push(Statement::Assert {
        cond: Operand::Const(ConstValue::Bool(true)),
        code: TrapCode::AssertFailed,
        span,
    });
    func.block_mut(block).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span,
    });
    module.add_function(func);
    module
}

#[test]
fn mutating_one_declared_fact_requires_independent_mir_rejection() {
    let module = direct_facts_module();
    let mut base = infer_mir_contract(&module, &module.functions[0]);
    assert!(base.effects.iter().any(|fact| fact.value == "Clock"));
    assert!(base.trap_behavior.iter().any(|fact| fact.value == "AssertFailed"));
    assert_eq!(base.allocation.value, AllocationFact::NoAlloc);
    verify_semantic_contracts(&module, std::slice::from_ref(&base)).expect("base verifies");

    let mut missing_effect = base.clone();
    missing_effect.effects.retain(|fact| fact.value != "Clock");
    assert!(verify_semantic_contracts(&module, std::slice::from_ref(&missing_effect)).is_err());

    let mut extra_trap = base.clone();
    extra_trap.trap_behavior.push(slime_mir::semantics::Fact::proven(
        "Panic".to_owned(),
        base.allocation.span,
        FactOrigin::Body,
    ));
    assert!(verify_semantic_contracts(&module, std::slice::from_ref(&extra_trap)).is_err());

    let mut wrong_allocation = base.clone();
    wrong_allocation.allocation.value = AllocationFact::MayAlloc;
    wrong_allocation.allocation.certainty = Certainty::Proven;
    assert!(verify_semantic_contracts(&module, std::slice::from_ref(&wrong_allocation)).is_err());

    let mut wrong_suspension = base.clone();
    wrong_suspension.possible_suspension.value = SuspensionFact::MaySuspend;
    wrong_suspension.possible_suspension.certainty = Certainty::Proven;
    assert!(verify_semantic_contracts(&module, std::slice::from_ref(&wrong_suspension)).is_err());

    let mut wrong_version = base.clone();
    wrong_version.version = 999;
    assert!(verify_semantic_contracts(&module, std::slice::from_ref(&wrong_version)).is_err());

    // A declared fact whose certainty is unknown is not rejected; it stays unknown.
    let mut unknown_claim = base.clone();
    unknown_claim.allocation =
        slime_mir::semantics::Fact::unknown(AllocationFact::MayAlloc, base.allocation.span, FactOrigin::Unknown);
    verify_semantic_contracts(&module, std::slice::from_ref(&unknown_claim))
        .expect("unknown facts remain unknown rather than failing");
    base.canonicalize();
    let _ = base.canonical_json();
}
