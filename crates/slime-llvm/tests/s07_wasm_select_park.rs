//! S07 verification for freestanding `wasm32` cooperative `ChanSelectWait` parking.
//!
//! Compiles MIR modules directly to `wasm32-unknown-unknown` with zero host imports
//! (`WebAssembly.instantiate(buf, {})`) and executes them in Node:
//! - bounded channel send (`ChanTrySendOwned`) wakes parked `select`
//! - rendezvous channel `ChanSendWait` wakes parked `select`, which receives via `ChanRecvState`
//! - `ChanClose` wakes parked `select` (returns `-1` once all channels are closed)
//! - `TaskScopeCancel` wakes parked `select` with `-3`
//! - virtual clock deadline expiry wakes parked `select` with `-2`
//! - negative control: `select` on empty open channel with no sender/deadline traps deadlock (`5`)

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    verify_module, AggregateKind, BinOp, ConstValue, FuncId, Function, GlobalDef, GlobalId,
    MirIntrinsic, Module, Operand, Place, Rvalue, Span, Statement, Terminator, Type,
};

static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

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

fn add_i32_global(m: &mut Module, name: &str) -> GlobalId {
    let id = GlobalId(m.globals.len() as u32);
    m.globals.push(GlobalDef {
        id,
        name: name.to_owned(),
        ty: Type::I32,
        init: ConstValue::I32(0),
        is_param: false,
        is_mut: true,
        span: sp(),
    });
    id
}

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
    let dir = TempDir(std::env::temp_dir().join(format!("s07_wsel_{id}_{seq}")));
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
        "clang wasm32 obj failed:\n{}",
        String::from_utf8_lossy(&c_obj.stderr)
    );

    let mut link_args = vec![
        "--target=wasm32-unknown-unknown".to_owned(),
        "-nostdlib".to_owned(),
        "-Wl,--no-entry".to_owned(),
        "-Wl,--strip-all".to_owned(),
    ];
    for e in exports {
        if *e != "memory" {
            link_args.push(format!("-Wl,--export={e}"));
        }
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

#[test]
fn wasm32_select_parks_and_wakes_on_send_rdv_close_cancel_timeout_and_deadlock() {
    let mut m = Module::new("s07_wasm_select_park");
    let g_a = add_u64_global(&mut m, "g_a");
    let g_b = add_u64_global(&mut m, "g_b");
    let g_res = add_u64_global(&mut m, "g_res");
    let g_scope = add_u64_global(&mut m, "g_scope");
    let g_sent = add_i32_global(&mut m, "g_sent");
    let g_rc = add_i32_global(&mut m, "g_rc");

    let arr2_ty = Type::Array(Box::new(Type::U64), 2);
    let ref_arr2 = Type::Ref { mutable: false, inner: Box::new(arr2_ty.clone()) };
    let ref_u64 = Type::Ref { mutable: true, inner: Box::new(Type::U64) };

    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_rdv = add_intr(&mut m, "ch_rdv", vec![], Type::U64, MirIntrinsic::ChanNewRendezvous { elem_ty: Type::U64 });
    let ch_send = add_intr(&mut m, "ch_send", vec![("h", Type::U64), ("v", Type::U64)], Type::Bool, MirIntrinsic::ChanSend { elem_ty: Type::U64 });
    let ch_sw = add_intr(&mut m, "ch_sw", vec![("h", Type::U64), ("v", Type::U64), ("dl", Type::U64), ("rej", ref_u64.clone())], Type::I32, MirIntrinsic::ChanSendWait { elem_ty: Type::U64 });
    let ch_rs = add_intr(&mut m, "ch_rs", vec![("h", Type::U64), ("out", ref_u64.clone())], Type::I32, MirIntrinsic::ChanRecvState { elem_ty: Type::U64 });
    let ch_sel = add_intr(&mut m, "ch_sel", vec![("chans", ref_arr2.clone()), ("n", Type::U64), ("dl", Type::U64)], Type::I32, MirIntrinsic::ChanSelectWait);
    let ch_close = add_intr(&mut m, "ch_close", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanClose);
    let sc_new = add_intr(&mut m, "sc_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let sc_cancel = add_intr(&mut m, "sc_cancel", vec![("s", Type::U64)], Type::Unit, MirIntrinsic::TaskScopeCancel);
    let sc_join = add_intr(&mut m, "sc_join", vec![("s", Type::U64)], Type::I32, MirIntrinsic::TaskScopeJoin);

    // Helper: select_two(a, b, dl) -> i32
    let mut sel2 = Function::new("sel2", Type::I32, sp());
    let s2_a = sel2.add_param("a", Type::U64, false, sp());
    let s2_b = sel2.add_param("b", Type::U64, false, sp());
    let s2_dl = sel2.add_param("dl", Type::U64, false, sp());
    let s2_arr = sel2.add_local("arr", arr2_ty.clone(), true, sp());
    let s2_ref = sel2.add_local("aref", ref_arr2.clone(), false, sp());
    let s2_rc = sel2.add_local("rc", Type::I32, false, sp());
    let b0 = sel2.add_block();
    let b1 = sel2.add_block();
    sel2.block_mut(b0).push(Statement::Assign {
        place: Place::local(s2_arr),
        rvalue: Rvalue::Aggregate { kind: AggregateKind::Array(Type::U64), operands: vec![Operand::copy_local(s2_a), Operand::copy_local(s2_b)] },
        span: sp(),
    });
    sel2.block_mut(b0).push(Statement::Assign {
        place: Place::local(s2_ref),
        rvalue: Rvalue::Borrow { mutable: false, place: Place::local(s2_arr) },
        span: sp(),
    });
    call_ret(&mut sel2, b0, ch_sel, vec![Operand::copy_local(s2_ref), Operand::Const(ConstValue::U64(2)), Operand::copy_local(s2_dl)], Some(s2_rc), b1);
    sel2.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(s2_rc), span: sp() });
    let sel2_id = m.add_function(sel2);

    // 1. Bounded send wakes parked select on channel 1.
    let mut w_bounded = Function::new("w_bounded", Type::I32, sp());
    w_bounded.add_param("ctx", Type::U64, false, sp());
    let wb_a = w_bounded.add_local("a", Type::U64, false, sp());
    let wb_b = w_bounded.add_local("b", Type::U64, false, sp());
    let wb_idx = w_bounded.add_local("idx", Type::I32, false, sp());
    let wb_slot = w_bounded.add_local("slot", Type::U64, true, sp());
    let wb_ref = w_bounded.add_local("r", ref_u64.clone(), false, sp());
    let wb_ok = w_bounded.add_local("ok", Type::Bool, false, sp());
    let wb_rrc = w_bounded.add_local("rrc", Type::I32, false, sp());
    let wb_val = w_bounded.add_local("val", Type::U64, false, sp());
    let b0 = w_bounded.add_block();
    let b1 = w_bounded.add_block();
    let bt = w_bounded.add_block();
    let bf = w_bounded.add_block();
    let b2 = w_bounded.add_block();
    w_bounded.block_mut(b0).push(Statement::Assign { place: Place::local(wb_a), rvalue: Rvalue::ReadGlobal(g_a), span: sp() });
    w_bounded.block_mut(b0).push(Statement::Assign { place: Place::local(wb_b), rvalue: Rvalue::ReadGlobal(g_b), span: sp() });
    w_bounded.block_mut(b0).push(Statement::Assign { place: Place::local(wb_slot), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    call_ret(&mut w_bounded, b0, sel2_id, vec![Operand::copy_local(wb_a), Operand::copy_local(wb_b), Operand::Const(ConstValue::U64(u64::MAX))], Some(wb_idx), b1);
    w_bounded.block_mut(b1).push(Statement::Assign { place: Place::local(wb_ok), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(wb_idx), rhs: Operand::Const(ConstValue::I32(1)) }, span: sp() });
    w_bounded.block_mut(b1).set_term(Terminator::Branch { cond: Operand::copy_local(wb_ok), then_block: bt, else_block: bf, span: sp() });
    w_bounded.block_mut(bt).push(Statement::Assign { place: Place::local(wb_ref), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(wb_slot) }, span: sp() });
    call_ret(&mut w_bounded, bt, ch_rs, vec![Operand::copy_local(wb_b), Operand::copy_local(wb_ref)], Some(wb_rrc), b2);
    w_bounded.block_mut(b2).push(Statement::Assign { place: Place::local(wb_val), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(wb_slot), rhs: Operand::Const(ConstValue::U64(100)) }, span: sp() });
    w_bounded.block_mut(b2).push(Statement::WriteGlobal { global: g_res, value: Operand::copy_local(wb_val), span: sp() });
    w_bounded.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    w_bounded.block_mut(bf).push(Statement::WriteGlobal { global: g_res, value: Operand::Const(ConstValue::U64(999)), span: sp() });
    w_bounded.block_mut(bf).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let w_bounded_id = m.add_function(w_bounded);

    let mut s_bounded = Function::new("s_bounded", Type::I32, sp());
    s_bounded.add_param("ctx", Type::U64, false, sp());
    let sb_b = s_bounded.add_local("b", Type::U64, false, sp());
    let b0 = s_bounded.add_block();
    let b1 = s_bounded.add_block();
    s_bounded.block_mut(b0).push(Statement::Assign { place: Place::local(sb_b), rvalue: Rvalue::ReadGlobal(g_b), span: sp() });
    call_ret(&mut s_bounded, b0, ch_send, vec![Operand::copy_local(sb_b), Operand::Const(ConstValue::U64(42))], None, b1);
    s_bounded.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let s_bounded_id = m.add_function(s_bounded);

    let run_bounded = add_intr(&mut m, "run_bounded", vec![("ctx", Type::U64)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![w_bounded_id, s_bounded_id], on_cancel: vec![] });

    let mut case_bounded = Function::new("case_bounded", Type::U64, sp());
    case_bounded.is_pub = true;
    let cb_a = case_bounded.add_local("a", Type::U64, false, sp());
    let cb_b = case_bounded.add_local("b", Type::U64, false, sp());
    let cb_r = case_bounded.add_local("r", Type::U64, false, sp());
    let b0 = case_bounded.add_block();
    let b1 = case_bounded.add_block();
    let b2 = case_bounded.add_block();
    let b3 = case_bounded.add_block();
    call_ret(&mut case_bounded, b0, ch_new, vec![Operand::Const(ConstValue::U64(2))], Some(cb_a), b1);
    call_ret(&mut case_bounded, b1, ch_new, vec![Operand::Const(ConstValue::U64(2))], Some(cb_b), b2);
    case_bounded.block_mut(b2).push(Statement::WriteGlobal { global: g_a, value: Operand::copy_local(cb_a), span: sp() });
    case_bounded.block_mut(b2).push(Statement::WriteGlobal { global: g_b, value: Operand::copy_local(cb_b), span: sp() });
    case_bounded.block_mut(b2).push(Statement::WriteGlobal { global: g_res, value: Operand::Const(ConstValue::U64(0)), span: sp() });
    call_ret(&mut case_bounded, b2, run_bounded, vec![Operand::Const(ConstValue::U64(0))], None, b3);
    case_bounded.block_mut(b3).push(Statement::Assign { place: Place::local(cb_r), rvalue: Rvalue::ReadGlobal(g_res), span: sp() });
    case_bounded.block_mut(b3).set_term(Terminator::Return { value: Operand::copy_local(cb_r), span: sp() });
    let cb_id = m.add_function(case_bounded);
    m.entry_points.push(cb_id);

    // 2. Rendezvous send_wait wakes parked select, select receives item, sender gets rc=1.
    let mut s_rdv = Function::new("s_rdv", Type::I32, sp());
    s_rdv.add_param("ctx", Type::U64, false, sp());
    let sr_b = s_rdv.add_local("b", Type::U64, false, sp());
    let sr_rej = s_rdv.add_local("rej", Type::U64, true, sp());
    let sr_ref = s_rdv.add_local("r", ref_u64.clone(), false, sp());
    let sr_rc = s_rdv.add_local("rc", Type::I32, false, sp());
    let b0 = s_rdv.add_block();
    let b1 = s_rdv.add_block();
    s_rdv.block_mut(b0).push(Statement::Assign { place: Place::local(sr_b), rvalue: Rvalue::ReadGlobal(g_b), span: sp() });
    s_rdv.block_mut(b0).push(Statement::Assign { place: Place::local(sr_rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    s_rdv.block_mut(b0).push(Statement::Assign { place: Place::local(sr_ref), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(sr_rej) }, span: sp() });
    call_ret(&mut s_rdv, b0, ch_sw, vec![Operand::copy_local(sr_b), Operand::Const(ConstValue::U64(77)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(sr_ref)], Some(sr_rc), b1);
    s_rdv.block_mut(b1).push(Statement::WriteGlobal { global: g_sent, value: Operand::copy_local(sr_rc), span: sp() });
    s_rdv.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let s_rdv_id = m.add_function(s_rdv);

    let run_rdv = add_intr(&mut m, "run_rdv", vec![("ctx", Type::U64)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![w_bounded_id, s_rdv_id], on_cancel: vec![] });

    let mut case_rdv = Function::new("case_rdv", Type::U64, sp());
    case_rdv.is_pub = true;
    let cr_a = case_rdv.add_local("a", Type::U64, false, sp());
    let cr_b = case_rdv.add_local("b", Type::U64, false, sp());
    let cr_r = case_rdv.add_local("r", Type::U64, false, sp());
    let cr_s = case_rdv.add_local("s", Type::I32, false, sp());
    let cr_s_ok = case_rdv.add_local("sok", Type::Bool, false, sp());
    let cr_out = case_rdv.add_local("out", Type::U64, false, sp());
    let b0 = case_rdv.add_block();
    let b1 = case_rdv.add_block();
    let b2 = case_rdv.add_block();
    let b3 = case_rdv.add_block();
    let b_ok = case_rdv.add_block();
    let b_bad = case_rdv.add_block();
    call_ret(&mut case_rdv, b0, ch_rdv, vec![], Some(cr_a), b1);
    call_ret(&mut case_rdv, b1, ch_rdv, vec![], Some(cr_b), b2);
    case_rdv.block_mut(b2).push(Statement::WriteGlobal { global: g_a, value: Operand::copy_local(cr_a), span: sp() });
    case_rdv.block_mut(b2).push(Statement::WriteGlobal { global: g_b, value: Operand::copy_local(cr_b), span: sp() });
    case_rdv.block_mut(b2).push(Statement::WriteGlobal { global: g_res, value: Operand::Const(ConstValue::U64(0)), span: sp() });
    case_rdv.block_mut(b2).push(Statement::WriteGlobal { global: g_sent, value: Operand::Const(ConstValue::I32(0)), span: sp() });
    call_ret(&mut case_rdv, b2, run_rdv, vec![Operand::Const(ConstValue::U64(0))], None, b3);
    case_rdv.block_mut(b3).push(Statement::Assign { place: Place::local(cr_r), rvalue: Rvalue::ReadGlobal(g_res), span: sp() });
    case_rdv.block_mut(b3).push(Statement::Assign { place: Place::local(cr_s), rvalue: Rvalue::ReadGlobal(g_sent), span: sp() });
    case_rdv.block_mut(b3).push(Statement::Assign { place: Place::local(cr_s_ok), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(cr_s), rhs: Operand::Const(ConstValue::I32(1)) }, span: sp() });
    case_rdv.block_mut(b3).set_term(Terminator::Branch { cond: Operand::copy_local(cr_s_ok), then_block: b_ok, else_block: b_bad, span: sp() });
    case_rdv.block_mut(b_ok).push(Statement::Assign { place: Place::local(cr_out), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(cr_r), rhs: Operand::Const(ConstValue::U64(1)) }, span: sp() });
    case_rdv.block_mut(b_ok).set_term(Terminator::Return { value: Operand::copy_local(cr_out), span: sp() });
    case_rdv.block_mut(b_bad).set_term(Terminator::Return { value: Operand::copy_local(cr_r), span: sp() });
    let cr_id = m.add_function(case_rdv);
    m.entry_points.push(cr_id);

    // 3. Closing both channels wakes parked select (returns 0 then 1, then -1 when zeroed).
    let mut w_close = Function::new("w_close", Type::I32, sp());
    w_close.add_param("ctx", Type::U64, false, sp());
    let wc_a = w_close.add_local("a", Type::U64, false, sp());
    let wc_b = w_close.add_local("b", Type::U64, false, sp());
    let wc_i1 = w_close.add_local("i1", Type::I32, false, sp());
    let wc_i2 = w_close.add_local("i2", Type::I32, false, sp());
    let wc_sum = w_close.add_local("sum", Type::I32, false, sp());
    let b0 = w_close.add_block();
    let b1 = w_close.add_block();
    let b2 = w_close.add_block();
    w_close.block_mut(b0).push(Statement::Assign { place: Place::local(wc_a), rvalue: Rvalue::ReadGlobal(g_a), span: sp() });
    w_close.block_mut(b0).push(Statement::Assign { place: Place::local(wc_b), rvalue: Rvalue::ReadGlobal(g_b), span: sp() });
    call_ret(&mut w_close, b0, sel2_id, vec![Operand::copy_local(wc_a), Operand::copy_local(wc_b), Operand::Const(ConstValue::U64(u64::MAX))], Some(wc_i1), b1);
    call_ret(&mut w_close, b1, sel2_id, vec![Operand::Const(ConstValue::U64(0)), Operand::Const(ConstValue::U64(0)), Operand::Const(ConstValue::U64(u64::MAX))], Some(wc_i2), b2);
    w_close.block_mut(b2).push(Statement::Assign { place: Place::local(wc_sum), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(wc_i1), rhs: Operand::copy_local(wc_i2) }, span: sp() });
    w_close.block_mut(b2).push(Statement::WriteGlobal { global: g_rc, value: Operand::copy_local(wc_sum), span: sp() });
    w_close.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let w_close_id = m.add_function(w_close);

    let mut s_close = Function::new("s_close", Type::I32, sp());
    s_close.add_param("ctx", Type::U64, false, sp());
    let sc_b = s_close.add_local("b", Type::U64, false, sp());
    let b0 = s_close.add_block();
    let b1 = s_close.add_block();
    s_close.block_mut(b0).push(Statement::Assign { place: Place::local(sc_b), rvalue: Rvalue::ReadGlobal(g_b), span: sp() });
    call_ret(&mut s_close, b0, ch_close, vec![Operand::copy_local(sc_b)], None, b1);
    s_close.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let s_close_id = m.add_function(s_close);

    let run_close = add_intr(&mut m, "run_close", vec![("ctx", Type::U64)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![w_close_id, s_close_id], on_cancel: vec![] });

    let mut case_close = Function::new("case_close", Type::I32, sp());
    case_close.is_pub = true;
    let cc_a = case_close.add_local("a", Type::U64, false, sp());
    let cc_b = case_close.add_local("b", Type::U64, false, sp());
    let cc_r = case_close.add_local("r", Type::I32, false, sp());
    let b0 = case_close.add_block();
    let b1 = case_close.add_block();
    let b2 = case_close.add_block();
    let b3 = case_close.add_block();
    call_ret(&mut case_close, b0, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(cc_a), b1);
    call_ret(&mut case_close, b1, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(cc_b), b2);
    case_close.block_mut(b2).push(Statement::WriteGlobal { global: g_a, value: Operand::copy_local(cc_a), span: sp() });
    case_close.block_mut(b2).push(Statement::WriteGlobal { global: g_b, value: Operand::copy_local(cc_b), span: sp() });
    case_close.block_mut(b2).push(Statement::WriteGlobal { global: g_rc, value: Operand::Const(ConstValue::I32(99)), span: sp() });
    call_ret(&mut case_close, b2, run_close, vec![Operand::Const(ConstValue::U64(0))], None, b3);
    case_close.block_mut(b3).push(Statement::Assign { place: Place::local(cc_r), rvalue: Rvalue::ReadGlobal(g_rc), span: sp() });
    case_close.block_mut(b3).set_term(Terminator::Return { value: Operand::copy_local(cc_r), span: sp() });
    let cc_id = m.add_function(case_close);
    m.entry_points.push(cc_id);

    // 4. TaskScopeCancel wakes parked select with -3.
    let mut w_cancel = Function::new("w_cancel", Type::I32, sp());
    w_cancel.add_param("ctx", Type::U64, false, sp());
    let wn_a = w_cancel.add_local("a", Type::U64, false, sp());
    let wn_rc = w_cancel.add_local("rc", Type::I32, false, sp());
    let b0 = w_cancel.add_block();
    let b1 = w_cancel.add_block();
    w_cancel.block_mut(b0).push(Statement::Assign { place: Place::local(wn_a), rvalue: Rvalue::ReadGlobal(g_a), span: sp() });
    call_ret(&mut w_cancel, b0, sel2_id, vec![Operand::copy_local(wn_a), Operand::Const(ConstValue::U64(0)), Operand::Const(ConstValue::U64(u64::MAX))], Some(wn_rc), b1);
    w_cancel.block_mut(b1).push(Statement::WriteGlobal { global: g_rc, value: Operand::copy_local(wn_rc), span: sp() });
    w_cancel.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let w_cancel_id = m.add_function(w_cancel);

    let mut s_cancel = Function::new("s_cancel", Type::I32, sp());
    s_cancel.add_param("ctx", Type::U64, false, sp());
    let sn_s = s_cancel.add_local("s", Type::U64, false, sp());
    let b0 = s_cancel.add_block();
    let b1 = s_cancel.add_block();
    s_cancel.block_mut(b0).push(Statement::Assign { place: Place::local(sn_s), rvalue: Rvalue::ReadGlobal(g_scope), span: sp() });
    call_ret(&mut s_cancel, b0, sc_cancel, vec![Operand::copy_local(sn_s)], None, b1);
    s_cancel.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    let s_cancel_id = m.add_function(s_cancel);

    let sp_wc = add_intr(&mut m, "sp_wc", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: w_cancel_id, on_cancel: None, discard: None });
    let sp_sc = add_intr(&mut m, "sp_sc", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: s_cancel_id, on_cancel: None, discard: None });

    let mut case_cancel = Function::new("case_cancel", Type::I32, sp());
    case_cancel.is_pub = true;
    let cn_a = case_cancel.add_local("a", Type::U64, false, sp());
    let cn_s = case_cancel.add_local("s", Type::U64, false, sp());
    let cn_out = case_cancel.add_local("out", Type::I32, false, sp());
    let b0 = case_cancel.add_block();
    let b1 = case_cancel.add_block();
    let b2 = case_cancel.add_block();
    let b3 = case_cancel.add_block();
    let b4 = case_cancel.add_block();
    let b5 = case_cancel.add_block();
    call_ret(&mut case_cancel, b0, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(cn_a), b1);
    call_ret(&mut case_cancel, b1, sc_new, vec![], Some(cn_s), b2);
    case_cancel.block_mut(b2).push(Statement::WriteGlobal { global: g_a, value: Operand::copy_local(cn_a), span: sp() });
    case_cancel.block_mut(b2).push(Statement::WriteGlobal { global: g_scope, value: Operand::copy_local(cn_s), span: sp() });
    case_cancel.block_mut(b2).push(Statement::WriteGlobal { global: g_rc, value: Operand::Const(ConstValue::I32(0)), span: sp() });
    call_ret(&mut case_cancel, b2, sp_wc, vec![Operand::copy_local(cn_s), Operand::Const(ConstValue::U64(0))], None, b3);
    call_ret(&mut case_cancel, b3, sp_sc, vec![Operand::copy_local(cn_s), Operand::Const(ConstValue::U64(0))], None, b4);
    call_ret(&mut case_cancel, b4, sc_join, vec![Operand::copy_local(cn_s)], None, b5);
    case_cancel.block_mut(b5).push(Statement::Assign { place: Place::local(cn_out), rvalue: Rvalue::ReadGlobal(g_rc), span: sp() });
    case_cancel.block_mut(b5).set_term(Terminator::Return { value: Operand::copy_local(cn_out), span: sp() });
    let cn_id = m.add_function(case_cancel);
    m.entry_points.push(cn_id);

    // 5. Virtual clock advances to finite deadline -> returns -2.
    let mut case_timeout = Function::new("case_timeout", Type::I32, sp());
    case_timeout.is_pub = true;
    let ct_a = case_timeout.add_local("a", Type::U64, false, sp());
    let ct_rc = case_timeout.add_local("rc", Type::I32, false, sp());
    let b0 = case_timeout.add_block();
    let b1 = case_timeout.add_block();
    let b2 = case_timeout.add_block();
    call_ret(&mut case_timeout, b0, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(ct_a), b1);
    call_ret(&mut case_timeout, b1, sel2_id, vec![Operand::copy_local(ct_a), Operand::Const(ConstValue::U64(0)), Operand::Const(ConstValue::U64(5_000_000))], Some(ct_rc), b2);
    case_timeout.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(ct_rc), span: sp() });
    let ct_id = m.add_function(case_timeout);
    m.entry_points.push(ct_id);

    // 6. Negative control: empty open channel + infinite deadline + no sender -> deadlock trap (5).
    let mut case_deadlock = Function::new("case_deadlock", Type::I32, sp());
    case_deadlock.is_pub = true;
    let cd_a = case_deadlock.add_local("a", Type::U64, false, sp());
    let cd_rc = case_deadlock.add_local("rc", Type::I32, false, sp());
    let b0 = case_deadlock.add_block();
    let b1 = case_deadlock.add_block();
    let b2 = case_deadlock.add_block();
    call_ret(&mut case_deadlock, b0, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(cd_a), b1);
    call_ret(&mut case_deadlock, b1, sel2_id, vec![Operand::copy_local(cd_a), Operand::Const(ConstValue::U64(0)), Operand::Const(ConstValue::U64(u64::MAX))], Some(cd_rc), b2);
    case_deadlock.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(cd_rc), span: sp() });
    let cd_id = m.add_function(case_deadlock);
    m.entry_points.push(cd_id);

    let js = r#"
      if (e.case_bounded() !== 142n) { console.error('bounded:', e.case_bounded()); process.exit(1); }
      if (e.case_rdv() !== 178n) { console.error('rdv:', e.case_rdv()); process.exit(2); }
      if (e.case_close() !== 0) { console.error('close:', e.case_close()); process.exit(3); }
      if (e.case_cancel() !== -3) { console.error('cancel:', e.case_cancel()); process.exit(4); }
      if (e.case_timeout() !== -2) { console.error('timeout:', e.case_timeout()); process.exit(5); }
      let trapped = false;
      try { e.case_deadlock(); } catch (_) {
        trapped = true;
        const dv = new DataView(e.memory.buffer);
        const code = dv.getUint32(e.__slime_trap_code.value, true);
        if (code !== 5) { console.error('deadlock code:', code); process.exit(6); }
      }
      if (!trapped) { console.error('deadlock did not trap'); process.exit(7); }
      console.log('ok');
    "#;
    for opt in [OptLevel::O0, OptLevel::O3] {
        let out = compile_and_run_wasm(
            &m,
            &[
                "case_bounded",
                "case_rdv",
                "case_close",
                "case_cancel",
                "case_timeout",
                "case_deadlock",
                "memory",
                "__slime_trap_code",
            ],
            js,
            opt,
        );
        assert_eq!(out, "ok", "opt={opt:?}");
    }
}
