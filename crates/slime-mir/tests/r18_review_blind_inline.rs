//! Independent blind adversarial tests for R18 `cross_pkg_inline.rs`:
//! stale metadata invalidation across rounds, incremental `caller_stmts`
//! budget enforcement (single-block & multi-block), and `caller_allows_callee`
//! matrix with mixed compatible/incompatible callers.
#![allow(clippy::unwrap_used, missing_docs)]

use slime_mir::passes::proved_opt::{cross_pkg_inline, ProvedOptConfig};
use slime_mir::verify::verify_module;
use slime_mir::{
    BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator,
    Type,
};

fn sp() -> Span {
    Span::synthetic()
}

fn count_calls(f: &Function) -> usize {
    f.blocks
        .iter()
        .filter(|b| matches!(b.terminator, Terminator::Call { .. }))
        .count()
}

fn mk_add_n_stmts(name: &str, n_stmts: usize) -> Function {
    let mut f = Function::new(name, Type::I32, sp());
    let x = f.add_param("x", Type::I32, false, sp());
    let r = f.add_local("r", Type::I32, true, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    for i in 0..n_stmts {
        let lhs = if i == 0 { Operand::copy_local(x) } else { Operand::copy_local(r) };
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(r),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::WrapAdd,
                lhs,
                rhs: Operand::Const(ConstValue::I32(1)),
            },
            span: sp(),
        });
    }
    let ret_op = if n_stmts == 0 { Operand::copy_local(x) } else { Operand::copy_local(r) };
    f.block_mut(bb).set_term(Terminator::Return {
        value: ret_op,
        span: sp(),
    });
    f
}

fn mk_multi_block_callee(name: &str) -> Function {
    let mut f = Function::new(name, Type::I32, sp());
    let x = f.add_param("x", Type::I32, false, sp());
    let cond = f.add_local("c", Type::Bool, false, sp());
    let r1 = f.add_local("r1", Type::I32, false, sp());
    let r2 = f.add_local("r2", Type::I32, false, sp());
    let b0 = f.add_block();
    let b1 = f.add_block();
    let b2 = f.add_block();
    f.entry_block = b0;
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Gt,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    f.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b1,
        else_block: b2,
        span: sp(),
    });
    f.block_mut(b1).push(Statement::Assign {
        place: Place::local(r1),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::I32(10)),
        },
        span: sp(),
    });
    f.block_mut(b1).set_term(Terminator::Return {
        value: Operand::copy_local(r1),
        span: sp(),
    });
    f.block_mut(b2).push(Statement::Assign {
        place: Place::local(r2),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapSub,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::I32(10)),
        },
        span: sp(),
    });
    f.block_mut(b2).set_term(Terminator::Return {
        value: Operand::copy_local(r2),
        span: sp(),
    });
    f
}

fn mk_wrapper(name: &str, callee: slime_mir::FuncId, extra_stmts: usize) -> Function {
    let mut f = Function::new(name, Type::I32, sp());
    let x = f.add_param("x", Type::I32, false, sp());
    let r = f.add_local("r", Type::I32, true, sp());
    let b0 = f.add_block();
    let b1 = f.add_block();
    f.entry_block = b0;
    for _ in 0..extra_stmts {
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(r),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::WrapAdd,
                lhs: Operand::copy_local(x),
                rhs: Operand::Const(ConstValue::I32(2)),
            },
            span: sp(),
        });
    }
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
    f
}

#[test]
fn multi_round_recomputes_eligibility_and_size_between_rounds() {
    // Chain 1: c1 -> b1 -> a1 (small enough to inline in 2 rounds).
    let mut m = Module::new("r18_blind_rounds");
    let a1 = m.add_function(mk_add_n_stmts("a1", 2));
    let b1 = m.add_function(mk_wrapper("b1", a1, 1));
    let mut c1_fn = mk_wrapper("c1", b1, 0);
    c1_fn.is_pub = true;
    let c1 = m.add_function(c1_fn);

    // Chain 2: c2 -> b2 -> a2; b2 is eligible in round 1 only AFTER a2 inlines,
    // except inlining a2 (4 stmts) + arg + dst pushes b2 from 2 stmts to 8 stmts (> max_inline_stmts=7),
    // so round 2 MUST invalidate b2 and NOT inline b2 into c2!
    let a2 = m.add_function(mk_add_n_stmts("a2", 4));
    let b2 = m.add_function(mk_wrapper("b2", a2, 2));
    let mut c2_fn = mk_wrapper("c2", b2, 0);
    c2_fn.is_pub = true;
    let c2 = m.add_function(c2_fn);

    let cfg = ProvedOptConfig {
        max_inline_blocks: 8,
        max_inline_stmts: 7,
        max_caller_stmts: 64,
        ..ProvedOptConfig::default()
    };
    let inlined = cross_pkg_inline::run(&mut m, &cfg);
    // Round 1: a1 -> b1, a2 -> b2. Round 2: b1 -> c1 (b1 has 1 + 1 + 2 + 1 = 5 <= 7),
    // while b2 has 2 + 1 + 4 + 1 = 8 > 7 so b2 must NOT inline into c2!
    assert_eq!(inlined, 3, "expected a1->b1, a2->b2, b1->c1 only");
    assert_eq!(count_calls(&m.functions[b1.index()]), 0);
    assert_eq!(count_calls(&m.functions[c1.index()]), 0);
    assert_eq!(count_calls(&m.functions[b2.index()]), 0);
    assert_eq!(count_calls(&m.functions[c2.index()]), 1);
    verify_module(&m).expect("verified MIR");
}

#[test]
fn incremental_caller_stmts_budget_cuts_off_exact_call_single_and_multi_block() {
    let mut m = Module::new("r18_blind_budget");
    // Single-block callee: 3 stmts (+1 arg +1 dst = +5 stmts when inlined into caller)
    let sb = m.add_function(mk_add_n_stmts("sb", 3));
    // Multi-block callee: 1 (cond) + 1 (r1) + 1 (r2) = 3 stmts (+1 arg +2 return dsts = +6 stmts)
    let mb = m.add_function(mk_multi_block_callee("mb"));
    // Multi-block callee with dst=None adds 1 arg + 3 stmts = +4 stmts.
    let mut caller = Function::new("budget_caller", Type::I32, sp());
    caller.is_pub = true;
    let x = caller.add_param("x", Type::I32, false, sp());
    let r = caller.add_local("r", Type::I32, true, sp());
    let b0 = caller.add_block();
    let b1 = caller.add_block();
    let b2 = caller.add_block();
    let b3 = caller.add_block();
    let b4 = caller.add_block();
    caller.entry_block = b0;
    // Call 1: sb (c_stmts=3): 0 + 3 <= 12 -> inlined, caller_stmts becomes 5.
    caller.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(sb),
        args: vec![Operand::copy_local(x)],
        dst: Some(Place::local(r)),
        next: b1,
        span: sp(),
    });
    // Call 2: mb dst=None (c_stmts=3): 5 + 3 <= 12 -> inlined, caller_stmts becomes 9.
    caller.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(mb),
        args: vec![Operand::copy_local(r)],
        dst: None,
        next: b2,
        span: sp(),
    });
    // Call 3: sb dst=Some (c_stmts=3): 9 + 3 <= 12 -> inlined, caller_stmts becomes 14.
    caller.block_mut(b2).set_term(Terminator::Call {
        callee: Operand::FuncRef(sb),
        args: vec![Operand::copy_local(r)],
        dst: Some(Place::local(r)),
        next: b3,
        span: sp(),
    });
    // Call 4: sb dst=Some (c_stmts=3): 14 + 3 = 17 > 12 -> MUST NOT inline!
    caller.block_mut(b3).set_term(Terminator::Call {
        callee: Operand::FuncRef(sb),
        args: vec![Operand::copy_local(r)],
        dst: Some(Place::local(r)),
        next: b4,
        span: sp(),
    });
    caller.block_mut(b4).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(),
    });
    let cid = m.add_function(caller);

    let cfg = ProvedOptConfig {
        max_inline_blocks: 8,
        max_inline_stmts: 16,
        max_caller_stmts: 12,
        ..ProvedOptConfig::default()
    };
    let inlined = cross_pkg_inline::run(&mut m, &cfg);
    assert_eq!(inlined, 3, "call 4 must be rejected by incremental caller_stmts (14 + 3 > 12)");
    assert_eq!(count_calls(&m.functions[cid.index()]), 1);
    verify_module(&m).expect("verified MIR");
}

#[test]
fn caller_allows_callee_matrix_uncalled_and_arity_mismatch() {
    let mut m = Module::new("r18_blind_matrix");

    // Uncalled eligible callee (must not panic or trigger snapshot issues).
    m.add_function(mk_add_n_stmts("uncalled_ok", 1));

    let mut park_callee = mk_add_n_stmts("park_callee", 1);
    park_callee.is_may_park = true;
    let park_id = m.add_function(park_callee);

    let mut fm_callee = mk_add_n_stmts("fm_callee", 1);
    fm_callee.is_fast_math = true;
    let fm_id = m.add_function(fm_callee);

    let mut cap_callee = mk_add_n_stmts("cap_callee", 1);
    cap_callee.needs.caps.insert("Net".into());
    let cap_id = m.add_function(cap_callee);

    let mut blk_callee = mk_add_n_stmts("blk_callee", 1);
    blk_callee.is_worker_blocking = true;
    let blk_id = m.add_function(blk_callee);

    let mut alloc_callee = mk_add_n_stmts("alloc_callee", 1);
    alloc_callee.is_no_alloc = false;
    let alloc_id = m.add_function(alloc_callee);

    let mut rt_callee = mk_add_n_stmts("rt_callee", 1);
    rt_callee.is_real_time = false;
    let rt_id = m.add_function(rt_callee);

    // Compatible callers
    let mut park_ok = mk_wrapper("park_ok", park_id, 0);
    park_ok.is_pub = true;
    park_ok.is_may_park = true;
    let park_ok_id = m.add_function(park_ok);

    let mut fm_ok = mk_wrapper("fm_ok", fm_id, 0);
    fm_ok.is_pub = true;
    fm_ok.is_fast_math = true;
    let fm_ok_id = m.add_function(fm_ok);

    let mut cap_ok = mk_wrapper("cap_ok", cap_id, 0);
    cap_ok.is_pub = true;
    cap_ok.needs.caps.insert("Net".into());
    let cap_ok_id = m.add_function(cap_ok);

    let mut blk_ok = mk_wrapper("blk_ok", blk_id, 0);
    blk_ok.is_pub = true;
    blk_ok.is_worker_blocking = true;
    let blk_ok_id = m.add_function(blk_ok);

    let mut alloc_ok = mk_wrapper("alloc_ok", alloc_id, 0);
    alloc_ok.is_pub = true;
    let alloc_ok_id = m.add_function(alloc_ok);

    let mut rt_ok = mk_wrapper("rt_ok", rt_id, 0);
    rt_ok.is_pub = true;
    let rt_ok_id = m.add_function(rt_ok);

    // Incompatible callers for the exact same callees
    let mut park_bad = mk_wrapper("park_bad", park_id, 0);
    park_bad.is_pub = true;
    let park_bad_id = m.add_function(park_bad);

    let mut fm_bad = mk_wrapper("fm_bad", fm_id, 0);
    fm_bad.is_pub = true;
    let fm_bad_id = m.add_function(fm_bad);

    let mut cap_bad = mk_wrapper("cap_bad", cap_id, 0);
    cap_bad.is_pub = true;
    let cap_bad_id = m.add_function(cap_bad);

    let mut blk_bad = mk_wrapper("blk_bad", blk_id, 0);
    blk_bad.is_pub = true;
    let blk_bad_id = m.add_function(blk_bad);

    let mut alloc_bad = mk_wrapper("alloc_bad", alloc_id, 0);
    alloc_bad.is_pub = true;
    alloc_bad.is_no_alloc = true;
    let alloc_bad_id = m.add_function(alloc_bad);

    let mut rt_bad = mk_wrapper("rt_bad", rt_id, 0);
    rt_bad.is_pub = true;
    rt_bad.is_real_time = true;
    let rt_bad_id = m.add_function(rt_bad);

    // Self-recursive eligible-looking callee
    let mut self_rec = mk_add_n_stmts("self_rec", 0);
    let sb1 = self_rec.add_block();
    self_rec.is_pub = true;
    let self_id = m.add_function(self_rec);
    m.functions[self_id.index()].block_mut(slime_mir::BlockId(0)).set_term(Terminator::Call {
        callee: Operand::FuncRef(self_id),
        args: vec![Operand::copy_local(slime_mir::LocalId(0))],
        dst: None,
        next: sb1,
        span: sp(),
    });
    m.functions[self_id.index()].block_mut(sb1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(),
    });

    // Arity mismatch caller (passes 0 args to 1-arg callee)
    let mut arity_bad = Function::new("arity_bad", Type::I32, sp());
    arity_bad.is_pub = true;
    let ab0 = arity_bad.add_block();
    let ab1 = arity_bad.add_block();
    arity_bad.entry_block = ab0;
    arity_bad.block_mut(ab0).set_term(Terminator::Call {
        callee: Operand::FuncRef(park_id),
        args: vec![],
        dst: None,
        next: ab1,
        span: sp(),
    });
    arity_bad.block_mut(ab1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(),
    });
    let arity_bad_id = m.add_function(arity_bad);

    let cfg = ProvedOptConfig::default();
    let inlined = cross_pkg_inline::run(&mut m, &cfg);
    assert_eq!(inlined, 6);
    assert_eq!(count_calls(&m.functions[park_ok_id.index()]), 0);
    assert_eq!(count_calls(&m.functions[fm_ok_id.index()]), 0);
    assert_eq!(count_calls(&m.functions[cap_ok_id.index()]), 0);
    assert_eq!(count_calls(&m.functions[blk_ok_id.index()]), 0);
    assert_eq!(count_calls(&m.functions[alloc_ok_id.index()]), 0);
    assert_eq!(count_calls(&m.functions[rt_ok_id.index()]), 0);
    assert_eq!(count_calls(&m.functions[park_bad_id.index()]), 1);
    assert_eq!(count_calls(&m.functions[fm_bad_id.index()]), 1);
    assert_eq!(count_calls(&m.functions[cap_bad_id.index()]), 1);
    assert_eq!(count_calls(&m.functions[blk_bad_id.index()]), 1);
    assert_eq!(count_calls(&m.functions[alloc_bad_id.index()]), 1);
    assert_eq!(count_calls(&m.functions[rt_bad_id.index()]), 1);
    assert_eq!(count_calls(&m.functions[self_id.index()]), 1);
    assert_eq!(count_calls(&m.functions[arity_bad_id.index()]), 1);
}
