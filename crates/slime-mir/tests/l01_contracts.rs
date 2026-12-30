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

    // Direct caller of an indirect callee must propagate unknown trap_behavior.
    let mut caller_module = module;
    let mut outer = Function::new("outer", Type::Unit, Span::new(0, 21, 40));
    let blk = outer.add_block();
    let ret = outer.add_block();
    outer.block_mut(blk).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(0)),
        args: vec![Operand::Const(ConstValue::I64(0))],
        dst: None,
        next: ret,
        span: Span::new(0, 21, 40),
    });
    outer.block_mut(ret).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: Span::new(0, 21, 40),
    });
    caller_module.add_function(outer);
    let outer_contract = infer_mir_contract(&caller_module, &caller_module.functions[1]);
    assert!(outer_contract.trap_behavior.iter().any(|fact| {
        fact.value == "unknown" && fact.certainty == Certainty::Unknown
    }), "{:?}", outer_contract.trap_behavior);
    verify_semantic_contracts(&caller_module, std::slice::from_ref(&outer_contract))
        .expect("outer indirect caller verifies");
    let mut claim_none = outer_contract;
    claim_none.trap_behavior = vec![slime_mir::semantics::Fact::proven(
        "none".to_owned(),
        Span::new(0, 21, 40),
        FactOrigin::Body,
    )];
    assert!(
        verify_semantic_contracts(&caller_module, std::slice::from_ref(&claim_none)).is_err(),
        "claiming trap-free on a caller of an indirect callee must fail"
    );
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

#[test]
fn target_availability_and_unknown_type_specialization_are_checked() {
    use slime_mir::semantics::{
        Fact, TargetFact, TransferObligation, TransferRequirement, TransferStatus,
        TypeTransferFact,
    };
    use std::collections::BTreeMap;

    let mut module = direct_facts_module();
    module.target = Some("native".to_owned());
    let base = infer_mir_contract(&module, &module.functions[0]);
    verify_semantic_contracts(&module, std::slice::from_ref(&base))
        .expect("native target contract verifies");

    let mut flipped = base.clone();
    for fact in &mut flipped.target_availability {
        if fact.value.target == "native" {
            fact.value.available = false;
        }
    }
    let errs = verify_semantic_contracts(&module, std::slice::from_ref(&flipped))
        .expect_err("flipped target availability must fail");
    assert!(errs.iter().any(|e| e.code == "E_CONTRACT_MISMATCH"), "{errs:?}");

    let mut extra_target = base.clone();
    extra_target.target_availability.push(Fact::proven(
        TargetFact {
            target: "gpu".to_owned(),
            available: true,
        },
        base.allocation.span,
        FactOrigin::Declared,
    ));
    assert!(verify_semantic_contracts(&module, std::slice::from_ref(&extra_target)).is_err());

    let mut missing_target = base.clone();
    missing_target
        .target_availability
        .retain(|fact| fact.value.target != "web");
    let errs = verify_semantic_contracts(&module, std::slice::from_ref(&missing_target))
        .expect_err("missing target availability must fail");
    assert!(errs.iter().any(|e| e.code == "E_CONTRACT_UNDERAPPROX"), "{errs:?}");

    // Without type_transfer, an unknown nominal struct must stay Unknown (never Satisfied).
    let mut generic = base.clone();
    generic.transfer_obligations.push(Fact::inferred(
        TransferObligation {
            subject: "type_param:T".to_owned(),
            requirement: TransferRequirement::Send,
            status: TransferStatus::Required,
            detail: "T".to_owned(),
        },
        base.allocation.span,
        FactOrigin::Body,
    ));
    let mut sub = BTreeMap::new();
    sub.insert("T".to_owned(), "Holder".to_owned());
    let unknown_spec = generic.specialize("f_holder_unknown", &sub);
    let status = unknown_spec
        .transfer_obligations
        .iter()
        .find(|f| f.value.subject == "type_param:Holder")
        .expect("specialized obligation")
        .value
        .status;
    assert_eq!(status, TransferStatus::Unknown, "unknown Holder must not be Satisfied");

    // With type_transfer proving Holder is non-Send, specialization marks it Violated.
    generic.type_transfer.push(Fact::proven(
        TypeTransferFact {
            name: "Holder".to_owned(),
            requirement: TransferRequirement::Send,
            status: TransferStatus::Violated,
        },
        base.allocation.span,
        FactOrigin::Declared,
    ));
    let violated_spec = generic.specialize("f_holder_violated", &sub);
    let status = violated_spec
        .transfer_obligations
        .iter()
        .find(|f| f.value.subject == "type_param:Holder")
        .expect("specialized obligation")
        .value
        .status;
    assert_eq!(status, TransferStatus::Violated);

    // Whole-word substitution must not corrupt identifiers containing `T`.
    generic.transfer_obligations.push(Fact::inferred(
        TransferObligation {
            subject: "param:items".to_owned(),
            requirement: TransferRequirement::Send,
            status: TransferStatus::Required,
            detail: "Table<T>".to_owned(),
        },
        base.allocation.span,
        FactOrigin::Body,
    ));
    let mut i32_sub = BTreeMap::new();
    i32_sub.insert("T".to_owned(), "i32".to_owned());
    let table_spec = generic.specialize("f_table_i32", &i32_sub);
    let table_fact = table_spec
        .transfer_obligations
        .iter()
        .find(|f| f.value.subject == "param:items")
        .expect("table obligation");
    assert_eq!(table_fact.value.detail, "Table<i32>");
    assert_eq!(table_fact.value.status, TransferStatus::Satisfied);
}

#[test]
fn review_regressions_unknown_hiding_extern_c_widens_and_indirect_effects() {
    use slime_mir::semantics::{
        contract_widens, DisjointFact, Fact, TargetFact, TransferObligation, TransferRequirement,
        TransferStatus, TypeTransferFact,
    };
    use slime_mir::MirIntrinsic;
    use std::collections::BTreeMap;

    let span = Span::new(0, 1, 50);
    let mut module = Module::new("review_regs");
    let mut susp = Function::new("susp", Type::Unit, span);
    susp.intrinsic = Some(MirIntrinsic::ChanRecv { elem_ty: Type::I32 });
    let b0 = susp.add_block();
    susp.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span });
    module.add_function(susp);
    let mut alloc = Function::new("alloc", Type::Unit, span);
    alloc.intrinsic = Some(MirIntrinsic::ChanNew { elem_ty: Type::I32 });
    let b0 = alloc.add_block();
    alloc.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span });
    module.add_function(alloc);
    let mut ext = Function::new("ext", Type::I32, span);
    ext.extern_c = Some(slime_mir::ExternFnId(0));
    let b0 = ext.add_block();
    ext.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    module.add_function(ext);

    let mut hide_susp = infer_mir_contract(&module, &module.functions[0]);
    hide_susp.possible_suspension = Fact::unknown(SuspensionFact::NoSuspend, span, FactOrigin::Unknown);
    assert!(verify_semantic_contracts(&module, std::slice::from_ref(&hide_susp)).is_err());

    let mut hide_alloc = infer_mir_contract(&module, &module.functions[1]);
    hide_alloc.allocation = Fact::unknown(AllocationFact::NoAlloc, span, FactOrigin::Unknown);
    assert!(verify_semantic_contracts(&module, std::slice::from_ref(&hide_alloc)).is_err());

    let ext_c = infer_mir_contract(&module, &module.functions[2]);
    assert_eq!(ext_c.possible_suspension.value, SuspensionFact::Unknown);
    assert!(ext_c.trap_behavior.iter().any(|f| f.value == "unknown" && f.certainty == Certainty::Unknown));
    assert!(ext_c.writes.iter().any(|f| f.value == "unknown" && f.certainty == Certainty::Unknown));
    assert!(ext_c.effects.iter().any(|f| f.value == "unknown" && f.certainty == Certainty::Unknown));

    // Specialize Fn(...), Box<Fn(...)>, VecList<Holder>, chained substitutions, and `param` name.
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
    for concrete in ["Fn(i32) -> i32", "Box<Fn(i32) -> i32>", "VecList<Holder>"] {
        let mut sub = BTreeMap::new();
        sub.insert("T".to_owned(), concrete.to_owned());
        let spec = base.specialize("spec", &sub);
        assert!(spec.transfer_obligations.iter().any(|f| f.value.status == TransferStatus::Violated), "{concrete}: {:?}", spec.transfer_obligations);
    }
    let mut chained = BTreeMap::new();
    chained.insert("T".to_owned(), "Box<U>".to_owned());
    chained.insert("U".to_owned(), "Holder".to_owned());
    assert!(base.specialize("chain", &chained).transfer_obligations.iter().any(|f| f.value.status == TransferStatus::Violated));

    let mut named_param = base.clone();
    named_param.transfer_obligations.push(Fact::inferred(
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
    assert!(named_param.specialize("p", &psub).transfer_obligations.iter().any(|f| f.value.subject == "param:x" && f.value.status == TransferStatus::Violated));

    // Widening covers unknown suspension/trap, target loss, writes/consumed/escaping/disjointness, transfer unknown.
    let mut wb = slime_mir::semantics::FunctionContract::new("f", slime_mir::semantics::ContractVisibility::Public, span);
    wb.allocation = Fact::proven(AllocationFact::NoAlloc, span, FactOrigin::Body);
    wb.possible_suspension = Fact::proven(SuspensionFact::NoSuspend, span, FactOrigin::Body);
    wb.trap_behavior.push(Fact::proven("none".to_owned(), span, FactOrigin::Body));
    wb.disjointness.push(Fact::proven(DisjointFact { left: "param:p.a".to_owned(), right: "param:p.b".to_owned() }, span, FactOrigin::Body));
    wb.target_availability.push(Fact::proven(TargetFact { target: "web".to_owned(), available: true }, span, FactOrigin::Declared));
    wb.transfer_obligations.push(Fact::proven(TransferObligation { subject: "param:x".to_owned(), requirement: TransferRequirement::Send, status: TransferStatus::Satisfied, detail: "i32".to_owned() }, span, FactOrigin::Body));
    let mut c = wb.clone(); c.possible_suspension = Fact::unknown(SuspensionFact::Unknown, span, FactOrigin::Unknown); assert!(!contract_widens(&wb, &c).is_empty());
    let mut c = wb.clone(); c.trap_behavior = vec![Fact::unknown("unknown".to_owned(), span, FactOrigin::Unknown)]; assert!(!contract_widens(&wb, &c).is_empty());
    let mut c = wb.clone(); c.target_availability[0].value.available = false; assert!(!contract_widens(&wb, &c).is_empty());
    let mut c = wb.clone(); c.writes.push(Fact::proven("param:p.a".to_owned(), span, FactOrigin::Body)); assert!(!contract_widens(&wb, &c).is_empty());
    let mut c = wb.clone(); c.consumed.push(Fact::proven("param:x".to_owned(), span, FactOrigin::Body)); assert!(!contract_widens(&wb, &c).is_empty());
    let mut c = wb.clone(); c.escaping_origins.push(Fact::proven("return<-param:x:shared".to_owned(), span, FactOrigin::Body)); assert!(!contract_widens(&wb, &c).is_empty());
    let mut c = wb.clone(); c.disjointness.clear(); assert!(!contract_widens(&wb, &c).is_empty());
    let mut c = wb.clone(); c.transfer_obligations[0].value.status = TransferStatus::Unknown; assert!(!contract_widens(&wb, &c).is_empty());

    // Indirect callee propagates unknown writes and effects to caller.
    let mut ind = call_with_indirect_target();
    let mut outer = Function::new("outer", Type::Unit, span);
    let b0 = outer.add_block();
    let b1 = outer.add_block();
    outer.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(slime_mir::FuncId(0)), args: vec![Operand::Const(ConstValue::I64(0))], dst: None, next: b1, span });
    outer.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span });
    ind.add_function(outer);
    let oc = infer_mir_contract(&ind, &ind.functions[1]);
    assert!(oc.writes.iter().any(|f| f.value == "unknown" && f.certainty == Certainty::Unknown));
    assert!(oc.effects.iter().any(|f| f.value == "unknown" && f.certainty == Certainty::Unknown));
}
