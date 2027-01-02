//! Independent blind adversarial Rust/LLVM review tests for S04 native compact coroutines.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    verify_module, BinOp, ConstValue, FuncId, Function, GlobalDef, GlobalId, MirIntrinsic, Module,
    Operand, Place, Rvalue, Span, Statement, Terminator, Type,
};

static SEQ: AtomicUsize = AtomicUsize::new(0);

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

fn compile_and_run_native(m: &Module, c_harness: &str) -> (String, String) {
    verify_module(m).expect("verify MIR module");
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(m, &opts).expect("emit native IR");
    let id = std::process::id();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = TempDir(std::env::temp_dir().join(format!("s04_rev_helium_{id}_{seq}")));
    fs::create_dir_all(&dir.0).expect("mkdir");
    let ll = dir.0.join("mod.ll");
    let hc = dir.0.join("harness.c");
    let bin = dir.0.join("run");
    fs::write(&ll, &emitted.llvm_ir).expect("write ll");
    fs::write(&hc, c_harness).expect("write harness");

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = Command::new("clang")
        .args(["-O2", "-pthread", "-fsanitize=address,undefined", "-fno-omit-frame-pointer"])
        .arg("-I")
        .arg(root.join("runtime/slime-rt-tasks"))
        .arg("-I")
        .arg(root.join("runtime/slime-rt-c"))
        .arg(&ll)
        .arg(&hc)
        .arg(root.join("runtime/slime-rt-tasks/slime_tasks.c"))
        .arg(root.join("runtime/slime-rt-c/slime_rt.c"))
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("spawn clang");
    assert!(
        out.status.success(),
        "clang failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new(&bin)
        .env("ASAN_OPTIONS", "detect_leaks=1:halt_on_error=1")
        .output()
        .expect("run native");
    assert!(
        run.status.success(),
        "native failed (status {:?}):\nstdout: {}\nstderr: {}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    (emitted.llvm_ir, String::from_utf8_lossy(&run.stdout).into_owned())
}

const ABI_HEADER: &str = r#"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include "slime_rt.h"
#include "slime_tasks.h"

void __slime_trap(int32_t code) {
    fprintf(stderr, "unexpected trap %d\n", code);
    abort();
}
"#;

#[test]
fn rev_compact_task_scope_run_lifo_unwind_and_guarded_discard() {
    let mut m = Module::new("s04_rev_lifo");
    let g_trace = add_i32_global(&mut m, "g_trace");
    let g_discard = add_i32_global(&mut m, "g_discard");

    let push_trace = |f: &mut Function, bb: slime_mir::BlockId, digit: i32| {
        let cur = f.add_local("cur", Type::I32, false, sp());
        let mul = f.add_local("mul", Type::I32, false, sp());
        let nxt = f.add_local("nxt", Type::I32, false, sp());
        let b = f.block_mut(bb);
        b.push(Statement::Assign {
            place: Place::local(cur),
            rvalue: Rvalue::ReadGlobal(g_trace),
            span: sp(),
        });
        b.push(Statement::Assign {
            place: Place::local(mul),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedMul,
                lhs: Operand::copy_local(cur),
                rhs: Operand::Const(ConstValue::I32(10)),
            },
            span: sp(),
        });
        b.push(Statement::Assign {
            place: Place::local(nxt),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(mul),
                rhs: Operand::Const(ConstValue::I32(digit)),
            },
            span: sp(),
        });
        b.push(Statement::WriteGlobal {
            global: g_trace,
            value: Operand::copy_local(nxt),
            span: sp(),
        });
    };

    let ch_recv = add_intr(
        &mut m,
        "__ch_recv",
        vec![("ch", Type::U64), ("dl", Type::U64), ("out", Type::Ref { inner: Box::new(Type::U64), mutable: true })],
        Type::I32,
        MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 },
    );

    // Child 0 suspends on a channel recv, then returns 0 (so both children are compact coroutines).
    let c0 = {
        let mut f = Function::new("c0", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let slot = f.add_local("slot", Type::U64, true, sp());
        let r = f.add_local("r", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).push(Statement::Assign { place: Place::local(slot), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(r), rvalue: Rvalue::Borrow { place: Place::local(slot), mutable: true }, span: sp() });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_recv),
            args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(r)],
            dst: Some(Place::local(rc)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    // Child 1 returns error 7 after a compact channel recv.
    let c1 = {
        let mut f = Function::new("c1", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let slot = f.add_local("slot", Type::U64, true, sp());
        let r = f.add_local("r", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).push(Statement::Assign { place: Place::local(slot), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(r), rvalue: Rvalue::Borrow { place: Place::local(slot), mutable: true }, span: sp() });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_recv),
            args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(r)],
            dst: Some(Place::local(rc)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(7)), span: sp() });
        m.add_function(f)
    };
    let oc0 = {
        let mut f = Function::new("oc0", Type::Unit, sp());
        f.add_param("ctx", Type::U64, false, sp());
        let b0 = f.add_block();
        f.entry_block = b0;
        push_trace(&mut f, b0, 1);
        f.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let oc1 = {
        let mut f = Function::new("oc1", Type::Unit, sp());
        f.add_param("ctx", Type::U64, false, sp());
        let b0 = f.add_block();
        f.entry_block = b0;
        push_trace(&mut f, b0, 2);
        f.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let srun = add_intr(
        &mut m,
        "__srun",
        vec![("ctx", Type::U64)],
        Type::I32,
        MirIntrinsic::TaskScopeRun { tasks: vec![c0, c1], on_cancel: vec![oc0, oc1] },
    );
    let root_task = {
        let mut f = Function::new("root_task", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(srun),
            args: vec![Operand::copy_local(ch)],
            dst: Some(Place::local(rc)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(rc), span: sp() });
        m.add_function(f)
    };
    let discard_fn = {
        let mut f = Function::new("disc", Type::Unit, sp());
        f.add_param("ctx", Type::U64, false, sp());
        let b0 = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).push(Statement::WriteGlobal { global: g_discard, value: Operand::Const(ConstValue::I32(99)), span: sp() });
        f.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let spawn_guarded = add_intr(
        &mut m,
        "__spawn_g",
        vec![("sc", Type::U64), ("ctx", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn { task_fn: root_task, on_cancel: None, discard: Some(discard_fn) },
    );
    let spawn_pub = {
        let mut f = Function::new("spawn_guarded_pub", Type::U64, sp());
        f.is_pub = true;
        let sc = f.add_param("sc", Type::U64, false, sp());
        let ctx = f.add_param("ctx", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(spawn_guarded),
            args: vec![Operand::copy_local(sc), Operand::copy_local(ctx)],
            dst: Some(Place::local(tid)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(tid), span: sp() });
        m.add_function(f)
    };
    let read_trace = {
        let mut f = Function::new("read_trace", Type::I32, sp());
        f.is_pub = true;
        let v = f.add_local("v", Type::I32, false, sp());
        let b0 = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::ReadGlobal(g_trace), span: sp() });
        f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp() });
        m.add_function(f)
    };
    let read_disc = {
        let mut f = Function::new("read_disc", Type::I32, sp());
        f.is_pub = true;
        let v = f.add_local("v", Type::I32, false, sp());
        let b0 = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::ReadGlobal(g_discard), span: sp() });
        f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp() });
        m.add_function(f)
    };
    m.entry_points = vec![spawn_pub, read_trace, read_disc];

    let harness = format!(
        r#"{ABI_HEADER}
extern uint64_t spawn_guarded_pub(uint64_t sc, uint64_t ctx);
extern int32_t read_trace(void);
extern int32_t read_disc(void);

int main(void) {{
    /* 1. Started task runs nested TaskScopeRun -> child 1 fails -> LIFO unwind 2 then 1 (21), discard 0. */
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    slime_chan_t *ch = slime_chan_create(pool, 2, sizeof(uint64_t), "ch");
    uint64_t v = 55;
    assert(slime_chan_try_send(ch, &v) == 1);
    assert(slime_chan_try_send(ch, &v) == 1);
    slime_task_scope_t *sc = slime_task_scope_create(pool);
    assert(spawn_guarded_pub((uint64_t)(uintptr_t)sc, (uint64_t)(uintptr_t)ch) != 0);
    slime_task_id_t tt = 0;
    const char *tm = NULL;
    slime_scope_status_t st = slime_task_scope_join_all(sc, &tt, &tm, NULL);
    assert(st == SLIME_SCOPE_TRAPPED);
    assert(read_trace() == 21);
    assert(read_disc() == 0);
    slime_task_scope_destroy(sc);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);

    /* 2. Deterministic pre-start cancel invokes discard once (99) without running body. */
    slime_task_pool_t *det = slime_task_pool_create(0, NULL, NULL);
    slime_chan_t *ch2 = slime_chan_create(det, 1, sizeof(uint64_t), "ch2");
    slime_task_scope_t *sc2 = slime_task_scope_create(det);
    assert(spawn_guarded_pub((uint64_t)(uintptr_t)sc2, (uint64_t)(uintptr_t)ch2) != 0);
    slime_task_scope_cancel_all(sc2);
    assert(slime_task_scope_join_all(sc2, &tt, &tm, NULL) == SLIME_SCOPE_OK);
    assert(read_disc() == 99);
    assert(read_trace() == 21);
    slime_task_scope_destroy(sc2);
    slime_chan_destroy(ch2);
    slime_task_pool_destroy(det);
    printf("PASS rev_compact_task_scope_run_lifo_unwind_and_guarded_discard\n");
    return 0;
}}
"#
    );

    let (ir, out) = compile_and_run_native(&m, &harness);
    assert!(ir.contains("slime_task_scope_spawn_guarded"), "expected guarded compact spawn:\n{ir}");
    assert!(
        !ir.contains("call i64 @slime_task_scope_spawn_fiber"),
        "unexpected fiber fallback call:\n{ir}"
    );
    assert!(out.contains("PASS rev_compact_task_scope_run_lifo_unwind_and_guarded_discard"));
}

#[test]
fn rev_compact_select_wait_and_deadline_scope_join() {
    let mut m = Module::new("s04_rev_dl_join");
    let g_sel = add_i32_global(&mut m, "g_sel");
    let g_join = add_i32_global(&mut m, "g_join");

    let sc_new = add_intr(&mut m, "__sc_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let sc_dl = add_intr(
        &mut m,
        "__sc_dl",
        vec![("s", Type::U64), ("dl", Type::U64)],
        Type::Unit,
        MirIntrinsic::TaskScopeSetDeadline,
    );
    let sc_join = add_intr(&mut m, "__sc_join", vec![("s", Type::U64)], Type::I32, MirIntrinsic::TaskScopeJoin);
    let sel_wait = add_intr(
        &mut m,
        "__sel_wait",
        vec![("chs", Type::Ref { inner: Box::new(Type::U64), mutable: false }), ("n", Type::U64), ("dl", Type::U64)],
        Type::I32,
        MirIntrinsic::ChanSelectWait,
    );
    let child_park = {
        let mut f = Function::new("child_park", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let ch_slot = f.add_local("ch_slot", Type::U64, true, sp());
        let ch_ref = f.add_local("ch_ref", Type::Ref { inner: Box::new(Type::U64), mutable: false }, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).push(Statement::Assign { place: Place::local(ch_slot), rvalue: Rvalue::Use(Operand::copy_local(ch)), span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(ch_ref), rvalue: Rvalue::Borrow { place: Place::local(ch_slot), mutable: false }, span: sp() });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(sel_wait),
            args: vec![Operand::copy_local(ch_ref), Operand::Const(ConstValue::U64(1)), Operand::Const(ConstValue::U64(u64::MAX))],
            dst: Some(Place::local(rc)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).push(Statement::WriteGlobal { global: g_sel, value: Operand::copy_local(rc), span: sp() });
        /* Cancel delivers -3 (SelectResult.Cancelled) to tasks without on_cancel; exit cleanly. */
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let spawn_child = add_intr(
        &mut m,
        "__spawn_child",
        vec![("s", Type::U64), ("ctx", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn { task_fn: child_park, on_cancel: None, discard: None },
    );
    let parent_task = {
        let mut f = Function::new("parent_task", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let sc = f.add_local("sc", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let jst = f.add_local("jst", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        let b3 = f.add_block();
        let b4 = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(sc_new), args: vec![], dst: Some(Place::local(sc)), next: b1, span: sp() });
        f.block_mut(b1).set_term(Terminator::Call {
            callee: Operand::FuncRef(sc_dl),
            /* Non-zero already-expired deadline (slime_task_scope_arm_deadline rejects 0). */
            args: vec![Operand::copy_local(sc), Operand::Const(ConstValue::U64(1))],
            dst: None,
            next: b2,
            span: sp(),
        });
        f.block_mut(b2).set_term(Terminator::Call {
            callee: Operand::FuncRef(spawn_child),
            args: vec![Operand::copy_local(sc), Operand::copy_local(ch)],
            dst: Some(Place::local(tid)),
            next: b3,
            span: sp(),
        });
        f.block_mut(b3).set_term(Terminator::Call {
            callee: Operand::FuncRef(sc_join),
            args: vec![Operand::copy_local(sc)],
            dst: Some(Place::local(jst)),
            next: b4,
            span: sp(),
        });
        f.block_mut(b4).push(Statement::WriteGlobal { global: g_join, value: Operand::copy_local(jst), span: sp() });
        f.block_mut(b4).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let spawn_parent = add_intr(
        &mut m,
        "__spawn_parent",
        vec![("s", Type::U64), ("ctx", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn { task_fn: parent_task, on_cancel: None, discard: None },
    );
    let sp_pub = {
        let mut f = Function::new("spawn_parent_pub", Type::U64, sp());
        f.is_pub = true;
        let s = f.add_param("s", Type::U64, false, sp());
        let c = f.add_param("c", Type::U64, false, sp());
        let r = f.add_local("r", Type::U64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(spawn_parent),
            args: vec![Operand::copy_local(s), Operand::copy_local(c)],
            dst: Some(Place::local(r)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
        m.add_function(f)
    };
    let read_join = {
        let mut f = Function::new("read_join", Type::I32, sp());
        f.is_pub = true;
        let v = f.add_local("v", Type::I32, false, sp());
        let b0 = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::ReadGlobal(g_join), span: sp() });
        f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp() });
        m.add_function(f)
    };
    m.entry_points = vec![sp_pub, read_join];

    let harness = format!(
        r#"{ABI_HEADER}
extern uint64_t spawn_parent_pub(uint64_t sc, uint64_t ch);
extern int32_t read_join(void);

int main(void) {{
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    slime_chan_t *ch = slime_chan_create(pool, 2, sizeof(uint64_t), "ch");
    slime_task_scope_t *top = slime_task_scope_create(pool);
    /* Pass top scope handle directly (40-byte wrapper was removed in helium-s04-complete). */
    uint64_t ptid = spawn_parent_pub((uint64_t)(uintptr_t)top, (uint64_t)(uintptr_t)ch);
    if (ptid == 0) {{
        fprintf(stderr, "spawn_parent_pub returned 0\n");
        abort();
    }}
    slime_task_id_t tt = 0;
    const char *tm = NULL;
    assert(slime_task_scope_join_all(top, &tt, &tm, NULL) == SLIME_SCOPE_OK);
    /* Immediate deadline 1 fires timeout (3) and cancels parked child cleanly without leaks. */
    assert(read_join() == 3);
    slime_task_scope_destroy(top);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
    printf("PASS rev_compact_select_wait_and_deadline_scope_join\n");
    return 0;
}}
"#
    );

    let (ir, out) = compile_and_run_native(&m, &harness);
    assert!(ir.contains("slime_chan_poll_select"), "expected compact ChanSelectWait lowering:\n{ir}");
    assert!(out.contains("PASS rev_compact_select_wait_and_deadline_scope_join"));
}
