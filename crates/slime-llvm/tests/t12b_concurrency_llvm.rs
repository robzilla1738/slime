//! T12b 4-backend concurrency verification (`slime-vm`, native LLVM `-O0` ASan/UBSan + `-O3`
//! linked against `runtime/slime-rt-tasks/slime_tasks.c`, freestanding `wasm32` in Node,
//! zero-byte invariants on non-task binaries & `order_policy.wasm == 734 B`, `@no_alloc`/`@gpu`
//! rejection, LIFO `@on_cancel` unwinding, and bit-exact `f64` `ParForReduce` across `1..16` threads).

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_llvm::driver::compile_native;
use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    check_gpu, check_no_alloc, verify_module, BinOp, BuildProfile, CastKind, ConstValue, Function,
    GpuStage, MirIntrinsic, Module, Operand, Place, Rvalue, Span, Statement, Terminator, TrapCode,
    Type,
};
use slime_vm::{Value, Vm};

fn sp() -> Span {
    Span::new(0, 0, 1)
}

struct CleanDir(PathBuf);
impl Drop for CleanDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn temp_dir(label: &str) -> CleanDir {
    let d = env::temp_dir().join(format!(
        "slime_t12b_llvm_{label}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |t| t.as_nanos())
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    CleanDir(d)
}

fn add_intr(m: &mut Module, name: &str, params: Vec<(&str, Type)>, ret: Type, intr: MirIntrinsic) -> slime_mir::FuncId {
    let mut f = Function::new(name, ret, sp());
    for (pn, pt) in params {
        f.add_param(pn, pt, false, sp());
    }
    f.intrinsic = Some(intr);
    m.add_function(f)
}

fn build_t12b_module() -> Module {
    let mut m = Module::new("t12b_conc");

    let au_new = add_intr(&mut m, "au_new", vec![("init", Type::U64)], Type::U64, MirIntrinsic::AtomicU64New);
    let au_load = add_intr(&mut m, "au_load", vec![("h", Type::U64)], Type::U64, MirIntrinsic::AtomicU64Load);
    let au_store = add_intr(&mut m, "au_store", vec![("h", Type::U64), ("v", Type::U64)], Type::Unit, MirIntrinsic::AtomicU64Store);
    let au_add = add_intr(&mut m, "au_add", vec![("h", Type::U64), ("d", Type::U64)], Type::U64, MirIntrinsic::AtomicU64FetchAdd);
    let au_cas = add_intr(&mut m, "au_cas", vec![("h", Type::U64), ("e", Type::U64), ("n", Type::U64)], Type::U64, MirIntrinsic::AtomicU64CompareExchange);
    let au_drop = add_intr(&mut m, "au_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::AtomicU64Drop);

    let ab_new = add_intr(&mut m, "ab_new", vec![("init", Type::Bool)], Type::U64, MirIntrinsic::AtomicBoolNew);
    let ab_load = add_intr(&mut m, "ab_load", vec![("h", Type::U64)], Type::Bool, MirIntrinsic::AtomicBoolLoad);
    let ab_store = add_intr(&mut m, "ab_store", vec![("h", Type::U64), ("v", Type::Bool)], Type::Unit, MirIntrinsic::AtomicBoolStore);
    let ab_swap = add_intr(&mut m, "ab_swap", vec![("h", Type::U64), ("v", Type::Bool)], Type::Bool, MirIntrinsic::AtomicBoolSwap);
    let ab_drop = add_intr(&mut m, "ab_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::AtomicBoolDrop);

    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_send = add_intr(&mut m, "ch_send", vec![("h", Type::U64), ("v", Type::U64)], Type::Bool, MirIntrinsic::ChanSend { elem_ty: Type::U64 });
    let ch_recv = add_intr(&mut m, "ch_recv", vec![("h", Type::U64), ("o", Type::Ref { mutable: true, inner: Box::new(Type::U64) })], Type::Bool, MirIntrinsic::ChanRecv { elem_ty: Type::U64 });
    let ch_try = add_intr(&mut m, "ch_try", vec![("h", Type::U64), ("o", Type::Ref { mutable: true, inner: Box::new(Type::U64) })], Type::I32, MirIntrinsic::ChanTryRecv { elem_ty: Type::U64 });
    let ch_close = add_intr(&mut m, "ch_close", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanClose);
    let ch_drop = add_intr(&mut m, "ch_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanDrop);

    let lk_new = add_intr(&mut m, "lk_new", vec![("init", Type::U64)], Type::U64, MirIntrinsic::LockNew { elem_ty: Type::U64 });
    let lk_acq = add_intr(&mut m, "lk_acq", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::LockAcquire);
    let lk_rel = add_intr(&mut m, "lk_rel", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::LockRelease);
    let lk_drop = add_intr(&mut m, "lk_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::LockDrop { elem_ty: Type::U64, drop_fn: None });

    let lock_cb = {
        let mut f = Function::new("lock_add_cb", Type::U64, sp());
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

    // Worker: fetch_add 1000 times on AtomicU64 handle `ctx`.
    let worker_inc = {
        let mut f = Function::new("worker_inc", Type::I32, sp());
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
    let scope_happy = add_intr(&mut m, "scope_happy", vec![("ctx", Type::U64)], Type::I32, MirIntrinsic::TaskScopeRun {
        tasks: vec![worker_inc, worker_inc, worker_inc, worker_inc],
        on_cancel: vec![],
    });

    // Failing task & LIFO on_cancel hooks pushing digits 1, 2, 3 -> expected 321.
    let task_ok = {
        let mut f = Function::new("task_ok", Type::I32, sp());
        f.add_param("ctx", Type::U64, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let task_fail = {
        let mut f = Function::new("task_fail", Type::I32, sp());
        f.add_param("ctx", Type::U64, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(5)), span: sp() });
        m.add_function(f)
    };
    let make_cancel = |m: &mut Module, name: &str, digit: u64| {
        let mut f = Function::new(name, Type::Unit, sp());
        let ctx = f.add_param("ctx", Type::U64, false, sp());
        let cur = f.add_local("cur", Type::U64, false, sp());
        let m10 = f.add_local("m10", Type::U64, false, sp());
        let nv = f.add_local("nv", Type::U64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(au_load), args: vec![Operand::copy_local(ctx)], dst: Some(Place::local(cur)), next: b1, span: sp() });
        f.block_mut(b1).push(Statement::Assign { place: Place::local(m10), rvalue: Rvalue::BinaryOp { op: BinOp::WrapMul, lhs: Operand::copy_local(cur), rhs: Operand::Const(ConstValue::U64(10)) }, span: sp() });
        f.block_mut(b1).push(Statement::Assign { place: Place::local(nv), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(m10), rhs: Operand::Const(ConstValue::U64(digit)) }, span: sp() });
        f.block_mut(b1).set_term(Terminator::Call { callee: Operand::FuncRef(au_store), args: vec![Operand::copy_local(ctx), Operand::copy_local(nv)], dst: None, next: b2, span: sp() });
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let c1 = make_cancel(&mut m, "cancel_1", 1);
    let c2 = make_cancel(&mut m, "cancel_2", 2);
    let c3 = make_cancel(&mut m, "cancel_3", 3);
    let scope_cancel = add_intr(&mut m, "scope_cancel", vec![("ctx", Type::U64)], Type::I32, MirIntrinsic::TaskScopeRun {
        tasks: vec![task_ok, task_ok, task_fail],
        on_cancel: vec![c1, c2, c3],
    });

    // Non-associative f64 ParForReduce leaf & merge: sum_{i=start..end} 1.0 / (i + 1.0)
    let pf_leaf = {
        let mut f = Function::new("pf_leaf", Type::Unit, sp());
        let start = f.add_param("start", Type::U64, false, sp());
        let end = f.add_param("end", Type::U64, false, sp());
        let acc_p = f.add_param("acc_p", Type::Ref { mutable: true, inner: Box::new(Type::F64) }, true, sp());
        let _ctx = f.add_param("ctx", Type::U64, false, sp());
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
        let _ctx = f.add_param("ctx", Type::U64, false, sp());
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
    let pf_red = add_intr(&mut m, "pf_red", vec![("threads", Type::U64), ("len", Type::U64), ("leaf", Type::U64), ("id", Type::F64), ("ctx", Type::U64)], Type::F64, MirIntrinsic::ParForReduce { elem_ty: Type::F64, map_leaf: pf_leaf, merge: pf_merge, disjoint_writes: None });

    // Exported ParForReduce driver for 1..16 thread sweep.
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

    // Exported end-to-end driver checking Atomics, Chan, Lock, TaskScopeRun happy + cancel unwind.
    let run_conc = {
        let mut f = Function::new("run_conc", Type::U64, sp());
        f.is_pub = true;
        let au = f.add_local("au", Type::U64, false, sp());
        let av = f.add_local("av", Type::U64, false, sp());
        let ab = f.add_local("ab", Type::U64, false, sp());
        let bprev = f.add_local("bprev", Type::Bool, false, sp());
        let bnow = f.add_local("bnow", Type::Bool, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let ok = f.add_local("ok", Type::Bool, false, sp());
        let rx = f.add_local("rx", Type::U64, true, sp());
        let rrx = f.add_local("rrx", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
        let tr = f.add_local("tr", Type::I32, false, sp());
        let lk = f.add_local("lk", Type::U64, false, sp());
        let lv = f.add_local("lv", Type::U64, false, sp());
        let sc_rc = f.add_local("sc_rc", Type::I32, false, sp());
        let cu = f.add_local("cu", Type::U64, false, sp());
        let cv = f.add_local("cv", Type::U64, false, sp());
        let chk = f.add_local("chk", Type::Bool, false, sp());
        let acc = f.add_local("acc", Type::U64, true, sp());
        let blks: Vec<_> = (0..32).map(|_| f.add_block()).collect();
        let mut bi = 0usize;
        let next = |f: &mut Function, bi: &mut usize, callee: slime_mir::FuncId, args: Vec<Operand>, dst: Option<Place>| {
            let cur = blks[*bi];
            *bi += 1;
            let nxt = blks[*bi];
            f.block_mut(cur).set_term(Terminator::Call { callee: Operand::FuncRef(callee), args, dst, next: nxt, span: sp() });
            nxt
        };
        let assert_eq_u64 = |blk: &mut slime_mir::BasicBlock, a: slime_mir::LocalId, v: u64| {
            blk.push(Statement::Assign { place: Place::local(chk), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::U64(v)) }, span: sp() });
            blk.push(Statement::Assert { cond: Operand::copy_local(chk), code: TrapCode::AssertFailed, span: sp() });
        };
        let assert_eq_i32 = |blk: &mut slime_mir::BasicBlock, a: slime_mir::LocalId, v: i32| {
            blk.push(Statement::Assign { place: Place::local(chk), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::I32(v)) }, span: sp() });
            blk.push(Statement::Assert { cond: Operand::copy_local(chk), code: TrapCode::AssertFailed, span: sp() });
        };

        // AtomicU64: new(10), store(20), fetch_add(5)=20->25, cas(99,7)=25, cas(25,100)=25->100
        next(&mut f, &mut bi, au_new, vec![Operand::Const(ConstValue::U64(10))], Some(Place::local(au)));
        next(&mut f, &mut bi, au_store, vec![Operand::copy_local(au), Operand::Const(ConstValue::U64(20))], None);
        next(&mut f, &mut bi, au_add, vec![Operand::copy_local(au), Operand::Const(ConstValue::U64(5))], Some(Place::local(av)));
        assert_eq_u64(f.block_mut(blks[bi]), av, 20);
        next(&mut f, &mut bi, au_cas, vec![Operand::copy_local(au), Operand::Const(ConstValue::U64(99)), Operand::Const(ConstValue::U64(7))], Some(Place::local(av)));
        assert_eq_u64(f.block_mut(blks[bi]), av, 25);
        next(&mut f, &mut bi, au_cas, vec![Operand::copy_local(au), Operand::Const(ConstValue::U64(25)), Operand::Const(ConstValue::U64(0))], Some(Place::local(av)));
        assert_eq_u64(f.block_mut(blks[bi]), av, 25);
        // 4 concurrent tasks * 1000 increments = 4000
        next(&mut f, &mut bi, scope_happy, vec![Operand::copy_local(au)], Some(Place::local(sc_rc)));
        assert_eq_i32(f.block_mut(blks[bi]), sc_rc, 0);
        next(&mut f, &mut bi, au_load, vec![Operand::copy_local(au)], Some(Place::local(av)));
        assert_eq_u64(f.block_mut(blks[bi]), av, 4000);
        next(&mut f, &mut bi, au_drop, vec![Operand::copy_local(au)], None);

        // AtomicBool
        next(&mut f, &mut bi, ab_new, vec![Operand::Const(ConstValue::Bool(false))], Some(Place::local(ab)));
        next(&mut f, &mut bi, ab_swap, vec![Operand::copy_local(ab), Operand::Const(ConstValue::Bool(true))], Some(Place::local(bprev)));
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(chk), rvalue: Rvalue::UnaryOp { op: slime_mir::UnOp::Not, operand: Operand::copy_local(bprev) }, span: sp() });
        f.block_mut(blks[bi]).push(Statement::Assert { cond: Operand::copy_local(chk), code: TrapCode::AssertFailed, span: sp() });
        next(&mut f, &mut bi, ab_store, vec![Operand::copy_local(ab), Operand::Const(ConstValue::Bool(true))], None);
        next(&mut f, &mut bi, ab_load, vec![Operand::copy_local(ab)], Some(Place::local(bnow)));
        f.block_mut(blks[bi]).push(Statement::Assert { cond: Operand::copy_local(bnow), code: TrapCode::AssertFailed, span: sp() });
        next(&mut f, &mut bi, ab_drop, vec![Operand::copy_local(ab)], None);

        // Bounded Chan<u64> (cap=2)
        next(&mut f, &mut bi, ch_new, vec![Operand::Const(ConstValue::U64(2))], Some(Place::local(ch)));
        next(&mut f, &mut bi, ch_send, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(77))], Some(Place::local(ok)));
        f.block_mut(blks[bi]).push(Statement::Assert { cond: Operand::copy_local(ok), code: TrapCode::AssertFailed, span: sp() });
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(rx), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(rrx), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rx) }, span: sp() });
        next(&mut f, &mut bi, ch_recv, vec![Operand::copy_local(ch), Operand::copy_local(rrx)], Some(Place::local(ok)));
        f.block_mut(blks[bi]).push(Statement::Assert { cond: Operand::copy_local(ok), code: TrapCode::AssertFailed, span: sp() });
        assert_eq_u64(f.block_mut(blks[bi]), rx, 77);
        next(&mut f, &mut bi, ch_try, vec![Operand::copy_local(ch), Operand::copy_local(rrx)], Some(Place::local(tr)));
        assert_eq_i32(f.block_mut(blks[bi]), tr, 0);
        next(&mut f, &mut bi, ch_close, vec![Operand::copy_local(ch)], None);
        next(&mut f, &mut bi, ch_try, vec![Operand::copy_local(ch), Operand::copy_local(rrx)], Some(Place::local(tr)));
        assert_eq_i32(f.block_mut(blks[bi]), tr, -1);
        next(&mut f, &mut bi, ch_drop, vec![Operand::copy_local(ch)], None);

        // Fair ticket Lock<u64>
        next(&mut f, &mut bi, lk_new, vec![Operand::Const(ConstValue::U64(100))], Some(Place::local(lk)));
        next(&mut f, &mut bi, lk_acq, vec![Operand::copy_local(lk)], None);
        next(&mut f, &mut bi, lk_rel, vec![Operand::copy_local(lk)], None);
        next(&mut f, &mut bi, lk_with, vec![Operand::copy_local(lk), Operand::Const(ConstValue::U64(23))], Some(Place::local(lv)));
        assert_eq_u64(f.block_mut(blks[bi]), lv, 123);
        next(&mut f, &mut bi, lk_drop, vec![Operand::copy_local(lk)], None);

        // LIFO @on_cancel unwind on sibling trap (expected 321, rc == 5).
        next(&mut f, &mut bi, au_new, vec![Operand::Const(ConstValue::U64(0))], Some(Place::local(cu)));
        next(&mut f, &mut bi, scope_cancel, vec![Operand::copy_local(cu)], Some(Place::local(sc_rc)));
        assert_eq_i32(f.block_mut(blks[bi]), sc_rc, 5);
        next(&mut f, &mut bi, au_load, vec![Operand::copy_local(cu)], Some(Place::local(cv)));
        assert_eq_u64(f.block_mut(blks[bi]), cv, 321);
        next(&mut f, &mut bi, au_drop, vec![Operand::copy_local(cu)], None);

        let end = f.block_mut(blks[bi]);
        end.push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(av), rhs: Operand::copy_local(lv) }, span: sp() });
        end.push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(cv) }, span: sp() });
        end.push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(rx) }, span: sp() });
        end.set_term(Terminator::Return { value: Operand::copy_local(acc), span: sp() });
        // Mark any spare blocks unreachable.
        for spare in &blks[bi + 1..] {
            f.block_mut(*spare).set_term(Terminator::Unreachable { span: sp() });
        }
        m.add_function(f)
    };
    m.entry_points = vec![run_conc, run_pf];
    m
}

#[test]
fn t12b_four_backend_concurrency_and_bit_exact_par_for_reduce() {
    let m = build_t12b_module();
    verify_module(&m).expect("verify T12b module");

    // 4000 + 123 + 321 + 77 = 4521
    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("run_conc", vec![]).expect("vm run_conc"), Value::U64(4521));
    assert_eq!(vm.alloc_count, vm.free_count, "VM leaked T12b handles");
    let Value::F64(vm_pf) = vm.call_by_name("run_pf", vec![Value::U64(1)]).expect("vm run_pf") else {
        panic!("expected f64");
    };
    let want_bits = vm_pf.to_bits();

    // Native LLVM -O0 ASan/UBSan and -O3 linked with runtime/slime-rt-tasks/slime_tasks.c.
    let dir = temp_dir("native");
    let harness = format!(
        r#"
#include <stdint.h>
#include <stdio.h>
#include <string.h>
extern uint64_t run_conc(void);
extern double run_pf(uint64_t threads);
int main(void) {{
    uint64_t r = run_conc();
    if (r != 4521ULL) {{ fprintf(stderr, "run_conc=%llu\n", (unsigned long long)r); return 1; }}
    uint64_t ts[5] = {{ 1, 2, 4, 8, 16 }};
    for (int i = 0; i < 5; i++) {{
        double d = run_pf(ts[i]);
        uint64_t bits = 0;
        memcpy(&bits, &d, 8);
        if (bits != {want_bits}ULL) {{
            fprintf(stderr, "pf mismatch threads=%llu got=%#llx want={want_bits:#x}\n",
                (unsigned long long)ts[i], (unsigned long long)bits);
            return 2;
        }}
    }}
    printf("T12B_NATIVE_OK %llu %llu\n", (unsigned long long)r, (unsigned long long){want_bits}ULL);
    return 0;
}}
"#
    );
    // Native LLVM -O0 ASan/UBSan and -O3 linked with runtime/slime-rt-tasks/slime_tasks.c.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let rt_tasks = root.join("runtime/slime-rt-tasks");
    let rt_c = root.join("runtime/slime-rt-c");
    let asan_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapSite,
        ..CodegenOptions::default()
    };
    let asan_em = emit_module(&m, &asan_opts).expect("emit asan IR");
    let asan_ll = dir.0.join("asan.ll");
    let asan_c = dir.0.join("asan_harness.c");
    let asan_bin = dir.0.join("bin_asan");
    fs::write(&asan_ll, &asan_em.llvm_ir).expect("write asan ll");
    let asan_shim = format!(
        "#include <stdint.h>\n\
         #include \"slime_rt.h\"\n\
         void __slime_trap_site(int32_t code, uint32_t site_id, uint64_t v0, uint64_t v1) {{ slime_trap_site(code, site_id, v0, v1); }}\n\
         void __slime_trap(int32_t code) {{ slime_trap_site(code, 0xffffffffu, 0, 0); }}\n\
         void __slime_set_trap_site_id(uint32_t site_id) {{ slime_set_trap_site_id(site_id); }}\n\
         uint32_t __slime_frame_push(uint32_t func_id) {{ return slime_frame_push(func_id); }}\n\
         void __slime_frame_set_site(uint32_t depth, uint32_t site_id) {{ slime_frame_set_site(depth, site_id); }}\n\
         void __slime_frame_restore(uint32_t depth) {{ slime_frame_restore(depth); }}\n\
         {harness}"
    );
    fs::write(&asan_c, asan_shim).expect("write asan harness");
    let mut asan_cc = Command::new("clang");
    // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan runtime
    // (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND); run the same native harness
    // uninstrumented on Windows so the non-ASan parity assertions still execute.
    asan_cc
        .args(["-O0", "-g", "-ffp-contract=off", "-x", "ir"])
        .arg(&asan_ll)
        .args(["-x", "c", "-std=c11", "-I"])
        .arg(&rt_c)
        .arg("-I")
        .arg(&rt_tasks);
    #[cfg(not(target_os = "windows"))]
    asan_cc.args(["-fsanitize=address,undefined"]);
    #[cfg(target_os = "windows")]
    asan_cc.arg("-I").arg(root.join("runtime/win32-compat"));
    asan_cc
        .arg(rt_c.join("slime_rt.c"))
        .arg(rt_tasks.join("slime_tasks.c"))
        .arg(&asan_c)
        .args(["-o"])
        .arg(&asan_bin);
    #[cfg(not(target_os = "windows"))]
    asan_cc.args(["-lm", "-pthread"]);
    let asan_cc = asan_cc.output().expect("clang asan");
    assert!(asan_cc.status.success(), "clang asan failed:\n{}", String::from_utf8_lossy(&asan_cc.stderr));
    let asan_run = Command::new(&asan_bin).output().expect("run asan");
    assert!(
        asan_run.status.success(),
        "native asan failed:\n{}\n{}",
        String::from_utf8_lossy(&asan_run.stdout),
        String::from_utf8_lossy(&asan_run.stderr)
    );
    assert!(String::from_utf8_lossy(&asan_run.stdout).contains("T12B_NATIVE_OK 4521"));

    let o3_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapSite,
        ..CodegenOptions::default()
    };
    let o3_em = emit_module(&m, &o3_opts).expect("emit o3 IR");
    let o3_bin = dir.0.join("bin_o3");
    let art = compile_native(&o3_em.llvm_ir, &o3_bin, &o3_opts, Some(&harness)).expect("compile native o3");
    assert!(art.bytes > 0);
    let o3_run = Command::new(&o3_bin).output().expect("run native o3");
    assert!(
        o3_run.status.success(),
        "native o3 failed:\n{}\n{}",
        String::from_utf8_lossy(&o3_run.stdout),
        String::from_utf8_lossy(&o3_run.stderr)
    );
    assert!(String::from_utf8_lossy(&o3_run.stdout).contains("T12B_NATIVE_OK 4521"));

    // Freestanding wasm32 cooperative parity via Node WebAssembly.
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        wasm_exports: vec!["run_conc".into(), "run_pf".into()],
        ..CodegenOptions::default()
    };
    let w_em = emit_module(&m, &w_opts).expect("emit wasm32 IR");
    let w_ll = dir.0.join("t12b.ll");
    let w_obj = dir.0.join("t12b.o");
    let w_wasm = dir.0.join("t12b.wasm");
    fs::write(&w_ll, &w_em.llvm_ir).expect("write wasm ll");
    // The Windows LLVM distribution omits llc.exe; clang compiles LLVM IR to a
    // wasm32 object on every platform.
    let llc = Command::new("clang")
        .args(["--target=wasm32-unknown-unknown", "-O2", "-c", "-x", "ir"])
        .arg(&w_ll)
        .arg("-o")
        .arg(&w_obj)
        .output()
        .expect("clang wasm32 object");
    assert!(llc.status.success(), "clang wasm32 failed:\n{}", String::from_utf8_lossy(&llc.stderr));
    let lld = Command::new("clang")
        .args([
            "--target=wasm32-unknown-unknown",
            "-nostdlib",
            "-Wl,--no-entry",
            "-Wl,--export=run_conc",
            "-Wl,--export=run_pf",
            "-Wl,--strip-all",
        ])
        .arg(&w_obj)
        .arg("-o")
        .arg(&w_wasm)
        .output()
        .expect("wasm link");
    assert!(lld.status.success(), "wasm link failed:\n{}", String::from_utf8_lossy(&lld.stderr));
    let js = format!(
        "const fs=require('fs');const buf=fs.readFileSync({:?});WebAssembly.instantiate(buf,{{}}).then(({{instance}})=>{{const r=instance.exports.run_conc();const d=instance.exports.run_pf(1n);const ab=new ArrayBuffer(8);new DataView(ab).setFloat64(0,d,true);const bits=new DataView(ab).getBigUint64(0,true);console.log(r.toString(),bits.toString());if(r!==4521n||bits!=={want_bits}n)process.exit(1);}});",
        w_wasm.display().to_string()
    );
    let node = Command::new("node").args(["-e", &js]).output().expect("node");
    assert!(node.status.success(), "node wasm failed:\n{}\n{}", String::from_utf8_lossy(&node.stdout), String::from_utf8_lossy(&node.stderr));

    // Zero-byte invariant: non-task native binary links zero slime_task/chan/lock/par symbols.
    let mut tiny = Module::new("tiny_no_tasks");
    let mut tf = Function::new("add_one", Type::I32, sp());
    tf.is_pub = true;
    let x = tf.add_param("x", Type::I32, false, sp());
    let y = tf.add_local("y", Type::I32, false, sp());
    let bb = tf.add_block();
    tf.block_mut(bb).push(Statement::Assign { place: Place::local(y), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::I32(1)) }, span: sp() });
    tf.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(y), span: sp() });
    tiny.entry_points = vec![tiny.add_function(tf)];
    let t_opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O2, profile: BuildProfile::Release, ..CodegenOptions::default() };
    let t_ir = emit_module(&tiny, &t_opts).expect("emit tiny").llvm_ir;
    let t_bin = dir.0.join("tiny_bin");
    compile_native(&t_ir, &t_bin, &t_opts, Some("extern int add_one(int); int main(void){return add_one(41)==42?0:1;}")).expect("compile tiny");
    let nm = Command::new("nm").arg(&t_bin).output().expect("nm");
    let syms = String::from_utf8_lossy(&nm.stdout);
    for forbidden in ["slime_task_", "slime_chan_", "slime_lock_", "slime_par_for_reduce"] {
        assert!(!syms.contains(forbidden), "non-task binary must not link `{forbidden}`");
    }

    // order_policy.wasm == 734 B raw.
    let slime_bin = std::env::var_os("SLIME_BIN").map(PathBuf::from)
        .unwrap_or_else(|| root.join("target/release").join(format!("slime{}", std::env::consts::EXE_SUFFIX)));
    if slime_bin.exists() {
        let pkg = dir.0.join("order_policy");
        fs::create_dir_all(pkg.join("src")).expect("mkdir pkg");
        fs::copy(root.join("packages/order_policy/slime.toml"), pkg.join("slime.toml")).expect("cp toml");
        fs::copy(root.join("packages/order_policy/src/lib.slime"), pkg.join("src/lib.slime")).expect("cp lib");
        let out_dir = dir.0.join("op_out");
        let b = Command::new(slime_bin).args(["build"]).arg(&pkg).args(["--target", "web", "--lib", "--release", "--out"]).arg(&out_dir).output().expect("build order_policy");
        assert!(b.status.success());
        assert_eq!(fs::read(out_dir.join("order_policy.wasm")).expect("read wasm").len(), 734);
    }
}

#[test]
fn t12b_rejects_concurrency_intrinsics_in_no_alloc_and_gpu() {
    let mut m = build_t12b_module();
    let au_new = m.func_by_name("au_new").expect("au_new").id;
    let mut na = Function::new("bad_na", Type::U64, sp());
    na.is_no_alloc = true;
    let h = na.add_local("h", Type::U64, false, sp());
    let b0 = na.add_block();
    let b1 = na.add_block();
    na.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(au_new), args: vec![Operand::Const(ConstValue::U64(0))], dst: Some(Place::local(h)), next: b1, span: sp() });
    na.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(h), span: sp() });
    m.add_function(na);
    assert!(check_no_alloc(&m).is_err(), "@no_alloc must reject AtomicU64New");

    let mut gm = build_t12b_module();
    let mut gf = Function::new("bad_gpu", Type::Unit, sp());
    gf.gpu_stage = Some(GpuStage::Compute);
    let h = gf.add_local("h", Type::U64, false, sp());
    let b0 = gf.add_block();
    let b1 = gf.add_block();
    gf.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(au_new), args: vec![Operand::Const(ConstValue::U64(0))], dst: Some(Place::local(h)), next: b1, span: sp() });
    gf.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    gm.add_function(gf);
    assert!(check_gpu(&gm).is_err(), "@gpu must reject host concurrency intrinsics");
}

#[test]
fn t12b_chan_no_ghost_send_waiters_zero_pool_destroy_and_lock_with_unit() {
    let mut m = Module::new("t12b_reg_llvm");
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
    let cb_get = {
        let mut f = Function::new("cb_get", Type::U64, sp());
        let p = f.add_param("p", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, true, sp());
        f.add_param("d", Type::U64, false, sp());
        let cur = f.add_local("cur", Type::U64, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assign { place: Place::local(cur), rvalue: Rvalue::Use(Operand::Copy(Place::local(p).deref())), span: sp() });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(cur), span: sp() });
        m.add_function(f)
    };
    let lk_unit = add_intr(&mut m, "lk_unit", vec![("h", Type::U64), ("d", Type::U64)], Type::Unit, MirIntrinsic::LockWith { elem_ty: Type::U64, callback: cb_unit });
    let lk_get = add_intr(&mut m, "lk_get", vec![("h", Type::U64), ("d", Type::U64)], Type::U64, MirIntrinsic::LockWith { elem_ty: Type::U64, callback: cb_get });

    let run = {
        let mut f = Function::new("run_reg", Type::U64, sp());
        f.is_pub = true;
        let ch = f.add_local("ch", Type::U64, false, sp());
        let ok = f.add_local("ok", Type::Bool, false, sp());
        let rx = f.add_local("rx", Type::U64, true, sp());
        let rrx = f.add_local("rrx", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
        let tr = f.add_local("tr", Type::I32, false, sp());
        let lk = f.add_local("lk", Type::U64, false, sp());
        let lv = f.add_local("lv", Type::U64, false, sp());
        let chk = f.add_local("chk", Type::Bool, false, sp());
        let blks: Vec<_> = (0..18).map(|_| f.add_block()).collect();
        let mut bi = 0usize;
        let next = |f: &mut Function, bi: &mut usize, callee: slime_mir::FuncId, args: Vec<Operand>, dst: Option<Place>| {
            let cur = blks[*bi];
            *bi += 1;
            let nxt = blks[*bi];
            f.block_mut(cur).set_term(Terminator::Call { callee: Operand::FuncRef(callee), args, dst, next: nxt, span: sp() });
        };
        let assert_eq_u64 = |blk: &mut slime_mir::BasicBlock, a: slime_mir::LocalId, v: u64| {
            blk.push(Statement::Assign { place: Place::local(chk), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::U64(v)) }, span: sp() });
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
        next(&mut f, &mut bi, ch_send, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(30))], Some(Place::local(ok)));
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(chk), rvalue: Rvalue::UnaryOp { op: slime_mir::UnOp::Not, operand: Operand::copy_local(ok) }, span: sp() });
        f.block_mut(blks[bi]).push(Statement::Assert { cond: Operand::copy_local(chk), code: TrapCode::AssertFailed, span: sp() });
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(rx), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(rrx), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rx) }, span: sp() });
        next(&mut f, &mut bi, ch_recv, vec![Operand::copy_local(ch), Operand::copy_local(rrx)], Some(Place::local(ok)));
        f.block_mut(blks[bi]).push(Statement::Assert { cond: Operand::copy_local(ok), code: TrapCode::AssertFailed, span: sp() });
        assert_eq_u64(f.block_mut(blks[bi]), rx, 10);
        next(&mut f, &mut bi, ch_recv, vec![Operand::copy_local(ch), Operand::copy_local(rrx)], Some(Place::local(ok)));
        f.block_mut(blks[bi]).push(Statement::Assert { cond: Operand::copy_local(ok), code: TrapCode::AssertFailed, span: sp() });
        assert_eq_u64(f.block_mut(blks[bi]), rx, 20);
        next(&mut f, &mut bi, ch_try, vec![Operand::copy_local(ch), Operand::copy_local(rrx)], Some(Place::local(tr)));
        assert_eq_i32(f.block_mut(blks[bi]), tr, 0);
        next(&mut f, &mut bi, ch_close, vec![Operand::copy_local(ch)], None);
        next(&mut f, &mut bi, ch_try, vec![Operand::copy_local(ch), Operand::copy_local(rrx)], Some(Place::local(tr)));
        assert_eq_i32(f.block_mut(blks[bi]), tr, -1);
        next(&mut f, &mut bi, ch_drop, vec![Operand::copy_local(ch)], None);

        next(&mut f, &mut bi, lk_new, vec![Operand::Const(ConstValue::U64(100))], Some(Place::local(lk)));
        next(&mut f, &mut bi, lk_unit, vec![Operand::copy_local(lk), Operand::Const(ConstValue::U64(5))], None);
        next(&mut f, &mut bi, lk_get, vec![Operand::copy_local(lk), Operand::Const(ConstValue::U64(0))], Some(Place::local(lv)));
        assert_eq_u64(f.block_mut(blks[bi]), lv, 105);
        next(&mut f, &mut bi, lk_drop, vec![Operand::copy_local(lk)], None);
        f.block_mut(blks[bi]).set_term(Terminator::Return { value: Operand::copy_local(lv), span: sp() });
        for spare in &blks[bi + 1..] {
            f.block_mut(*spare).set_term(Terminator::Unreachable { span: sp() });
        }
        m.add_function(f)
    };
    m.entry_points = vec![run];
    verify_module(&m).expect("verify regression module");

    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("run_reg", vec![]).expect("vm"), Value::U64(105));
    assert_eq!(vm.alloc_count, vm.free_count);

    // Native LLVM -O0 ASan/UBSan + emitted IR pool-destroy race guard + C waiter-count check.
    let dir = temp_dir("reg");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let rt_tasks = root.join("runtime/slime-rt-tasks");
    let rt_c = root.join("runtime/slime-rt-c");
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapSite,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit native reg IR");
    assert!(
        emitted.llvm_ir.contains("call void @slime_task_pool_destroy(ptr %np)"),
        "__slime_default_pool must destroy losing pool on cmpxchg race"
    );
    assert!(emitted.llvm_ir.contains("@slime_chan_try_send("));
    assert!(emitted.llvm_ir.contains("@slime_chan_try_recv("));
    assert!(!emitted.llvm_ir.contains("@slime_chan_poll_send("));
    assert!(!emitted.llvm_ir.contains("@slime_chan_poll_recv("));

    let ll = dir.0.join("reg.ll");
    let hc = dir.0.join("reg.c");
    let bin = dir.0.join("reg_asan");
    fs::write(&ll, &emitted.llvm_ir).expect("write reg ll");
    let harness = r#"
#include <stdint.h>
#include <stdio.h>
#include "slime_rt.h"
#include "slime_tasks.h"
void __slime_trap_site(int32_t code, uint32_t site_id, uint64_t v0, uint64_t v1) { slime_trap_site(code, site_id, v0, v1); }
void __slime_trap(int32_t code) { slime_trap_site(code, 0xffffffffu, 0, 0); }
void __slime_set_trap_site_id(uint32_t site_id) { slime_set_trap_site_id(site_id); }
uint32_t __slime_frame_push(uint32_t func_id) { return slime_frame_push(func_id); }
void __slime_frame_set_site(uint32_t depth, uint32_t site_id) { slime_frame_set_site(depth, site_id); }
void __slime_frame_restore(uint32_t depth) { slime_frame_restore(depth); }
extern uint64_t run_reg(void);
int main(void) {
    if (run_reg() != 105ULL) return 1;
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_chan_t *ch = slime_chan_create(pool, 2, sizeof(uint64_t), "c");
    uint64_t a = 10, b = 20, x = 999, out = 0;
    if (slime_chan_try_send(ch, &a) != 1 || slime_chan_try_send(ch, &b) != 1) return 2;
    for (int i = 0; i < 1000; i++) {
        x = (uint64_t)(30 + i);
        if (slime_chan_try_send(ch, &x) != 0) return 3;
    }
    if (slime_chan_waiter_count(ch) != 0) return 4;
    if (slime_chan_try_recv(ch, &out) != 1 || out != 10) return 5;
    if (slime_chan_try_recv(ch, &out) != 1 || out != 20) return 6;
    for (int i = 0; i < 1000; i++) {
        if (slime_chan_try_recv(ch, &out) != 0) return 7;
    }
    if (slime_chan_waiter_count(ch) != 0) return 8;
    slime_chan_close(ch, 0);
    if (slime_chan_try_recv(ch, &out) != -1) return 9;
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
    return 0;
}
"#;
    fs::write(&hc, harness).expect("write reg c");
    let mut cc = Command::new("clang");
    // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan runtime
    // (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND); run the same native harness
    // uninstrumented on Windows so the non-ASan parity assertions still execute.
    cc.args(["-O0", "-g", "-ffp-contract=off", "-x", "ir"])
        .arg(&ll)
        .args(["-x", "c", "-std=c11", "-I"])
        .arg(&rt_c)
        .arg("-I")
        .arg(&rt_tasks);
    #[cfg(not(target_os = "windows"))]
    cc.args(["-fsanitize=address,undefined"]);
    #[cfg(target_os = "windows")]
    cc.arg("-I").arg(root.join("runtime/win32-compat"));
    cc.arg(rt_c.join("slime_rt.c"))
        .arg(rt_tasks.join("slime_tasks.c"))
        .arg(&hc)
        .arg("-o")
        .arg(&bin);
    #[cfg(not(target_os = "windows"))]
    cc.args(["-lm", "-pthread"]);
    let cc = cc.output().expect("clang reg asan");
    assert!(cc.status.success(), "clang reg asan failed:\n{}", String::from_utf8_lossy(&cc.stderr));
    let out = Command::new(&bin).output().expect("run reg asan");
    assert!(out.status.success(), "reg asan failed (code {:?}):\n{}", out.status.code(), String::from_utf8_lossy(&out.stderr));

    // Freestanding wasm32 cooperative parity for LockWith(()).
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        wasm_exports: vec!["run_reg".into()],
        ..CodegenOptions::default()
    };
    let w_em = emit_module(&m, &w_opts).expect("emit wasm reg IR");
    let w_ll = dir.0.join("reg.ll");
    let w_obj = dir.0.join("reg.o");
    let w_wasm = dir.0.join("reg.wasm");
    fs::write(&w_ll, &w_em.llvm_ir).expect("write wasm reg ll");
    let llc = Command::new("clang")
        .args(["--target=wasm32-unknown-unknown", "-O2", "-c", "-x", "ir"])
        .arg(&w_ll)
        .arg("-o")
        .arg(&w_obj)
        .output()
        .expect("clang wasm32 reg");
    assert!(llc.status.success(), "clang wasm32 reg failed:\n{}", String::from_utf8_lossy(&llc.stderr));
    let lld = Command::new("clang")
        .args(["--target=wasm32-unknown-unknown", "-nostdlib", "-Wl,--no-entry", "-Wl,--export=run_reg", "-Wl,--strip-all"])
        .arg(&w_obj)
        .arg("-o")
        .arg(&w_wasm)
        .output()
        .expect("wasm link reg");
    assert!(lld.status.success(), "wasm link reg failed:\n{}", String::from_utf8_lossy(&lld.stderr));
    let js = format!(
        "const fs=require('fs');WebAssembly.instantiate(fs.readFileSync({:?}),{{}}).then(({{instance}})=>{{if(instance.exports.run_reg()!==105n)process.exit(1);}});",
        w_wasm.display().to_string()
    );
    let node = Command::new("node").args(["-e", &js]).output().expect("node reg");
    assert!(node.status.success(), "node reg failed:\n{}", String::from_utf8_lossy(&node.stderr));
}
