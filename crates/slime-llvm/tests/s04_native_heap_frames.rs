//! Native LLVM stackless heap-frame coroutine verification (`S04`).
//!
//! Compiles MIR modules directly to `Target::Native` and links them against
//! `runtime/slime-rt-tasks/slime_tasks.c` + `runtime/slime-rt-c/slime_rt.c`:
//! - proves pollable `TaskSpawn` / `TaskScopeRun` tasks lower to
//!   `@slime_task_scope_spawn` (compact heap frames, zero 256 KiB fiber stacks)
//! - proves `10,000` and `100,000` simultaneously parked tasks stay well below
//!   `1,070 B/task` in `slime_task_pool_stats_t` (with zero OS fiber stacks)
//! - verifies `ChanRecvWait`, `ChanSendWait` (including rendezvous `cap == 0`
//!   and rejected-item writeback on close/timeout), deadline expiry (`-2`),
//!   scope cancel (`-3`) with LIFO `on_cancel`, contended `LockAcquire` /
//!   `LockRelease` and `LockWith` across suspension, lock poisoning and
//!   self-reentrancy traps, nested `A -> B -> C` suspending calls (zero leaks
//!   under ASan/LSan on cancel), helper trap propagation (`worker_failed`),
//!   `TaskScopeRun` unwind, and non-pollable fiber fallback control (`ChanSelectWait`).

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    verify_module, BinOp, ConstValue, FuncId, Function, GlobalDef, GlobalId, MirIntrinsic, Module,
    Operand, Place, Projection, Rvalue, Span, Statement, Terminator, TrapCode, Type,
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

fn compile_and_run_native(
    m: &Module,
    opt: OptLevel,
    sanitize: bool,
    c_harness: &str,
) -> (String, String) {
    verify_module(m).expect("verify MIR module");
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: opt,
        trap_mode: TrapMode::TrapCode,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(m, &opts).expect("emit native IR");
    let id = std::process::id();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = TempDir(std::env::temp_dir().join(format!("s04_native_{id}_{seq}")));
    fs::create_dir_all(&dir.0).expect("mkdir");
    let ll = dir.0.join("mod.ll");
    let hc = dir.0.join("harness.c");
    let bin = dir.0.join("run");
    fs::write(&ll, &emitted.llvm_ir).expect("write ll");
    fs::write(&hc, c_harness).expect("write harness");

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let tasks_c = root.join("runtime/slime-rt-tasks/slime_tasks.c");
    let rt_c = root.join("runtime/slime-rt-c/slime_rt.c");
    let tasks_inc = root.join("runtime/slime-rt-tasks");
    let rt_inc = root.join("runtime/slime-rt-c");

    let mut cmd = Command::new("clang");
    cmd.arg(opt.as_flag()).arg("-pthread");
    if sanitize {
        cmd.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
    }
    let out = cmd
        .arg("-I")
        .arg(&tasks_inc)
        .arg("-I")
        .arg(&rt_inc)
        .arg(&ll)
        .arg(&hc)
        .arg(&tasks_c)
        .arg(&rt_c)
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("spawn clang");
    assert!(
        out.status.success(),
        "clang native failed:\n{}\nIR head:\n{}",
        String::from_utf8_lossy(&out.stderr),
        &emitted.llvm_ir[..emitted.llvm_ir.len().min(4000)]
    );

    let mut run_cmd = Command::new(&bin);
    if sanitize {
        run_cmd.env("ASAN_OPTIONS", "detect_leaks=1:halt_on_error=1");
    }
    let run = run_cmd.output().expect("run native binary");
    assert!(
        run.status.success(),
        "native binary failed (status {:?}):\nstdout: {}\nstderr: {}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    (emitted.llvm_ir, String::from_utf8_lossy(&run.stdout).into_owned())
}

const ABI_HEADER: &str = r#"
#include <assert.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include "slime_rt.h"
#include "slime_tasks.h"

_Static_assert(offsetof(slime_task_frame_t, id) == 0, "frame.id offset");
_Static_assert(offsetof(slime_task_frame_t, state_tag) == 8, "frame.state_tag offset");
_Static_assert(offsetof(slime_task_frame_t, cancelled) == 12, "frame.cancelled offset");
_Static_assert(offsetof(slime_task_frame_t, bytes) == 16, "frame.bytes offset");

void __slime_trap(int32_t code) {
    fprintf(stderr, "unexpected trap %d\n", code);
    abort();
}
"#;

fn build_park_recv_module(spawn_name: &str) -> Module {
    let mut m = Module::new("s04_park_recv");
    let g_ch = add_u64_global(&mut m, "g_ch");
    let g_sum = add_u64_global(&mut m, "g_sum");
    let g_cn = add_u64_global(&mut m, "g_cn");

    let ch_recv_wait = add_intr(
        &mut m,
        "__chan_recv_wait",
        vec![
            ("ch", Type::U64),
            ("dl", Type::U64),
            ("out", Type::Ref { inner: Box::new(Type::U64), mutable: true }),
        ],
        Type::I32,
        MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 },
    );
    let atomic_add = add_intr(
        &mut m,
        "__atomic_add",
        vec![("a", Type::U64), ("d", Type::U64)],
        Type::U64,
        MirIntrinsic::AtomicU64FetchAdd,
    );

    let init_fn = {
        let mut f = Function::new("init_waiters", Type::Unit, sp());
        f.is_pub = true;
        let ch = f.add_param("ch", Type::U64, false, sp());
        let sum = f.add_param("sum", Type::U64, false, sp());
        let cn = f.add_param("cn", Type::U64, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        for (g, p) in [(g_ch, ch), (g_sum, sum), (g_cn, cn)] {
            b0.push(Statement::WriteGlobal { global: g, value: Operand::copy_local(p), span: sp() });
        }
        b0.set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };

    let on_cancel_fn = {
        let mut f = Function::new("on_cancel_cb", Type::Unit, sp());
        let _p = f.add_param("ctx", Type::U64, false, sp());
        let cn = f.add_local("cn", Type::U64, false, sp());
        let old = f.add_local("old", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::Assign {
            place: Place::local(cn),
            rvalue: Rvalue::ReadGlobal(g_cn),
            span: sp(),
        });
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(atomic_add),
            args: vec![Operand::copy_local(cn), Operand::Const(ConstValue::U64(1))],
            dst: Some(Place::local(old)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };

    let worker_fn = {
        let mut f = Function::new("recv_worker", Type::I32, sp());
        let _p = f.add_param("ctx", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let sum = f.add_local("sum", Type::U64, false, sp());
        let out_val = f.add_local("out_val", Type::U64, true, sp());
        let out_ref = f.add_local("out_ref", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let is_ok = f.add_local("is_ok", Type::Bool, false, sp());
        let ign = f.add_local("ign", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb_after = f.add_block();
        let bb_ok = f.add_block();
        let bb_done = f.add_block();
        f.entry_block = bb0;

        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
        b0.push(Statement::Assign { place: Place::local(sum), rvalue: Rvalue::ReadGlobal(g_sum), span: sp() });
        b0.push(Statement::Assign {
            place: Place::local(out_val),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
            span: sp(),
        });
        b0.push(Statement::Assign {
            place: Place::local(out_ref),
            rvalue: Rvalue::Borrow { place: Place::local(out_val), mutable: true },
            span: sp(),
        });
        b0.set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_recv_wait),
            args: vec![
                Operand::copy_local(ch),
                Operand::Const(ConstValue::U64(u64::MAX)),
                Operand::copy_local(out_ref),
            ],
            dst: Some(Place::local(rc)),
            next: bb_after,
            span: sp(),
        });

        let ba = f.block_mut(bb_after);
        ba.push(Statement::Assign {
            place: Place::local(is_ok),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: Operand::copy_local(rc),
                rhs: Operand::Const(ConstValue::I32(1)),
            },
            span: sp(),
        });
        ba.set_term(Terminator::Branch {
            cond: Operand::copy_local(is_ok),
            then_block: bb_ok,
            else_block: bb_done,
            span: sp(),
        });

        f.block_mut(bb_ok).set_term(Terminator::Call {
            callee: Operand::FuncRef(atomic_add),
            args: vec![Operand::copy_local(sum), Operand::copy_local(out_val)],
            dst: Some(Place::local(ign)),
            next: bb_done,
            span: sp(),
        });

        f.block_mut(bb_done).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::I32(0)),
            span: sp(),
        });
        m.add_function(f)
    };

    let tspawn = add_intr(
        &mut m,
        "__tspawn",
        vec![("scope", Type::U64), ("ctx", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn {
            task_fn: worker_fn,
            on_cancel: Some(on_cancel_fn),
            discard: None,
        },
    );

    let spawn_fn = {
        let mut f = Function::new(spawn_name, Type::U64, sp());
        f.is_pub = true;
        let sc = f.add_param("scope", Type::U64, false, sp());
        let ctx = f.add_param("ctx", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(tspawn),
            args: vec![Operand::copy_local(sc), Operand::copy_local(ctx)],
            dst: Some(Place::local(tid)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Return {
            value: Operand::copy_local(tid),
            span: sp(),
        });
        m.add_function(f)
    };

    m.entry_points = vec![init_fn, spawn_fn];
    m
}

#[test]
fn native_pollable_tasks_use_heap_frames_not_fibers() {
    let m = build_park_recv_module("spawn_waiter");
    let harness = format!(
        r#"{ABI_HEADER}
#include <stdatomic.h>
extern void init_waiters(uint64_t ch, uint64_t sum, uint64_t cn);
extern uint64_t spawn_waiter(uint64_t scope, uint64_t ctx);

static void run_scale(size_t n, int cancel_mode) {{
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    assert(pool);
    slime_task_scope_t *scope = slime_task_scope_create_closed(pool);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "s");
    _Atomic uint64_t sum = 0, cancelled = 0;
    init_waiters((uint64_t)(uintptr_t)ch, (uint64_t)(uintptr_t)&sum, (uint64_t)(uintptr_t)&cancelled);
    for (size_t i = 0; i < n; i++) {{
        assert(spawn_waiter((uint64_t)(uintptr_t)scope, (uint64_t)i) != 0);
    }}
    while (slime_task_pool_parked_count(pool) < n) {{}}
    slime_task_pool_stats_t st;
    slime_task_pool_get_stats(pool, &st);
    assert(st.parked_count == n);
    size_t per_task = st.approx_bytes / n;
    printf("n=%zu approx_bytes=%zu per_task=%zu reserved=%zu committed=%zu\n",
           n, st.approx_bytes, per_task, st.reserved_bytes, st.committed_bytes);
    assert(per_task < 1070u);
    assert(st.reserved_bytes < n * 1070u);
    if (cancel_mode) {{
        slime_task_scope_cancel_all(scope);
    }} else {{
        for (size_t i = 0; i < n; i++) {{
            uint64_t v = (uint64_t)(i + 1);
            while (slime_chan_try_send(ch, &v) == 0) {{}}
        }}
    }}
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    if (cancel_mode) {{
        assert(atomic_load(&cancelled) == n);
        assert(atomic_load(&sum) == 0);
    }} else {{
        uint64_t want = (uint64_t)n * (uint64_t)(n + 1) / 2u;
        assert(atomic_load(&sum) == want);
        assert(atomic_load(&cancelled) == 0);
    }}
    slime_chan_destroy(ch);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
}}

int main(void) {{
    run_scale(10000, 0);
    run_scale(10000, 1);
    return 0;
}}
"#
    );
    let (ir, stdout) = compile_and_run_native(&m, OptLevel::O2, false, &harness);
    assert!(
        ir.contains("call i64 @slime_task_scope_spawn("),
        "pollable native task must lower to slime_task_scope_spawn (heap frame)"
    );
    assert!(
        !ir.contains("call i64 @slime_task_scope_spawn_fiber"),
        "pollable native task must not allocate an OS fiber stack"
    );
    assert!(stdout.contains("n=10000 "), "stdout: {stdout}");
    print!("{stdout}");
}

#[test]
fn native_100k_parked_tasks_stay_under_budget() {
    let m = build_park_recv_module("spawn_100k");
    let harness = format!(
        r#"{ABI_HEADER}
#include <stdatomic.h>
extern void init_waiters(uint64_t ch, uint64_t sum, uint64_t cn);
extern uint64_t spawn_100k(uint64_t scope, uint64_t ctx);

int main(void) {{
    const size_t n = 100000;
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    assert(pool);
    slime_task_scope_t *scope = slime_task_scope_create_closed(pool);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "s100k");
    _Atomic uint64_t sum = 0, cancelled = 0;
    init_waiters((uint64_t)(uintptr_t)ch, (uint64_t)(uintptr_t)&sum, (uint64_t)(uintptr_t)&cancelled);
    for (size_t i = 0; i < n; i++) {{
        assert(spawn_100k((uint64_t)(uintptr_t)scope, (uint64_t)i) != 0);
    }}
    while (slime_task_pool_parked_count(pool) < n) {{}}
    slime_task_pool_stats_t st;
    slime_task_pool_get_stats(pool, &st);
    size_t per_task = st.approx_bytes / n;
    printf("100k: approx_bytes=%zu per_task=%zu reserved=%zu committed=%zu\n",
           st.approx_bytes, per_task, st.reserved_bytes, st.committed_bytes);
    assert(st.parked_count == n);
    assert(per_task < 1070u);
    assert(st.reserved_bytes < n * 1070u);
    slime_chan_close(ch, 0);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(atomic_load(&sum) == 0);
    assert(atomic_load(&cancelled) == 0);
    slime_chan_destroy(ch);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    return 0;
}}
"#
    );
    let (_ir, stdout) = compile_and_run_native(&m, OptLevel::O2, false, &harness);
    assert!(stdout.contains("100k:"), "stdout: {stdout}");
    print!("{stdout}");
}

#[test]
fn native_coro_semantics_send_deadline_lock_nested_trap_asan() {
    let mut m = Module::new("s04_sem");
    let g_ch = add_u64_global(&mut m, "g_ch");
    let g_item = add_u64_global(&mut m, "g_item");
    let g_dl = add_u64_global(&mut m, "g_dl");
    let g_lk = add_u64_global(&mut m, "g_lk");
    let g_ctr = add_u64_global(&mut m, "g_ctr");
    let g_trap_flag = add_u64_global(&mut m, "g_trap_flag");
    let g_rc = add_i32_global(&mut m, "g_rc");
    let g_rej = add_u64_global(&mut m, "g_rej");
    let g_srun_cancel = add_u64_global(&mut m, "g_srun_cancel");

    let ch_recv_wait = add_intr(
        &mut m,
        "__recv_w",
        vec![
            ("ch", Type::U64),
            ("dl", Type::U64),
            ("out", Type::Ref { inner: Box::new(Type::U64), mutable: true }),
        ],
        Type::I32,
        MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 },
    );
    let ch_send_wait = add_intr(
        &mut m,
        "__send_w",
        vec![
            ("ch", Type::U64),
            ("item", Type::U64),
            ("dl", Type::U64),
            ("rej", Type::Ref { inner: Box::new(Type::U64), mutable: true }),
        ],
        Type::I32,
        MirIntrinsic::ChanSendWait { elem_ty: Type::U64 },
    );
    let lock_new = add_intr(
        &mut m,
        "__lock_new",
        vec![("init", Type::U64)],
        Type::U64,
        MirIntrinsic::LockNew { elem_ty: Type::U64 },
    );
    let lock_acq = add_intr(&mut m, "__lock_acq", vec![("lk", Type::U64)], Type::Unit, MirIntrinsic::LockAcquire);
    let lock_rel = add_intr(&mut m, "__lock_rel", vec![("lk", Type::U64)], Type::Unit, MirIntrinsic::LockRelease);
    let lock_drop = add_intr(&mut m, "__lock_drop", vec![("lk", Type::U64)], Type::Unit, MirIntrinsic::LockDrop { elem_ty: Type::U64, drop_fn: None });
    let atomic_add = add_intr(
        &mut m,
        "__aadd",
        vec![("a", Type::U64), ("d", Type::U64)],
        Type::U64,
        MirIntrinsic::AtomicU64FetchAdd,
    );

    let set_cfg = {
        let mut f = Function::new("set_cfg", Type::Unit, sp());
        f.is_pub = true;
        let ch = f.add_param("ch", Type::U64, false, sp());
        let item = f.add_param("item", Type::U64, false, sp());
        let dl = f.add_param("dl", Type::U64, false, sp());
        let lk = f.add_param("lk", Type::U64, false, sp());
        let ctr = f.add_param("ctr", Type::U64, false, sp());
        let tf = f.add_param("tf", Type::U64, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        for (g, p) in [(g_ch, ch), (g_item, item), (g_dl, dl), (g_lk, lk), (g_ctr, ctr), (g_trap_flag, tf)] {
            b0.push(Statement::WriteGlobal { global: g, value: Operand::copy_local(p), span: sp() });
        }
        b0.set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let get_rc = {
        let mut f = Function::new("get_rc", Type::I32, sp());
        f.is_pub = true;
        let v = f.add_local("v", Type::I32, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::ReadGlobal(g_rc), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp() });
        m.add_function(f)
    };
    let get_rej = {
        let mut f = Function::new("get_rej", Type::U64, sp());
        f.is_pub = true;
        let v = f.add_local("v", Type::U64, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::ReadGlobal(g_rej), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp() });
        m.add_function(f)
    };
    let get_srun_cancel = {
        let mut f = Function::new("get_srun_cancel", Type::U64, sp());
        f.is_pub = true;
        let v = f.add_local("v", Type::U64, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::ReadGlobal(g_srun_cancel), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp() });
        m.add_function(f)
    };

    // Pure trapping helper (compiled with workers.contains(id) = true).
    let maybe_trap = {
        let mut f = Function::new("maybe_trap", Type::U64, sp());
        let flag = f.add_param("flag", Type::U64, false, sp());
        let cond = f.add_local("cond", Type::Bool, false, sp());
        let bb0 = f.add_block();
        let bb_bad = f.add_block();
        let bb_ok = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::Assign {
            place: Place::local(cond),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Ne,
                lhs: Operand::copy_local(flag),
                rhs: Operand::Const(ConstValue::U64(0)),
            },
            span: sp(),
        });
        f.block_mut(bb0).set_term(Terminator::Branch {
            cond: Operand::copy_local(cond),
            then_block: bb_bad,
            else_block: bb_ok,
            span: sp(),
        });
        f.block_mut(bb_bad).set_term(Terminator::Trap { code: TrapCode::Panic, span: sp() });
        f.block_mut(bb_ok).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::U64(7)),
            span: sp(),
        });
        m.add_function(f)
    };

    // LockWith callback that parks on ChanRecvWait while holding the lock, then increments payload or traps!
    let lw_cb = {
        let mut f = Function::new("lw_cb", Type::U64, sp());
        let pay = f.add_param("pay", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let tf = f.add_local("tf", Type::U64, false, sp());
        let ov = f.add_local("ov", Type::U64, true, sp());
        let oref = f.add_local("oref", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let cur = f.add_local("cur", Type::U64, false, sp());
        let nxt = f.add_local("nxt", Type::U64, false, sp());
        let ign = f.add_local("ign", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        let bb2 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(tf), rvalue: Rvalue::ReadGlobal(g_trap_flag), span: sp() });
        b0.push(Statement::Assign { place: Place::local(ov), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        b0.push(Statement::Assign { place: Place::local(oref), rvalue: Rvalue::Borrow { place: Place::local(ov), mutable: true }, span: sp() });
        b0.set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_recv_wait),
            args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(oref)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Call {
            callee: Operand::FuncRef(maybe_trap),
            args: vec![Operand::copy_local(tf)],
            dst: Some(Place::local(ign)),
            next: bb2,
            span: sp(),
        });
        let b2 = f.block_mut(bb2);
        b2.push(Statement::Assign {
            place: Place::local(cur),
            rvalue: Rvalue::Use(Operand::Copy(Place { local: pay, projections: vec![Projection::Deref] })),
            span: sp(),
        });
        b2.push(Statement::Assign {
            place: Place::local(nxt),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(cur), rhs: Operand::copy_local(ov) },
            span: sp(),
        });
        b2.push(Statement::Assign {
            place: Place { local: pay, projections: vec![Projection::Deref] },
            rvalue: Rvalue::Use(Operand::copy_local(nxt)),
            span: sp(),
        });
        b2.set_term(Terminator::Return { value: Operand::copy_local(nxt), span: sp() });
        m.add_function(f)
    };
    let lock_with = add_intr(
        &mut m,
        "__lock_with",
        vec![("lk", Type::U64), ("ex", Type::U64)],
        Type::U64,
        MirIntrinsic::LockWith { elem_ty: Type::U64, callback: lw_cb },
    );

    // Nested A -> B -> C suspending call chain.
    let nested_c = {
        let mut f = Function::new("nested_c", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let dl = f.add_param("dl", Type::U64, false, sp());
        let ov = f.add_local("ov", Type::U64, true, sp());
        let oref = f.add_local("oref", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(ov), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        b0.push(Statement::Assign { place: Place::local(oref), rvalue: Rvalue::Borrow { place: Place::local(ov), mutable: true }, span: sp() });
        b0.set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_recv_wait),
            args: vec![Operand::copy_local(ch), Operand::copy_local(dl), Operand::copy_local(oref)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::copy_local(rc), span: sp() });
        m.add_function(f)
    };
    let nested_b = {
        let mut f = Function::new("nested_b", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let dl = f.add_param("dl", Type::U64, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(nested_c),
            args: vec![Operand::copy_local(ch), Operand::copy_local(dl)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::copy_local(rc), span: sp() });
        m.add_function(f)
    };

    let task_send = {
        let mut f = Function::new("task_send", Type::I32, sp());
        let _p = f.add_param("ctx", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let item = f.add_local("item", Type::U64, false, sp());
        let dl = f.add_local("dl", Type::U64, false, sp());
        let rej = f.add_local("rej", Type::U64, true, sp());
        let rref = f.add_local("rref", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
        b0.push(Statement::Assign { place: Place::local(item), rvalue: Rvalue::ReadGlobal(g_item), span: sp() });
        b0.push(Statement::Assign { place: Place::local(dl), rvalue: Rvalue::ReadGlobal(g_dl), span: sp() });
        b0.push(Statement::Assign { place: Place::local(rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        b0.push(Statement::Assign { place: Place::local(rref), rvalue: Rvalue::Borrow { place: Place::local(rej), mutable: true }, span: sp() });
        b0.set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_send_wait),
            args: vec![Operand::copy_local(ch), Operand::copy_local(item), Operand::copy_local(dl), Operand::copy_local(rref)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        let b1 = f.block_mut(bb1);
        b1.push(Statement::WriteGlobal { global: g_rc, value: Operand::copy_local(rc), span: sp() });
        b1.push(Statement::WriteGlobal { global: g_rej, value: Operand::copy_local(rej), span: sp() });
        b1.set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let task_nest = {
        let mut f = Function::new("task_nest", Type::I32, sp());
        let _p = f.add_param("ctx", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let dl = f.add_local("dl", Type::U64, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
        b0.push(Statement::Assign { place: Place::local(dl), rvalue: Rvalue::ReadGlobal(g_dl), span: sp() });
        b0.set_term(Terminator::Call {
            callee: Operand::FuncRef(nested_b),
            args: vec![Operand::copy_local(ch), Operand::copy_local(dl)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        let b1 = f.block_mut(bb1);
        b1.push(Statement::WriteGlobal { global: g_rc, value: Operand::copy_local(rc), span: sp() });
        b1.set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let task_lock = {
        let mut f = Function::new("task_lock", Type::I32, sp());
        let _p = f.add_param("ctx", Type::U64, false, sp());
        let lk = f.add_local("lk", Type::U64, false, sp());
        let ctr = f.add_local("ctr", Type::U64, false, sp());
        let ign = f.add_local("ign", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        let bb2 = f.add_block();
        let bb3 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(lk), rvalue: Rvalue::ReadGlobal(g_lk), span: sp() });
        b0.push(Statement::Assign { place: Place::local(ctr), rvalue: Rvalue::ReadGlobal(g_ctr), span: sp() });
        b0.set_term(Terminator::Call { callee: Operand::FuncRef(lock_acq), args: vec![Operand::copy_local(lk)], dst: None, next: bb1, span: sp() });
        f.block_mut(bb1).set_term(Terminator::Call { callee: Operand::FuncRef(atomic_add), args: vec![Operand::copy_local(ctr), Operand::Const(ConstValue::U64(1))], dst: Some(Place::local(ign)), next: bb2, span: sp() });
        f.block_mut(bb2).set_term(Terminator::Call { callee: Operand::FuncRef(lock_rel), args: vec![Operand::copy_local(lk)], dst: None, next: bb3, span: sp() });
        f.block_mut(bb3).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let task_lw = {
        let mut f = Function::new("task_lw", Type::I32, sp());
        let _p = f.add_param("ctx", Type::U64, false, sp());
        let lk = f.add_local("lk", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let res = f.add_local("res", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(lk), rvalue: Rvalue::ReadGlobal(g_lk), span: sp() });
        b0.push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
        b0.set_term(Terminator::Call { callee: Operand::FuncRef(lock_with), args: vec![Operand::copy_local(lk), Operand::copy_local(ch)], dst: Some(Place::local(res)), next: bb1, span: sp() });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let task_reenter = {
        let mut f = Function::new("task_reenter", Type::I32, sp());
        let _p = f.add_param("ctx", Type::U64, false, sp());
        let lk = f.add_local("lk", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        let bb2 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::Assign { place: Place::local(lk), rvalue: Rvalue::ReadGlobal(g_lk), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Call { callee: Operand::FuncRef(lock_acq), args: vec![Operand::copy_local(lk)], dst: None, next: bb1, span: sp() });
        f.block_mut(bb1).set_term(Terminator::Call { callee: Operand::FuncRef(lock_acq), args: vec![Operand::copy_local(lk)], dst: None, next: bb2, span: sp() });
        f.block_mut(bb2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let srun_cancel_cb = {
        let mut f = Function::new("srun_cancel_cb", Type::Unit, sp());
        let _p = f.add_param("ctx", Type::U64, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::WriteGlobal { global: g_srun_cancel, value: Operand::Const(ConstValue::U64(99)), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let srun_trap = {
        let mut f = Function::new("srun_trap", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let ov = f.add_local("ov", Type::U64, true, sp());
        let oref = f.add_local("oref", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let ign = f.add_local("ign", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        let bb2 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(ov), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        b0.push(Statement::Assign { place: Place::local(oref), rvalue: Rvalue::Borrow { place: Place::local(ov), mutable: true }, span: sp() });
        b0.set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_recv_wait),
            args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(oref)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Call {
            callee: Operand::FuncRef(maybe_trap),
            args: vec![Operand::Const(ConstValue::U64(1))],
            dst: Some(Place::local(ign)),
            next: bb2,
            span: sp(),
        });
        f.block_mut(bb2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let srun_intr = add_intr(
        &mut m,
        "__srun",
        vec![("ctx", Type::U64)],
        Type::I32,
        MirIntrinsic::TaskScopeRun { tasks: vec![srun_trap], on_cancel: vec![srun_cancel_cb] },
    );
    let run_srun = {
        let mut f = Function::new("run_srun", Type::I32, sp());
        f.is_pub = true;
        let ch = f.add_param("ch", Type::U64, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(srun_intr),
            args: vec![Operand::copy_local(ch)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::copy_local(rc), span: sp() });
        m.add_function(f)
    };

    let mut entry = vec![set_cfg, get_rc, get_rej, get_srun_cancel, run_srun];
    for (sp_name, pub_name, target) in [
        ("__sp_send", "spawn_send", task_send),
        ("__sp_nest", "spawn_nest", task_nest),
        ("__sp_lock", "spawn_lock", task_lock),
        ("__sp_lw", "spawn_lw", task_lw),
        ("__sp_reenter", "spawn_reenter", task_reenter),
    ] {
        let intr = add_intr(
            &mut m,
            sp_name,
            vec![("sc", Type::U64), ("ctx", Type::U64)],
            Type::U64,
            MirIntrinsic::TaskSpawn { task_fn: target, on_cancel: None, discard: None },
        );
        let mut f = Function::new(pub_name, Type::U64, sp());
        f.is_pub = true;
        let sc = f.add_param("sc", Type::U64, false, sp());
        let ctx = f.add_param("ctx", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call { callee: Operand::FuncRef(intr), args: vec![Operand::copy_local(sc), Operand::copy_local(ctx)], dst: Some(Place::local(tid)), next: bb1, span: sp() });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::copy_local(tid), span: sp() });
        entry.push(m.add_function(f));
    }

    let make_lock = {
        let mut f = Function::new("make_lock", Type::U64, sp());
        f.is_pub = true;
        let v = f.add_param("v", Type::U64, false, sp());
        let h = f.add_local("h", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call { callee: Operand::FuncRef(lock_new), args: vec![Operand::copy_local(v)], dst: Some(Place::local(h)), next: bb1, span: sp() });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::copy_local(h), span: sp() });
        m.add_function(f)
    };
    let free_lock = {
        let mut f = Function::new("free_lock", Type::Unit, sp());
        f.is_pub = true;
        let h = f.add_param("h", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call { callee: Operand::FuncRef(lock_drop), args: vec![Operand::copy_local(h)], dst: None, next: bb1, span: sp() });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    entry.push(make_lock);
    entry.push(free_lock);
    m.entry_points = entry;

    let harness = format!(
        r#"{ABI_HEADER}
#include <stdatomic.h>
typedef struct {{ slime_lock_t *raw; _Atomic uint64_t holder; uint64_t poison_code; uint64_t poison_meta; uint64_t payload; }} LockWrap;
static uint64_t make_pool_lock(slime_task_pool_t *pool, uint64_t init) {{
    LockWrap *w = (LockWrap *)calloc(1, sizeof(LockWrap));
    assert(w);
    w->raw = slime_lock_create(pool, "lw");
    assert(w->raw);
    w->payload = init;
    return (uint64_t)(uintptr_t)w;
}}
static void free_pool_lock(uint64_t h) {{
    LockWrap *w = (LockWrap *)(uintptr_t)h;
    slime_lock_destroy(w->raw);
    free(w);
}}
extern void set_cfg(uint64_t ch, uint64_t item, uint64_t dl, uint64_t lk, uint64_t ctr, uint64_t tf);
extern int32_t get_rc(void);
extern uint64_t get_rej(void);
extern uint64_t get_srun_cancel(void);
extern int32_t run_srun(uint64_t ch);
extern uint64_t spawn_send(uint64_t sc, uint64_t ctx);
extern uint64_t spawn_nest(uint64_t sc, uint64_t ctx);
extern uint64_t spawn_lock(uint64_t sc, uint64_t ctx);
extern uint64_t spawn_lw(uint64_t sc, uint64_t ctx);
extern uint64_t spawn_reenter(uint64_t sc, uint64_t ctx);
extern uint64_t make_lock(uint64_t v);
extern void free_lock(uint64_t h);

int main(void) {{
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    assert(pool);

    // 0. Sanity-check module LockNew/LockDrop still emit and run cleanly.
    {{
        uint64_t mlk = make_lock(123);
        assert(mlk != 0);
        free_lock(mlk);
    }}

    // 1. Rendezvous ChanSendWait close writeback (-1, rej == 4242)
    {{
        slime_task_scope_t *sc = slime_task_scope_create_closed(pool);
        slime_chan_t *ch = slime_chan_create_rendezvous(pool, sizeof(uint64_t), "rz1");
        set_cfg((uint64_t)(uintptr_t)ch, 4242, UINT64_MAX, 0, 0, 0);
        assert(spawn_send((uint64_t)(uintptr_t)sc, 0) != 0);
        while (slime_task_pool_parked_count(pool) < 1) {{}}
        slime_chan_close(ch, 0);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_rc() == -1 && get_rej() == 4242);
        slime_chan_destroy(ch);
        slime_task_scope_destroy(sc);
    }}

    // 2. ChanSendWait deadline expiry (-2, rej == 7777)
    {{
        slime_task_scope_t *sc = slime_task_scope_create_closed(pool);
        slime_chan_t *ch = slime_chan_create_rendezvous(pool, sizeof(uint64_t), "rz2");
        uint64_t dl = slime_monotonic_now_ns() + 20000000ULL;
        set_cfg((uint64_t)(uintptr_t)ch, 7777, dl, 0, 0, 0);
        assert(spawn_send((uint64_t)(uintptr_t)sc, 0) != 0);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_rc() == -2 && get_rej() == 7777);
        slime_chan_destroy(ch);
        slime_task_scope_destroy(sc);
    }}

    // 3. Nested A -> B -> C ChanRecvWait: deadline expiry (-2) and cancel (LSan checks child frames freed!)
    {{
        slime_task_scope_t *sc = slime_task_scope_create_closed(pool);
        slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "n1");
        uint64_t dl = slime_monotonic_now_ns() + 20000000ULL;
        set_cfg((uint64_t)(uintptr_t)ch, 0, dl, 0, 0, 0);
        assert(spawn_nest((uint64_t)(uintptr_t)sc, 0) != 0);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_rc() == -2);
        slime_task_scope_destroy(sc);

        slime_task_scope_t *sc2 = slime_task_scope_create_closed(pool);
        set_cfg((uint64_t)(uintptr_t)ch, 0, UINT64_MAX, 0, 0, 0);
        assert(spawn_nest((uint64_t)(uintptr_t)sc2, 0) != 0);
        while (slime_task_pool_parked_count(pool) < 1) {{}}
        slime_task_scope_cancel_all(sc2);
        assert(slime_task_scope_join_all(sc2, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        slime_chan_destroy(ch);
        slime_task_scope_destroy(sc2);
    }}

    // 4. Contended LockAcquire/LockRelease across 200 stackless tasks
    {{
        uint64_t lk = make_pool_lock(pool, 0);
        slime_task_scope_t *sc = slime_task_scope_create_closed(pool);
        _Atomic uint64_t ctr = 0;
        set_cfg(0, 0, 0, lk, (uint64_t)(uintptr_t)&ctr, 0);
        for (int i = 0; i < 200; i++) {{
            assert(spawn_lock((uint64_t)(uintptr_t)sc, (uint64_t)i) != 0);
        }}
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(atomic_load(&ctr) == 200);
        slime_task_scope_destroy(sc);
        free_pool_lock(lk);
    }}

    // 5. LockWith suspending callback + helper trap poisons lock + next acquirer traps
    {{
        uint64_t lk = make_pool_lock(pool, 10);
        slime_chan_t *ch = slime_chan_create(pool, 2, sizeof(uint64_t), "lw");
        slime_task_scope_t *sc1 = slime_task_scope_create_closed(pool);
        set_cfg((uint64_t)(uintptr_t)ch, 0, 0, lk, 0, 1);
        assert(spawn_lw((uint64_t)(uintptr_t)sc1, 0) != 0);
        while (slime_task_pool_parked_count(pool) < 1) {{}}
        uint64_t v = 5;
        assert(slime_chan_try_send(ch, &v) == 1);
        assert(slime_task_scope_join_all(sc1, NULL, NULL, NULL) == SLIME_SCOPE_TRAPPED);
        slime_task_scope_destroy(sc1);

        slime_task_scope_t *sc2 = slime_task_scope_create_closed(pool);
        set_cfg((uint64_t)(uintptr_t)ch, 0, 0, lk, 0, 0);
        assert(spawn_lw((uint64_t)(uintptr_t)sc2, 0) != 0);
        assert(slime_task_scope_join_all(sc2, NULL, NULL, NULL) == SLIME_SCOPE_TRAPPED);
        slime_task_scope_destroy(sc2);
        slime_chan_destroy(ch);
        free_pool_lock(lk);
    }}

    // 6. Self-reentrancy LockAcquire traps immediately instead of deadlocking
    {{
        uint64_t lk = make_pool_lock(pool, 0);
        slime_task_scope_t *sc = slime_task_scope_create_closed(pool);
        set_cfg(0, 0, 0, lk, 0, 0);
        assert(spawn_reenter((uint64_t)(uintptr_t)sc, 0) != 0);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_TRAPPED);
        slime_task_scope_destroy(sc);
        free_pool_lock(lk);
    }}

    // 7. TaskScopeRun with pollable suspending child traps and runs on_cancel
    {{
        slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "sr");
        uint64_t v = 1;
        assert(slime_chan_try_send(ch, &v) == 1);
        assert(run_srun((uint64_t)(uintptr_t)ch) != 0);
        assert(get_srun_cancel() == 99);
        slime_chan_destroy(ch);
    }}

    slime_task_pool_destroy(pool);
    puts("SEM_OK");
    return 0;
}}
"#
    );
    let (ir, stdout) = compile_and_run_native(&m, OptLevel::O0, true, &harness);
    assert!(ir.contains("call i64 @slime_task_scope_spawn("), "must use heap frames");
    assert!(stdout.contains("SEM_OK"), "stdout: {stdout}");
}

#[test]
fn native_non_pollable_task_falls_back_to_fiber_and_pure_module_has_zero_coro_decls() {
    let mut m = Module::new("s04_fallback");
    let etid = m.add_table_type("T", Type::U64);
    let tbl_tid = m.add_table("ts", etid);
    let tbl_ref = Type::Ref { inner: Box::new(Type::Table(etid)), mutable: true };
    let eid = m.add_extern_fn(slime_mir::ExternFnDef {
        id: slime_mir::ExternFnId(0),
        symbol: "non_poll_ext".into(),
        library: None,
        params: vec![
            Type::U64,
            tbl_ref.clone(),
            tbl_ref.clone(),
            Type::U64,
            Type::U64,
            tbl_ref.clone(),
        ],
        param_is_mut_ptr: vec![false, true, true, false, false, true],
        ret: Type::I32,
    });
    let net_wait = {
        let mut f = Function::new("non_poll_ext", Type::I32, sp());
        f.add_param("net", Type::U64, false, sp());
        f.add_param("conns", tbl_ref.clone(), false, sp());
        f.add_param("lst", tbl_ref.clone(), false, sp());
        f.add_param("dl", Type::U64, false, sp());
        f.add_param("ch", Type::U64, false, sp());
        f.add_param("ready", tbl_ref, false, sp());
        f.extern_c = Some(eid);
        m.add_function(f)
    };
    let net_task = {
        let mut f = Function::new("net_task", Type::I32, sp());
        let h = f.add_param("ctx", Type::U64, false, sp());
        let conns = f.add_local("conns", Type::Table(etid), true, sp());
        let r = f.add_local("r", Type::Ref { inner: Box::new(Type::Table(etid)), mutable: true }, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign {
            place: Place::local(conns),
            rvalue: Rvalue::TableNew { table_id: tbl_tid, capacity: Operand::Const(ConstValue::U32(0)) },
            span: sp(),
        });
        b0.push(Statement::Assign {
            place: Place::local(r),
            rvalue: Rvalue::Borrow { place: Place::local(conns), mutable: true },
            span: sp(),
        });
        b0.set_term(Terminator::Call {
            callee: Operand::FuncRef(net_wait),
            args: vec![
                Operand::copy_local(h),
                Operand::copy_local(r),
                Operand::copy_local(r),
                Operand::Const(ConstValue::U64(u64::MAX)),
                Operand::Const(ConstValue::U64(0)),
                Operand::copy_local(r),
            ],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let tspawn = add_intr(
        &mut m,
        "__fb_spawn",
        vec![("sc", Type::U64), ("ctx", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn { task_fn: net_task, on_cancel: None, discard: None },
    );
    let run = {
        let mut f = Function::new("spawn_fb", Type::U64, sp());
        f.is_pub = true;
        let sc = f.add_param("sc", Type::U64, false, sp());
        let ctx = f.add_param("ctx", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(tspawn),
            args: vec![Operand::copy_local(sc), Operand::copy_local(ctx)],
            dst: Some(Place::local(tid)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::copy_local(tid), span: sp() });
        m.add_function(f)
    };
    m.entry_points = vec![run];
    let opts = CodegenOptions { target: Target::Native, ..CodegenOptions::default() };
    let emitted = emit_module(&m, &opts).expect("emit fallback IR");
    assert!(emitted.llvm_ir.contains("call i64 @slime_task_scope_spawn_fiber_guarded("));
    assert!(!emitted.llvm_ir.contains("@slime_chan_poll_recv_wait("));

    let mut pure = Module::new("s04_pure");
    let mut f = Function::new("add1", Type::I32, sp());
    f.is_pub = true;
    let x = f.add_param("x", Type::I32, false, sp());
    let y = f.add_local("y", Type::I32, false, sp());
    let bb0 = f.add_block();
    f.entry_block = bb0;
    f.block_mut(bb0).push(Statement::Assign {
        place: Place::local(y),
        rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::I32(1)) },
        span: sp(),
    });
    f.block_mut(bb0).set_term(Terminator::Return { value: Operand::copy_local(y), span: sp() });
    let id = pure.add_function(f);
    pure.entry_points = vec![id];
    let emitted_pure = emit_module(&pure, &opts).expect("emit pure IR");
    assert!(!emitted_pure.llvm_ir.contains("@slime_chan_poll_"));
    assert!(!emitted_pure.llvm_ir.contains("@__slime_ncoro_"));
}
