//! Blind adversarial soundness tests for K02 (`crates/slime-mir/src/bounds/`)
//! written by `reviewer-spruce` (`helium-spruce`) before reading author tests.

use std::collections::BTreeMap;

use slime_mir::bounds::{
    analyze_function, analyze_machine_wcet, find_natural_loops, verify_machine_stack_su,
    AllocPolicy, BoundConfig, ChipModel,
};
use slime_mir::ir::{
    BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Statement, Terminator,
};
use slime_mir::span::Span;
use slime_mir::types::{LocalId, Type};

fn sp() -> Span {
    Span::synthetic()
}

fn assign_binop(dst: LocalId, op: BinOp, lhs: Operand, rhs: Operand) -> Statement {
    Statement::Assign {
        place: Place::local(dst),
        rvalue: Rvalue::BinaryOp { op, lhs, rhs },
        span: sp(),
    }
}

fn assign_const(dst: LocalId, val: ConstValue) -> Statement {
    Statement::Assign {
        place: Place::local(dst),
        rvalue: Rvalue::Use(Operand::Const(val)),
        span: sp(),
    }
}

fn copy_l(id: LocalId) -> Operand {
    Operand::Copy(Place::local(id))
}

fn diag_codes(diags: &[slime_mir::span::MirDiagnostic]) -> Vec<&str> {
    diags.iter().map(|d| d.code).collect()
}

/// Adversarial 1: Single-block loop that computes `cond = (i < 10)` BEFORE `i = i + 1`
/// and branches back on `cond`.
/// Trace for init i=0:
///   iter 1: cond=(0<10)=true,  i=1, back-edge #1
///   ...
///   iter 10: cond=(9<10)=true, i=10, back-edge #10
///   iter 11: cond=(10<10)=false, i=11, exit
/// Actual back-edges = 10. Bound MUST be >= 10 (9 is unsound!).
#[test]
fn single_block_cmp_before_inc_must_not_underestimate_back_edges() {
    let mut f = Function::new("cmp_before_inc", Type::U32, sp());
    let i = f.add_local("i", Type::U32, true, sp());
    let cond = f.add_local("cond", Type::Bool, true, sp());
    let bb0 = f.add_block();
    let bb1 = f.add_block();
    let bb2 = f.add_block();

    f.block_mut(bb0).push(assign_const(i, ConstValue::U32(0)));
    f.block_mut(bb0).set_term(Terminator::Goto(bb1));

    f.block_mut(bb1).push(assign_binop(
        cond,
        BinOp::Lt,
        copy_l(i),
        Operand::Const(ConstValue::U32(10)),
    ));
    f.block_mut(bb1).push(assign_binop(
        i,
        BinOp::CheckedAdd,
        copy_l(i),
        Operand::Const(ConstValue::U32(1)),
    ));
    f.block_mut(bb1).set_term(Terminator::Branch {
        cond: copy_l(cond),
        then_block: bb1,
        else_block: bb2,
        span: sp(),
    });

    f.block_mut(bb2).set_term(Terminator::Return {
        value: copy_l(i),
        span: sp(),
    });

    let mut m = Module::new("m_cmp_before_inc");
    let fid = m.add_function(f);
    let cfg = BoundConfig::for_chip(ChipModel::cortex_m4_25mhz());
    let rep = analyze_function(&m, fid, &cfg).expect("loop should analyze cleanly");
    assert_eq!(rep.loops.len(), 1);
    assert!(
        rep.loops[0].max_back_edges >= 10,
        "UNSOUND: reported max_back_edges={}, actual executed back-edges=10",
        rep.loops[0].max_back_edges
    );
}

/// Adversarial 2: Triangular nested loop where outer `i` starts at 0 and is incremented
/// BEFORE the inner loop `while j < i`.
/// Outer executes 4 iterations with `i = 1, 2, 3, 4` -> inner executes 1+2+3+4 = 10 back-edges.
/// Triangular bound MUST be >= 10 (6 = 4*3/2 is unsound!).
#[test]
fn triangular_loop_with_pre_increment_outer_iv_must_not_underestimate() {
    let mut f = Function::new("tri_pre_inc", Type::U32, sp());
    let i = f.add_local("i", Type::U32, true, sp());
    let j = f.add_local("j", Type::U32, true, sp());
    let c_outer = f.add_local("c_outer", Type::Bool, true, sp());
    let c_inner = f.add_local("c_inner", Type::Bool, true, sp());

    let bb_entry = f.add_block();
    let bb_outer_hdr = f.add_block();
    let bb_outer_body = f.add_block();
    let bb_inner_hdr = f.add_block();
    let bb_inner_body = f.add_block();
    let bb_exit = f.add_block();

    f.block_mut(bb_entry).push(assign_const(i, ConstValue::U32(0)));
    f.block_mut(bb_entry).set_term(Terminator::Goto(bb_outer_hdr));

    f.block_mut(bb_outer_hdr).push(assign_binop(
        c_outer,
        BinOp::Lt,
        copy_l(i),
        Operand::Const(ConstValue::U32(4)),
    ));
    f.block_mut(bb_outer_hdr).set_term(Terminator::Branch {
        cond: copy_l(c_outer),
        then_block: bb_outer_body,
        else_block: bb_exit,
        span: sp(),
    });

    // Outer IV increments BEFORE inner loop reads `i`.
    f.block_mut(bb_outer_body).push(assign_binop(
        i,
        BinOp::CheckedAdd,
        copy_l(i),
        Operand::Const(ConstValue::U32(1)),
    ));
    f.block_mut(bb_outer_body).push(assign_const(j, ConstValue::U32(0)));
    f.block_mut(bb_outer_body).set_term(Terminator::Goto(bb_inner_hdr));

    f.block_mut(bb_inner_hdr).push(assign_binop(
        c_inner,
        BinOp::Lt,
        copy_l(j),
        copy_l(i),
    ));
    f.block_mut(bb_inner_hdr).set_term(Terminator::Branch {
        cond: copy_l(c_inner),
        then_block: bb_inner_body,
        else_block: bb_outer_hdr,
        span: sp(),
    });

    f.block_mut(bb_inner_body).push(assign_binop(
        j,
        BinOp::CheckedAdd,
        copy_l(j),
        Operand::Const(ConstValue::U32(1)),
    ));
    f.block_mut(bb_inner_body).set_term(Terminator::Goto(bb_inner_hdr));

    f.block_mut(bb_exit).set_term(Terminator::Return {
        value: copy_l(i),
        span: sp(),
    });

    let mut m = Module::new("m_tri_pre_inc");
    let fid = m.add_function(f);
    let cfg = BoundConfig::for_chip(ChipModel::cortex_m4_25mhz());
    let rep = analyze_function(&m, fid, &cfg).expect("nested loop should analyze");
    let inner = rep
        .loops
        .iter()
        .find(|l| l.header == bb_inner_hdr)
        .expect("inner loop present");
    if let Some(tri) = inner.triangular_total_back_edges {
        assert!(
            tri >= 10,
            "UNSOUND: triangular_total_back_edges={tri}, actual inner iterations=1+2+3+4=10"
        );
    }
    assert!(
        inner.max_back_edges >= 4,
        "UNSOUND: inner max_back_edges={}, actual max on last outer iter=4",
        inner.max_back_edges
    );
    assert!(
        rep.block_counts[&bb_inner_body] >= 10,
        "UNSOUND: inner body block count={}, actual executions=10",
        rep.block_counts[&bb_inner_body]
    );
}

/// Adversarial 3a: Machine WCET register range syntax (`push {r4-r7, lr}` / `pop {r4-r7, pc}`).
#[test]
fn asm_wcet_counts_reg_ranges() {
    let chip = ChipModel::cortex_m4_25mhz();
    // push {r4-r7, lr} has 5 registers -> 1 + 5 = 6 cycles; pop {r4-r7, pc} -> 1 + 5 + 2 = 8 cycles => 14 cycles
    let obj_range = "\
00000000 <range_fn>:
       0:\tb5f0      \tpush\t{r4-r7, lr}
       2:\tbdf0      \tpop\t{r4-r7, pc}
";
    let rep = analyze_machine_wcet(obj_range, "range_fn", &chip, &BTreeMap::new())
        .expect("push/pop range should analyze");
    assert!(
        rep.cycles >= 14,
        "UNSOUND: push/pop with r4-r7 range undercounted cycles={} (expected >= 14)",
        rep.cycles
    );
}

/// Adversarial 3b: Indirect `pc` writes (`mov pc, r0`, `ldr pc, [sp], #4`) and RV32 `jalr a0` must fail closed.
#[test]
fn asm_wcet_rejects_indirect_pc_writes() {
    let chip = ChipModel::cortex_m4_25mhz();
    // mov pc, r0 is an indirect branch/call and MUST fail closed.
    let obj_mov_pc = "\
00000000 <ind_pc>:
       0:\t4687      \tmov\tpc, r0
";
    let err = analyze_machine_wcet(obj_mov_pc, "ind_pc", &chip, &BTreeMap::new())
        .expect_err("UNSOUND: indirect write `mov pc, r0` must fail closed");
    assert!(
        matches!(err.code, "E_BOUND_INDIRECT_CALL" | "E_BOUND_UNKNOWN_INSN"),
        "unexpected error code: {}",
        err.code
    );

    let obj_ldr_pc = "\
00000000 <ind_ldr_pc>:
       0:\tf85d fb04 \tldr\tpc, [sp], #4
";
    let err_ldr = analyze_machine_wcet(obj_ldr_pc, "ind_ldr_pc", &chip, &BTreeMap::new())
        .expect_err("UNSOUND: indirect load `ldr pc, [sp], #4` must fail closed");
    assert!(
        matches!(err_ldr.code, "E_BOUND_INDIRECT_CALL" | "E_BOUND_UNKNOWN_INSN"),
        "unexpected error code: {}",
        err_ldr.code
    );

    let rv_chip = ChipModel::fe310_rv32imac_16mhz();
    let obj_rv_ind = "\
00000000 <rv_ind>:
       0:\t00050067  \tjalr\ta0
";
    let err_rv = analyze_machine_wcet(obj_rv_ind, "rv_ind", &rv_chip, &BTreeMap::new())
        .expect_err("RV32 `jalr a0` must fail closed");
    assert_eq!(err_rv.code, "E_BOUND_INDIRECT_CALL");
}

/// Adversarial 4: Wrapping unsigned induction overflow, non-divisible `!=`, irreducible CFG,
/// 3-node mutual recursion, lying stated bound, hidden alloc in callee under ForbidAll, `.su` checks.
#[test]
fn soundness_rejections_and_ceiling_rounding() {
    // 4a. Wrapping u32 add from MAX-1 while < MAX must reject as unbounded.
    {
        let mut f = Function::new("wrap_ovf", Type::U32, sp());
        let i = f.add_local("i", Type::U32, true, sp());
        let c = f.add_local("c", Type::Bool, true, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        let b3 = f.add_block();
        f.block_mut(b0).push(assign_const(i, ConstValue::U32(u32::MAX - 1)));
        f.block_mut(b0).set_term(Terminator::Goto(b1));
        f.block_mut(b1).push(assign_binop(c, BinOp::Lt, copy_l(i), Operand::Const(ConstValue::U32(u32::MAX))));
        f.block_mut(b1).set_term(Terminator::Branch { cond: copy_l(c), then_block: b2, else_block: b3, span: sp() });
        f.block_mut(b2).push(assign_binop(i, BinOp::WrapAdd, copy_l(i), Operand::Const(ConstValue::U32(2))));
        f.block_mut(b2).set_term(Terminator::Goto(b1));
        f.block_mut(b3).set_term(Terminator::Return { value: copy_l(i), span: sp() });
        let mut m = Module::new("m_wrap");
        let fid = m.add_function(f);
        let errs = analyze_function(&m, fid, &BoundConfig::for_chip(ChipModel::cortex_m4_25mhz()))
            .expect_err("wrapping overflow loop must be rejected");
        assert!(diag_codes(&errs).contains(&"E_BOUND_UNBOUNDED_LOOP"), "{errs:?}");
    }

    // 4b. `i != 9` with step 2 never hits 9 -> must reject as unbounded.
    {
        let mut f = Function::new("ne_skip", Type::U32, sp());
        let i = f.add_local("i", Type::U32, true, sp());
        let c = f.add_local("c", Type::Bool, true, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        let b3 = f.add_block();
        f.block_mut(b0).push(assign_const(i, ConstValue::U32(0)));
        f.block_mut(b0).set_term(Terminator::Goto(b1));
        f.block_mut(b1).push(assign_binop(c, BinOp::Ne, copy_l(i), Operand::Const(ConstValue::U32(9))));
        f.block_mut(b1).set_term(Terminator::Branch { cond: copy_l(c), then_block: b2, else_block: b3, span: sp() });
        f.block_mut(b2).push(assign_binop(i, BinOp::CheckedAdd, copy_l(i), Operand::Const(ConstValue::U32(2))));
        f.block_mut(b2).set_term(Terminator::Goto(b1));
        f.block_mut(b3).set_term(Terminator::Return { value: copy_l(i), span: sp() });
        let mut m = Module::new("m_ne_skip");
        let fid = m.add_function(f);
        let errs = analyze_function(&m, fid, &BoundConfig::for_chip(ChipModel::cortex_m4_25mhz()))
            .expect_err("ne skip loop must be rejected");
        assert!(diag_codes(&errs).contains(&"E_BOUND_UNBOUNDED_LOOP"), "{errs:?}");
    }

    // 4c. Irreducible two-entry loop: 0 -> {1, 2}, 1 -> 2, 2 -> 1.
    let err = find_natural_loops(0, &[vec![1, 2], vec![2], vec![1]])
        .expect_err("two-entry cycle must be rejected as irreducible");
    assert!(!err.nodes.is_empty());

    // 4d. 3-node mutual recursion A -> B -> C -> A.
    {
        let mut m = Module::new("m_rec3");
        let mut fa = Function::new("a", Type::Unit, sp());
        let ba = fa.add_block();
        let mut fb = Function::new("b", Type::Unit, sp());
        let bb = fb.add_block();
        let mut fc = Function::new("c", Type::Unit, sp());
        let bc = fc.add_block();
        let id_a = m.add_function(fa);
        let id_b = m.add_function(fb);
        let id_c = m.add_function(fc);
        m.functions[id_a.index()].block_mut(ba).set_term(Terminator::Call {
            callee: Operand::FuncRef(id_b), args: vec![], dst: None, next: ba, span: sp(),
        });
        m.functions[id_b.index()].block_mut(bb).set_term(Terminator::Call {
            callee: Operand::FuncRef(id_c), args: vec![], dst: None, next: bb, span: sp(),
        });
        m.functions[id_c.index()].block_mut(bc).set_term(Terminator::Call {
            callee: Operand::FuncRef(id_a), args: vec![], dst: None, next: bc, span: sp(),
        });
        let errs = analyze_function(&m, id_a, &BoundConfig::for_chip(ChipModel::cortex_m4_25mhz()))
            .expect_err("3-node mutual recursion must fail");
        assert!(diag_codes(&errs).contains(&"E_BOUND_RECURSION"), "{errs:?}");
    }

    // 4e. Lying stated bound (bound 3 when exact loop runs 10 times).
    {
        let mut f = Function::new("lying", Type::U32, sp());
        let i = f.add_local("i", Type::U32, true, sp());
        let c = f.add_local("c", Type::Bool, true, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        let b3 = f.add_block();
        f.block_mut(b0).push(assign_const(i, ConstValue::U32(0)));
        f.block_mut(b0).set_term(Terminator::Goto(b1));
        f.block_mut(b1).push(assign_binop(c, BinOp::Lt, copy_l(i), Operand::Const(ConstValue::U32(10))));
        f.block_mut(b1).set_term(Terminator::Branch { cond: copy_l(c), then_block: b2, else_block: b3, span: sp() });
        f.block_mut(b2).push(assign_binop(i, BinOp::CheckedAdd, copy_l(i), Operand::Const(ConstValue::U32(1))));
        f.block_mut(b2).set_term(Terminator::Goto(b1));
        f.block_mut(b3).set_term(Terminator::Return { value: copy_l(i), span: sp() });
        let mut m = Module::new("m_lying");
        let fid = m.add_function(f);
        let mut cfg = BoundConfig::for_chip(ChipModel::cortex_m4_25mhz());
        cfg.loop_bounds.insert_block(fid, b1, 3);
        let errs = analyze_function(&m, fid, &cfg).expect_err("lying bound must be rejected");
        assert!(diag_codes(&errs).contains(&"E_BOUND_UNSOUND_LOOP_BOUND"), "{errs:?}");
    }

    // 4f. Hidden alloc inside callee called inside loop rejected under ForbidAll.
    {
        let mut m = Module::new("m_alloc_callee");
        let mut callee = Function::new("alloc_fn", Type::Unit, sp());
        let p = callee.add_local("p", Type::U64, true, sp());
        let cb = callee.add_block();
        callee.block_mut(cb).push(Statement::Assign {
            place: Place::local(p),
            rvalue: Rvalue::Alloc { ty: Type::U32, count: Operand::Const(ConstValue::U32(8)) },
            span: sp(),
        });
        callee.block_mut(cb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        let cid = m.add_function(callee);

        let mut caller = Function::new("caller", Type::Unit, sp());
        let i = caller.add_local("i", Type::U32, true, sp());
        let cond = caller.add_local("cond", Type::Bool, true, sp());
        let b0 = caller.add_block();
        let b1 = caller.add_block();
        let b2 = caller.add_block();
        let b3 = caller.add_block();
        let b4 = caller.add_block();
        caller.block_mut(b0).push(assign_const(i, ConstValue::U32(0)));
        caller.block_mut(b0).set_term(Terminator::Goto(b1));
        caller.block_mut(b1).push(assign_binop(cond, BinOp::Lt, copy_l(i), Operand::Const(ConstValue::U32(4))));
        caller.block_mut(b1).set_term(Terminator::Branch { cond: copy_l(cond), then_block: b2, else_block: b4, span: sp() });
        caller.block_mut(b2).set_term(Terminator::Call { callee: Operand::FuncRef(cid), args: vec![], dst: None, next: b3, span: sp() });
        caller.block_mut(b3).push(assign_binop(i, BinOp::CheckedAdd, copy_l(i), Operand::Const(ConstValue::U32(1))));
        caller.block_mut(b3).set_term(Terminator::Goto(b1));
        caller.block_mut(b4).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        let rid = m.add_function(caller);

        let mut cfg = BoundConfig::for_chip(ChipModel::cortex_m4_25mhz());
        cfg.alloc_policy = AllocPolicy::ForbidAll;
        let errs = analyze_function(&m, rid, &cfg).expect_err("hidden callee alloc must fail ForbidAll");
        assert!(diag_codes(&errs).contains(&"E_BOUND_ALLOCATION"), "{errs:?}");

        cfg.alloc_policy = AllocPolicy::BoundKnown;
        let rep = analyze_function(&m, rid, &cfg).expect("bounded alloc should pass BoundKnown");
        assert_eq!(rep.alloc_bytes, 4 * 8 * 4);
    }

    // 4g. `.su` negative size & dynamic stack rejected; cycles_to_ns rounds UP.
    {
        let mut m = Module::new("m_su");
        let mut f = Function::new("foo", Type::Unit, sp());
        let b0 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        let fid = m.add_function(f);
        let chip = ChipModel::fe310_rv32imac_16mhz();
        assert!(verify_machine_stack_su(&m, fid, "foo.c:1:foo\t-16\tstatic\n", &chip).is_err());
        assert!(verify_machine_stack_su(&m, fid, "foo.c:1:foo\t16\tdynamic,bounded\n", &chip).is_err());
        // 1 cycle at 16 MHz = 62.5 ns -> must round UP to 63 ns.
        assert_eq!(chip.cycles_to_ns(1), Some(63));
    }
}

/// Adversarial 5: Outer IV mutated inside a nested inner loop with `BinOp::Ne`
/// can skip right past the outer limit (0 -> 2 -> 4 -> ... or 0 -> 3 -> 6 -> 9 != 8)!
#[test]
fn iv_step_inside_inner_loop_must_not_claim_exact_ne_termination() {
    let mut f = Function::new("iv_in_inner", Type::U32, sp());
    let i = f.add_local("i", Type::U32, true, sp());
    let j = f.add_local("j", Type::U32, true, sp());
    let co = f.add_local("co", Type::Bool, true, sp());
    let ci = f.add_local("ci", Type::Bool, true, sp());

    let b0 = f.add_block();
    let b_oh = f.add_block();
    let b_ob = f.add_block();
    let b_ih = f.add_block();
    let b_ib = f.add_block();
    let b_ex = f.add_block();

    f.block_mut(b0).push(assign_const(i, ConstValue::U32(0)));
    f.block_mut(b0).set_term(Terminator::Goto(b_oh));

    f.block_mut(b_oh).push(assign_binop(co, BinOp::Ne, copy_l(i), Operand::Const(ConstValue::U32(5))));
    f.block_mut(b_oh).set_term(Terminator::Branch { cond: copy_l(co), then_block: b_ob, else_block: b_ex, span: sp() });

    f.block_mut(b_ob).push(assign_const(j, ConstValue::U32(0)));
    f.block_mut(b_ob).set_term(Terminator::Goto(b_ih));

    // Inner loop executes 3 times, incrementing outer `i` by 3 per outer iteration: 0 -> 3 -> 6 -> 9 ... skips 5!
    f.block_mut(b_ih).push(assign_binop(ci, BinOp::Lt, copy_l(j), Operand::Const(ConstValue::U32(3))));
    f.block_mut(b_ih).set_term(Terminator::Branch { cond: copy_l(ci), then_block: b_ib, else_block: b_oh, span: sp() });

    f.block_mut(b_ib).push(assign_binop(i, BinOp::CheckedAdd, copy_l(i), Operand::Const(ConstValue::U32(1))));
    f.block_mut(b_ib).push(assign_binop(j, BinOp::CheckedAdd, copy_l(j), Operand::Const(ConstValue::U32(1))));
    f.block_mut(b_ib).set_term(Terminator::Goto(b_ih));

    f.block_mut(b_ex).set_term(Terminator::Return { value: copy_l(i), span: sp() });

    let mut m = Module::new("m_iv_in_inner");
    let fid = m.add_function(f);
    let errs = analyze_function(&m, fid, &BoundConfig::for_chip(ChipModel::cortex_m4_25mhz()))
        .expect_err("UNSOUND: outer IV incremented inside inner loop skips != 5 forever!");
    assert!(diag_codes(&errs).contains(&"E_BOUND_UNBOUNDED_LOOP"), "{errs:?}");
}
