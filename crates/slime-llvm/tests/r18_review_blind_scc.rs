//! Independent blind adversarial tests for R18 `proved.rs` Tarjan SCC closure
//! and `ops/module.rs` `m_owned` move path.
#![allow(clippy::unwrap_used, missing_docs)]

use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target};
use slime_mir::{
    BinOp, BuildProfile, ConstValue, Function, GlobalDef, GlobalId, Module, Operand, Place,
    Projection, Rvalue, Span, Statement, Terminator, TrapCode, Type,
};

fn sp() -> Span {
    Span::synthetic()
}

fn fn_header<'a>(ir: &'a str, name: &str) -> &'a str {
    ir.lines()
        .find(|l| l.starts_with("define ") && l.contains(&format!("@{name}(")))
        .unwrap_or_else(|| panic!("missing definition for @{name} in IR:\n{ir}"))
}

fn fn_attr_group<'a>(ir: &'a str, name: &str) -> &'a str {
    let hdr = fn_header(ir, name);
    let gid = hdr
        .rsplit('#')
        .next()
        .and_then(|s| s.split_whitespace().next())
        .unwrap_or_else(|| panic!("missing attr group on @{name}: {hdr}"));
    let prefix = format!("attributes #{gid} =");
    ir.lines()
        .find(|l| l.starts_with(&prefix))
        .unwrap_or_else(|| panic!("missing {prefix} in IR:\n{ir}"))
}

fn add_call_chain(m: &mut Module, name: &str, callee: slime_mir::FuncId) -> slime_mir::FuncId {
    let mut f = Function::new(name, Type::I32, sp());
    f.is_pub = true;
    let x = f.add_param("x", Type::I32, false, sp());
    let r = f.add_local("r", Type::I32, false, sp());
    let b0 = f.add_block();
    let b1 = f.add_block();
    f.entry_block = b0;
    f.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args: vec![Operand::copy_local(x)],
        dst: Some(Place::local(r)),
        next: b1,
        span: sp(),
    });
    f.block_mut(b1).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(),
    });
    m.add_function(f)
}

fn make_stub_i32(name: &str) -> Function {
    let mut f = Function::new(name, Type::I32, sp());
    f.is_pub = true;
    f.add_param("x", Type::I32, false, sp());
    f.add_local("r", Type::I32, false, sp());
    let b0 = f.add_block();
    let b1 = f.add_block();
    f.entry_block = b0;
    f.block_mut(b1).set_term(Terminator::Return {
        value: Operand::copy_local(slime_mir::LocalId(1)),
        span: sp(),
    });
    f
}

fn wire_call(
    m: &mut Module,
    caller: slime_mir::FuncId,
    callee: slime_mir::FuncId,
) {
    let b0 = slime_mir::BlockId(0);
    let b1 = slime_mir::BlockId(1);
    let x = slime_mir::LocalId(0);
    let r = slime_mir::LocalId(1);
    m.functions[caller.index()].block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args: vec![Operand::copy_local(x)],
        dst: Some(Place::local(r)),
        next: b1,
        span: sp(),
    });
}

#[test]
fn empty_module_emits_cleanly() {
    let m = Module::new("r18_empty");
    let ir = emit_module(
        &m,
        &CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O2,
            tree_shake: false,
            ..CodegenOptions::default()
        },
    )
    .expect("empty module emits")
    .llvm_ir;
    assert!(ir.contains("source_filename = \"r18_empty\""), "{ir}");
}

#[test]
fn overlapping_sccs_sync_globals_and_unreachable_nodes_are_exact() {
    let mut m = Module::new("r18_blind_sccs");
    let g_ro = m.add_global(GlobalDef {
        id: GlobalId(0),
        name: "g_ro".into(),
        ty: Type::I32,
        init: ConstValue::I32(7),
        is_param: false,
        is_mut: false,
        span: sp(),
    });
    let g_rw = m.add_global(GlobalDef {
        id: GlobalId(1),
        name: "g_rw".into(),
        ty: Type::I32,
        init: ConstValue::I32(0),
        is_param: false,
        is_mut: true,
        span: sp(),
    });

    // Unreachable pure leaf and unreachable self-loop placed before reachable nodes.
    let mut unreach_pure = Function::new("unreach_pure", Type::I32, sp());
    let ux = unreach_pure.add_param("x", Type::I32, false, sp());
    let ub = unreach_pure.add_block();
    unreach_pure.entry_block = ub;
    unreach_pure.block_mut(ub).set_term(Terminator::Return {
        value: Operand::copy_local(ux),
        span: sp(),
    });
    m.add_function(unreach_pure);

    let unreach_self = m.add_function(make_stub_i32("unreach_self"));
    wire_call(&mut m, unreach_self, unreach_self);

    // Pure sibling DAG: pure_leaf -> pure_mid -> pure_top
    let mut pure_leaf = Function::new("pure_leaf", Type::I32, sp());
    pure_leaf.is_pub = true;
    let lx = pure_leaf.add_param("x", Type::I32, false, sp());
    let lr = pure_leaf.add_local("r", Type::I32, false, sp());
    let lbb = pure_leaf.add_block();
    pure_leaf.entry_block = lbb;
    pure_leaf.block_mut(lbb).push(Statement::Assign {
        place: Place::local(lr),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(lx),
            rhs: Operand::Const(ConstValue::I32(3)),
        },
        span: sp(),
    });
    pure_leaf.block_mut(lbb).set_term(Terminator::Return {
        value: Operand::copy_local(lr),
        span: sp(),
    });
    let pure_leaf_id = m.add_function(pure_leaf);
    let pure_mid_id = add_call_chain(&mut m, "pure_mid", pure_leaf_id);
    add_call_chain(&mut m, "pure_top", pure_mid_id);

    // Global-read DAG: gr_leaf -> gr_caller => memory(read), NOT memory(none), NOT speculatable.
    let mut gr_leaf = Function::new("gr_leaf", Type::I32, sp());
    gr_leaf.is_pub = true;
    let gr_r = gr_leaf.add_local("r", Type::I32, false, sp());
    let gr_b = gr_leaf.add_block();
    gr_leaf.entry_block = gr_b;
    gr_leaf.block_mut(gr_b).push(Statement::Assign {
        place: Place::local(gr_r),
        rvalue: Rvalue::ReadGlobal(g_ro),
        span: sp(),
    });
    gr_leaf.block_mut(gr_b).set_term(Terminator::Return {
        value: Operand::copy_local(gr_r),
        span: sp(),
    });
    let gr_leaf_id = m.add_function(gr_leaf);
    let mut gr_caller = Function::new("gr_caller", Type::I32, sp());
    gr_caller.is_pub = true;
    let grc_r = gr_caller.add_local("r", Type::I32, false, sp());
    let grc_b0 = gr_caller.add_block();
    let grc_b1 = gr_caller.add_block();
    gr_caller.entry_block = grc_b0;
    gr_caller.block_mut(grc_b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(gr_leaf_id),
        args: vec![],
        dst: Some(Place::local(grc_r)),
        next: grc_b1,
        span: sp(),
    });
    gr_caller.block_mut(grc_b1).set_term(Terminator::Return {
        value: Operand::copy_local(grc_r),
        span: sp(),
    });
    m.add_function(gr_caller);

    // Arg-read/write DAG: ar_leaf reads *p -> aw_mid writes g_rw? No: argmem read & readwrite separately.
    let ref_i32 = Type::Ref { inner: Box::new(Type::I32), mutable: false };
    let mut ar_leaf = Function::new("ar_leaf", Type::I32, sp());
    ar_leaf.is_pub = true;
    let arp = ar_leaf.add_param("p", ref_i32.clone(), false, sp());
    let arr = ar_leaf.add_local("r", Type::I32, false, sp());
    let arb = ar_leaf.add_block();
    ar_leaf.entry_block = arb;
    ar_leaf.block_mut(arb).push(Statement::Assign {
        place: Place::local(arr),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: arp,
            projections: vec![Projection::Deref],
        })),
        span: sp(),
    });
    ar_leaf.block_mut(arb).set_term(Terminator::Return {
        value: Operand::copy_local(arr),
        span: sp(),
    });
    let ar_leaf_id = m.add_function(ar_leaf);

    let mut ar_caller = Function::new("ar_caller", Type::I32, sp());
    ar_caller.is_pub = true;
    let acp = ar_caller.add_param("p", ref_i32, false, sp());
    let acr = ar_caller.add_local("r", Type::I32, false, sp());
    let acb0 = ar_caller.add_block();
    let acb1 = ar_caller.add_block();
    ar_caller.entry_block = acb0;
    ar_caller.block_mut(acb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(ar_leaf_id),
        args: vec![Operand::copy_local(acp)],
        dst: Some(Place::local(acr)),
        next: acb1,
        span: sp(),
    });
    ar_caller.block_mut(acb1).set_term(Terminator::Return {
        value: Operand::copy_local(acr),
        span: sp(),
    });
    m.add_function(ar_caller);

    // Figure-eight overlapping SCC: s_a -> s_b -> s_c -> s_a, s_b -> s_d <-> s_e -> s_b,
    // and only s_d writes global g_rw and has `is_may_park = true` (sync).
    let sa = m.add_function(make_stub_i32("scc_a"));
    let sb = m.add_function(make_stub_i32("scc_b"));
    let sc = m.add_function(make_stub_i32("scc_c"));
    let mut sd_fn = make_stub_i32("scc_d");
    sd_fn.is_may_park = true;
    sd_fn.block_mut(slime_mir::BlockId(0)).push(Statement::WriteGlobal {
        global: g_rw,
        value: Operand::Const(ConstValue::I32(1)),
        span: sp(),
    });
    let sd = m.add_function(sd_fn);
    let se = m.add_function(make_stub_i32("scc_e"));
    wire_call(&mut m, sa, sb);
    wire_call(&mut m, sb, sc);
    // Give s_b a branch to s_d as well so {a,b,c,d,e} form one SCC.
    let sb_b2 = m.functions[sb.index()].add_block();
    m.functions[sb.index()].block_mut(slime_mir::BlockId(0)).set_term(Terminator::Branch {
        cond: Operand::Const(ConstValue::Bool(true)),
        then_block: sb_b2,
        else_block: slime_mir::BlockId(1),
        span: sp(),
    });
    m.functions[sb.index()].block_mut(sb_b2).set_term(Terminator::Call {
        callee: Operand::FuncRef(sd),
        args: vec![Operand::copy_local(slime_mir::LocalId(0))],
        dst: Some(Place::local(slime_mir::LocalId(1))),
        next: slime_mir::BlockId(1),
        span: sp(),
    });
    let sb_b3 = m.functions[sb.index()].add_block();
    m.functions[sb.index()].block_mut(slime_mir::BlockId(0)).set_term(Terminator::Branch {
        cond: Operand::Const(ConstValue::Bool(true)),
        then_block: sb_b2,
        else_block: sb_b3,
        span: sp(),
    });
    m.functions[sb.index()].block_mut(sb_b3).set_term(Terminator::Call {
        callee: Operand::FuncRef(sc),
        args: vec![Operand::copy_local(slime_mir::LocalId(0))],
        dst: Some(Place::local(slime_mir::LocalId(1))),
        next: slime_mir::BlockId(1),
        span: sp(),
    });
    wire_call(&mut m, sc, sa);
    wire_call(&mut m, sd, se);
    wire_call(&mut m, se, sb);
    let _mid_id = add_call_chain(&mut m, "scc_caller_mid", sa);
    add_call_chain(&mut m, "scc_caller_top", _mid_id);

    // Separate pure DAG calling a distinct leaf that reads global + calls a sync leaf.
    let mut sync_leaf = Function::new("sync_leaf", Type::I32, sp());
    sync_leaf.is_pub = true;
    sync_leaf.is_worker_blocking = true;
    let syx = sync_leaf.add_param("x", Type::I32, false, sp());
    let syb = sync_leaf.add_block();
    sync_leaf.entry_block = syb;
    sync_leaf.block_mut(syb).set_term(Terminator::Return {
        value: Operand::copy_local(syx),
        span: sp(),
    });
    let sync_leaf_id = m.add_function(sync_leaf);
    add_call_chain(&mut m, "sync_caller", sync_leaf_id);

    let ir = emit_module(
        &m,
        &CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O0,
            tree_shake: false,
            ..CodegenOptions::default()
        },
    )
    .expect("emit IR")
    .llvm_ir;

    for pure in ["unreach_pure", "pure_leaf", "pure_mid", "pure_top"] {
        let g = fn_attr_group(&ir, pure);
        assert!(g.contains("memory(none)"), "{pure}: {g}");
        assert!(g.contains("willreturn"), "{pure}: {g}");
        assert!(g.contains("speculatable"), "{pure}: {g}");
        assert!(g.contains("nosync"), "{pure}: {g}");
    }
    for gr in ["gr_leaf", "gr_caller"] {
        let g = fn_attr_group(&ir, gr);
        assert!(g.contains("memory(read)"), "{gr}: {g}");
        assert!(!g.contains("memory(none)"), "{gr}: {g}");
        assert!(!g.contains("speculatable"), "{gr}: {g}");
        assert!(g.contains("willreturn"), "{gr}: {g}");
        assert!(g.contains("nosync"), "{gr}: {g}");
    }
    for ar in ["ar_leaf", "ar_caller"] {
        let g = fn_attr_group(&ir, ar);
        assert!(g.contains("memory(argmem: read)"), "{ar}: {g}");
        assert!(!g.contains("memory(none)"), "{ar}: {g}");
        assert!(!g.contains("speculatable"), "{ar}: {g}");
        assert!(g.contains("willreturn"), "{ar}: {g}");
        assert!(g.contains("nosync"), "{ar}: {g}");
    }
    for rec in ["unreach_self", "scc_a", "scc_b", "scc_c", "scc_d", "scc_e", "scc_caller_mid", "scc_caller_top"] {
        let g = fn_attr_group(&ir, rec);
        assert!(!g.contains("willreturn"), "{rec}: {g}");
        assert!(!g.contains("mustprogress"), "{rec}: {g}");
        assert!(!g.contains("speculatable"), "{rec}: {g}");
        assert!(!g.contains("memory(none)"), "{rec}: {g}");
        if rec != "unreach_self" {
            assert!(!g.contains("nosync"), "{rec} must inherit sync from scc_d: {g}");
        }
    }
    for sy in ["sync_leaf", "sync_caller"] {
        let g = fn_attr_group(&ir, sy);
        assert!(!g.contains("nosync"), "{sy}: {g}");
        assert!(!g.contains("willreturn"), "{sy}: {g}");
        assert!(!g.contains("speculatable"), "{sy}: {g}");
    }
}

#[test]
fn deep_256_node_chain_propagates_trap_without_stack_overflow() {
    let mut m = Module::new("r18_deep_chain");
    let mut leaf = Function::new("chain_255", Type::I32, sp());
    leaf.is_pub = true;
    leaf.add_param("x", Type::I32, false, sp());
    let b0 = leaf.add_block();
    leaf.entry_block = b0;
    leaf.block_mut(b0).set_term(Terminator::Trap {
        code: TrapCode::IntegerOverflow,
        span: sp(),
    });
    let mut prev = m.add_function(leaf);
    for i in (0..255).rev() {
        prev = add_call_chain(&mut m, &format!("chain_{i}"), prev);
    }

    let ir = emit_module(
        &m,
        &CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O0,
            tree_shake: false,
            ..CodegenOptions::default()
        },
    )
    .expect("emit deep chain")
    .llvm_ir;

    for name in ["chain_255", "chain_128", "chain_0"] {
        let g = fn_attr_group(&ir, name);
        assert!(!g.contains("willreturn"), "{name}: {g}");
        assert!(!g.contains("memory(none)"), "{name}: {g}");
        assert!(!g.contains("speculatable"), "{name}: {g}");
        assert!(g.contains("nosync"), "{name}: {g}");
    }
}

#[test]
fn ops_module_move_preserves_caller_module_and_is_deterministic() {
    let mut m = Module::new("r18_ops_move");
    let mut helper = Function::new("helper", Type::I32, sp());
    let hx = helper.add_param("x", Type::I32, false, sp());
    let hr = helper.add_local("r", Type::I32, false, sp());
    let hb = helper.add_block();
    helper.entry_block = hb;
    helper.block_mut(hb).push(Statement::Assign {
        place: Place::local(hr),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(hx),
            rhs: Operand::Const(ConstValue::I32(10)),
        },
        span: sp(),
    });
    helper.block_mut(hb).set_term(Terminator::Return {
        value: Operand::copy_local(hr),
        span: sp(),
    });
    let hid = m.add_function(helper);

    let mut dead = Function::new("dead_helper", Type::I32, sp());
    let db = dead.add_block();
    dead.entry_block = db;
    dead.block_mut(db).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(99)),
        span: sp(),
    });
    m.add_function(dead);

    let mut entry = Function::new("main", Type::I32, sp());
    entry.is_pub = true;
    let ex = entry.add_param("x", Type::I32, false, sp());
    let er = entry.add_local("r", Type::I32, false, sp());
    let eb0 = entry.add_block();
    let eb1 = entry.add_block();
    entry.entry_block = eb0;
    entry.block_mut(eb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(hid),
        args: vec![Operand::copy_local(ex)],
        dst: Some(Place::local(er)),
        next: eb1,
        span: sp(),
    });
    entry.block_mut(eb1).set_term(Terminator::Return {
        value: Operand::copy_local(er),
        span: sp(),
    });
    let eid = m.add_function(entry);
    m.entry_points.push(eid);

    let before_funcs = m.functions.len();
    let before_main_blocks = m.functions[eid.index()].blocks.len();

    for opts in [
        CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O3,
            tree_shake: true,
            profile: BuildProfile::Release,
            ..CodegenOptions::default()
        },
        CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O2,
            tree_shake: false,
            profile: BuildProfile::Dev,
            ..CodegenOptions::default()
        },
        CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O0,
            tree_shake: false,
            profile: BuildProfile::Dev,
            ..CodegenOptions::default()
        },
    ] {
        let ir1 = emit_module(&m, &opts).expect("first emit").llvm_ir;
        let ir2 = emit_module(&m, &opts).expect("second emit").llvm_ir;
        assert_eq!(ir1, ir2, "non-deterministic IR for opts {opts:?}");
        assert_eq!(m.functions.len(), before_funcs);
        assert_eq!(m.functions[eid.index()].blocks.len(), before_main_blocks);
    }
}
