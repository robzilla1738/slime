//! Freestanding `wasm32` cooperative heap-frame scheduler verification (`S04` PR-2).
//!
//! Compiles MIR modules directly to `wasm32-unknown-unknown` with **zero host imports**
//! (`WebAssembly.instantiate(buf, {})`) and executes them in Node:
//! - bounded backpressure & rendezvous (`cap == 0`) FIFO handoff
//! - `Chan.close()` waking parked receivers and senders with `-1` + rejected-item writeback
//! - deterministic virtual clock deadline expiry (`-2`), scope deadline cancel (`-3`, rc `3`, LIFO `on_cancel`)
//! - double-deadline trap (`5`) and true deadlock trap (`5`)
//! - contended `Lock.with` across parked `ChanRecvWait` + trap poisoning
//! - nested `TaskScopeRun` and nested suspending calls (`A -> B -> C`)
//! - zero scheduler bytes emitted for non-wait `wasm32` modules
//! - `100,000` parked task linear-memory footprint (`< 1,070 B/task`)

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    verify_module, AggregateKind, BinOp, ConstValue, FuncId, Function, GlobalDef, GlobalId,
    MirIntrinsic, Module, Operand, Place, Projection, Rvalue, Span, Statement, Terminator,
    TrapCode, Type,
};

struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sp() -> Span {
    Span::synthetic()
}

fn add_intr(
    m: &mut Module,
    name: &str,
    params: Vec<(&str, Type)>,
    ret: Type,
    intr: MirIntrinsic,
) -> FuncId {
    let mut f = Function::new(name, ret, sp());
    for (pname, pty) in params {
        f.add_param(pname, pty, false, sp());
    }
    f.intrinsic = Some(intr);
    m.add_function(f)
}

fn add_u64_global(m: &mut Module, name: &str) -> GlobalId {
    let id = GlobalId(m.globals.len() as u32);
    m.globals.push(GlobalDef {
        id,
        name: name.to_owned(),
        ty: Type::U64,
        init: ConstValue::U64(0),
        is_param: false,
        is_mut: true,
        span: sp(),
    });
    id
}

fn compile_and_run_wasm(m: &Module, exports: &[&str], js_body: &str, opt: OptLevel) -> String {
    verify_module(m).expect("verify MIR module");
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: opt,
        trap_mode: TrapMode::TrapCode,
        wasm_exports: exports.iter().map(|s| (*s).to_owned()).collect(),
        ..CodegenOptions::default()
    };
    let emitted = emit_module(m, &opts).expect("emit wasm32 IR");
    let id = std::process::id();
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = TempDir(std::env::temp_dir().join(format!("s04_wasm_{id}_{seq}")));
    fs::create_dir_all(&dir.0).expect("mkdir");
    let ll = dir.0.join("mod.ll");
    let obj = dir.0.join("mod.o");
    let wasm = dir.0.join("mod.wasm");
    fs::write(&ll, &emitted.llvm_ir).expect("write ll");

    let c_obj = Command::new("clang")
        .args(["--target=wasm32-unknown-unknown", opt.as_flag(), "-c", "-x", "ir"])
        .arg(&ll)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("spawn clang");
    assert!(
        c_obj.status.success(),
        "clang wasm32 obj failed:\n{}\nIR snippet:\n{}",
        String::from_utf8_lossy(&c_obj.stderr),
        &emitted.llvm_ir[..emitted.llvm_ir.len().min(3000)]
    );

    let mut link_args = vec![
        "--target=wasm32-unknown-unknown".to_owned(),
        "-nostdlib".to_owned(),
        "-Wl,--no-entry".to_owned(),
        "-Wl,--strip-all".to_owned(),
    ];
    for e in exports {
        link_args.push(format!("-Wl,--export={e}"));
    }
    let c_link = Command::new("clang")
        .args(&link_args)
        .arg(&obj)
        .arg("-o")
        .arg(&wasm)
        .output()
        .expect("spawn clang link");
    assert!(
        c_link.status.success(),
        "clang wasm32 link failed:\n{}",
        String::from_utf8_lossy(&c_link.stderr)
    );

    let js = format!(
        "const fs=require('fs');const buf=fs.readFileSync({:?});WebAssembly.instantiate(buf,{{}}).then(({{instance}})=>{{const e=instance.exports;{js_body}}}).catch(err=>{{console.error(err);process.exit(99);}});",
        wasm.display().to_string()
    );
    let node = Command::new("node").args(["-e", &js]).output().expect("spawn node");
    assert!(
        node.status.success(),
        "node wasm failed (status={:?}):\nstdout: {}\nstderr: {}",
        node.status.code(),
        String::from_utf8_lossy(&node.stdout),
        String::from_utf8_lossy(&node.stderr)
    );
    String::from_utf8_lossy(&node.stdout).trim().to_owned()
}

static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn call_ret(
    f: &mut Function,
    bb: slime_mir::BlockId,
    callee: FuncId,
    args: Vec<Operand>,
    dst: Option<slime_mir::LocalId>,
    next: slime_mir::BlockId,
) {
    f.block_mut(bb).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args,
        dst: dst.map(Place::local),
        next,
        span: sp(),
    });
}

#[test]
fn non_wait_wasm32_module_emits_zero_scheduler_ir() {
    let mut m = Module::new("pure_wasm");
    let mut f = Function::new("add_two", Type::I32, sp());
    f.is_pub = true;
    let a = f.add_param("a", Type::I32, false, sp());
    let b = f.add_param("b", Type::I32, false, sp());
    let r = f.add_local("r", Type::I32, false, sp());
    let bb = f.add_block();
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(),
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    let em = emit_module(
        &m,
        &CodegenOptions {
            target: Target::Wasm32,
            ..Default::default()
        },
    )
    .expect("emit pure wasm");
    assert!(!em.llvm_ir.contains("__slime_ws_"), "unexpected scheduler IR in pure module");
    assert!(!em.llvm_ir.contains("__slime_coro_"), "unexpected coro IR in pure module");
    assert!(!em.uses_allocator, "pure module must not pull allocator");
}

#[test]
fn wasm32_rendezvous_bounded_close_timeout_and_nesting() {
    let mut m = Module::new("s04_wasm_full");
    let g_ch = add_u64_global(&mut m, "g_ch");
    let g_sum = add_u64_global(&mut m, "g_sum");
    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_rdv = add_intr(&mut m, "ch_rdv", vec![], Type::U64, MirIntrinsic::ChanNewRendezvous { elem_ty: Type::U64 });
    let ch_rw = add_intr(&mut m, "ch_rw", vec![("h", Type::U64), ("dl", Type::U64), ("out", Type::Ref { mutable: true, inner: Box::new(Type::U64) })], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });
    let ch_sw = add_intr(&mut m, "ch_sw", vec![("h", Type::U64), ("v", Type::U64), ("dl", Type::U64), ("rej", Type::Ref { mutable: true, inner: Box::new(Type::U64) })], Type::I32, MirIntrinsic::ChanSendWait { elem_ty: Type::U64 });
    let ch_close = add_intr(&mut m, "ch_close", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanClose);
    let ch_stat = add_intr(&mut m, "ch_stat", vec![("h", Type::U64), ("fld", Type::U64)], Type::U64, MirIntrinsic::ChanStat);
    let at_new = add_intr(&mut m, "at_new", vec![("v", Type::U64)], Type::U64, MirIntrinsic::AtomicU64New);
    let at_add = add_intr(&mut m, "at_add", vec![("h", Type::U64), ("d", Type::U64)], Type::U64, MirIntrinsic::AtomicU64FetchAdd);
    let at_load = add_intr(&mut m, "at_load", vec![("h", Type::U64)], Type::U64, MirIntrinsic::AtomicU64Load);
    let sc_new = add_intr(&mut m, "sc_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let sc_dl = add_intr(&mut m, "sc_dl", vec![("s", Type::U64), ("dl", Type::U64)], Type::Unit, MirIntrinsic::TaskScopeSetDeadline);
    let sc_join = add_intr(&mut m, "sc_join", vec![("s", Type::U64)], Type::I32, MirIntrinsic::TaskScopeJoin);

    // Nested suspending call chain: inner_recv(ch, dl) -> u64 (value + 1000 on ok, else 0).
    let mut inner_recv = Function::new("inner_recv", Type::U64, sp());
    let ir_ch = inner_recv.add_param("ch", Type::U64, false, sp());
    let ir_dl = inner_recv.add_param("dl", Type::U64, false, sp());
    let ir_slot = inner_recv.add_local("slot", Type::U64, true, sp());
    let ir_ref = inner_recv.add_local("r", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
    let ir_rc = inner_recv.add_local("rc", Type::I32, false, sp());
    let ir_ok = inner_recv.add_local("ok", Type::Bool, false, sp());
    let ir_out = inner_recv.add_local("out", Type::U64, false, sp());
    let b0 = inner_recv.add_block();
    let b1 = inner_recv.add_block();
    let bt = inner_recv.add_block();
    let bf = inner_recv.add_block();
    inner_recv.block_mut(b0).push(Statement::Assign { place: Place::local(ir_slot), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    inner_recv.block_mut(b0).push(Statement::Assign { place: Place::local(ir_ref), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(ir_slot) }, span: sp() });
    call_ret(&mut inner_recv, b0, ch_rw, vec![Operand::copy_local(ir_ch), Operand::copy_local(ir_dl), Operand::copy_local(ir_ref)], Some(ir_rc), b1);
    inner_recv.block_mut(b1).push(Statement::Assign { place: Place::local(ir_ok), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(ir_rc), rhs: Operand::Const(ConstValue::I32(1)) }, span: sp() });
    inner_recv.block_mut(b1).set_term(Terminator::Branch { cond: Operand::copy_local(ir_ok), then_block: bt, else_block: bf, span: sp() });
    inner_recv.block_mut(bt).push(Statement::Assign { place: Place::local(ir_out), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(ir_slot), rhs: Operand::Const(ConstValue::U64(1000)) }, span: sp() });
    inner_recv.block_mut(bt).set_term(Terminator::Return { value: Operand::copy_local(ir_out), span: sp() });
    inner_recv.block_mut(bf).set_term(Terminator::Return { value: Operand::Const(ConstValue::U64(0)), span: sp() });
    let inner_recv_id = m.add_function(inner_recv);

    // 1. Sandwiched rendezvous: 8 receivers, 1 sender (1..=16), 8 receivers -> sum = 136 + 16000.
    let mut r_task = Function::new("rdv_recv", Type::I32, sp());
    r_task.add_param("ctx", Type::U64, false, sp());
    let rt_ch = r_task.add_local("ch", Type::U64, false, sp());
    let rt_sum = r_task.add_local("sum", Type::U64, false, sp());
    let rt_val = r_task.add_local("val", Type::U64, false, sp());
    let b0 = r_task.add_block();
    let b1 = r_task.add_block();
    let b2 = r_task.add_block();
    r_task.block_mut(b0).push(Statement::Assign { place: Place::local(rt_ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
    r_task.block_mut(b0).push(Statement::Assign { place: Place::local(rt_sum), rvalue: Rvalue::ReadGlobal(g_sum), span: sp() });
    call_ret(&mut r_task, b0, inner_recv_id, vec![Operand::copy_local(rt_ch), Operand::Const(ConstValue::U64(u64::MAX))], Some(rt_val), b1);
    call_ret(&mut r_task, b1, at_add, vec![Operand::copy_local(rt_sum), Operand::copy_local(rt_val)], None, b2);
    r_task.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let r_task_id = m.add_function(r_task);

    let mut s_task = Function::new("rdv_send", Type::I32, sp());
    s_task.add_param("ctx", Type::U64, false, sp());
    let st_ch = s_task.add_local("ch", Type::U64, false, sp());
    let st_i = s_task.add_local("i", Type::U64, true, sp());
    let st_cond = s_task.add_local("cond", Type::Bool, false, sp());
    let st_rej = s_task.add_local("rej", Type::U64, true, sp());
    let st_ref = s_task.add_local("rr", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
    let st_rc = s_task.add_local("rc", Type::I32, false, sp());
    let b0 = s_task.add_block();
    let blp = s_task.add_block();
    let bbody = s_task.add_block();
    let binc = s_task.add_block();
    let bdone = s_task.add_block();
    s_task.block_mut(b0).push(Statement::Assign { place: Place::local(st_ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
    s_task.block_mut(b0).push(Statement::Assign { place: Place::local(st_i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(1))), span: sp() });
    s_task.block_mut(b0).set_term(Terminator::Goto(blp));
    s_task.block_mut(blp).push(Statement::Assign { place: Place::local(st_cond), rvalue: Rvalue::BinaryOp { op: BinOp::Le, lhs: Operand::copy_local(st_i), rhs: Operand::Const(ConstValue::U64(16)) }, span: sp() });
    s_task.block_mut(blp).set_term(Terminator::Branch { cond: Operand::copy_local(st_cond), then_block: bbody, else_block: bdone, span: sp() });
    s_task.block_mut(bbody).push(Statement::Assign { place: Place::local(st_rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    s_task.block_mut(bbody).push(Statement::Assign { place: Place::local(st_ref), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(st_rej) }, span: sp() });
    call_ret(&mut s_task, bbody, ch_sw, vec![Operand::copy_local(st_ch), Operand::copy_local(st_i), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(st_ref)], Some(st_rc), binc);
    s_task.block_mut(binc).push(Statement::Assign { place: Place::local(st_i), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(st_i), rhs: Operand::Const(ConstValue::U64(1)) }, span: sp() });
    s_task.block_mut(binc).set_term(Terminator::Goto(blp));
    s_task.block_mut(bdone).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let s_task_id = m.add_function(s_task);

    let mut tasks_vec = vec![r_task_id; 8];
    tasks_vec.push(s_task_id);
    tasks_vec.extend(std::iter::repeat_n(r_task_id, 8));
    let scope_rdv = add_intr(&mut m, "scope_rdv", vec![("ctx", Type::U64)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: tasks_vec, on_cancel: vec![] });

    let mut test_rdv = Function::new("test_rdv", Type::U64, sp());
    test_rdv.is_pub = true;
    let ch = test_rdv.add_local("ch", Type::U64, false, sp());
    let sum = test_rdv.add_local("sum", Type::U64, false, sp());
    let rc = test_rdv.add_local("rc", Type::I32, false, sp());
    let out = test_rdv.add_local("out", Type::U64, false, sp());
    let b0 = test_rdv.add_block();
    let b1 = test_rdv.add_block();
    let b2 = test_rdv.add_block();
    let b3 = test_rdv.add_block();
    let b4 = test_rdv.add_block();
    call_ret(&mut test_rdv, b0, ch_rdv, vec![], Some(ch), b1);
    call_ret(&mut test_rdv, b1, at_new, vec![Operand::Const(ConstValue::U64(0))], Some(sum), b2);
    test_rdv.block_mut(b2).push(Statement::WriteGlobal { global: g_ch, value: Operand::copy_local(ch), span: sp() });
    test_rdv.block_mut(b2).push(Statement::WriteGlobal { global: g_sum, value: Operand::copy_local(sum), span: sp() });
    call_ret(&mut test_rdv, b2, scope_rdv, vec![Operand::Const(ConstValue::U64(0))], Some(rc), b3);
    call_ret(&mut test_rdv, b3, at_load, vec![Operand::copy_local(sum)], Some(out), b4);
    test_rdv.block_mut(b4).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
    let test_rdv_id = m.add_function(test_rdv);

    // 2. Close + send_waiters stat + rejected item writeback (777 + 1 = 778).
    let mut cs_task = Function::new("cs_task", Type::I32, sp());
    cs_task.add_param("ctx", Type::U64, false, sp());
    let cs_ch = cs_task.add_local("ch", Type::U64, false, sp());
    let cs_sum = cs_task.add_local("sum", Type::U64, false, sp());
    let cs_rej = cs_task.add_local("rej", Type::U64, true, sp());
    let cs_ref = cs_task.add_local("rr", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
    let cs_rc = cs_task.add_local("rc", Type::I32, false, sp());
    let cs_ok = cs_task.add_local("ok", Type::Bool, false, sp());
    let b0 = cs_task.add_block();
    let b1 = cs_task.add_block();
    let bt = cs_task.add_block();
    let bdone = cs_task.add_block();
    cs_task.block_mut(b0).push(Statement::Assign { place: Place::local(cs_ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
    cs_task.block_mut(b0).push(Statement::Assign { place: Place::local(cs_sum), rvalue: Rvalue::ReadGlobal(g_sum), span: sp() });
    cs_task.block_mut(b0).push(Statement::Assign { place: Place::local(cs_rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    cs_task.block_mut(b0).push(Statement::Assign { place: Place::local(cs_ref), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(cs_rej) }, span: sp() });
    call_ret(&mut cs_task, b0, ch_sw, vec![Operand::copy_local(cs_ch), Operand::Const(ConstValue::U64(777)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(cs_ref)], Some(cs_rc), b1);
    cs_task.block_mut(b1).push(Statement::Assign { place: Place::local(cs_ok), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(cs_rc), rhs: Operand::Const(ConstValue::I32(-1)) }, span: sp() });
    cs_task.block_mut(b1).set_term(Terminator::Branch { cond: Operand::copy_local(cs_ok), then_block: bt, else_block: bdone, span: sp() });
    call_ret(&mut cs_task, bt, at_add, vec![Operand::copy_local(cs_sum), Operand::copy_local(cs_rej)], None, bdone);
    cs_task.block_mut(bdone).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let cs_task_id = m.add_function(cs_task);

    let mut closer = Function::new("closer", Type::I32, sp());
    closer.add_param("ctx", Type::U64, false, sp());
    let cl_ch = closer.add_local("ch", Type::U64, false, sp());
    let cl_sum = closer.add_local("sum", Type::U64, false, sp());
    let cl_sw = closer.add_local("sw", Type::U64, false, sp());
    let b0 = closer.add_block();
    let b1 = closer.add_block();
    let b2 = closer.add_block();
    let b3 = closer.add_block();
    closer.block_mut(b0).push(Statement::Assign { place: Place::local(cl_ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
    closer.block_mut(b0).push(Statement::Assign { place: Place::local(cl_sum), rvalue: Rvalue::ReadGlobal(g_sum), span: sp() });
    call_ret(&mut closer, b0, ch_stat, vec![Operand::copy_local(cl_ch), Operand::Const(ConstValue::U64(3))], Some(cl_sw), b1);
    call_ret(&mut closer, b1, at_add, vec![Operand::copy_local(cl_sum), Operand::copy_local(cl_sw)], None, b2);
    call_ret(&mut closer, b2, ch_close, vec![Operand::copy_local(cl_ch)], None, b3);
    closer.block_mut(b3).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let closer_id = m.add_function(closer);
    let scope_close = add_intr(&mut m, "scope_close", vec![("ctx", Type::U64)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![cs_task_id, closer_id], on_cancel: vec![] });

    let mut test_close = Function::new("test_close", Type::U64, sp());
    test_close.is_pub = true;
    let ch = test_close.add_local("ch", Type::U64, false, sp());
    let sum = test_close.add_local("sum", Type::U64, false, sp());
    let rc = test_close.add_local("rc", Type::I32, false, sp());
    let out = test_close.add_local("out", Type::U64, false, sp());
    let b0 = test_close.add_block();
    let b1 = test_close.add_block();
    let b2 = test_close.add_block();
    let b3 = test_close.add_block();
    let b4 = test_close.add_block();
    call_ret(&mut test_close, b0, ch_rdv, vec![], Some(ch), b1);
    call_ret(&mut test_close, b1, at_new, vec![Operand::Const(ConstValue::U64(0))], Some(sum), b2);
    test_close.block_mut(b2).push(Statement::WriteGlobal { global: g_ch, value: Operand::copy_local(ch), span: sp() });
    test_close.block_mut(b2).push(Statement::WriteGlobal { global: g_sum, value: Operand::copy_local(sum), span: sp() });
    call_ret(&mut test_close, b2, scope_close, vec![Operand::Const(ConstValue::U64(0))], Some(rc), b3);
    call_ret(&mut test_close, b3, at_load, vec![Operand::copy_local(sum)], Some(out), b4);
    test_close.block_mut(b4).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
    let test_close_id = m.add_function(test_close);

    // 3. Scope deadline expiry (50ns < recv_wait 100ns) -> recv_wait returns -3, scope returns 3.
    let mut dl_waiter = Function::new("dl_waiter", Type::I32, sp());
    let dw_ch = dl_waiter.add_param("ch", Type::U64, false, sp());
    let dw_slot = dl_waiter.add_local("slot", Type::U64, true, sp());
    let dw_ref = dl_waiter.add_local("ref", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
    let dw_rc = dl_waiter.add_local("rc", Type::I32, false, sp());
    let dw_ok = dl_waiter.add_local("ok", Type::Bool, false, sp());
    let b0 = dl_waiter.add_block();
    let b1 = dl_waiter.add_block();
    let bt = dl_waiter.add_block();
    let bf = dl_waiter.add_block();
    dl_waiter.block_mut(b0).push(Statement::Assign { place: Place::local(dw_slot), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    dl_waiter.block_mut(b0).push(Statement::Assign { place: Place::local(dw_ref), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(dw_slot) }, span: sp() });
    call_ret(&mut dl_waiter, b0, ch_rw, vec![Operand::copy_local(dw_ch), Operand::Const(ConstValue::U64(100)), Operand::copy_local(dw_ref)], Some(dw_rc), b1);
    dl_waiter.block_mut(b1).push(Statement::Assign { place: Place::local(dw_ok), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(dw_rc), rhs: Operand::Const(ConstValue::I32(-3)) }, span: sp() });
    dl_waiter.block_mut(b1).set_term(Terminator::Branch { cond: Operand::copy_local(dw_ok), then_block: bt, else_block: bf, span: sp() });
    dl_waiter.block_mut(bt).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    dl_waiter.block_mut(bf).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(99)), span: sp() });
    let dl_waiter_id = m.add_function(dl_waiter);

    let sc_spawn_dl = add_intr(&mut m, "sc_spawn_dl", vec![("s", Type::U64), ("ctx", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: dl_waiter_id, on_cancel: None, discard: None });
    let mut test_scope_dl = Function::new("test_scope_dl", Type::I32, sp());
    test_scope_dl.is_pub = true;
    let sc = test_scope_dl.add_local("sc", Type::U64, false, sp());
    let ch = test_scope_dl.add_local("ch", Type::U64, false, sp());
    let rc = test_scope_dl.add_local("rc", Type::I32, false, sp());
    let b0 = test_scope_dl.add_block();
    let b1 = test_scope_dl.add_block();
    let b2 = test_scope_dl.add_block();
    let b3 = test_scope_dl.add_block();
    let b4 = test_scope_dl.add_block();
    let b5 = test_scope_dl.add_block();
    call_ret(&mut test_scope_dl, b0, sc_new, vec![], Some(sc), b1);
    call_ret(&mut test_scope_dl, b1, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), b2);
    call_ret(&mut test_scope_dl, b2, sc_dl, vec![Operand::copy_local(sc), Operand::Const(ConstValue::U64(50))], None, b3);
    call_ret(&mut test_scope_dl, b3, sc_spawn_dl, vec![Operand::copy_local(sc), Operand::copy_local(ch)], None, b4);
    call_ret(&mut test_scope_dl, b4, sc_join, vec![Operand::copy_local(sc)], Some(rc), b5);
    test_scope_dl.block_mut(b5).set_term(Terminator::Return { value: Operand::copy_local(rc), span: sp() });
    let test_scope_dl_id = m.add_function(test_scope_dl);

    // 4. Virtual clock recv_wait timeout (50ns on empty channel) -> returns -2.
    let mut test_timeout = Function::new("test_timeout", Type::I32, sp());
    test_timeout.is_pub = true;
    let ch = test_timeout.add_local("ch", Type::U64, false, sp());
    let sl = test_timeout.add_local("sl", Type::U64, true, sp());
    let rf = test_timeout.add_local("rf", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
    let rc = test_timeout.add_local("rc", Type::I32, false, sp());
    let b0 = test_timeout.add_block();
    let b1 = test_timeout.add_block();
    let b2 = test_timeout.add_block();
    call_ret(&mut test_timeout, b0, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), b1);
    test_timeout.block_mut(b1).push(Statement::Assign { place: Place::local(sl), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    test_timeout.block_mut(b1).push(Statement::Assign { place: Place::local(rf), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(sl) }, span: sp() });
    call_ret(&mut test_timeout, b1, ch_rw, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(50)), Operand::copy_local(rf)], Some(rc), b2);
    test_timeout.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(rc), span: sp() });
    let test_timeout_id = m.add_function(test_timeout);

    m.entry_points.extend([test_rdv_id, test_close_id, test_scope_dl_id, test_timeout_id]);
    let out = compile_and_run_wasm(
        &m,
        &["test_rdv", "test_close", "test_scope_dl", "test_timeout"],
        "const r=e.test_rdv();const c=e.test_close();const d=e.test_scope_dl();const t=e.test_timeout();console.log(r.toString(),c.toString(),d,t);if(r!==16136n||c!==778n||d!==3||t!==-2)process.exit(1);",
        OptLevel::O2,
    );
    assert_eq!(out, "16136 778 3 -2");
}

#[test]
fn wasm32_deadlock_traps_and_lock_contention_plus_poison_and_lifo_cancel() {
    let mut m = Module::new("s04_wasm_lock_cancel");
    let g_lk = add_u64_global(&mut m, "g_lk");
    let g_ch = add_u64_global(&mut m, "g_ch");
    let g_out = add_u64_global(&mut m, "g_out");
    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_rw = add_intr(&mut m, "ch_rw", vec![("h", Type::U64), ("dl", Type::U64), ("out", Type::Ref { mutable: true, inner: Box::new(Type::U64) })], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });
    let ch_sw = add_intr(&mut m, "ch_sw", vec![("h", Type::U64), ("v", Type::U64), ("dl", Type::U64), ("rej", Type::Ref { mutable: true, inner: Box::new(Type::U64) })], Type::I32, MirIntrinsic::ChanSendWait { elem_ty: Type::U64 });
    let lk_new = add_intr(&mut m, "lk_new", vec![("init", Type::U64)], Type::U64, MirIntrinsic::LockNew { elem_ty: Type::U64 });
    let at_new = add_intr(&mut m, "at_new", vec![("v", Type::U64)], Type::U64, MirIntrinsic::AtomicU64New);
    let at_load = add_intr(&mut m, "at_load", vec![("h", Type::U64)], Type::U64, MirIntrinsic::AtomicU64Load);
    let at_store = add_intr(&mut m, "at_store", vec![("h", Type::U64), ("v", Type::U64)], Type::Unit, MirIntrinsic::AtomicU64Store);

    // Deadlock test: recv_wait(u64::MAX) on empty channel with no sender -> trap 5.
    let mut dead = Function::new("test_deadlock", Type::I32, sp());
    dead.is_pub = true;
    let dch = dead.add_local("ch", Type::U64, false, sp());
    let dsl = dead.add_local("sl", Type::U64, true, sp());
    let drf = dead.add_local("rf", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
    let drc = dead.add_local("rc", Type::I32, false, sp());
    let b0 = dead.add_block();
    let b1 = dead.add_block();
    let b2 = dead.add_block();
    call_ret(&mut dead, b0, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(dch), b1);
    dead.block_mut(b1).push(Statement::Assign { place: Place::local(dsl), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    dead.block_mut(b1).push(Statement::Assign { place: Place::local(drf), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(dsl) }, span: sp() });
    call_ret(&mut dead, b1, ch_rw, vec![Operand::copy_local(dch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(drf)], Some(drc), b2);
    dead.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(drc), span: sp() });
    let dead_id = m.add_function(dead);

    // LIFO on_cancel test: spawn 1, 2, 3 where 3 fails -> unwinds 3, 2, 1 => log = 321.
    let mut ok_t = Function::new("ok_t", Type::I32, sp());
    ok_t.add_param("ctx", Type::U64, false, sp());
    let b = ok_t.add_block();
    ok_t.block_mut(b).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let ok_t_id = m.add_function(ok_t);

    let mut fail_t = Function::new("fail_t", Type::I32, sp());
    fail_t.add_param("ctx", Type::U64, false, sp());
    let b = fail_t.add_block();
    fail_t.block_mut(b).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(7)), span: sp() });
    let fail_t_id = m.add_function(fail_t);

    let mut cancel_ids = Vec::new();
    for digit in [1u64, 2, 3] {
        let mut cf = Function::new(format!("cancel_{digit}"), Type::Unit, sp());
        let c = cf.add_param("ctx", Type::U64, false, sp());
        let cur = cf.add_local("cur", Type::U64, false, sp());
        let mul = cf.add_local("mul", Type::U64, false, sp());
        let nv = cf.add_local("nv", Type::U64, false, sp());
        let b0 = cf.add_block();
        let b1 = cf.add_block();
        let b2 = cf.add_block();
        call_ret(&mut cf, b0, at_load, vec![Operand::copy_local(c)], Some(cur), b1);
        cf.block_mut(b1).push(Statement::Assign { place: Place::local(mul), rvalue: Rvalue::BinaryOp { op: BinOp::WrapMul, lhs: Operand::copy_local(cur), rhs: Operand::Const(ConstValue::U64(10)) }, span: sp() });
        cf.block_mut(b1).push(Statement::Assign { place: Place::local(nv), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(mul), rhs: Operand::Const(ConstValue::U64(digit)) }, span: sp() });
        call_ret(&mut cf, b1, at_store, vec![Operand::copy_local(c), Operand::copy_local(nv)], None, b2);
        cf.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        cancel_ids.push(m.add_function(cf));
    }
    let scope_lifo = add_intr(&mut m, "scope_lifo", vec![("ctx", Type::U64)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![ok_t_id, ok_t_id, fail_t_id], on_cancel: cancel_ids });

    let mut test_lifo = Function::new("test_lifo", Type::U64, sp());
    test_lifo.is_pub = true;
    let lg = test_lifo.add_local("lg", Type::U64, false, sp());
    let rc = test_lifo.add_local("rc", Type::I32, false, sp());
    let out = test_lifo.add_local("out", Type::U64, false, sp());
    let b0 = test_lifo.add_block();
    let b1 = test_lifo.add_block();
    let b2 = test_lifo.add_block();
    let b3 = test_lifo.add_block();
    call_ret(&mut test_lifo, b0, at_new, vec![Operand::Const(ConstValue::U64(0))], Some(lg), b1);
    call_ret(&mut test_lifo, b1, scope_lifo, vec![Operand::copy_local(lg)], Some(rc), b2);
    call_ret(&mut test_lifo, b2, at_load, vec![Operand::copy_local(lg)], Some(out), b3);
    test_lifo.block_mut(b3).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
    let test_lifo_id = m.add_function(test_lifo);

    // Contended LockWith across parked ChanRecvWait + trap poisoning.
    let mut cb_wait = Function::new("cb_wait", Type::U64, sp());
    let cbp = cb_wait.add_param("pay", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, true, sp());
    let cbc = cb_wait.add_param("ch", Type::U64, false, sp());
    let cbs = cb_wait.add_local("sl", Type::U64, true, sp());
    let cbr = cb_wait.add_local("rf", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
    let cbold = cb_wait.add_local("old", Type::U64, false, sp());
    let cbnew = cb_wait.add_local("new", Type::U64, false, sp());
    let b0 = cb_wait.add_block();
    let b1 = cb_wait.add_block();
    cb_wait.block_mut(b0).push(Statement::Assign { place: Place::local(cbs), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    cb_wait.block_mut(b0).push(Statement::Assign { place: Place::local(cbr), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(cbs) }, span: sp() });
    call_ret(&mut cb_wait, b0, ch_rw, vec![Operand::copy_local(cbc), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(cbr)], None, b1);
    cb_wait.block_mut(b1).push(Statement::Assign { place: Place::local(cbold), rvalue: Rvalue::Use(Operand::Copy(Place::local(cbp).deref())), span: sp() });
    cb_wait.block_mut(b1).push(Statement::Assign { place: Place::local(cbnew), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(cbold), rhs: Operand::copy_local(cbs) }, span: sp() });
    cb_wait.block_mut(b1).push(Statement::Assign { place: Place::local(cbp).deref(), rvalue: Rvalue::Use(Operand::copy_local(cbnew)), span: sp() });
    cb_wait.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(cbnew), span: sp() });
    let cb_wait_id = m.add_function(cb_wait);

    let lk_with = add_intr(&mut m, "lk_with", vec![("lk", Type::U64), ("ch", Type::U64)], Type::U64, MirIntrinsic::LockWith { elem_ty: Type::U64, callback: cb_wait_id });

    let mut cb_trap = Function::new("cb_trap", Type::U64, sp());
    cb_trap.add_param("pay", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, true, sp());
    cb_trap.add_param("ch", Type::U64, false, sp());
    let b = cb_trap.add_block();
    cb_trap.block_mut(b).set_term(Terminator::Trap { code: TrapCode::Panic, span: sp() });
    let cb_trap_id = m.add_function(cb_trap);
    let lk_with_trap = add_intr(&mut m, "lk_with_trap", vec![("lk", Type::U64), ("ch", Type::U64)], Type::U64, MirIntrinsic::LockWith { elem_ty: Type::U64, callback: cb_trap_id });

    let mut lk_holder = Function::new("lk_holder", Type::I32, sp());
    lk_holder.add_param("ctx", Type::U64, false, sp());
    let lh_lk = lk_holder.add_local("lk", Type::U64, false, sp());
    let lh_ch = lk_holder.add_local("ch", Type::U64, false, sp());
    let lh_out = lk_holder.add_local("out", Type::U64, false, sp());
    let lh_v = lk_holder.add_local("v", Type::U64, false, sp());
    let b0 = lk_holder.add_block();
    let b1 = lk_holder.add_block();
    let b2 = lk_holder.add_block();
    lk_holder.block_mut(b0).push(Statement::Assign { place: Place::local(lh_lk), rvalue: Rvalue::ReadGlobal(g_lk), span: sp() });
    lk_holder.block_mut(b0).push(Statement::Assign { place: Place::local(lh_ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
    lk_holder.block_mut(b0).push(Statement::Assign { place: Place::local(lh_out), rvalue: Rvalue::ReadGlobal(g_out), span: sp() });
    call_ret(&mut lk_holder, b0, lk_with, vec![Operand::copy_local(lh_lk), Operand::copy_local(lh_ch)], Some(lh_v), b1);
    call_ret(&mut lk_holder, b1, at_store, vec![Operand::copy_local(lh_out), Operand::copy_local(lh_v)], None, b2);
    lk_holder.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let lk_holder_id = m.add_function(lk_holder);

    let mut lk_waker = Function::new("lk_waker", Type::I32, sp());
    lk_waker.add_param("ctx", Type::U64, false, sp());
    let lw_ch = lk_waker.add_local("ch", Type::U64, false, sp());
    let lw_rej = lk_waker.add_local("rej", Type::U64, true, sp());
    let lw_rr = lk_waker.add_local("rr", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
    let b0 = lk_waker.add_block();
    let b1 = lk_waker.add_block();
    lk_waker.block_mut(b0).push(Statement::Assign { place: Place::local(lw_ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
    lk_waker.block_mut(b0).push(Statement::Assign { place: Place::local(lw_rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    lk_waker.block_mut(b0).push(Statement::Assign { place: Place::local(lw_rr), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(lw_rej) }, span: sp() });
    call_ret(&mut lk_waker, b0, ch_sw, vec![Operand::copy_local(lw_ch), Operand::Const(ConstValue::U64(10)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(lw_rr)], None, b1);
    lk_waker.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let lk_waker_id = m.add_function(lk_waker);
    let scope_lk = add_intr(&mut m, "scope_lk", vec![("ctx", Type::U64)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![lk_holder_id, lk_holder_id, lk_waker_id, lk_waker_id], on_cancel: vec![] });

    let mut test_lock = Function::new("test_lock", Type::U64, sp());
    test_lock.is_pub = true;
    let lk = test_lock.add_local("lk", Type::U64, false, sp());
    let ch = test_lock.add_local("ch", Type::U64, false, sp());
    let out_a = test_lock.add_local("oa", Type::U64, false, sp());
    let val = test_lock.add_local("v", Type::U64, false, sp());
    let b0 = test_lock.add_block();
    let b1 = test_lock.add_block();
    let b2 = test_lock.add_block();
    let b3 = test_lock.add_block();
    let b4 = test_lock.add_block();
    let b5 = test_lock.add_block();
    call_ret(&mut test_lock, b0, lk_new, vec![Operand::Const(ConstValue::U64(1))], Some(lk), b1);
    call_ret(&mut test_lock, b1, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), b2);
    call_ret(&mut test_lock, b2, at_new, vec![Operand::Const(ConstValue::U64(0))], Some(out_a), b3);
    test_lock.block_mut(b3).push(Statement::WriteGlobal { global: g_lk, value: Operand::copy_local(lk), span: sp() });
    test_lock.block_mut(b3).push(Statement::WriteGlobal { global: g_ch, value: Operand::copy_local(ch), span: sp() });
    test_lock.block_mut(b3).push(Statement::WriteGlobal { global: g_out, value: Operand::copy_local(out_a), span: sp() });
    call_ret(&mut test_lock, b3, scope_lk, vec![Operand::Const(ConstValue::U64(0))], None, b4);
    call_ret(&mut test_lock, b4, at_load, vec![Operand::copy_local(out_a)], Some(val), b5);
    test_lock.block_mut(b5).set_term(Terminator::Return { value: Operand::copy_local(val), span: sp() });
    let test_lock_id = m.add_function(test_lock);

    let mut trap_holder = Function::new("trap_holder", Type::I32, sp());
    let th_lk = trap_holder.add_param("lk", Type::U64, false, sp());
    let b0 = trap_holder.add_block();
    let b1 = trap_holder.add_block();
    call_ret(&mut trap_holder, b0, lk_with_trap, vec![Operand::copy_local(th_lk), Operand::Const(ConstValue::U64(0))], None, b1);
    trap_holder.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let trap_holder_id = m.add_function(trap_holder);
    let scope_poison = add_intr(&mut m, "scope_poison", vec![("lk", Type::U64)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![trap_holder_id], on_cancel: vec![] });

    // Second test: verify a poisoned lock traps `5` on a subsequent LockWith.
    let mut poison_again = Function::new("poison_again", Type::I32, sp());
    let pa_lk = poison_again.add_param("lk", Type::U64, false, sp());
    let b0 = poison_again.add_block();
    let b1 = poison_again.add_block();
    call_ret(&mut poison_again, b0, lk_with_trap, vec![Operand::copy_local(pa_lk), Operand::Const(ConstValue::U64(0))], None, b1);
    poison_again.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let pa_id = m.add_function(poison_again);
    let scope_poison2 = add_intr(&mut m, "scope_poison2", vec![("lk", Type::U64)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![trap_holder_id, pa_id], on_cancel: vec![] });

    let mut test_poison = Function::new("test_poison", Type::I32, sp());
    test_poison.is_pub = true;
    let plk = test_poison.add_local("lk", Type::U64, false, sp());
    let prc = test_poison.add_local("rc", Type::I32, false, sp());
    let b0 = test_poison.add_block();
    let b1 = test_poison.add_block();
    let b2 = test_poison.add_block();
    call_ret(&mut test_poison, b0, lk_new, vec![Operand::Const(ConstValue::U64(0))], Some(plk), b1);
    call_ret(&mut test_poison, b1, scope_poison2, vec![Operand::copy_local(plk)], Some(prc), b2);
    test_poison.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(prc), span: sp() });
    let test_poison_id = m.add_function(test_poison);
    let _ = scope_poison;

    m.entry_points.extend([dead_id, test_lifo_id, test_lock_id, test_poison_id]);
    let out = compile_and_run_wasm(
        &m,
        &["test_deadlock", "test_lifo", "test_lock", "test_poison"],
        "const l=e.test_lifo();const k=e.test_lock();const p=e.test_poison();console.log(l.toString(),k.toString(),p);if(l!==321n||k!==21n||p!==5)process.exit(2);WebAssembly.instantiate(buf,{}).then(({instance:i2})=>{let trapped=false;try{i2.exports.test_deadlock();}catch(_){trapped=true;}if(!trapped)process.exit(1);});",
        OptLevel::O2,
    );
    assert_eq!(out, "321 21 5");
}

#[test]
fn wasm32_100k_parked_tasks_under_1070_bytes_each() {
    let mut m = Module::new("s04_wasm_scale");
    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_rw = add_intr(&mut m, "ch_rw", vec![("h", Type::U64), ("dl", Type::U64), ("out", Type::Ref { mutable: true, inner: Box::new(Type::U64) })], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });
    let ch_close = add_intr(&mut m, "ch_close", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanClose);
    let sc_new = add_intr(&mut m, "sc_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let sc_join = add_intr(&mut m, "sc_join", vec![("s", Type::U64)], Type::I32, MirIntrinsic::TaskScopeJoin);

    let mut parker = Function::new("parker", Type::I32, sp());
    let p_ch = parker.add_param("ch", Type::U64, false, sp());
    let p_slot = parker.add_local("sl", Type::U64, true, sp());
    let p_ref = parker.add_local("rf", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
    let b0 = parker.add_block();
    let b1 = parker.add_block();
    parker.block_mut(b0).push(Statement::Assign { place: Place::local(p_slot), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    parker.block_mut(b0).push(Statement::Assign { place: Place::local(p_ref), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(p_slot) }, span: sp() });
    call_ret(&mut parker, b0, ch_rw, vec![Operand::copy_local(p_ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(p_ref)], None, b1);
    parker.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let parker_id = m.add_function(parker);
    let sc_spawn = add_intr(&mut m, "sc_spawn", vec![("s", Type::U64), ("ctx", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: parker_id, on_cancel: None, discard: None });

    let mut closer = Function::new("closer_task", Type::I32, sp());
    let c_ch = closer.add_param("ch", Type::U64, false, sp());
    let b0 = closer.add_block();
    let b1 = closer.add_block();
    call_ret(&mut closer, b0, ch_close, vec![Operand::copy_local(c_ch)], None, b1);
    closer.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let closer_id = m.add_function(closer);
    let sc_spawn_close = add_intr(&mut m, "sc_spawn_close", vec![("s", Type::U64), ("ctx", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: closer_id, on_cancel: None, discard: None });

    let mut run_scale = Function::new("run_scale", Type::I32, sp());
    run_scale.is_pub = true;
    let n = run_scale.add_param("n", Type::U64, false, sp());
    let sc = run_scale.add_local("sc", Type::U64, false, sp());
    let ch = run_scale.add_local("ch", Type::U64, false, sp());
    let i = run_scale.add_local("i", Type::U64, true, sp());
    let cond = run_scale.add_local("cond", Type::Bool, false, sp());
    let rc = run_scale.add_local("rc", Type::I32, false, sp());
    let b0 = run_scale.add_block();
    let b1 = run_scale.add_block();
    let b2 = run_scale.add_block();
    let blp = run_scale.add_block();
    let bsp = run_scale.add_block();
    let binc = run_scale.add_block();
    let bcl = run_scale.add_block();
    let bjn = run_scale.add_block();
    let bdone = run_scale.add_block();
    call_ret(&mut run_scale, b0, sc_new, vec![], Some(sc), b1);
    call_ret(&mut run_scale, b1, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), b2);
    run_scale.block_mut(b2).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    run_scale.block_mut(b2).set_term(Terminator::Goto(blp));
    run_scale.block_mut(blp).push(Statement::Assign { place: Place::local(cond), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(n) }, span: sp() });
    run_scale.block_mut(blp).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: bsp, else_block: bcl, span: sp() });
    call_ret(&mut run_scale, bsp, sc_spawn, vec![Operand::copy_local(sc), Operand::copy_local(ch)], None, binc);
    run_scale.block_mut(binc).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(1)) }, span: sp() });
    run_scale.block_mut(binc).set_term(Terminator::Goto(blp));
    call_ret(&mut run_scale, bcl, sc_spawn_close, vec![Operand::copy_local(sc), Operand::copy_local(ch)], None, bjn);
    call_ret(&mut run_scale, bjn, sc_join, vec![Operand::copy_local(sc)], Some(rc), bdone);
    run_scale.block_mut(bdone).set_term(Terminator::Return { value: Operand::copy_local(rc), span: sp() });
    let run_scale_id = m.add_function(run_scale);
    m.entry_points.push(run_scale_id);

    let out = compile_and_run_wasm(
        &m,
        &["run_scale"],
        "const m0=e.memory.buffer.byteLength;const t0=Date.now();const rc=e.run_scale(100000n);const ms=Date.now()-t0;const m1=e.memory.buffer.byteLength;const bpt=(m1-m0)/100000;const t2=Date.now();const rc2=e.run_scale(1000000n);const ms2=Date.now()-t2;const m2=e.memory.buffer.byteLength;const bpt2=(m2-m0)/1000000;console.log('100k',rc,m1-m0,bpt.toFixed(2),ms,'1M',rc2,m2-m0,bpt2.toFixed(2),ms2);if(rc!==0||bpt>=1070||rc2!==0||bpt2>=1070)process.exit(1);",
        OptLevel::O2,
    );
    eprintln!("S04 wasm32 scale: {out}");
}

#[test]
fn poisoned_lock_parked_waiters_never_enter_critical_section() {
    let mut m = Module::new("s04_wasm_poison_parked");
    let g_lk = add_u64_global(&mut m, "g_lk");
    let g_ch = add_u64_global(&mut m, "g_ch");
    let g_entered = add_u64_global(&mut m, "g_entered");

    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_rw = add_intr(&mut m, "ch_rw", vec![("h", Type::U64), ("dl", Type::U64), ("out", Type::Ref { mutable: true, inner: Box::new(Type::U64) })], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });
    let ch_sw = add_intr(&mut m, "ch_sw", vec![("h", Type::U64), ("v", Type::U64), ("dl", Type::U64), ("rej", Type::Ref { mutable: true, inner: Box::new(Type::U64) })], Type::I32, MirIntrinsic::ChanSendWait { elem_ty: Type::U64 });
    let lk_new = add_intr(&mut m, "lk_new", vec![("init", Type::U64)], Type::U64, MirIntrinsic::LockNew { elem_ty: Type::U64 });
    let lk_acq = add_intr(&mut m, "lk_acq", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::LockAcquire);
    let lk_rel = add_intr(&mut m, "lk_rel", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::LockRelease);
    let at_new = add_intr(&mut m, "at_new", vec![("v", Type::U64)], Type::U64, MirIntrinsic::AtomicU64New);
    let at_load = add_intr(&mut m, "at_load", vec![("h", Type::U64)], Type::U64, MirIntrinsic::AtomicU64Load);
    let at_store = add_intr(&mut m, "at_store", vec![("h", Type::U64), ("v", Type::U64)], Type::Unit, MirIntrinsic::AtomicU64Store);

    let mut cb_hold_trap = Function::new("cb_hold_trap", Type::U64, sp());
    cb_hold_trap.add_param("pay", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, true, sp());
    let ht_ch = cb_hold_trap.add_param("ch", Type::U64, false, sp());
    let ht_sl = cb_hold_trap.add_local("sl", Type::U64, true, sp());
    let ht_rf = cb_hold_trap.add_local("rf", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
    let b0 = cb_hold_trap.add_block();
    let b1 = cb_hold_trap.add_block();
    cb_hold_trap.block_mut(b0).push(Statement::Assign { place: Place::local(ht_sl), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    cb_hold_trap.block_mut(b0).push(Statement::Assign { place: Place::local(ht_rf), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(ht_sl) }, span: sp() });
    call_ret(&mut cb_hold_trap, b0, ch_rw, vec![Operand::copy_local(ht_ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(ht_rf)], None, b1);
    cb_hold_trap.block_mut(b1).set_term(Terminator::Trap { code: TrapCode::Panic, span: sp() });
    let cb_hold_trap_id = m.add_function(cb_hold_trap);
    let lk_with_hold_trap = add_intr(&mut m, "lk_with_hold_trap", vec![("lk", Type::U64), ("ch", Type::U64)], Type::U64, MirIntrinsic::LockWith { elem_ty: Type::U64, callback: cb_hold_trap_id });

    let mut cb_mark = Function::new("cb_mark", Type::U64, sp());
    cb_mark.add_param("pay", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, true, sp());
    cb_mark.add_param("ctx", Type::U64, false, sp());
    let cm_h = cb_mark.add_local("h", Type::U64, false, sp());
    let cm_v = cb_mark.add_local("v", Type::U64, false, sp());
    let cm_n = cb_mark.add_local("n", Type::U64, false, sp());
    let b0 = cb_mark.add_block();
    let b1 = cb_mark.add_block();
    let b2 = cb_mark.add_block();
    cb_mark.block_mut(b0).push(Statement::Assign { place: Place::local(cm_h), rvalue: Rvalue::ReadGlobal(g_entered), span: sp() });
    call_ret(&mut cb_mark, b0, at_load, vec![Operand::copy_local(cm_h)], Some(cm_v), b1);
    cb_mark.block_mut(b1).push(Statement::Assign { place: Place::local(cm_n), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(cm_v), rhs: Operand::Const(ConstValue::U64(1)) }, span: sp() });
    call_ret(&mut cb_mark, b1, at_store, vec![Operand::copy_local(cm_h), Operand::copy_local(cm_n)], None, b2);
    cb_mark.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(cm_n), span: sp() });
    let cb_mark_id = m.add_function(cb_mark);
    let lk_with_mark = add_intr(&mut m, "lk_with_mark", vec![("lk", Type::U64), ("ctx", Type::U64)], Type::U64, MirIntrinsic::LockWith { elem_ty: Type::U64, callback: cb_mark_id });

    let mut holder = Function::new("holder", Type::I32, sp());
    holder.add_param("ctx", Type::U64, false, sp());
    let h_lk = holder.add_local("lk", Type::U64, false, sp());
    let h_ch = holder.add_local("ch", Type::U64, false, sp());
    let b0 = holder.add_block();
    let b1 = holder.add_block();
    holder.block_mut(b0).push(Statement::Assign { place: Place::local(h_lk), rvalue: Rvalue::ReadGlobal(g_lk), span: sp() });
    holder.block_mut(b0).push(Statement::Assign { place: Place::local(h_ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
    call_ret(&mut holder, b0, lk_with_hold_trap, vec![Operand::copy_local(h_lk), Operand::copy_local(h_ch)], None, b1);
    holder.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let holder_id = m.add_function(holder);

    let mut waiter_with = Function::new("waiter_with", Type::I32, sp());
    waiter_with.add_param("ctx", Type::U64, false, sp());
    let ww_lk = waiter_with.add_local("lk", Type::U64, false, sp());
    let b0 = waiter_with.add_block();
    let b1 = waiter_with.add_block();
    waiter_with.block_mut(b0).push(Statement::Assign { place: Place::local(ww_lk), rvalue: Rvalue::ReadGlobal(g_lk), span: sp() });
    call_ret(&mut waiter_with, b0, lk_with_mark, vec![Operand::copy_local(ww_lk), Operand::Const(ConstValue::U64(0))], None, b1);
    waiter_with.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let waiter_with_id = m.add_function(waiter_with);

    let mut waiter_acq = Function::new("waiter_acq", Type::I32, sp());
    waiter_acq.add_param("ctx", Type::U64, false, sp());
    let wa_lk = waiter_acq.add_local("lk", Type::U64, false, sp());
    let wa_h = waiter_acq.add_local("h", Type::U64, false, sp());
    let wa_v = waiter_acq.add_local("v", Type::U64, false, sp());
    let wa_n = waiter_acq.add_local("n", Type::U64, false, sp());
    let b0 = waiter_acq.add_block();
    let b1 = waiter_acq.add_block();
    let b2 = waiter_acq.add_block();
    let b3 = waiter_acq.add_block();
    let b4 = waiter_acq.add_block();
    waiter_acq.block_mut(b0).push(Statement::Assign { place: Place::local(wa_lk), rvalue: Rvalue::ReadGlobal(g_lk), span: sp() });
    waiter_acq.block_mut(b0).push(Statement::Assign { place: Place::local(wa_h), rvalue: Rvalue::ReadGlobal(g_entered), span: sp() });
    call_ret(&mut waiter_acq, b0, lk_acq, vec![Operand::copy_local(wa_lk)], None, b1);
    call_ret(&mut waiter_acq, b1, at_load, vec![Operand::copy_local(wa_h)], Some(wa_v), b2);
    waiter_acq.block_mut(b2).push(Statement::Assign { place: Place::local(wa_n), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(wa_v), rhs: Operand::Const(ConstValue::U64(1)) }, span: sp() });
    call_ret(&mut waiter_acq, b2, at_store, vec![Operand::copy_local(wa_h), Operand::copy_local(wa_n)], None, b3);
    call_ret(&mut waiter_acq, b3, lk_rel, vec![Operand::copy_local(wa_lk)], None, b4);
    waiter_acq.block_mut(b4).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let waiter_acq_id = m.add_function(waiter_acq);

    let mut trigger = Function::new("trigger", Type::I32, sp());
    trigger.add_param("ctx", Type::U64, false, sp());
    let tr_ch = trigger.add_local("ch", Type::U64, false, sp());
    let tr_rej = trigger.add_local("rej", Type::U64, true, sp());
    let tr_rr = trigger.add_local("rr", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
    let b0 = trigger.add_block();
    let b1 = trigger.add_block();
    trigger.block_mut(b0).push(Statement::Assign { place: Place::local(tr_ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
    trigger.block_mut(b0).push(Statement::Assign { place: Place::local(tr_rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    trigger.block_mut(b0).push(Statement::Assign { place: Place::local(tr_rr), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tr_rej) }, span: sp() });
    call_ret(&mut trigger, b0, ch_sw, vec![Operand::copy_local(tr_ch), Operand::Const(ConstValue::U64(1)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(tr_rr)], None, b1);
    trigger.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let trigger_id = m.add_function(trigger);

    let scope_pp = add_intr(&mut m, "scope_pp", vec![("ctx", Type::U64)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![holder_id, waiter_with_id, waiter_acq_id, trigger_id], on_cancel: vec![] });

    let mut test_fn = Function::new("test_poison_parked", Type::I32, sp());
    test_fn.is_pub = true;
    let lk = test_fn.add_local("lk", Type::U64, false, sp());
    let ch = test_fn.add_local("ch", Type::U64, false, sp());
    let en = test_fn.add_local("en", Type::U64, false, sp());
    let rc = test_fn.add_local("rc", Type::I32, false, sp());
    let ev = test_fn.add_local("ev", Type::U64, false, sp());
    let bad = test_fn.add_local("bad", Type::Bool, false, sp());
    let b0 = test_fn.add_block();
    let b1 = test_fn.add_block();
    let b2 = test_fn.add_block();
    let b3 = test_fn.add_block();
    let b4 = test_fn.add_block();
    let b_bad = test_fn.add_block();
    let b_ok = test_fn.add_block();
    call_ret(&mut test_fn, b0, lk_new, vec![Operand::Const(ConstValue::U64(0))], Some(lk), b1);
    call_ret(&mut test_fn, b1, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), b2);
    call_ret(&mut test_fn, b2, at_new, vec![Operand::Const(ConstValue::U64(0))], Some(en), b3);
    test_fn.block_mut(b3).push(Statement::WriteGlobal { global: g_lk, value: Operand::copy_local(lk), span: sp() });
    test_fn.block_mut(b3).push(Statement::WriteGlobal { global: g_ch, value: Operand::copy_local(ch), span: sp() });
    test_fn.block_mut(b3).push(Statement::WriteGlobal { global: g_entered, value: Operand::copy_local(en), span: sp() });
    call_ret(&mut test_fn, b3, scope_pp, vec![Operand::Const(ConstValue::U64(0))], Some(rc), b4);
    call_ret(&mut test_fn, b4, at_load, vec![Operand::copy_local(en)], Some(ev), b_ok);
    let b_ret = test_fn.add_block();
    test_fn.block_mut(b_ok).push(Statement::Assign { place: Place::local(bad), rvalue: Rvalue::BinaryOp { op: BinOp::Ne, lhs: Operand::copy_local(ev), rhs: Operand::Const(ConstValue::U64(0)) }, span: sp() });
    test_fn.block_mut(b_ok).set_term(Terminator::Branch { cond: Operand::copy_local(bad), then_block: b_bad, else_block: b_ret, span: sp() });
    test_fn.block_mut(b_bad).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(999)), span: sp() });
    test_fn.block_mut(b_ret).set_term(Terminator::Return { value: Operand::copy_local(rc), span: sp() });
    let test_id = m.add_function(test_fn);
    m.entry_points.push(test_id);

    let out = compile_and_run_wasm(
        &m,
        &["test_poison_parked"],
        "const r=e.test_poison_parked();console.log(r);if(r!==5)process.exit(1);",
        OptLevel::O2,
    );
    assert_eq!(out, "5");
}

#[test]
fn non_plain_dst_dead_after_suspend_spills_at_o0_and_o2() {
    let mut m = Module::new("s04_wasm_dst_spill");
    let g_ch = add_u64_global(&mut m, "g_ch");
    let g_out = add_u64_global(&mut m, "g_out");
    let g_seed = add_u64_global(&mut m, "g_seed");

    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_rw = add_intr(&mut m, "ch_rw", vec![("h", Type::U64), ("dl", Type::U64), ("out", Type::Ref { mutable: true, inner: Box::new(Type::U64) })], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });
    let ch_sw = add_intr(&mut m, "ch_sw", vec![("h", Type::U64), ("v", Type::U64), ("dl", Type::U64), ("rej", Type::Ref { mutable: true, inner: Box::new(Type::U64) })], Type::I32, MirIntrinsic::ChanSendWait { elem_ty: Type::U64 });
    let at_new = add_intr(&mut m, "at_new", vec![("v", Type::U64)], Type::U64, MirIntrinsic::AtomicU64New);
    let at_load = add_intr(&mut m, "at_load", vec![("h", Type::U64)], Type::U64, MirIntrinsic::AtomicU64Load);
    let at_store = add_intr(&mut m, "at_store", vec![("h", Type::U64), ("v", Type::U64)], Type::Unit, MirIntrinsic::AtomicU64Store);

    let mut sub = Function::new("sub_coro", Type::U64, sp());
    let s_ch = sub.add_param("ch", Type::U64, false, sp());
    let s_val = sub.add_param("val", Type::U64, false, sp());
    let s_sl = sub.add_local("sl", Type::U64, true, sp());
    let s_rf = sub.add_local("rf", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
    let b0 = sub.add_block();
    let b1 = sub.add_block();
    sub.block_mut(b0).push(Statement::Assign { place: Place::local(s_sl), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    sub.block_mut(b0).push(Statement::Assign { place: Place::local(s_rf), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(s_sl) }, span: sp() });
    call_ret(&mut sub, b0, ch_rw, vec![Operand::copy_local(s_ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(s_rf)], None, b1);
    sub.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(s_val), span: sp() });
    let sub_id = m.add_function(sub);

    let mut writer = Function::new("writer", Type::I32, sp());
    writer.add_param("ctx", Type::U64, false, sp());
    let w_ch = writer.add_local("ch", Type::U64, false, sp());
    let w_out = writer.add_local("out", Type::U64, false, sp());
    let w_seed = writer.add_local("seed", Type::U64, false, sp());
    let w_dead_idx = writer.add_local("dead_idx", Type::U64, false, sp());
    let w_arr = writer.add_local("arr", Type::Array(Box::new(Type::U64), 4), true, sp());
    let w_read_idx = writer.add_local("read_idx", Type::U64, false, sp());
    let w_res = writer.add_local("res", Type::U64, false, sp());
    let b0 = writer.add_block();
    let b1 = writer.add_block();
    let b2 = writer.add_block();
    writer.block_mut(b0).push(Statement::Assign { place: Place::local(w_ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
    writer.block_mut(b0).push(Statement::Assign { place: Place::local(w_out), rvalue: Rvalue::ReadGlobal(g_out), span: sp() });
    writer.block_mut(b0).push(Statement::Assign { place: Place::local(w_seed), rvalue: Rvalue::ReadGlobal(g_seed), span: sp() });
    writer.block_mut(b0).push(Statement::Assign { place: Place::local(w_dead_idx), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(w_seed), rhs: Operand::Const(ConstValue::U64(1)) }, span: sp() });
    writer.block_mut(b0).push(Statement::Assign {
        place: Place::local(w_arr),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::U64),
            operands: vec![Operand::Const(ConstValue::U64(0)); 4],
        },
        span: sp(),
    });
    writer.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(sub_id),
        args: vec![Operand::copy_local(w_ch), Operand::Const(ConstValue::U64(117910))],
        dst: Some(Place { local: w_arr, projections: vec![Projection::Index(w_dead_idx)] }),
        next: b1,
        span: sp(),
    });
    writer.block_mut(b1).push(Statement::Assign { place: Place::local(w_read_idx), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(2))), span: sp() });
    writer.block_mut(b1).push(Statement::Assign {
        place: Place::local(w_res),
        rvalue: Rvalue::Use(Operand::Copy(Place { local: w_arr, projections: vec![Projection::Index(w_read_idx)] })),
        span: sp(),
    });
    call_ret(&mut writer, b1, at_store, vec![Operand::copy_local(w_out), Operand::copy_local(w_res)], None, b2);
    writer.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let writer_id = m.add_function(writer);

    let mut sender = Function::new("sender", Type::I32, sp());
    sender.add_param("ctx", Type::U64, false, sp());
    let sn_ch = sender.add_local("ch", Type::U64, false, sp());
    let sn_rej = sender.add_local("rej", Type::U64, true, sp());
    let sn_rr = sender.add_local("rr", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
    let b0 = sender.add_block();
    let b1 = sender.add_block();
    sender.block_mut(b0).push(Statement::Assign { place: Place::local(sn_ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
    sender.block_mut(b0).push(Statement::Assign { place: Place::local(sn_rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    sender.block_mut(b0).push(Statement::Assign { place: Place::local(sn_rr), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(sn_rej) }, span: sp() });
    call_ret(&mut sender, b0, ch_sw, vec![Operand::copy_local(sn_ch), Operand::Const(ConstValue::U64(9)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(sn_rr)], None, b1);
    sender.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let sender_id = m.add_function(sender);

    let scope_ds = add_intr(&mut m, "scope_ds", vec![("ctx", Type::U64)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![writer_id, sender_id], on_cancel: vec![] });

    let mut test_fn = Function::new("test_dst_spill", Type::U64, sp());
    test_fn.is_pub = true;
    let ch = test_fn.add_local("ch", Type::U64, false, sp());
    let out_h = test_fn.add_local("out_h", Type::U64, false, sp());
    let val = test_fn.add_local("val", Type::U64, false, sp());
    let b0 = test_fn.add_block();
    let b1 = test_fn.add_block();
    let b2 = test_fn.add_block();
    let b3 = test_fn.add_block();
    let b4 = test_fn.add_block();
    call_ret(&mut test_fn, b0, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), b1);
    call_ret(&mut test_fn, b1, at_new, vec![Operand::Const(ConstValue::U64(0))], Some(out_h), b2);
    test_fn.block_mut(b2).push(Statement::WriteGlobal { global: g_ch, value: Operand::copy_local(ch), span: sp() });
    test_fn.block_mut(b2).push(Statement::WriteGlobal { global: g_out, value: Operand::copy_local(out_h), span: sp() });
    test_fn.block_mut(b2).push(Statement::WriteGlobal { global: g_seed, value: Operand::Const(ConstValue::U64(1)), span: sp() });
    call_ret(&mut test_fn, b2, scope_ds, vec![Operand::Const(ConstValue::U64(0))], None, b3);
    call_ret(&mut test_fn, b3, at_load, vec![Operand::copy_local(out_h)], Some(val), b4);
    test_fn.block_mut(b4).set_term(Terminator::Return { value: Operand::copy_local(val), span: sp() });
    let test_id = m.add_function(test_fn);
    m.entry_points.push(test_id);

    for opt in [OptLevel::O0, OptLevel::O2] {
        let out = compile_and_run_wasm(
            &m,
            &["test_dst_spill"],
            "const v=e.test_dst_spill();console.log(v.toString());if(v!==117910n)process.exit(1);",
            opt,
        );
        assert_eq!(out, "117910", "failed at {opt:?}");
    }
}

#[test]
fn cancelled_scope_set_deadline_then_advance_clock_terminates() {
    let mut m = Module::new("s04_wasm_cancelled_dl");
    let sc_new = add_intr(&mut m, "sc_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let sc_cancel = add_intr(&mut m, "sc_cancel", vec![("s", Type::U64)], Type::Unit, MirIntrinsic::TaskScopeCancel);
    let sc_dl = add_intr(&mut m, "sc_dl", vec![("s", Type::U64), ("dl", Type::U64)], Type::Unit, MirIntrinsic::TaskScopeSetDeadline);
    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_rw = add_intr(&mut m, "ch_rw", vec![("h", Type::U64), ("dl", Type::U64), ("out", Type::Ref { mutable: true, inner: Box::new(Type::U64) })], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });

    let mut test_fn = Function::new("test_cancelled_dl", Type::I32, sp());
    test_fn.is_pub = true;
    let s = test_fn.add_local("s", Type::U64, false, sp());
    let ch = test_fn.add_local("ch", Type::U64, false, sp());
    let sl = test_fn.add_local("sl", Type::U64, true, sp());
    let rf = test_fn.add_local("rf", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
    let rc = test_fn.add_local("rc", Type::I32, false, sp());
    let b0 = test_fn.add_block();
    let b1 = test_fn.add_block();
    let b2 = test_fn.add_block();
    let b3 = test_fn.add_block();
    let b4 = test_fn.add_block();
    let b5 = test_fn.add_block();
    call_ret(&mut test_fn, b0, sc_new, vec![], Some(s), b1);
    call_ret(&mut test_fn, b1, sc_cancel, vec![Operand::copy_local(s)], None, b2);
    call_ret(&mut test_fn, b2, sc_dl, vec![Operand::copy_local(s), Operand::Const(ConstValue::U64(1000))], None, b3);
    call_ret(&mut test_fn, b3, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), b4);
    test_fn.block_mut(b4).push(Statement::Assign { place: Place::local(sl), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    test_fn.block_mut(b4).push(Statement::Assign { place: Place::local(rf), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(sl) }, span: sp() });
    call_ret(&mut test_fn, b4, ch_rw, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(5000)), Operand::copy_local(rf)], Some(rc), b5);
    test_fn.block_mut(b5).set_term(Terminator::Return { value: Operand::copy_local(rc), span: sp() });
    let test_id = m.add_function(test_fn);

    let mut dup_fn = Function::new("test_cancelled_dup_dl", Type::I32, sp());
    dup_fn.is_pub = true;
    let ds = dup_fn.add_local("s", Type::U64, false, sp());
    let db0 = dup_fn.add_block();
    let db1 = dup_fn.add_block();
    let db2 = dup_fn.add_block();
    let db3 = dup_fn.add_block();
    call_ret(&mut dup_fn, db0, sc_new, vec![], Some(ds), db1);
    call_ret(&mut dup_fn, db1, sc_cancel, vec![Operand::copy_local(ds)], None, db2);
    call_ret(&mut dup_fn, db2, sc_dl, vec![Operand::copy_local(ds), Operand::Const(ConstValue::U64(1000))], None, db3);
    let db4 = dup_fn.add_block();
    call_ret(&mut dup_fn, db3, sc_dl, vec![Operand::copy_local(ds), Operand::Const(ConstValue::U64(2000))], None, db4);
    dup_fn.block_mut(db4).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let dup_id = m.add_function(dup_fn);

    m.entry_points.extend([test_id, dup_id]);
    let out = compile_and_run_wasm(
        &m,
        &["test_cancelled_dl", "test_cancelled_dup_dl"],
        "const r=e.test_cancelled_dl();console.log(r);if(r!==-2)process.exit(1);let trapped=false;try{e.test_cancelled_dup_dl();}catch(_){trapped=true;}if(!trapped)process.exit(2);",
        OptLevel::O2,
    );
    assert_eq!(out, "-2");
}
