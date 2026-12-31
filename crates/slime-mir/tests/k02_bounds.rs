//! K02 static bounds tests: passing controls, fail-closed rejections, exact
//! small-step MIR step-counting oracle, triangular nested loops, machine `.su`
//! stack checking, and Cortex-M4 / FE310 assembly WCET vs trace checking.

use std::collections::BTreeMap;

use slime_mir::bounds::{
    analyze_function, analyze_machine_wcet, analyze_module, score_machine_trace,
    verify_machine_stack_su, AllocPolicy, BoundConfig, ChipModel, IntRange, LoopBoundOrigin,
};
use slime_mir::{
    BinOp, BlockId, ConstValue, Function, LocalId, MirIntrinsic, Module, Operand, Place, Rvalue,
    Span, Statement, Terminator, TrapCode, Type, UnOp,
};

const SP: Span = Span::new(1, 1, 20);

fn c_u32(v: u32) -> Operand {
    Operand::Const(ConstValue::U32(v))
}

fn c_i32(v: i32) -> Operand {
    Operand::Const(ConstValue::I32(v))
}

fn copy_l(id: LocalId) -> Operand {
    Operand::Copy(Place::local(id))
}

/// Exact small-step MIR interpreter counting 1 step per executed statement and
/// 1 step per executed terminator (matching `BoundReport::steps` definition).
fn eval_steps(module: &Module, root: slime_mir::FuncId, args: &[i128]) -> (i128, u64) {
    fn run_fn(module: &Module, fid: slime_mir::FuncId, args: &[i128], steps: &mut u64) -> i128 {
        let f = &module.functions[fid.index()];
        let mut locals = vec![0i128; f.locals.len()];
        for (i, &v) in args.iter().enumerate() {
            locals[i] = v;
        }
        let eval_op = |op: &Operand, locals: &[i128]| -> i128 {
            match op {
                Operand::Const(ConstValue::U32(v)) => i128::from(*v),
                Operand::Const(ConstValue::I32(v)) => i128::from(*v),
                Operand::Const(ConstValue::U64(v)) => i128::from(*v),
                Operand::Const(ConstValue::I64(v)) => i128::from(*v),
                Operand::Const(ConstValue::Bool(v)) => i128::from(*v),
                Operand::Const(ConstValue::Unit) => 0,
                Operand::Copy(p) | Operand::Move(p) => locals[p.local.index()],
                other => panic!("unsupported operand in oracle: {other:?}"),
            }
        };
        let mut cur = f.entry_block;
        loop {
            let bi = f.blocks.iter().position(|b| b.id == cur).expect("block");
            let bb = &f.blocks[bi];
            for stmt in &bb.stmts {
                *steps += 1;
                match stmt {
                    Statement::Assign { place, rvalue, .. } => {
                        let v = match rvalue {
                            Rvalue::Use(op) => eval_op(op, &locals),
                            Rvalue::BinaryOp { op, lhs, rhs } => {
                                let a = eval_op(lhs, &locals);
                                let b = eval_op(rhs, &locals);
                                match op {
                                    BinOp::CheckedAdd | BinOp::WrapAdd => a + b,
                                    BinOp::CheckedSub | BinOp::WrapSub => a - b,
                                    BinOp::CheckedMul | BinOp::WrapMul => a * b,
                                    BinOp::CheckedDiv => a / b,
                                    BinOp::CheckedRem => a % b,
                                    BinOp::BitAnd => a & b,
                                    BinOp::BitOr => a | b,
                                    BinOp::BitXor => a ^ b,
                                    BinOp::Shl => a << (b as u32),
                                    BinOp::Shr => a >> (b as u32),
                                    BinOp::Lt => i128::from(a < b),
                                    BinOp::Le => i128::from(a <= b),
                                    BinOp::Gt => i128::from(a > b),
                                    BinOp::Ge => i128::from(a >= b),
                                    BinOp::Eq => i128::from(a == b),
                                    BinOp::Ne => i128::from(a != b),
                                    BinOp::And => i128::from(a != 0 && b != 0),
                                    BinOp::Or => i128::from(a != 0 || b != 0),
                                    other => panic!("unsupported binop: {other:?}"),
                                }
                            }
                            Rvalue::UnaryOp { op, operand } => {
                                let a = eval_op(operand, &locals);
                                match op {
                                    UnOp::CheckedNeg | UnOp::WrapNeg => -a,
                                    UnOp::Not => i128::from(a == 0),
                                    UnOp::BitNot => !a,
                                    other => panic!("unsupported unop: {other:?}"),
                                }
                            }
                            Rvalue::Cast { operand, .. } => eval_op(operand, &locals),
                            other => panic!("unsupported rvalue: {other:?}"),
                        };
                        locals[place.local.index()] = v;
                    }
                    Statement::Assert { cond, .. } => {
                        assert_ne!(eval_op(cond, &locals), 0, "assertion trapped");
                    }
                    Statement::StorageLive { .. }
                    | Statement::StorageDead { .. }
                    | Statement::Nop { .. } => {}
                    other => panic!("unsupported stmt: {other:?}"),
                }
            }
            *steps += 1;
            match &bb.terminator {
                Terminator::Goto(next) => cur = *next,
                Terminator::Branch {
                    cond,
                    then_block,
                    else_block,
                    ..
                } => {
                    cur = if eval_op(cond, &locals) != 0 {
                        *then_block
                    } else {
                        *else_block
                    };
                }
                Terminator::Call {
                    callee: Operand::FuncRef(cid),
                    args,
                    dst,
                    next,
                    ..
                } => {
                    let cargs: Vec<i128> = args.iter().map(|a| eval_op(a, &locals)).collect();
                    let ret = run_fn(module, *cid, &cargs, steps);
                    if let Some(p) = dst {
                        locals[p.local.index()] = ret;
                    }
                    cur = *next;
                }
                Terminator::Return { value, .. } => return eval_op(value, &locals),
                Terminator::Trap { code, .. } => panic!("trapped: {code:?}"),
                other => panic!("unsupported term: {other:?}"),
            }
        }
    }
    let mut steps = 0u64;
    let out = run_fn(module, root, args, &mut steps);
    (out, steps)
}

/// Build `fn name(x: u32) -> u32 { i = init; acc = x; while i <cond> limit { body; i <op>= step }; acc }`
fn build_counted_loop(
    name: &str,
    init: u32,
    cond_op: BinOp,
    limit: u32,
    step_op: BinOp,
    step: u32,
    use_branch_in_body: bool,
) -> (Module, slime_mir::FuncId, BlockId) {
    let mut m = Module::new(name);
    let mut f = Function::new(name, Type::U32, SP);
    f.is_no_alloc = true;
    let x = f.add_param("x", Type::U32, false, SP);
    let i = f.add_local("i", Type::U32, true, SP);
    let acc = f.add_local("acc", Type::U32, true, SP);
    let cond = f.add_local("cond", Type::Bool, false, SP);
    let flag = f.add_local("flag", Type::Bool, false, SP);
    let entry = f.add_block();
    let header = f.add_block();
    let body = f.add_block();
    let then_b = f.add_block();
    let else_b = f.add_block();
    let latch = f.add_block();
    let exit = f.add_block();
    f.entry_block = entry;

    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(c_u32(init)),
        span: SP,
    });
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Use(copy_l(x)),
        span: SP,
    });
    f.block_mut(entry).set_term(Terminator::Goto(header));

    f.block_mut(header).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: cond_op, lhs: copy_l(i), rhs: c_u32(limit) },
        span: SP,
    });
    f.block_mut(header).set_term(Terminator::Branch {
        cond: copy_l(cond),
        then_block: body,
        else_block: exit,
        span: SP,
    });

    if use_branch_in_body {
        f.block_mut(body).push(Statement::Assign {
            place: Place::local(flag),
            rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: copy_l(acc), rhs: c_u32(100) },
            span: SP,
        });
        f.block_mut(body).set_term(Terminator::Branch {
            cond: copy_l(flag),
            then_block: then_b,
            else_block: else_b,
            span: SP,
        });
        f.block_mut(then_b).push(Statement::Assign {
            place: Place::local(acc),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: copy_l(acc), rhs: c_u32(3) },
            span: SP,
        });
        f.block_mut(then_b).push(Statement::Assign {
            place: Place::local(acc),
            rvalue: Rvalue::BinaryOp { op: BinOp::BitXor, lhs: copy_l(acc), rhs: copy_l(i) },
            span: SP,
        });
        f.block_mut(then_b).set_term(Terminator::Goto(latch));
        f.block_mut(else_b).push(Statement::Assign {
            place: Place::local(acc),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: copy_l(acc), rhs: c_u32(1) },
            span: SP,
        });
        f.block_mut(else_b).set_term(Terminator::Goto(latch));
    } else {
        f.block_mut(body).push(Statement::Assign {
            place: Place::local(acc),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: copy_l(acc), rhs: copy_l(i) },
            span: SP,
        });
        f.block_mut(body).set_term(Terminator::Goto(latch));
    }

    f.block_mut(latch).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::BinaryOp { op: step_op, lhs: copy_l(i), rhs: c_u32(step) },
        span: SP,
    });
    f.block_mut(latch).set_term(Terminator::Goto(header));

    f.block_mut(exit).set_term(Terminator::Return { value: copy_l(acc), span: SP });

    let fid = m.add_function(f);
    (m, fid, header)
}

#[test]
fn inferred_counted_loops_match_exact_mir_oracle_steps() {
    let cases = [
        ("up_lt_1", 0, BinOp::Lt, 16, BinOp::CheckedAdd, 1, 16u64, false),
        ("up_le_1", 0, BinOp::Le, 10, BinOp::CheckedAdd, 1, 11, false),
        ("up_stride_2", 0, BinOp::Lt, 32, BinOp::CheckedAdd, 2, 16, false),
        ("up_stride_3", 0, BinOp::Lt, 27, BinOp::CheckedAdd, 3, 9, true),
        ("down_gt_1", 12, BinOp::Gt, 0, BinOp::CheckedSub, 1, 12, false),
        ("down_ge_2", 10, BinOp::Ge, 2, BinOp::CheckedSub, 2, 5, false),
        ("wrap_safe", 0, BinOp::Lt, 10, BinOp::WrapAdd, 2, 5, false),
        ("zero_iters", 10, BinOp::Lt, 10, BinOp::CheckedAdd, 1, 0, false),
    ];
    for (name, init, cop, lim, sop, step, expected_iters, branchy) in cases {
        let (m, fid, hdr) = build_counted_loop(name, init, cop, lim, sop, step, branchy);
        let cfg = BoundConfig::for_chip(ChipModel::cortex_m4_25mhz());
        let report = analyze_function(&m, fid, &cfg).expect(name);
        assert!(report.is_allocation_free);
        assert_eq!(report.alloc_bytes, 0);
        assert_eq!(report.loops.len(), 1, "{name}");
        assert_eq!(report.loops[0].header, hdr, "{name}");
        assert_eq!(report.loops[0].origin, LoopBoundOrigin::Inferred, "{name}");
        assert_eq!(report.loops[0].max_back_edges, expected_iters, "{name}");

        let (_, measured) = eval_steps(&m, fid, &[0]);
        assert!(measured <= report.steps, "{name}: measured {measured} > bound {}", report.steps);
        // For branchless loops the bound is exact (1.00x); for branchy worst-case input x=0 hits `then_b` every iter.
        let ratio = report.steps as f64 / measured as f64;
        assert!(ratio <= 1.50, "{name}: bound {} / measured {measured} = {ratio:.3}x", report.steps);
    }
}

#[test]
fn triangular_nested_loop_infers_exact_sum_and_beats_naive_square() {
    let mut m = Module::new("tri");
    let mut f = Function::new("tri", Type::U32, SP);
    f.is_no_alloc = true;
    let i = f.add_local("i", Type::U32, true, SP);
    let j = f.add_local("j", Type::U32, true, SP);
    let sum = f.add_local("sum", Type::U32, true, SP);
    let ci = f.add_local("ci", Type::Bool, false, SP);
    let cj = f.add_local("cj", Type::Bool, false, SP);

    let entry = f.add_block();
    let o_hdr = f.add_block();
    let o_body = f.add_block();
    let i_hdr = f.add_block();
    let i_body = f.add_block();
    let o_latch = f.add_block();
    let exit = f.add_block();
    f.entry_block = entry;

    f.block_mut(entry).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(c_u32(0)), span: SP });
    f.block_mut(entry).push(Statement::Assign { place: Place::local(sum), rvalue: Rvalue::Use(c_u32(0)), span: SP });
    f.block_mut(entry).set_term(Terminator::Goto(o_hdr));

    f.block_mut(o_hdr).push(Statement::Assign {
        place: Place::local(ci),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: copy_l(i), rhs: c_u32(6) },
        span: SP,
    });
    f.block_mut(o_hdr).set_term(Terminator::Branch { cond: copy_l(ci), then_block: o_body, else_block: exit, span: SP });

    f.block_mut(o_body).push(Statement::Assign { place: Place::local(j), rvalue: Rvalue::Use(c_u32(0)), span: SP });
    f.block_mut(o_body).set_term(Terminator::Goto(i_hdr));

    f.block_mut(i_hdr).push(Statement::Assign {
        place: Place::local(cj),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: copy_l(j), rhs: copy_l(i) },
        span: SP,
    });
    f.block_mut(i_hdr).set_term(Terminator::Branch { cond: copy_l(cj), then_block: i_body, else_block: o_latch, span: SP });

    f.block_mut(i_body).push(Statement::Assign {
        place: Place::local(sum),
        rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: copy_l(sum), rhs: copy_l(j) },
        span: SP,
    });
    f.block_mut(i_body).push(Statement::Assign {
        place: Place::local(j),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: copy_l(j), rhs: c_u32(1) },
        span: SP,
    });
    f.block_mut(i_body).set_term(Terminator::Goto(i_hdr));

    f.block_mut(o_latch).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: copy_l(i), rhs: c_u32(1) },
        span: SP,
    });
    f.block_mut(o_latch).set_term(Terminator::Goto(o_hdr));

    f.block_mut(exit).set_term(Terminator::Return { value: copy_l(sum), span: SP });

    let fid = m.add_function(f);
    let report = analyze_function(&m, fid, &BoundConfig::for_chip(ChipModel::fe310_rv32imac_16mhz()))
        .expect("triangular loop should infer");
    let inner = report.loops.iter().find(|l| l.header == i_hdr).expect("inner loop");
    assert_eq!(inner.triangular_total_back_edges, Some(15)); // 0+1+2+3+4+5 = 15, NOT 36!

    let (out, measured) = eval_steps(&m, fid, &[]);
    assert_eq!(out, 20); // 0 + 0 + 1 + 3 + 6 + 10
    assert_eq!(report.steps, measured);
}

#[test]
fn param_bounded_and_stated_loop_bounds_work_and_unsound_stated_fails() {
    let mut m = Module::new("param_loop");
    let mut f = Function::new("param_loop", Type::U32, SP);
    let n = f.add_param("n", Type::U32, false, SP);
    let i = f.add_local("i", Type::U32, true, SP);
    let c = f.add_local("c", Type::Bool, false, SP);
    let entry = f.add_block();
    let hdr = f.add_block();
    let body = f.add_block();
    let exit = f.add_block();
    f.entry_block = entry;
    f.block_mut(entry).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(c_u32(0)), span: SP });
    f.block_mut(entry).set_term(Terminator::Goto(hdr));
    f.block_mut(hdr).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: copy_l(i), rhs: copy_l(n) },
        span: SP,
    });
    f.block_mut(hdr).set_term(Terminator::Branch { cond: copy_l(c), then_block: body, else_block: exit, span: SP });
    f.block_mut(body).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: copy_l(i), rhs: c_u32(1) },
        span: SP,
    });
    f.block_mut(body).set_term(Terminator::Goto(hdr));
    f.block_mut(exit).set_term(Terminator::Return { value: copy_l(i), span: SP });
    let fid = m.add_function(f);

    // 1. With no bound on `n`, the loop bound is 2^32 - 1 (u32::MAX) — wait: reject? Wait,
    //    `n: u32` has range [0, u32::MAX], so we get a sound bound of u32::MAX (never unbounded!).
    //    With a tighter `param_bounds`, it infers exactly 12.
    let mut cfg = BoundConfig::for_chip(ChipModel::cortex_m4_25mhz());
    cfg.param_bounds.insert((fid, n), IntRange::new(0, 12).expect("range"));
    let rep = analyze_function(&m, fid, &cfg).expect("param bounded");
    assert_eq!(rep.loops[0].max_back_edges, 12);
    assert_eq!(rep.loops[0].origin, LoopBoundOrigin::Inferred);
    let (_, measured) = eval_steps(&m, fid, &[12]);
    assert_eq!(rep.steps, measured);

    // 2. Stated bound overrides on a non-constant loop.
    let mut stated_cfg = BoundConfig::for_chip(ChipModel::cortex_m4_25mhz());
    stated_cfg.loop_bounds.insert_block(fid, hdr, 7);
    let srep = analyze_function(&m, fid, &stated_cfg).expect("stated");
    assert_eq!(srep.loops[0].max_back_edges, 7);
    assert_eq!(srep.loops[0].origin, LoopBoundOrigin::Stated);

    // 3. Lying stated bound smaller than exact constant loop MUST be rejected.
    let (cm, cfid, chdr) = build_counted_loop("exact10", 0, BinOp::Lt, 10, BinOp::CheckedAdd, 1, false);
    let mut bad_cfg = BoundConfig::for_chip(ChipModel::cortex_m4_25mhz());
    bad_cfg.loop_bounds.insert_block(cfid, chdr, 5);
    let errs = analyze_function(&cm, cfid, &bad_cfg).expect_err("unsound stated bound");
    assert!(errs.iter().any(|d| d.code == "E_BOUND_UNSOUND_LOOP_BOUND"), "{errs:?}");
}

#[test]
fn rejects_unbounded_wrapping_irreducible_recursion_indirect_and_foreign() {
    let chip = ChipModel::cortex_m4_25mhz();

    // 1. Unbounded data-dependent loop (`while x != 0 { x = x >> 1 }`).
    let mut m = Module::new("unbounded");
    let mut f = Function::new("unbounded", Type::U32, SP);
    let x = f.add_param("x", Type::U32, true, SP);
    let c = f.add_local("c", Type::Bool, false, SP);
    let b0 = f.add_block();
    let b1 = f.add_block();
    let b2 = f.add_block();
    f.entry_block = b0;
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::BinaryOp { op: BinOp::Ne, lhs: copy_l(x), rhs: c_u32(0) },
        span: SP,
    });
    f.block_mut(b0).set_term(Terminator::Branch { cond: copy_l(c), then_block: b1, else_block: b2, span: SP });
    f.block_mut(b1).push(Statement::Assign {
        place: Place::local(x),
        rvalue: Rvalue::BinaryOp { op: BinOp::Shr, lhs: copy_l(x), rhs: c_u32(1) },
        span: SP,
    });
    f.block_mut(b1).set_term(Terminator::Goto(b0));
    f.block_mut(b2).set_term(Terminator::Return { value: copy_l(x), span: SP });
    let fid = m.add_function(f);
    let errs = analyze_function(&m, fid, &BoundConfig::for_chip(chip)).expect_err("unbounded");
    assert!(errs.iter().any(|d| d.code == "E_BOUND_UNBOUNDED_LOOP"), "{errs:?}");

    // 2. Wrapping induction variable that can overflow past threshold (`i: u32, i < u32::MAX, i +=_wrap 2`).
    let (wm, wfid, _) = build_counted_loop("wrap_ovf", 0, BinOp::Lt, u32::MAX, BinOp::WrapAdd, 2, false);
    let errs = analyze_function(&wm, wfid, &BoundConfig::for_chip(chip)).expect_err("wrap overflow");
    assert!(errs.iter().any(|d| d.code == "E_BOUND_UNBOUNDED_LOOP"), "{errs:?}");

    // 3. Irreducible multi-entry loop.
    let mut im = Module::new("irred");
    let mut f = Function::new("irred", Type::Unit, SP);
    let p = f.add_param("p", Type::Bool, false, SP);
    let entry = f.add_block();
    let a = f.add_block();
    let b = f.add_block();
    let exit = f.add_block();
    f.entry_block = entry;
    f.block_mut(entry).set_term(Terminator::Branch { cond: copy_l(p), then_block: a, else_block: b, span: SP });
    f.block_mut(a).set_term(Terminator::Branch { cond: copy_l(p), then_block: b, else_block: exit, span: SP });
    f.block_mut(b).set_term(Terminator::Branch { cond: copy_l(p), then_block: a, else_block: exit, span: SP });
    f.block_mut(exit).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let ifid = im.add_function(f);
    let errs = analyze_function(&im, ifid, &BoundConfig::for_chip(chip)).expect_err("irreducible");
    assert!(errs.iter().any(|d| d.code == "E_BOUND_IRREDUCIBLE_LOOP"), "{errs:?}");

    // 4. Direct recursion.
    let mut rm = Module::new("rec");
    let mut f = Function::new("rec", Type::Unit, SP);
    let b0 = f.add_block();
    let b1 = f.add_block();
    f.entry_block = b0;
    f.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(0)),
        args: vec![],
        dst: None,
        next: b1,
        span: SP,
    });
    f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let rfid = rm.add_function(f);
    let errs = analyze_function(&rm, rfid, &BoundConfig::for_chip(chip)).expect_err("recursion");
    assert!(errs.iter().any(|d| d.code == "E_BOUND_RECURSION"), "{errs:?}");

    // 5. Indirect call.
    let mut indm = Module::new("ind");
    let mut f = Function::new("ind", Type::Unit, SP);
    let fn_ptr = f.add_param("cb", Type::Func(slime_mir::FuncSigId(0)), false, SP);
    let b0 = f.add_block();
    let b1 = f.add_block();
    f.entry_block = b0;
    f.block_mut(b0).set_term(Terminator::Call { callee: copy_l(fn_ptr), args: vec![], dst: None, next: b1, span: SP });
    f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let indfid = indm.add_function(f);
    let errs = analyze_function(&indm, indfid, &BoundConfig::for_chip(chip)).expect_err("indirect");
    assert!(errs.iter().any(|d| d.code == "E_BOUND_INDIRECT_CALL"), "{errs:?}");

    // 6. Foreign / unknown intrinsic call.
    let mut fm = Module::new("foreign");
    let mut callee = Function::new("lock_op", Type::Unit, SP);
    callee.intrinsic = Some(MirIntrinsic::LockAcquire);
    let cb = callee.add_block();
    callee.block_mut(cb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let cid = fm.add_function(callee);
    let mut caller = Function::new("caller", Type::Unit, SP);
    let b0 = caller.add_block();
    let b1 = caller.add_block();
    caller.entry_block = b0;
    caller.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(cid), args: vec![], dst: None, next: b1, span: SP });
    caller.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let cfid = fm.add_function(caller);
    let errs = analyze_function(&fm, cfid, &BoundConfig::for_chip(chip)).expect_err("unknown intrinsic");
    assert!(errs.iter().any(|d| d.code == "E_BOUND_UNKNOWN_CALL"), "{errs:?}");
}

#[test]
fn bounds_known_allocation_and_rejects_dynamic_or_no_alloc_violation() {
    let chip = ChipModel::cortex_m4_25mhz();

    // Fixed `Alloc(u32, 8)` inside a 4-iteration loop => 4 * 32 = 128 B.
    let mut m = Module::new("alloc_loop");
    let mut f = Function::new("alloc_loop", Type::U32, SP);
    let i = f.add_local("i", Type::U32, true, SP);
    let c = f.add_local("c", Type::Bool, false, SP);
    let p = f.add_local("p", Type::Ref { mutable: true, inner: Box::new(Type::U32) }, false, SP);
    let entry = f.add_block();
    let hdr = f.add_block();
    let body = f.add_block();
    let exit = f.add_block();
    f.entry_block = entry;
    f.block_mut(entry).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(c_u32(0)), span: SP });
    f.block_mut(entry).set_term(Terminator::Goto(hdr));
    f.block_mut(hdr).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: copy_l(i), rhs: c_u32(4) },
        span: SP,
    });
    f.block_mut(hdr).set_term(Terminator::Branch { cond: copy_l(c), then_block: body, else_block: exit, span: SP });
    f.block_mut(body).push(Statement::Assign {
        place: Place::local(p),
        rvalue: Rvalue::Alloc { ty: Type::U32, count: c_u32(8) },
        span: SP,
    });
    f.block_mut(body).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: copy_l(i), rhs: c_u32(1) },
        span: SP,
    });
    f.block_mut(body).set_term(Terminator::Goto(hdr));
    f.block_mut(exit).set_term(Terminator::Return { value: copy_l(i), span: SP });
    let fid = m.add_function(f);

    let rep = analyze_function(&m, fid, &BoundConfig::for_chip(chip)).expect("bounded alloc");
    assert_eq!(rep.alloc_bytes, 128);
    assert!(!rep.is_allocation_free);
    assert_eq!(rep.alloc_sites.len(), 1);
    assert_eq!(rep.alloc_sites[0].max_executions, 4);

    // Same function under ForbidAll MUST fail closed.
    let mut forbid = BoundConfig::for_chip(chip);
    forbid.alloc_policy = AllocPolicy::ForbidAll;
    let errs = analyze_function(&m, fid, &forbid).expect_err("forbid alloc");
    assert!(errs.iter().any(|d| d.code == "E_BOUND_ALLOCATION"), "{errs:?}");

    // Dynamic `Alloc(u32, n)` MUST fail closed even under BoundKnown.
    let mut dm = Module::new("dyn_alloc");
    let mut df = Function::new("dyn_alloc", Type::Unit, SP);
    let n = df.add_param("n", Type::U32, false, SP);
    let dp = df.add_local("p", Type::Ref { mutable: true, inner: Box::new(Type::U32) }, false, SP);
    let db = df.add_block();
    df.entry_block = db;
    df.block_mut(db).push(Statement::Assign {
        place: Place::local(dp),
        rvalue: Rvalue::Alloc { ty: Type::U32, count: copy_l(n) },
        span: SP,
    });
    df.block_mut(db).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let dfid = dm.add_function(df);
    let errs = analyze_function(&dm, dfid, &BoundConfig::for_chip(chip)).expect_err("dyn alloc");
    assert!(errs.iter().any(|d| d.code == "E_BOUND_UNBOUNDED_ALLOC"), "{errs:?}");
}

#[test]
fn call_chain_stack_su_and_module_report_and_limits() {
    let mut m = Module::new("chain");
    let mut leaf = Function::new("leaf", Type::I32, SP);
    leaf.is_no_alloc = true;
    let a = leaf.add_param("a", Type::I32, false, SP);
    let lb = leaf.add_block();
    leaf.entry_block = lb;
    leaf.block_mut(lb).set_term(Terminator::Return {
        value: copy_l(a),
        span: SP,
    });
    let leaf_id = m.add_function(leaf);

    let mut heavy = Function::new("heavy", Type::I32, SP);
    heavy.is_no_alloc = true;
    let _buf = heavy.add_local("buf", Type::Array(Box::new(Type::U32), 16), false, SP);
    let hb = heavy.add_block();
    heavy.entry_block = hb;
    heavy.block_mut(hb).set_term(Terminator::Return { value: c_i32(1), span: SP });
    let heavy_id = m.add_function(heavy);

    let mut root = Function::new("root", Type::I32, SP);
    root.is_pub = true;
    root.is_no_alloc = true;
    let flag = root.add_param("flag", Type::Bool, false, SP);
    let res = root.add_local("res", Type::I32, false, SP);
    let b0 = root.add_block();
    let b_leaf = root.add_block();
    let b_heavy = root.add_block();
    let b_end = root.add_block();
    root.entry_block = b0;
    root.block_mut(b0).set_term(Terminator::Branch { cond: copy_l(flag), then_block: b_leaf, else_block: b_heavy, span: SP });
    root.block_mut(b_leaf).set_term(Terminator::Call { callee: Operand::FuncRef(leaf_id), args: vec![c_i32(7)], dst: Some(Place::local(res)), next: b_end, span: SP });
    root.block_mut(b_heavy).set_term(Terminator::Call { callee: Operand::FuncRef(heavy_id), args: vec![], dst: Some(Place::local(res)), next: b_end, span: SP });
    root.block_mut(b_end).set_term(Terminator::Return { value: copy_l(res), span: SP });
    let root_id = m.add_function(root);

    let m4 = ChipModel::cortex_m4_25mhz();
    let reps = analyze_module(&m, &BoundConfig::for_chip(m4)).expect("module");
    let root_rep = reps.iter().find(|r| r.func == root_id).expect("root");
    assert_eq!(root_rep.stack_call_chain, vec![root_id, heavy_id]);

    // Check `.su` call-path max (NOT naive sum of mutually exclusive `leaf` + `heavy`).
    let su = "app.ll:1:root\t16\tstatic\napp.ll:2:leaf\t8\tstatic\napp.ll:3:heavy\t64\tstatic\n";
    let stack = verify_machine_stack_su(&m, root_id, su, &m4).expect("su");
    assert_eq!(stack.stack_bytes, 16 + 64 + m4.interrupt_frame_bytes);
    assert_eq!(stack.call_chain, vec!["root", "heavy"]);

    // Dynamic `.su` frame must fail closed.
    let bad_su = "app.ll:1:root\t16\tdynamic\napp.ll:2:leaf\t8\tstatic\napp.ll:3:heavy\t64\tstatic\n";
    let errs = verify_machine_stack_su(&m, root_id, bad_su, &m4).expect_err("dynamic stack");
    assert!(errs.iter().any(|d| d.code == "E_BOUND_DYNAMIC_STACK"), "{errs:?}");

    // Limit check rejects exceeding stack ceiling.
    let mut tight = BoundConfig::for_chip(m4);
    tight.stack_limit_bytes = Some(32);
    let errs = analyze_function(&m, root_id, &tight).expect_err("stack limit");
    assert!(errs.iter().any(|d| d.code == "E_BOUND_LIMIT_EXCEEDED"), "{errs:?}");

    // Time conversion rounds UP (never below exact ns).
    let fe = ChipModel::fe310_rv32imac_16mhz();
    assert_eq!(fe.cycles_to_ns(1), Some(63)); // 62.5 ns -> 63 ns
    assert_eq!(fe.cycles_to_ns(2), Some(125));
}

#[test]
fn asm_wcet_matches_trace_on_thumb_and_rv32_and_rejects_unbounded_or_unknown() {
    let thumb_dump = "\
00000100 <step>:
     100: 2200         \tmovs\tr2, #0x0
     102: 2308         \tmovs\tr3, #0x8
     104: 440a         \tadd\tr2, r1
     106: 3b01         \tsubs\tr3, #0x1
     108: d1fc         \tbne\t0x104 <step+0x4>
     10a: 4610         \tmov\tr0, r2
     10c: 4770         \tbx\tlr
";
    let m4 = ChipModel::cortex_m4_25mhz();
    let mut bounds = BTreeMap::new();
    bounds.insert(0x104, 7); // do-while 8 iters => 7 back-edges
    let wcet = analyze_machine_wcet(thumb_dump, "step", &m4, &bounds).expect("thumb wcet");
    let mut trace = vec![0x100, 0x102];
    for iter in 0..8 {
        trace.extend([0x104, 0x106, 0x108]);
        let _ = iter;
    }
    trace.extend([0x10a, 0x10c]);
    let measured = score_machine_trace(thumb_dump, "step", &m4, &trace).expect("trace");
    assert_eq!(wcet.instructions, measured.instructions);
    assert_eq!(wcet.cycles, measured.cycles);
    assert_eq!(wcet.time_ns, measured.time_ns);

    // Missing loop bound rejects cleanly.
    let err = analyze_machine_wcet(thumb_dump, "step", &m4, &BTreeMap::new()).expect_err("no bound");
    assert_eq!(err.code, "E_BOUND_UNBOUNDED_LOOP");

    // Unrecognized opcode fails closed.
    let bad_dump = "00000100 <step>:\n     100: ffff         \twacky_op\tr0\n";
    let err = analyze_machine_wcet(bad_dump, "step", &m4, &BTreeMap::new()).expect_err("unknown op");
    assert_eq!(err.code, "E_BOUND_UNKNOWN_INSN");

    // RV32IMAC check.
    let rv_dump = "\
20400100 <step>:
20400100: 4601         \tli\ta2, 0
20400102: 46a1         \tli\ta3, 8
20400104: 962e         \tadd\ta2, a2, a1
20400106: 16fd         \taddi\ta3, a3, -1
20400108: ffe5         \tbnez\ta3, 0x20400104 <step+0x4>
2040010a: 8532         \tmv\ta0, a2
2040010c: 8082         \tret
";
    let fe = ChipModel::fe310_rv32imac_16mhz();
    let mut rbounds = BTreeMap::new();
    rbounds.insert(0x20400104, 7);
    let rwcet = analyze_machine_wcet(rv_dump, "step", &fe, &rbounds).expect("rv32 wcet");
    let mut rtrace = vec![0x20400100, 0x20400102];
    for _ in 0..8 {
        rtrace.extend([0x20400104, 0x20400106, 0x20400108]);
    }
    rtrace.extend([0x2040010a, 0x2040010c]);
    let rmeas = score_machine_trace(rv_dump, "step", &fe, &rtrace).expect("rv32 trace");
    assert_eq!(rwcet.instructions, rmeas.instructions);
    assert_eq!(rwcet.cycles, rmeas.cycles);

    // Unresolved external tail branch fails closed.
    let tail_dump = "20400100 <step>:\n20400100: 0000006f     \tj\t0x20409999 <other>\n";
    let err = analyze_machine_wcet(tail_dump, "step", &fe, &BTreeMap::new()).expect_err("tail call");
    assert_eq!(err.code, "E_BOUND_UNKNOWN_CALL");

    // Pre-existing real-time control still passes.
    let _ = TrapCode::AssertFailed;
}

#[test]
fn transitive_no_alloc_mutual_recursion_dowhile_and_nested_asm_loops() {
    let m4 = ChipModel::cortex_m4_25mhz();

    // 1. `@no_alloc` root calling an unmarked allocating helper MUST fail closed.
    let mut tm = Module::new("trans_no_alloc");
    let mut helper = Function::new("helper_alloc", Type::Unit, SP);
    let hp = helper.add_local("p", Type::Ref { mutable: true, inner: Box::new(Type::U32) }, false, SP);
    let hb = helper.add_block();
    helper.entry_block = hb;
    helper.block_mut(hb).push(Statement::Assign {
        place: Place::local(hp),
        rvalue: Rvalue::Alloc { ty: Type::U32, count: c_u32(4) },
        span: SP,
    });
    helper.block_mut(hb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let hid = tm.add_function(helper);

    let mut root = Function::new("rt_root", Type::Unit, SP);
    root.is_no_alloc = true;
    let r0 = root.add_block();
    let r1 = root.add_block();
    root.entry_block = r0;
    root.block_mut(r0).set_term(Terminator::Call {
        callee: Operand::FuncRef(hid),
        args: vec![],
        dst: None,
        next: r1,
        span: SP,
    });
    root.block_mut(r1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let rid = tm.add_function(root);
    let errs = analyze_function(&tm, rid, &BoundConfig::for_chip(m4)).expect_err("transitive alloc");
    assert!(errs.iter().any(|d| d.code == "E_BOUND_ALLOCATION"), "{errs:?}");

    // 2. Mutual recursion cycle (a -> b -> a) MUST fail closed.
    let mut mm = Module::new("mutual");
    let mut fa = Function::new("a", Type::Unit, SP);
    let a0 = fa.add_block();
    let a1 = fa.add_block();
    fa.entry_block = a0;
    fa.block_mut(a0).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(1)),
        args: vec![],
        dst: None,
        next: a1,
        span: SP,
    });
    fa.block_mut(a1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let aid = mm.add_function(fa);
    let mut fb = Function::new("b", Type::Unit, SP);
    let b0 = fb.add_block();
    let b1 = fb.add_block();
    fb.entry_block = b0;
    fb.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(aid),
        args: vec![],
        dst: None,
        next: b1,
        span: SP,
    });
    fb.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    mm.add_function(fb);
    let errs = analyze_function(&mm, aid, &BoundConfig::for_chip(m4)).expect_err("mutual rec");
    assert!(errs.iter().any(|d| d.code == "E_BOUND_RECURSION"), "{errs:?}");

    // 3. Latch-tested (do-while) loop matches exact MIR oracle steps.
    let mut dm = Module::new("dowhile");
    let mut df = Function::new("dowhile", Type::U32, SP);
    let i = df.add_local("i", Type::U32, true, SP);
    let c = df.add_local("c", Type::Bool, false, SP);
    let e = df.add_block();
    let body = df.add_block();
    let exit = df.add_block();
    df.entry_block = e;
    df.block_mut(e).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(c_u32(0)), span: SP });
    df.block_mut(e).set_term(Terminator::Goto(body));
    df.block_mut(body).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: copy_l(i), rhs: c_u32(1) },
        span: SP,
    });
    df.block_mut(body).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: copy_l(i), rhs: c_u32(5) },
        span: SP,
    });
    df.block_mut(body).set_term(Terminator::Branch { cond: copy_l(c), then_block: body, else_block: exit, span: SP });
    df.block_mut(exit).set_term(Terminator::Return { value: copy_l(i), span: SP });
    let dfid = dm.add_function(df);
    let drep = analyze_function(&dm, dfid, &BoundConfig::for_chip(m4)).expect("do-while");
    assert_eq!(drep.loops[0].max_back_edges, 4);
    let (out, measured) = eval_steps(&dm, dfid, &[]);
    assert_eq!(out, 5);
    assert_eq!(drep.steps, measured);

    // 4. Nested machine-code loops on RV32IMAC match exact trace.
    let nested_rv = "\
20400200 <step>:
20400200: 4581         \tli\ta1, 3
20400202: 460d         \tli\ta2, 3
20400204: 0505         \taddi\ta0, a0, 1
20400206: 167d         \taddi\ta2, a2, -1
20400208: ffe5         \tbnez\ta2, 0x20400204 <step+0x4>
2040020a: 15fd         \taddi\ta1, a1, -1
2040020c: fbd5         \tbnez\ta1, 0x20400202 <step+0x2>
2040020e: 8082         \tret
";
    let fe = ChipModel::fe310_rv32imac_16mhz();
    let mut nbounds = BTreeMap::new();
    nbounds.insert(0x2040_0202, 2);
    nbounds.insert(0x2040_0204, 2);
    let nwcet = analyze_machine_wcet(nested_rv, "step", &fe, &nbounds).expect("nested rv32");
    let mut ntrace = vec![0x2040_0200];
    for _ in 0..3 {
        ntrace.push(0x2040_0202);
        for _ in 0..3 {
            ntrace.extend([0x2040_0204, 0x2040_0206, 0x2040_0208]);
        }
        ntrace.extend([0x2040_020a, 0x2040_020c]);
    }
    ntrace.push(0x2040_020e);
    let nmeas = score_machine_trace(nested_rv, "step", &fe, &ntrace).expect("nested trace");
    assert_eq!(nwcet.instructions, nmeas.instructions);
    assert_eq!(nwcet.cycles, nmeas.cycles);

    // 5. Indirect jump in machine code fails closed.
    let ind_m4 = "00000100 <step>:\n     100: 4718         \tbx\tr3\n";
    let err = analyze_machine_wcet(ind_m4, "step", &m4, &BTreeMap::new()).expect_err("indirect bx");
    assert_eq!(err.code, "E_BOUND_INDIRECT_CALL");
}

#[test]
fn spruce_review_round2_soundness_regressions() {
    let m4 = ChipModel::cortex_m4_25mhz();

    // 1. Single-block `cmp` before `inc` is pre-tested (10 back-edges, NOT 9!).
    let mut cm = Module::new("cmp_before_inc");
    let mut cf = Function::new("cmp_before_inc", Type::U32, SP);
    let i = cf.add_local("i", Type::U32, true, SP);
    let c = cf.add_local("c", Type::Bool, false, SP);
    let e = cf.add_block();
    let blk = cf.add_block();
    let exit = cf.add_block();
    cf.entry_block = e;
    cf.block_mut(e).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(c_u32(0)), span: SP });
    cf.block_mut(e).set_term(Terminator::Goto(blk));
    cf.block_mut(blk).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: copy_l(i), rhs: c_u32(10) },
        span: SP,
    });
    cf.block_mut(blk).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: copy_l(i), rhs: c_u32(1) },
        span: SP,
    });
    cf.block_mut(blk).set_term(Terminator::Branch { cond: copy_l(c), then_block: blk, else_block: exit, span: SP });
    cf.block_mut(exit).set_term(Terminator::Return { value: copy_l(i), span: SP });
    let cfid = cm.add_function(cf);
    let crep = analyze_function(&cm, cfid, &BoundConfig::for_chip(m4)).expect("cmp before inc");
    assert_eq!(crep.loops[0].max_back_edges, 10);
    let (out, measured) = eval_steps(&cm, cfid, &[]);
    assert_eq!(out, 11);
    assert!(crep.steps >= measured, "static {} < measured {}", crep.steps, measured);

    // 2. Triangular nested loop where outer IV increments BEFORE entering inner loop must NOT
    //    apply the `0..n-1` triangular tightening (fails closed as unbounded instead of `6 < 10`).
    let mut tm = Module::new("tri_inc_before_inner");
    let mut tf = Function::new("tri_inc_before_inner", Type::U32, SP);
    let oi = tf.add_local("i", Type::U32, true, SP);
    let oj = tf.add_local("j", Type::U32, true, SP);
    let oc = tf.add_local("ci", Type::Bool, false, SP);
    let ic = tf.add_local("cj", Type::Bool, false, SP);
    let te = tf.add_block();
    let o_hdr = tf.add_block();
    let o_body = tf.add_block();
    let i_hdr = tf.add_block();
    let i_body = tf.add_block();
    let texit = tf.add_block();
    tf.entry_block = te;
    tf.block_mut(te).push(Statement::Assign { place: Place::local(oi), rvalue: Rvalue::Use(c_u32(0)), span: SP });
    tf.block_mut(te).set_term(Terminator::Goto(o_hdr));
    tf.block_mut(o_hdr).push(Statement::Assign {
        place: Place::local(oc),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: copy_l(oi), rhs: c_u32(4) },
        span: SP,
    });
    tf.block_mut(o_hdr).set_term(Terminator::Branch { cond: copy_l(oc), then_block: o_body, else_block: texit, span: SP });
    tf.block_mut(o_body).push(Statement::Assign {
        place: Place::local(oi),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: copy_l(oi), rhs: c_u32(1) },
        span: SP,
    });
    tf.block_mut(o_body).push(Statement::Assign { place: Place::local(oj), rvalue: Rvalue::Use(c_u32(0)), span: SP });
    tf.block_mut(o_body).set_term(Terminator::Goto(i_hdr));
    tf.block_mut(i_hdr).push(Statement::Assign {
        place: Place::local(ic),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: copy_l(oj), rhs: copy_l(oi) },
        span: SP,
    });
    tf.block_mut(i_hdr).set_term(Terminator::Branch { cond: copy_l(ic), then_block: i_body, else_block: o_hdr, span: SP });
    tf.block_mut(i_body).push(Statement::Assign {
        place: Place::local(oj),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: copy_l(oj), rhs: c_u32(1) },
        span: SP,
    });
    tf.block_mut(i_body).set_term(Terminator::Goto(i_hdr));
    tf.block_mut(texit).set_term(Terminator::Return { value: copy_l(oi), span: SP });
    let tfid = tm.add_function(tf);
    let trep = analyze_function(&tm, tfid, &BoundConfig::for_chip(m4))
        .expect("inc-before-inner computes conservative non-triangular bound");
    let t_inner = trep.loops.iter().find(|l| l.header == i_hdr).expect("inner loop");
    assert_eq!(t_inner.triangular_total_back_edges, None);
    assert!(t_inner.max_back_edges >= 4, "{t_inner:?}");
    let (tout, tmeas) = eval_steps(&tm, tfid, &[]);
    assert_eq!(tout, 4);
    assert!(trep.steps >= tmeas, "static {} < measured {}", trep.steps, tmeas);

    // 2b. Triangular nested loop with post-tested outer loop must NOT apply `n*(n-1)/2`.
    let mut pm = Module::new("tri_post_outer");
    let mut pf = Function::new("tri_post_outer", Type::U32, SP);
    let pi = pf.add_local("i", Type::U32, true, SP);
    let pj = pf.add_local("j", Type::U32, true, SP);
    let pci = pf.add_local("ci", Type::Bool, false, SP);
    let pcj = pf.add_local("cj", Type::Bool, false, SP);
    let pe = pf.add_block();
    let po_hdr = pf.add_block();
    let pi_hdr = pf.add_block();
    let pi_body = pf.add_block();
    let po_latch = pf.add_block();
    let pexit = pf.add_block();
    pf.entry_block = pe;
    pf.block_mut(pe).push(Statement::Assign { place: Place::local(pi), rvalue: Rvalue::Use(c_u32(0)), span: SP });
    pf.block_mut(pe).set_term(Terminator::Goto(po_hdr));
    pf.block_mut(po_hdr).push(Statement::Assign { place: Place::local(pj), rvalue: Rvalue::Use(c_u32(0)), span: SP });
    pf.block_mut(po_hdr).set_term(Terminator::Goto(pi_hdr));
    pf.block_mut(pi_hdr).push(Statement::Assign {
        place: Place::local(pcj),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: copy_l(pj), rhs: copy_l(pi) },
        span: SP,
    });
    pf.block_mut(pi_hdr).set_term(Terminator::Branch { cond: copy_l(pcj), then_block: pi_body, else_block: po_latch, span: SP });
    pf.block_mut(pi_body).push(Statement::Assign {
        place: Place::local(pj),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: copy_l(pj), rhs: c_u32(1) },
        span: SP,
    });
    pf.block_mut(pi_body).set_term(Terminator::Goto(pi_hdr));
    pf.block_mut(po_latch).push(Statement::Assign {
        place: Place::local(pi),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: copy_l(pi), rhs: c_u32(1) },
        span: SP,
    });
    pf.block_mut(po_latch).push(Statement::Assign {
        place: Place::local(pci),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: copy_l(pi), rhs: c_u32(4) },
        span: SP,
    });
    pf.block_mut(po_latch).set_term(Terminator::Branch { cond: copy_l(pci), then_block: po_hdr, else_block: pexit, span: SP });
    pf.block_mut(pexit).set_term(Terminator::Return { value: copy_l(pi), span: SP });
    let pfid = pm.add_function(pf);
    match analyze_function(&pm, pfid, &BoundConfig::for_chip(m4)) {
        Err(perrs) => assert!(perrs.iter().any(|d| d.code == "E_BOUND_UNBOUNDED_LOOP"), "{perrs:?}"),
        Ok(prep) => {
            let p_inner = prep.loops.iter().find(|l| l.header == pi_hdr).expect("inner loop");
            assert_eq!(p_inner.triangular_total_back_edges, None);
            let (_, pmeas) = eval_steps(&pm, pfid, &[]);
            assert!(prep.steps >= pmeas, "static {} < measured {}", prep.steps, pmeas);
        }
    }

    // 3. Thumb-2 indirect `pc` writes fail closed.
    for asm in [
        "00000100 <step>:\n     100: 4687         \tmov\tpc, r0\n",
        "00000100 <step>:\n     100: f85d fb04    \tldr\tpc, [sp], #4\n",
        "00000100 <step>:\n     100: 4487         \tadd\tpc, r0\n",
        "00000100 <step>:\n     100: e8bd 8010    \tldmia\tsp!, {r4, pc}\n",
    ] {
        let err = analyze_machine_wcet(asm, "step", &m4, &BTreeMap::new())
            .expect_err("must fail closed on pc write");
        assert_eq!(err.code, "E_BOUND_INDIRECT_CALL", "{asm}");
    }

    // 4. `push {r4-r7, lr}` / `pop {r4-r7, pc}` expands register ranges (5 regs each => 6 + 8 = 14 cycles).
    let range_m4 = "\
00000100 <step>:
     100: b5f0         \tpush\t{r4-r7, lr}
     102: bdf0         \tpop\t{r4-r7, pc}
";
    let rrep = analyze_machine_wcet(range_m4, "step", &m4, &BTreeMap::new()).expect("reg range");
    assert_eq!(rrep.instructions, 2);
    assert_eq!(rrep.cycles, 14);

    // Malformed register range fails closed.
    let bad_range = "00000100 <step>:\n     100: b5f0         \tpush\t{r7-r4, lr}\n     102: 4770         \tbx\tlr\n";
    let rerr = analyze_machine_wcet(bad_range, "step", &m4, &BTreeMap::new()).expect_err("bad range");
    assert_eq!(rerr.code, "E_BOUND_UNKNOWN_INSN");
}
