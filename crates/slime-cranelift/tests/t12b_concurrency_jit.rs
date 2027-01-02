//! T12b Cranelift JIT (`--jit-verify`) concurrency verification vs `slime-vm`:
//! - `AtomicU64`, `AtomicBool`, bounded MPMC `Chan<u64>`, fair FIFO ticket `Lock<u64>`
//! - Structured `TaskScopeRun` on `slime-tasks` work-stealing pool (4 threads × 1,000 `fetch_add` == 4,000)
//! - LIFO `@on_cancel` unwind on sibling trap (`321`)
//! - Bit-exact IEEE-754 `f64` `ParForReduce` across `threads = 1, 2, 4, 8, 16`

use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_mir::{
    verify_module, BinOp, CastKind, ConstValue, Function, MirIntrinsic, Module, Operand, Place,
    Rvalue, Span, Statement, Terminator, TrapCode, Type, UnOp,
};
use slime_vm::{Value, Vm};

fn sp() -> Span {
    Span::new(0, 0, 1)
}

fn add_intr(m: &mut Module, name: &str, params: Vec<(&str, Type)>, ret: Type, intr: MirIntrinsic) -> slime_mir::FuncId {
    let mut f = Function::new(name, ret, sp());
    for (pn, pt) in params {
        f.add_param(pn, pt, false, sp());
    }
    f.intrinsic = Some(intr);
    m.add_function(f)
}

#[test]
fn t12b_jit_verify_concurrency_and_bit_exact_par_for_reduce() {
    verify_scope(false);
}

#[test]
fn trapped_child_unwinds_before_lifo_cancellation_and_parent_resume() {
    verify_scope(true);
}

fn verify_scope(trap_child: bool) {
    let mut m = Module::new("t12b_jit");

    let au_new = add_intr(&mut m, "au_new", vec![("init", Type::U64)], Type::U64, MirIntrinsic::AtomicU64New);
    let au_load = add_intr(&mut m, "au_load", vec![("h", Type::U64)], Type::U64, MirIntrinsic::AtomicU64Load);
    let au_store = add_intr(&mut m, "au_store", vec![("h", Type::U64), ("v", Type::U64)], Type::Unit, MirIntrinsic::AtomicU64Store);
    let au_add = add_intr(&mut m, "au_add", vec![("h", Type::U64), ("d", Type::U64)], Type::U64, MirIntrinsic::AtomicU64FetchAdd);
    let au_cas = add_intr(&mut m, "au_cas", vec![("h", Type::U64), ("e", Type::U64), ("n", Type::U64)], Type::U64, MirIntrinsic::AtomicU64CompareExchange);
    let au_drop = add_intr(&mut m, "au_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::AtomicU64Drop);
    let ab_new = add_intr(&mut m, "ab_new", vec![("init", Type::Bool)], Type::U64, MirIntrinsic::AtomicBoolNew);
    let ab_swap = add_intr(&mut m, "ab_swap", vec![("h", Type::U64), ("v", Type::Bool)], Type::Bool, MirIntrinsic::AtomicBoolSwap);
    let ab_drop = add_intr(&mut m, "ab_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::AtomicBoolDrop);

    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_send = add_intr(&mut m, "ch_send", vec![("h", Type::U64), ("v", Type::U64)], Type::Bool, MirIntrinsic::ChanSend { elem_ty: Type::U64 });
    let ch_recv = add_intr(&mut m, "ch_recv", vec![("h", Type::U64), ("o", Type::Ref { mutable: true, inner: Box::new(Type::U64) })], Type::Bool, MirIntrinsic::ChanRecv { elem_ty: Type::U64 });
    let ch_try = add_intr(&mut m, "ch_try", vec![("h", Type::U64), ("o", Type::Ref { mutable: true, inner: Box::new(Type::U64) })], Type::I32, MirIntrinsic::ChanTryRecv { elem_ty: Type::U64 });
    let ch_close = add_intr(&mut m, "ch_close", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanClose);
    let ch_drop = add_intr(&mut m, "ch_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanDrop);

    let lk_new = add_intr(&mut m, "lk_new", vec![("init", Type::U64)], Type::U64, MirIntrinsic::LockNew { elem_ty: Type::U64 });
    let lock_cb = {
        let mut f = Function::new("lock_cb", Type::U64, sp());
        let p = f.add_param("p", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, true, sp());
        let d = f.add_param("d", Type::U64, false, sp());
        let cur = f.add_local("cur", Type::U64, false, sp());
        let nxt = f.add_local("nxt", Type::U64, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assign { place: Place::local(cur), rvalue: Rvalue::Use(Operand::Copy(Place::local(p).deref())), span: sp() });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(nxt), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(cur), rhs: Operand::copy_local(d) }, span: sp() });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(p).deref(), rvalue: Rvalue::Use(Operand::copy_local(nxt)), span: sp() });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(nxt), span: sp() });
        m.add_function(f)
    };
    let lk_with = add_intr(&mut m, "lk_with", vec![("h", Type::U64), ("d", Type::U64)], Type::U64, MirIntrinsic::LockWith { elem_ty: Type::U64, callback: lock_cb });
    let lk_drop = add_intr(&mut m, "lk_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::LockDrop { elem_ty: Type::U64, drop_fn: None });

    let worker = {
        let mut f = Function::new("worker", Type::I32, sp());
        let ctx = f.add_param("ctx", Type::U64, false, sp());
        let i = f.add_local("i", Type::U64, true, sp());
        let done = f.add_local("done", Type::Bool, false, sp());
        let old = f.add_local("old", Type::U64, false, sp());
        let b0 = f.add_block();
        let bh = f.add_block();
        let bb = f.add_block();
        let bstep = f.add_block();
        let bx = f.add_block();
        f.block_mut(b0).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        f.block_mut(b0).set_term(Terminator::Goto(bh));
        f.block_mut(bh).push(Statement::Assign { place: Place::local(done), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(1000)) }, span: sp() });
        f.block_mut(bh).set_term(Terminator::Branch { cond: Operand::copy_local(done), then_block: bx, else_block: bb, span: sp() });
        f.block_mut(bb).set_term(Terminator::Call { callee: Operand::FuncRef(au_add), args: vec![Operand::copy_local(ctx), Operand::Const(ConstValue::U64(1))], dst: Some(Place::local(old)), next: bstep, span: sp() });
        f.block_mut(bstep).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(1)) }, span: sp() });
        f.block_mut(bstep).set_term(Terminator::Goto(bh));
        f.block_mut(bx).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let scope_happy = add_intr(&mut m, "scope_happy", vec![("ctx", Type::U64)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![worker, worker, worker, worker], on_cancel: vec![] });

    let t_ok = {
        let mut f = Function::new("t_ok", Type::I32, sp());
        f.add_param("c", Type::U64, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let t_fail = {
        let mut f = Function::new("t_fail", Type::I32, sp());
        f.add_param("c", Type::U64, false, sp());
        let bb = f.add_block();
        let failure = if trap_child {
            Terminator::Trap { code: TrapCode::DivideByZero, span: sp() }
        } else {
            Terminator::Return { value: Operand::Const(ConstValue::I32(6)), span: sp() }
        };
        f.block_mut(bb).set_term(failure);
        m.add_function(f)
    };
    let mk_cancel = |m: &mut Module, name: &str, d: u64| {
        let mut f = Function::new(name, Type::Unit, sp());
        let ctx = f.add_param("c", Type::U64, false, sp());
        let cur = f.add_local("cur", Type::U64, false, sp());
        let m10 = f.add_local("m10", Type::U64, false, sp());
        let nv = f.add_local("nv", Type::U64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(au_load), args: vec![Operand::copy_local(ctx)], dst: Some(Place::local(cur)), next: b1, span: sp() });
        f.block_mut(b1).push(Statement::Assign { place: Place::local(m10), rvalue: Rvalue::BinaryOp { op: BinOp::WrapMul, lhs: Operand::copy_local(cur), rhs: Operand::Const(ConstValue::U64(10)) }, span: sp() });
        f.block_mut(b1).push(Statement::Assign { place: Place::local(nv), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(m10), rhs: Operand::Const(ConstValue::U64(d)) }, span: sp() });
        f.block_mut(b1).set_term(Terminator::Call { callee: Operand::FuncRef(au_store), args: vec![Operand::copy_local(ctx), Operand::copy_local(nv)], dst: None, next: b2, span: sp() });
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let c1 = mk_cancel(&mut m, "c1", 1);
    let c2 = mk_cancel(&mut m, "c2", 2);
    let c3 = mk_cancel(&mut m, "c3", 3);
    let scope_cancel = add_intr(&mut m, "scope_cancel", vec![("ctx", Type::U64)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![t_ok, t_ok, t_fail], on_cancel: vec![c1, c2, c3] });

    let pf_leaf = {
        let mut f = Function::new("pf_leaf", Type::Unit, sp());
        let start = f.add_param("start", Type::U64, false, sp());
        let end = f.add_param("end", Type::U64, false, sp());
        let acc_p = f.add_param("acc_p", Type::Ref { mutable: true, inner: Box::new(Type::F64) }, true, sp());
        f.add_param("ctx", Type::U64, false, sp());
        let i = f.add_local("i", Type::U64, true, sp());
        let sum = f.add_local("sum", Type::F64, true, sp());
        let done = f.add_local("done", Type::Bool, false, sp());
        let ip1 = f.add_local("ip1", Type::U64, false, sp());
        let denom = f.add_local("denom", Type::F64, false, sp());
        let term = f.add_local("term", Type::F64, false, sp());
        let b0 = f.add_block();
        let bh = f.add_block();
        let bb = f.add_block();
        let bx = f.add_block();
        f.block_mut(b0).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::copy_local(start)), span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(sum), rvalue: Rvalue::Use(Operand::Const(ConstValue::F64(0.0))), span: sp() });
        f.block_mut(b0).set_term(Terminator::Goto(bh));
        f.block_mut(bh).push(Statement::Assign { place: Place::local(done), rvalue: Rvalue::BinaryOp { op: BinOp::Ge, lhs: Operand::copy_local(i), rhs: Operand::copy_local(end) }, span: sp() });
        f.block_mut(bh).set_term(Terminator::Branch { cond: Operand::copy_local(done), then_block: bx, else_block: bb, span: sp() });
        let blk = f.block_mut(bb);
        blk.push(Statement::Assign { place: Place::local(ip1), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(1)) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(denom), rvalue: Rvalue::Cast { kind: CastKind::U64ToF64, operand: Operand::copy_local(ip1) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(term), rvalue: Rvalue::BinaryOp { op: BinOp::FDiv, lhs: Operand::Const(ConstValue::F64(1.0)), rhs: Operand::copy_local(denom) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(sum), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(sum), rhs: Operand::copy_local(term) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(1)) }, span: sp() });
        blk.set_term(Terminator::Goto(bh));
        f.block_mut(bx).push(Statement::Assign { place: Place::local(acc_p).deref(), rvalue: Rvalue::Use(Operand::copy_local(sum)), span: sp() });
        f.block_mut(bx).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let pf_merge = {
        let mut f = Function::new("pf_merge", Type::Unit, sp());
        let lp = f.add_param("lp", Type::Ref { mutable: false, inner: Box::new(Type::F64) }, false, sp());
        let rp = f.add_param("rp", Type::Ref { mutable: false, inner: Box::new(Type::F64) }, false, sp());
        let op = f.add_param("op", Type::Ref { mutable: true, inner: Box::new(Type::F64) }, true, sp());
        f.add_param("ctx", Type::U64, false, sp());
        let lv = f.add_local("lv", Type::F64, false, sp());
        let rv = f.add_local("rv", Type::F64, false, sp());
        let s = f.add_local("s", Type::F64, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assign { place: Place::local(lv), rvalue: Rvalue::Use(Operand::Copy(Place::local(lp).deref())), span: sp() });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(rv), rvalue: Rvalue::Use(Operand::Copy(Place::local(rp).deref())), span: sp() });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(s), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(lv), rhs: Operand::copy_local(rv) }, span: sp() });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(op).deref(), rvalue: Rvalue::Use(Operand::copy_local(s)), span: sp() });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let pf_red = add_intr(&mut m, "pf_red", vec![("t", Type::U64), ("n", Type::U64), ("l", Type::U64), ("id", Type::F64), ("c", Type::U64)], Type::F64, MirIntrinsic::ParForReduce { elem_ty: Type::F64, map_leaf: pf_leaf, merge: pf_merge, disjoint_writes: None });

    let run_pf = {
        let mut f = Function::new("run_pf", Type::F64, sp());
        f.is_pub = true;
        let threads = f.add_param("threads", Type::U64, false, sp());
        let out = f.add_local("out", Type::F64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(pf_red),
            args: vec![Operand::copy_local(threads), Operand::Const(ConstValue::U64(257)), Operand::Const(ConstValue::U64(16)), Operand::Const(ConstValue::F64(0.0)), Operand::Const(ConstValue::U64(0))],
            dst: Some(Place::local(out)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
        m.add_function(f)
    };

    let run_conc = {
        let mut f = Function::new("run_conc", Type::U64, sp());
        f.is_pub = true;
        let au = f.add_local("au", Type::U64, false, sp());
        let av = f.add_local("av", Type::U64, false, sp());
        let ab = f.add_local("ab", Type::U64, false, sp());
        let bp = f.add_local("bp", Type::Bool, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let ok = f.add_local("ok", Type::Bool, false, sp());
        let rx = f.add_local("rx", Type::U64, true, sp());
        let rrx = f.add_local("rrx", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
        let tr = f.add_local("tr", Type::I32, false, sp());
        let lk = f.add_local("lk", Type::U64, false, sp());
        let lv = f.add_local("lv", Type::U64, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let cu = f.add_local("cu", Type::U64, false, sp());
        let cv = f.add_local("cv", Type::U64, false, sp());
        let chk = f.add_local("chk", Type::Bool, false, sp());
        let acc = f.add_local("acc", Type::U64, true, sp());
        let blks: Vec<_> = (0..28).map(|_| f.add_block()).collect();
        let mut bi = 0usize;
        let next = |f: &mut Function, bi: &mut usize, callee: slime_mir::FuncId, args: Vec<Operand>, dst: Option<Place>| {
            let cur = blks[*bi];
            *bi += 1;
            let nxt = blks[*bi];
            f.block_mut(cur).set_term(Terminator::Call { callee: Operand::FuncRef(callee), args, dst, next: nxt, span: sp() });
            nxt
        };
        next(&mut f, &mut bi, au_new, vec![Operand::Const(ConstValue::U64(0))], Some(Place::local(au)));
        next(&mut f, &mut bi, scope_happy, vec![Operand::copy_local(au)], Some(Place::local(rc)));
        next(&mut f, &mut bi, au_load, vec![Operand::copy_local(au)], Some(Place::local(av)));
        next(&mut f, &mut bi, au_cas, vec![Operand::copy_local(au), Operand::Const(ConstValue::U64(4000)), Operand::Const(ConstValue::U64(4001))], Some(Place::local(av)));
        next(&mut f, &mut bi, au_drop, vec![Operand::copy_local(au)], None);
        next(&mut f, &mut bi, ab_new, vec![Operand::Const(ConstValue::Bool(false))], Some(Place::local(ab)));
        next(&mut f, &mut bi, ab_swap, vec![Operand::copy_local(ab), Operand::Const(ConstValue::Bool(true))], Some(Place::local(bp)));
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(chk), rvalue: Rvalue::UnaryOp { op: UnOp::Not, operand: Operand::copy_local(bp) }, span: sp() });
        f.block_mut(blks[bi]).push(Statement::Assert { cond: Operand::copy_local(chk), code: TrapCode::AssertFailed, span: sp() });
        next(&mut f, &mut bi, ab_drop, vec![Operand::copy_local(ab)], None);
        next(&mut f, &mut bi, ch_new, vec![Operand::Const(ConstValue::U64(2))], Some(Place::local(ch)));
        next(&mut f, &mut bi, ch_send, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(77))], Some(Place::local(ok)));
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(rx), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(rrx), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rx) }, span: sp() });
        next(&mut f, &mut bi, ch_recv, vec![Operand::copy_local(ch), Operand::copy_local(rrx)], Some(Place::local(ok)));
        next(&mut f, &mut bi, ch_close, vec![Operand::copy_local(ch)], None);
        next(&mut f, &mut bi, ch_try, vec![Operand::copy_local(ch), Operand::copy_local(rrx)], Some(Place::local(tr)));
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(chk), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(tr), rhs: Operand::Const(ConstValue::I32(-1)) }, span: sp() });
        f.block_mut(blks[bi]).push(Statement::Assert { cond: Operand::copy_local(chk), code: TrapCode::AssertFailed, span: sp() });
        next(&mut f, &mut bi, ch_drop, vec![Operand::copy_local(ch)], None);
        next(&mut f, &mut bi, lk_new, vec![Operand::Const(ConstValue::U64(100))], Some(Place::local(lk)));
        next(&mut f, &mut bi, lk_with, vec![Operand::copy_local(lk), Operand::Const(ConstValue::U64(23))], Some(Place::local(lv)));
        next(&mut f, &mut bi, lk_drop, vec![Operand::copy_local(lk)], None);
        next(&mut f, &mut bi, au_new, vec![Operand::Const(ConstValue::U64(0))], Some(Place::local(cu)));
        next(&mut f, &mut bi, scope_cancel, vec![Operand::copy_local(cu)], Some(Place::local(rc)));
        // The raw scope intrinsic returns the child status before the
        // parent checks cleanup and consumes its own live atomic handle.
        let status = if trap_child { TrapCode::DivideByZero as i32 } else { 6 };
        f.block_mut(blks[bi]).push(Statement::Assign {
            place: Place::local(chk),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: Operand::copy_local(rc),
                rhs: Operand::Const(ConstValue::I32(status)),
            },
            span: sp(),
        });
        f.block_mut(blks[bi]).push(Statement::Assert {
            cond: Operand::copy_local(chk),
            code: TrapCode::AssertFailed,
            span: sp(),
        });
        next(&mut f, &mut bi, au_load, vec![Operand::copy_local(cu)], Some(Place::local(cv)));
        next(&mut f, &mut bi, au_drop, vec![Operand::copy_local(cu)], None);
        let end = f.block_mut(blks[bi]);
        end.push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(av), rhs: Operand::copy_local(lv) }, span: sp() });
        end.push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(cv) }, span: sp() });
        end.push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(rx) }, span: sp() });
        end.set_term(Terminator::Return { value: Operand::copy_local(acc), span: sp() });
        for spare in &blks[bi + 1..] {
            f.block_mut(*spare).set_term(Terminator::Unreachable { span: sp() });
        }
        m.add_function(f)
    };
    m.entry_points = vec![run_conc, run_pf];
    verify_module(&m).expect("verify");

    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("run_conc", vec![]).expect("vm"), Value::U64(4521));
    assert_eq!(vm.alloc_count, vm.free_count);
    let Value::F64(vm_pf) = vm.call_by_name("run_pf", vec![Value::U64(1)]).expect("vm pf") else {
        panic!("expected f64");
    };

    let mut jit = LiveSession::new(
        m,
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: true,
            ..JitOptions::default()
        },
    )
    .expect("compile jit");
    assert_eq!(jit.call_by_name("run_conc", vec![]).expect("jit"), Value::U64(4521));
    assert_eq!(jit.alloc_count(), jit.free_count());
    for threads in [1u64, 2, 4, 8, 16] {
        let Value::F64(got) = jit.call_by_name("run_pf", vec![Value::U64(threads)]).expect("jit pf") else {
            panic!("expected f64");
        };
        assert_eq!(got.to_bits(), vm_pf.to_bits(), "ParForReduce f64 mismatch on {threads} threads");
    }
}

#[test]
fn t12b_chan_no_ghost_send_and_lock_with_unit_and_wide_return() {
    use slime_mir::{AggregateKind, FieldDef, StructDef};
    use slime_tasks::Chan;

    // Direct slime-tasks waiter-count check under repeated full/empty polls.
    let q = Chan::<u64>::new(2, "ghost_check").expect("chan");
    assert!(q.try_send(10).expect("send 10"));
    assert!(q.try_send(20).expect("send 20"));
    for v in 30..130u64 {
        assert!(!q.try_send(v).expect("full send"));
    }
    assert_eq!(q.waiter_counts(), (0, 0), "rejected try_send must never enqueue waiters");
    assert_eq!(q.try_recv().expect("recv 10"), Some(10));
    assert_eq!(q.try_recv().expect("recv 20"), Some(20));
    for _ in 0..100 {
        assert_eq!(q.try_recv().expect("empty recv"), None);
    }
    assert_eq!(q.waiter_counts(), (0, 0), "empty try_recv must never enqueue waiters");
    q.close(None);
    assert!(q.try_recv().is_err());

    // MIR module: ghost-send check + LockWith returning () + LockWith returning 24 B struct.
    let mut m = Module::new("t12b_regressions");
    let triple_sid = m.add_struct(StructDef {
        id: slime_mir::StructId(0),
        name: "Triple".into(),
        fields: ["a", "b", "c"]
            .into_iter()
            .map(|n| FieldDef { name: n.into(), ty: Type::U64, span: sp(), default_value: None })
            .collect(),
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_send = add_intr(&mut m, "ch_send", vec![("h", Type::U64), ("v", Type::U64)], Type::Bool, MirIntrinsic::ChanSend { elem_ty: Type::U64 });
    let ch_recv = add_intr(&mut m, "ch_recv", vec![("h", Type::U64), ("o", Type::Ref { mutable: true, inner: Box::new(Type::U64) })], Type::Bool, MirIntrinsic::ChanRecv { elem_ty: Type::U64 });
    let ch_try = add_intr(&mut m, "ch_try", vec![("h", Type::U64), ("o", Type::Ref { mutable: true, inner: Box::new(Type::U64) })], Type::I32, MirIntrinsic::ChanTryRecv { elem_ty: Type::U64 });
    let ch_close = add_intr(&mut m, "ch_close", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanClose);
    let ch_drop = add_intr(&mut m, "ch_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanDrop);
    let lk_new = add_intr(&mut m, "lk_new", vec![("init", Type::U64)], Type::U64, MirIntrinsic::LockNew { elem_ty: Type::U64 });
    let lk_drop = add_intr(&mut m, "lk_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::LockDrop { elem_ty: Type::U64, drop_fn: None });

    let cb_unit = {
        let mut f = Function::new("cb_unit", Type::Unit, sp());
        let p = f.add_param("p", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, true, sp());
        let d = f.add_param("d", Type::U64, false, sp());
        let cur = f.add_local("cur", Type::U64, false, sp());
        let nxt = f.add_local("nxt", Type::U64, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assign { place: Place::local(cur), rvalue: Rvalue::Use(Operand::Copy(Place::local(p).deref())), span: sp() });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(nxt), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(cur), rhs: Operand::copy_local(d) }, span: sp() });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(p).deref(), rvalue: Rvalue::Use(Operand::copy_local(nxt)), span: sp() });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let cb_triple = {
        let mut f = Function::new("cb_triple", Type::Struct(triple_sid), sp());
        let p = f.add_param("p", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, true, sp());
        let d = f.add_param("d", Type::U64, false, sp());
        let cur = f.add_local("cur", Type::U64, false, sp());
        let nxt = f.add_local("nxt", Type::U64, false, sp());
        let sum = f.add_local("sum", Type::U64, false, sp());
        let out = f.add_local("out", Type::Struct(triple_sid), false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assign { place: Place::local(cur), rvalue: Rvalue::Use(Operand::Copy(Place::local(p).deref())), span: sp() });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(nxt), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(cur), rhs: Operand::copy_local(d) }, span: sp() });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(p).deref(), rvalue: Rvalue::Use(Operand::copy_local(nxt)), span: sp() });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(sum), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(cur), rhs: Operand::copy_local(nxt) }, span: sp() });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(triple_sid),
                operands: vec![Operand::copy_local(cur), Operand::copy_local(nxt), Operand::copy_local(sum)],
            },
            span: sp(),
        });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::move_local(out), span: sp() });
        m.add_function(f)
    };
    let lk_unit = add_intr(&mut m, "lk_unit", vec![("h", Type::U64), ("d", Type::U64)], Type::Unit, MirIntrinsic::LockWith { elem_ty: Type::U64, callback: cb_unit });
    let lk_triple = add_intr(&mut m, "lk_triple", vec![("h", Type::U64), ("d", Type::U64)], Type::Struct(triple_sid), MirIntrinsic::LockWith { elem_ty: Type::U64, callback: cb_triple });

    let run = {
        let mut f = Function::new("run_reg", Type::U64, sp());
        f.is_pub = true;
        let ch = f.add_local("ch", Type::U64, false, sp());
        let ok = f.add_local("ok", Type::Bool, false, sp());
        let rx = f.add_local("rx", Type::U64, true, sp());
        let rrx = f.add_local("rrx", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
        let tr = f.add_local("tr", Type::I32, false, sp());
        let lk = f.add_local("lk", Type::U64, false, sp());
        let tri = f.add_local("tri", Type::Struct(triple_sid), false, sp());
        let chk = f.add_local("chk", Type::Bool, false, sp());
        let out = f.add_local("out", Type::U64, false, sp());
        let blks: Vec<_> = (0..18).map(|_| f.add_block()).collect();
        let mut bi = 0usize;
        let next = |f: &mut Function, bi: &mut usize, callee: slime_mir::FuncId, args: Vec<Operand>, dst: Option<Place>| {
            let cur = blks[*bi];
            *bi += 1;
            let nxt = blks[*bi];
            f.block_mut(cur).set_term(Terminator::Call { callee: Operand::FuncRef(callee), args, dst, next: nxt, span: sp() });
        };
        let assert_eq_u64 = |blk: &mut slime_mir::BasicBlock, p: Place, v: u64| {
            blk.push(Statement::Assign { place: Place::local(chk), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::Copy(p), rhs: Operand::Const(ConstValue::U64(v)) }, span: sp() });
            blk.push(Statement::Assert { cond: Operand::copy_local(chk), code: TrapCode::AssertFailed, span: sp() });
        };
        let assert_eq_i32 = |blk: &mut slime_mir::BasicBlock, a: slime_mir::LocalId, v: i32| {
            blk.push(Statement::Assign { place: Place::local(chk), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::I32(v)) }, span: sp() });
            blk.push(Statement::Assert { cond: Operand::copy_local(chk), code: TrapCode::AssertFailed, span: sp() });
        };

        next(&mut f, &mut bi, ch_new, vec![Operand::Const(ConstValue::U64(2))], Some(Place::local(ch)));
        next(&mut f, &mut bi, ch_send, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(10))], Some(Place::local(ok)));
        f.block_mut(blks[bi]).push(Statement::Assert { cond: Operand::copy_local(ok), code: TrapCode::AssertFailed, span: sp() });
        next(&mut f, &mut bi, ch_send, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(20))], Some(Place::local(ok)));
        f.block_mut(blks[bi]).push(Statement::Assert { cond: Operand::copy_local(ok), code: TrapCode::AssertFailed, span: sp() });
        // Rejected sends on full channel must never be ghost-delivered after draining.
        next(&mut f, &mut bi, ch_send, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(30))], Some(Place::local(ok)));
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(chk), rvalue: Rvalue::UnaryOp { op: UnOp::Not, operand: Operand::copy_local(ok) }, span: sp() });
        f.block_mut(blks[bi]).push(Statement::Assert { cond: Operand::copy_local(chk), code: TrapCode::AssertFailed, span: sp() });
        next(&mut f, &mut bi, ch_send, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(40))], Some(Place::local(ok)));
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(chk), rvalue: Rvalue::UnaryOp { op: UnOp::Not, operand: Operand::copy_local(ok) }, span: sp() });
        f.block_mut(blks[bi]).push(Statement::Assert { cond: Operand::copy_local(chk), code: TrapCode::AssertFailed, span: sp() });
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(rx), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(rrx), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rx) }, span: sp() });
        next(&mut f, &mut bi, ch_recv, vec![Operand::copy_local(ch), Operand::copy_local(rrx)], Some(Place::local(ok)));
        f.block_mut(blks[bi]).push(Statement::Assert { cond: Operand::copy_local(ok), code: TrapCode::AssertFailed, span: sp() });
        assert_eq_u64(f.block_mut(blks[bi]), Place::local(rx), 10);
        next(&mut f, &mut bi, ch_recv, vec![Operand::copy_local(ch), Operand::copy_local(rrx)], Some(Place::local(ok)));
        f.block_mut(blks[bi]).push(Statement::Assert { cond: Operand::copy_local(ok), code: TrapCode::AssertFailed, span: sp() });
        assert_eq_u64(f.block_mut(blks[bi]), Place::local(rx), 20);
        next(&mut f, &mut bi, ch_try, vec![Operand::copy_local(ch), Operand::copy_local(rrx)], Some(Place::local(tr)));
        assert_eq_i32(f.block_mut(blks[bi]), tr, 0);
        next(&mut f, &mut bi, ch_close, vec![Operand::copy_local(ch)], None);
        next(&mut f, &mut bi, ch_try, vec![Operand::copy_local(ch), Operand::copy_local(rrx)], Some(Place::local(tr)));
        assert_eq_i32(f.block_mut(blks[bi]), tr, -1);
        next(&mut f, &mut bi, ch_drop, vec![Operand::copy_local(ch)], None);

        // LockWith returning () then LockWith returning 24-byte Triple.
        next(&mut f, &mut bi, lk_new, vec![Operand::Const(ConstValue::U64(100))], Some(Place::local(lk)));
        next(&mut f, &mut bi, lk_unit, vec![Operand::copy_local(lk), Operand::Const(ConstValue::U64(5))], None);
        next(&mut f, &mut bi, lk_triple, vec![Operand::copy_local(lk), Operand::Const(ConstValue::U64(7))], Some(Place::local(tri)));
        assert_eq_u64(f.block_mut(blks[bi]), Place::local(tri).field(0), 105);
        assert_eq_u64(f.block_mut(blks[bi]), Place::local(tri).field(1), 112);
        assert_eq_u64(f.block_mut(blks[bi]), Place::local(tri).field(2), 217);
        next(&mut f, &mut bi, lk_drop, vec![Operand::copy_local(lk)], None);
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::Copy(Place::local(tri).field(2))), span: sp() });
        f.block_mut(blks[bi]).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
        for spare in &blks[bi + 1..] {
            f.block_mut(*spare).set_term(Terminator::Unreachable { span: sp() });
        }
        m.add_function(f)
    };
    m.entry_points = vec![run];
    verify_module(&m).expect("verify regressions");

    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("run_reg", vec![]).expect("vm run_reg"), Value::U64(217));
    assert_eq!(vm.alloc_count, vm.free_count);

    let mut jit = LiveSession::new(
        m,
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: true,
            ..JitOptions::default()
        },
    )
    .expect("compile jit reg");
    assert_eq!(jit.call_by_name("run_reg", vec![]).expect("jit run_reg"), Value::U64(217));
    assert_eq!(jit.alloc_count(), jit.free_count());
}
