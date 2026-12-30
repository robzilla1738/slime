//! Independent adversarial review tests for L01 (MIR semantic contracts).

use slime_mir::semantics::{
    contract_widens, infer_mir_contract, verify_semantic_contracts, AllocationFact, Certainty,
    DisjointFact, Fact, FactOrigin, SuspensionFact, TargetFact, TransferObligation,
    TransferRequirement, TransferStatus, TypeTransferFact,
};
use slime_mir::{
    BlockId, ConstValue, Function, LocalId, MirIntrinsic, Module, Operand, Span, Statement,
    Terminator, TrapCode, Type,
};
use std::collections::BTreeMap;

fn alloc_and_suspend_module() -> Module {
    let span = Span::new(0, 1, 50);
    let mut module = Module::new("alloc_suspend");
    let mut func = Function::new("work", Type::Unit, span);
    func.is_pub = true;
    func.intrinsic = Some(MirIntrinsic::ChanRecv {
        elem_ty: Type::I32,
    });
    let b0 = func.add_block();
    func.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span,
    });
    module.add_function(func);

    let mut alloc_fn = Function::new("allocate", Type::Unit, span);
    alloc_fn.is_pub = true;
    alloc_fn.intrinsic = Some(MirIntrinsic::ChanNew {
        elem_ty: Type::I32,
    });
    let b0 = alloc_fn.add_block();
    alloc_fn.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span,
    });
    module.add_function(alloc_fn);
    module
}

#[test]
fn mutation_to_unknown_cannot_hide_proven_alloc_or_suspension() {
    let module = alloc_and_suspend_module();
    let suspend_contract = infer_mir_contract(&module, &module.functions[0]);
    assert_eq!(suspend_contract.possible_suspension.value, SuspensionFact::MaySuspend);
    verify_semantic_contracts(&module, std::slice::from_ref(&suspend_contract))
        .expect("unmutated suspend contract verifies");

    let mut hidden_suspend = suspend_contract.clone();
    hidden_suspend.possible_suspension = Fact::unknown(
        SuspensionFact::NoSuspend,
        suspend_contract.possible_suspension.span,
        FactOrigin::Unknown,
    );
    assert!(
        verify_semantic_contracts(&module, std::slice::from_ref(&hidden_suspend)).is_err(),
        "mutating MaySuspend to Unknown(NoSuspend) must be rejected by MIR verification"
    );

    let alloc_contract = infer_mir_contract(&module, &module.functions[1]);
    assert_eq!(alloc_contract.allocation.value, AllocationFact::MayAlloc);
    verify_semantic_contracts(&module, std::slice::from_ref(&alloc_contract))
        .expect("unmutated alloc contract verifies");

    let mut hidden_alloc = alloc_contract.clone();
    hidden_alloc.allocation = Fact::unknown(
        AllocationFact::NoAlloc,
        alloc_contract.allocation.span,
        FactOrigin::Unknown,
    );
    assert!(
        verify_semantic_contracts(&module, std::slice::from_ref(&hidden_alloc)).is_err(),
        "mutating MayAlloc to Unknown(NoAlloc) must be rejected by MIR verification"
    );
}

#[test]
fn extern_c_keeps_suspension_traps_and_writes_unknown() {
    let span = Span::new(0, 1, 20);
    let mut module = Module::new("ffi");
    let mut ext = Function::new("c_mystery", Type::I32, span);
    ext.extern_c = Some(slime_mir::ExternFnId(0));
    let b0 = ext.add_block();
    ext.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span,
    });
    module.add_function(ext);

    let contract = infer_mir_contract(&module, &module.functions[0]);
    assert_eq!(contract.allocation.value, AllocationFact::Unknown);
    assert_eq!(
        contract.possible_suspension.value,
        SuspensionFact::Unknown,
        "opaque extern C function must not claim NoSuspend: {:?}",
        contract.possible_suspension
    );
    assert!(
        contract
            .trap_behavior
            .iter()
            .any(|f| f.value == "unknown" && f.certainty == Certainty::Unknown),
        "opaque extern C function must not claim trap-free `none`: {:?}",
        contract.trap_behavior
    );
}

#[test]
fn specialize_rejects_erased_fn_veclist_and_multipass_substitutions() {
    let span = Span::new(0, 1, 20);
    let mut base = slime_mir::semantics::FunctionContract::new(
        "send_any",
        slime_mir::semantics::ContractVisibility::Public,
        span,
    );
    base.transfer_obligations.push(Fact::inferred(
        TransferObligation {
            subject: "type_param:T".to_owned(),
            requirement: TransferRequirement::Send,
            status: TransferStatus::Required,
            detail: "T".to_owned(),
        },
        span,
        FactOrigin::Body,
    ));
    base.type_transfer.push(Fact::proven(
        TypeTransferFact {
            name: "Holder".to_owned(),
            requirement: TransferRequirement::Send,
            status: TransferStatus::Violated,
        },
        span,
        FactOrigin::Declared,
    ));

    for (label, concrete, expect_violated) in [
        ("Fn(i32) -> i32", "Fn(i32) -> i32", true),
        ("Box<Fn(i32) -> i32>", "Box<Fn(i32) -> i32>", true),
        ("VecList<Holder>", "VecList<Holder>", true),
        ("Option<Holder>", "Option<Holder>", true),
        ("Pair<i32, Holder>", "Pair<i32, Holder>", false),
    ] {
        let mut sub = BTreeMap::new();
        sub.insert("T".to_owned(), concrete.to_owned());
        let spec = base.specialize("spec", &sub);
        let fact = spec
            .transfer_obligations
            .iter()
            .find(|f| f.value.requirement == TransferRequirement::Send)
            .expect("send obligation");
        assert_ne!(
            fact.value.status,
            TransferStatus::Satisfied,
            "{label} must never be marked Satisfied: {:?}",
            fact.value
        );
        if expect_violated {
            assert_eq!(
                fact.value.status,
                TransferStatus::Violated,
                "{label} should be Violated, got {:?}",
                fact.value
            );
        }
    }

    // Chained generic substitution T -> Box<U>, U -> Holder must resolve U and reject Holder.
    let mut chained = BTreeMap::new();
    chained.insert("T".to_owned(), "Box<U>".to_owned());
    chained.insert("U".to_owned(), "Holder".to_owned());
    let spec_chain = base.specialize("spec_chain", &chained);
    let chain_fact = spec_chain
        .transfer_obligations
        .iter()
        .find(|f| f.value.requirement == TransferRequirement::Send)
        .expect("chained obligation");
    assert_eq!(
        chain_fact.value.status,
        TransferStatus::Violated,
        "chained substitution T->Box<U>, U->Holder must resolve to Violated: {:?}",
        chain_fact.value
    );

    // Parameter literally named `param` must not corrupt the `param:` prefix of `subject`.
    let mut param_named_param = base.clone();
    param_named_param.transfer_obligations.push(Fact::inferred(
        TransferObligation {
            subject: "param:x".to_owned(),
            requirement: TransferRequirement::Send,
            status: TransferStatus::Required,
            detail: "param".to_owned(),
        },
        span,
        FactOrigin::Body,
    ));
    let mut psub = BTreeMap::new();
    psub.insert("param".to_owned(), "Holder".to_owned());
    let spec_param = param_named_param.specialize("spec_param", &psub);
    assert!(
        spec_param
            .transfer_obligations
            .iter()
            .any(|f| f.value.subject == "param:x" && f.value.status == TransferStatus::Violated),
        "substituting type param named `param` corrupted subject prefix: {:?}",
        spec_param.transfer_obligations
    );
}

#[test]
fn contract_widens_covers_unknowns_targets_and_ownership_facts() {
    let span = Span::new(0, 1, 20);
    let mut base = slime_mir::semantics::FunctionContract::new(
        "f",
        slime_mir::semantics::ContractVisibility::Public,
        span,
    );
    base.allocation = Fact::proven(AllocationFact::NoAlloc, span, FactOrigin::Body);
    base.possible_suspension = Fact::proven(SuspensionFact::NoSuspend, span, FactOrigin::Body);
    base.trap_behavior
        .push(Fact::proven("none".to_owned(), span, FactOrigin::Body));
    base.disjointness.push(Fact::proven(
        DisjointFact {
            left: "param:p.a".to_owned(),
            right: "param:p.b".to_owned(),
        },
        span,
        FactOrigin::Body,
    ));
    base.target_availability.push(Fact::proven(
        TargetFact {
            target: "native".to_owned(),
            available: true,
        },
        span,
        FactOrigin::Declared,
    ));
    base.target_availability.push(Fact::proven(
        TargetFact {
            target: "web".to_owned(),
            available: true,
        },
        span,
        FactOrigin::Declared,
    ));
    base.transfer_obligations.push(Fact::proven(
        TransferObligation {
            subject: "param:x".to_owned(),
            requirement: TransferRequirement::Send,
            status: TransferStatus::Satisfied,
            detail: "i32".to_owned(),
        },
        span,
        FactOrigin::Body,
    ));

    let mut susp_unk = base.clone();
    susp_unk.possible_suspension = Fact::unknown(SuspensionFact::Unknown, span, FactOrigin::Unknown);
    assert!(
        !contract_widens(&base, &susp_unk).is_empty(),
        "NoSuspend -> Unknown must be reported as widening"
    );

    let mut trap_unk = base.clone();
    trap_unk.trap_behavior = vec![Fact::unknown("unknown".to_owned(), span, FactOrigin::Unknown)];
    assert!(
        !contract_widens(&base, &trap_unk).is_empty(),
        "trap none -> unknown must be reported as widening"
    );

    let mut drop_web = base.clone();
    drop_web.target_availability[1].value.available = false;
    assert!(
        !contract_widens(&base, &drop_web).is_empty(),
        "losing web target availability must be reported as widening"
    );

    let mut add_write = base.clone();
    add_write
        .writes
        .push(Fact::proven("param:p.a".to_owned(), span, FactOrigin::Body));
    assert!(
        !contract_widens(&base, &add_write).is_empty(),
        "adding parameter write must be reported as widening"
    );

    let mut add_consume = base.clone();
    add_consume
        .consumed
        .push(Fact::proven("param:x".to_owned(), span, FactOrigin::Body));
    assert!(
        !contract_widens(&base, &add_consume).is_empty(),
        "adding consumed parameter must be reported as widening"
    );

    let mut add_escape = base.clone();
    add_escape.escaping_origins.push(Fact::proven(
        "return<-param:x:shared".to_owned(),
        span,
        FactOrigin::Body,
    ));
    assert!(
        !contract_widens(&base, &add_escape).is_empty(),
        "adding escaping origin must be reported as widening"
    );

    let mut drop_disjoint = base.clone();
    drop_disjoint.disjointness.clear();
    assert!(
        !contract_widens(&base, &drop_disjoint).is_empty(),
        "dropping disjointness guarantee must be reported as widening"
    );

    let mut transfer_unk = base.clone();
    transfer_unk.transfer_obligations[0].value.status = TransferStatus::Unknown;
    assert!(
        !contract_widens(&base, &transfer_unk).is_empty(),
        "Send Satisfied -> Unknown must be reported as widening"
    );
}

#[test]
fn indirect_callee_propagates_unknown_writes_and_effects_to_caller() {
    let span = Span::new(0, 0, 20);
    let mut module = Module::new("indirect_prop");
    let mut callee = Function::new("cb", Type::Unit, span);
    callee.add_param("f", Type::I64, false, span);
    let b0 = callee.add_block();
    let b1 = callee.add_block();
    callee.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::copy_local(LocalId(0)),
        args: vec![],
        dst: None,
        next: BlockId(1),
        span,
    });
    callee.block_mut(b1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span,
    });
    module.add_function(callee);

    let mut outer = Function::new("outer", Type::Unit, Span::new(0, 21, 40));
    let b0 = outer.add_block();
    let b1 = outer.add_block();
    outer.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(0)),
        args: vec![Operand::Const(ConstValue::I64(0))],
        dst: None,
        next: BlockId(1),
        span: Span::new(0, 21, 40),
    });
    outer.block_mut(b1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: Span::new(0, 21, 40),
    });
    module.add_function(outer);

    let outer_contract = infer_mir_contract(&module, &module.functions[1]);
    assert!(
        outer_contract
            .writes
            .iter()
            .any(|f| f.value == "unknown" && f.certainty == Certainty::Unknown),
        "caller of indirect callee must propagate unknown writes: {:?}",
        outer_contract.writes
    );
    assert!(
        outer_contract
            .effects
            .iter()
            .any(|f| f.value == "unknown" && f.certainty == Certainty::Unknown),
        "caller of indirect callee must not claim pure empty effects: {:?}",
        outer_contract.effects
    );

    let mut assert_fn = Function::new("must_trap", Type::Unit, span);
    let b0 = assert_fn.add_block();
    assert_fn.block_mut(b0).push(Statement::Assert {
        cond: Operand::Const(ConstValue::Bool(false)),
        code: TrapCode::AssertFailed,
        span,
    });
    assert_fn.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span,
    });
    module.add_function(assert_fn);
    let c = infer_mir_contract(&module, &module.functions[2]);
    assert!(c.trap_behavior.iter().any(|f| f.value == "AssertFailed"));
}
