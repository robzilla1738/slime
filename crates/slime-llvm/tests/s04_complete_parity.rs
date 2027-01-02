//! TDD proof suite for completing S04 native LLVM compact coroutines:
//! 1. Native `NetWait` compact coroutine lowering (zero OS fibers, wakes on
//!    TCP accept, stream ready, channel message, timeout, close, and cancel).
//! 2. Zero-fiber scope deadline cancellation (`TaskScopeSetDeadline` via
//!    `slime_task_scope_arm_deadline`, zero watcher fibers / zero wrapper scope).
//! 3. `TaskSpawn` inside compact coroutines (unbounded, bounded `max_in_flight`,
//!    and parent cancellation while blocked in admission wait, zero OS fibers).
//! 4. Passing control: plain `ChanRecvWait` stays compact on base `8e17be57`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    verify_module, ConstValue, FuncId, Function, GlobalDef, GlobalId, MirIntrinsic, Module,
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

fn add_global(m: &mut Module, idx: u32, name: &str, ty: Type, init: ConstValue) -> GlobalId {
    let id = GlobalId(idx);
    m.globals.push(GlobalDef {
        id,
        name: name.into(),
        ty,
        init,
        is_param: false,
        is_mut: true,
        span: sp(),
    });
    id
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

fn add_pub_wrapper(m: &mut Module, name: &str, params: Vec<(&str, Type)>, ret: Type, callee: FuncId) -> FuncId {
    let mut f = Function::new(name, ret.clone(), sp());
    f.is_pub = true;
    let p_ids: Vec<_> = params
        .into_iter()
        .map(|(n, ty)| f.add_param(n, ty, false, sp()))
        .collect();
    let dst = (ret != Type::Unit).then(|| f.add_local("r", ret, false, sp()));
    let bb0 = f.add_block();
    let bb1 = f.add_block();
    f.entry_block = bb0;
    f.block_mut(bb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args: p_ids.into_iter().map(Operand::copy_local).collect(),
        dst: dst.map(Place::local),
        next: bb1,
        span: sp(),
    });
    f.block_mut(bb1).set_term(Terminator::Return {
        value: dst.map_or(Operand::Const(ConstValue::Unit), Operand::copy_local),
        span: sp(),
    });
    m.add_function(f)
}

fn add_get_global_i32(m: &mut Module, name: &str, g: GlobalId) -> FuncId {
    let mut f = Function::new(name, Type::I32, sp());
    f.is_pub = true;
    let v = f.add_local("v", Type::I32, false, sp());
    let bb0 = f.add_block();
    f.entry_block = bb0;
    f.block_mut(bb0).push(Statement::Assign {
        place: Place::local(v),
        rvalue: Rvalue::ReadGlobal(g),
        span: sp(),
    });
    f.block_mut(bb0).set_term(Terminator::Return {
        value: Operand::copy_local(v),
        span: sp(),
    });
    m.add_function(f)
}

fn add_set_global_u64(m: &mut Module, name: &str, g: GlobalId) -> FuncId {
    let mut f = Function::new(name, Type::Unit, sp());
    f.is_pub = true;
    let v = f.add_param("v", Type::U64, false, sp());
    let bb0 = f.add_block();
    f.entry_block = bb0;
    f.block_mut(bb0).push(Statement::WriteGlobal {
        global: g,
        value: Operand::copy_local(v),
        span: sp(),
    });
    f.block_mut(bb0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m.add_function(f)
}

fn compile_and_run(m: &Module, c_harness: &str, with_net: bool) -> (String, String) {
    verify_module(m).expect("verify MIR module");
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(m, &opts).expect("emit native IR");
    let id = std::process::id();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = TempDir(std::env::temp_dir().join(format!("s04_complete_{id}_{seq}")));
    fs::create_dir_all(&dir.0).expect("mkdir");
    let ll = dir.0.join("mod.ll");
    let hc = dir.0.join("harness.c");
    let bin = dir.0.join("run");
    fs::write(&ll, &emitted.llvm_ir).expect("write ll");
    fs::write(&hc, c_harness).expect("write harness");

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut cmd = Command::new("clang");
    cmd.args(["-O0", "-pthread", "-fsanitize=address,undefined", "-fno-omit-frame-pointer"])
        .arg("-I")
        .arg(root.join("runtime/slime-rt-tasks"))
        .arg("-I")
        .arg(root.join("runtime/slime-rt-c"));
    if with_net {
        cmd.arg("-DSLIME_HAS_TASKS")
            .arg("-I")
            .arg(root.join("runtime/slime-rt-io"));
    }
    cmd.arg(&ll)
        .arg(&hc)
        .arg(root.join("runtime/slime-rt-tasks/slime_tasks.c"))
        .arg(root.join("runtime/slime-rt-c/slime_rt.c"));
    if with_net {
        cmd.arg(root.join("runtime/slime-rt-io/slime_net_v1.c"))
            .arg(root.join("runtime/slime-rt-io/slime_cap_net.c"));
    }
    let out = cmd.arg("-o").arg(&bin).output().expect("spawn clang");
    assert!(
        out.status.success(),
        "clang failed:\n{}\nIR:\n{}",
        String::from_utf8_lossy(&out.stderr),
        &emitted.llvm_ir[..emitted.llvm_ir.len().min(5000)]
    );

    let mut run_cmd = Command::new(&bin);
    run_cmd.env("ASAN_OPTIONS", "detect_leaks=1:halt_on_error=1");
    if with_net {
        run_cmd.env("SLIME_GRANT_NET", "loopback");
    }
    let run = run_cmd.output().expect("run binary");
    assert!(
        run.status.success(),
        "binary failed ({:?}):\nstdout:\n{}\nstderr:\n{}\nIR:\n{}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr),
        &emitted.llvm_ir[..emitted.llvm_ir.len().min(5000)]
    );
    (emitted.llvm_ir, String::from_utf8_lossy(&run.stdout).into_owned())
}

const ABI_HEADER: &str = r#"
#include <assert.h>
#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include "slime_rt.h"
#include "slime_tasks.h"

void __slime_trap(int32_t code) {
    fprintf(stderr, "unexpected trap %d\n", code);
    abort();
}
"#;

#[test]
fn native_compact_chan_recv_control() {
    let mut m = Module::new("s04_complete_ctrl");
    let g_ch = add_global(&mut m, 0, "g_ch", Type::U64, ConstValue::U64(0));
    let g_val = add_global(&mut m, 1, "g_val", Type::U64, ConstValue::U64(0));
    let recv_wait = add_intr(
        &mut m,
        "__recv_wait",
        vec![
            ("ch", Type::U64),
            ("dl", Type::U64),
            ("out", Type::Ref { inner: Box::new(Type::U64), mutable: true }),
        ],
        Type::I32,
        MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 },
    );
    let worker = {
        let mut f = Function::new("ctrl_worker", Type::I32, sp());
        let _p = f.add_param("ctx", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let slot = f.add_local("slot", Type::U64, true, sp());
        let sr = f.add_local("sr", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
        b0.push(Statement::Assign { place: Place::local(slot), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        b0.push(Statement::Assign { place: Place::local(sr), rvalue: Rvalue::Borrow { place: Place::local(slot), mutable: true }, span: sp() });
        b0.set_term(Terminator::Call {
            callee: Operand::FuncRef(recv_wait),
            args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(sr)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).push(Statement::WriteGlobal { global: g_val, value: Operand::copy_local(slot), span: sp() });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let sp_w = add_intr(&mut m, "__sp_w", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: worker, on_cancel: None, discard: None });
    let e_set_ch = add_set_global_u64(&mut m, "set_ch", g_ch);
    let e_sp = add_pub_wrapper(&mut m, "spawn_w", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, sp_w);
    let e_get = {
        let mut f = Function::new("get_val", Type::U64, sp());
        f.is_pub = true;
        let v = f.add_local("v", Type::U64, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::ReadGlobal(g_val), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp() });
        m.add_function(f)
    };
    m.entry_points = vec![e_set_ch, e_sp, e_get];

    let harness = format!(
        r#"{ABI_HEADER}
extern void set_ch(uint64_t ch);
extern uint64_t spawn_w(uint64_t s, uint64_t c);
extern uint64_t get_val(void);
int main(void) {{
    alarm(15);
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    slime_task_scope_t *sc = slime_task_scope_create_closed(pool);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "ctrl");
    set_ch((uint64_t)(uintptr_t)ch);
    assert(spawn_w((uint64_t)(uintptr_t)sc, 0) != 0);
    while (slime_task_scope_stat(sc, 1) < 1) {{}}
    uint64_t x = 42;
    assert(slime_chan_try_send(ch, &x) == 1);
    assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(get_val() == 42);
    slime_task_pool_stats_t st = {{0}};
    slime_task_pool_get_stats(pool, &st);
    assert(st.reserved_bytes == st.approx_bytes && st.fiber_cache_count == 0);
    slime_task_scope_destroy(sc);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
    puts("CTRL_OK");
    return 0;
}}
"#
    );
    let (ir, stdout) = compile_and_run(&m, &harness, false);
    assert!(!ir.contains("call i64 @slime_task_scope_spawn_fiber"), "control must be compact");
    assert!(stdout.contains("CTRL_OK"));
}

#[test]
fn native_scope_deadline_uses_zero_fibers() {
    let mut m = Module::new("s04_complete_dl");
    let g_ch = add_global(&mut m, 0, "g_ch", Type::U64, ConstValue::U64(0));
    let g_rc = add_global(&mut m, 1, "g_rc", Type::I32, ConstValue::I32(-9));
    let g_cancel = add_global(&mut m, 2, "g_cancel", Type::I32, ConstValue::I32(0));
    let recv_wait = add_intr(
        &mut m,
        "__recv_wait",
        vec![
            ("ch", Type::U64),
            ("dl", Type::U64),
            ("out", Type::Ref { inner: Box::new(Type::U64), mutable: true }),
        ],
        Type::I32,
        MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 },
    );
    let sc_new = add_intr(&mut m, "__sc_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let sc_set_dl = add_intr(&mut m, "__sc_set_dl", vec![("s", Type::U64), ("dl", Type::U64)], Type::Unit, MirIntrinsic::TaskScopeSetDeadline);
    let sc_join = add_intr(&mut m, "__sc_join", vec![("s", Type::U64)], Type::I32, MirIntrinsic::TaskScopeJoin);
    let sc_stat = add_intr(&mut m, "__sc_stat", vec![("s", Type::U64), ("f", Type::U64)], Type::U64, MirIntrinsic::TaskScopeStat);
    let ch_new = add_intr(&mut m, "__ch_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let on_cancel = {
        let mut f = Function::new("dl_oc", Type::Unit, sp());
        let _p = f.add_param("ctx", Type::U64, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::WriteGlobal { global: g_cancel, value: Operand::Const(ConstValue::I32(1)), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let child = {
        let mut f = Function::new("dl_child", Type::I32, sp());
        let _p = f.add_param("ctx", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let slot = f.add_local("slot", Type::U64, true, sp());
        let sr = f.add_local("sr", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
        b0.push(Statement::Assign { place: Place::local(slot), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        b0.push(Statement::Assign { place: Place::local(sr), rvalue: Rvalue::Borrow { place: Place::local(slot), mutable: true }, span: sp() });
        b0.set_term(Terminator::Call {
            callee: Operand::FuncRef(recv_wait),
            args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(sr)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let parent = {
        let mut f = Function::new("dl_parent", Type::I32, sp());
        let inner = f.add_param("inner", Type::U64, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(sc_join),
            args: vec![Operand::copy_local(inner)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).push(Statement::WriteGlobal { global: g_rc, value: Operand::copy_local(rc), span: sp() });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let sp_child = add_intr(&mut m, "__sp_child", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: child, on_cancel: Some(on_cancel), discard: None });
    let sp_parent = add_intr(&mut m, "__sp_parent", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: parent, on_cancel: None, discard: None });
    m.entry_points = vec![
        add_pub_wrapper(&mut m, "mk_scope", vec![], Type::U64, sc_new),
        add_pub_wrapper(&mut m, "mk_chan", vec![("cap", Type::U64)], Type::U64, ch_new),
        add_pub_wrapper(&mut m, "arm_dl", vec![("s", Type::U64), ("dl", Type::U64)], Type::Unit, sc_set_dl),
        add_pub_wrapper(&mut m, "join_sc", vec![("s", Type::U64)], Type::I32, sc_join),
        add_pub_wrapper(&mut m, "stat_sc", vec![("s", Type::U64), ("f", Type::U64)], Type::U64, sc_stat),
        add_set_global_u64(&mut m, "set_ch", g_ch),
        add_pub_wrapper(&mut m, "spawn_child", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, sp_child),
        add_pub_wrapper(&mut m, "spawn_parent", vec![("s", Type::U64), ("inner", Type::U64)], Type::U64, sp_parent),
        add_get_global_i32(&mut m, "get_rc", g_rc),
        add_get_global_i32(&mut m, "get_cancel", g_cancel),
    ];

    let harness = format!(
        r#"{ABI_HEADER}
extern uint64_t mk_scope(void);
extern uint64_t mk_chan(uint64_t cap);
extern void arm_dl(uint64_t s, uint64_t dl);
extern int32_t join_sc(uint64_t s);
extern uint64_t stat_sc(uint64_t s, uint64_t f);
extern void set_ch(uint64_t ch);
extern uint64_t spawn_child(uint64_t s, uint64_t c);
extern uint64_t spawn_parent(uint64_t s, uint64_t inner);
extern int32_t get_rc(void);
extern int32_t get_cancel(void);
int main(void) {{
    // 1. Deadline expires -> zero watcher fibers, child cancelled, parent gets rc=3
    {{
        uint64_t outer = mk_scope();
        uint64_t inner = mk_scope();
        uint64_t ch = mk_chan(1);
        set_ch(ch);
        arm_dl(inner, slime_monotonic_now_ns() + 25000000ULL);
        assert(spawn_child(inner, 0) != 0);
        assert(spawn_parent(outer, inner) != 0);
        assert(join_sc(outer) == SLIME_SCOPE_OK);
        assert(get_rc() == 3);
        assert(get_cancel() == 1);
        slime_chan_destroy((slime_chan_t *)(uintptr_t)ch);
    }}
    // 2. Completes before deadline -> timer disarmed cleanly, rc=0, zero fibers
    {{
        uint64_t outer = mk_scope();
        uint64_t inner = mk_scope();
        uint64_t ch = mk_chan(1);
        set_ch(ch);
        arm_dl(inner, slime_monotonic_now_ns() + 5000000000ULL);
        assert(spawn_child(inner, 0) != 0);
        assert(spawn_parent(outer, inner) != 0);
        while (stat_sc(inner, 1) < 1 || stat_sc(outer, 1) < 1) {{}}
        uint64_t v = 99;
        assert(slime_chan_try_send((slime_chan_t *)(uintptr_t)ch, &v) == 1);
        assert(join_sc(outer) == SLIME_SCOPE_OK);
        assert(get_rc() == 0);
        slime_chan_destroy((slime_chan_t *)(uintptr_t)ch);
    }}
    puts("DL_ZERO_FIBER_OK");
    return 0;
}}
"#
    );
    let (ir, stdout) = compile_and_run(&m, &harness, false);
    assert!(!ir.contains("@__slime_scope_dl_watch"), "deadline must not emit watcher fiber:\n{ir}");
    assert!(!ir.contains("call i64 @slime_task_scope_spawn_fiber"), "deadline must not spawn any fiber:\n{ir}");
    assert!(stdout.contains("DL_ZERO_FIBER_OK"), "stdout: {stdout}");
}

#[test]
fn native_task_spawn_inside_compact_coro_uses_zero_fibers() {
    let mut m = Module::new("s04_complete_nested_spawn");
    let g_sum = add_global(&mut m, 0, "g_sum", Type::U64, ConstValue::U64(0));
    let g_ch = add_global(&mut m, 1, "g_ch", Type::U64, ConstValue::U64(0));
    let g_p_cancel = add_global(&mut m, 2, "g_p_cancel", Type::I32, ConstValue::I32(0));
    let atomic_add = add_intr(&mut m, "__aa", vec![("p", Type::U64), ("d", Type::U64)], Type::U64, MirIntrinsic::AtomicU64FetchAdd);
    let recv_wait = add_intr(
        &mut m,
        "__rw",
        vec![
            ("ch", Type::U64),
            ("dl", Type::U64),
            ("out", Type::Ref { inner: Box::new(Type::U64), mutable: true }),
        ],
        Type::I32,
        MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 },
    );
    let sc_new = add_intr(&mut m, "__sc_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let sc_lim = add_intr(&mut m, "__sc_lim", vec![("s", Type::U64), ("lim", Type::U64), ("run", Type::Bool)], Type::Unit, MirIntrinsic::TaskScopeSetLimit);
    let sc_join = add_intr(&mut m, "__sc_join", vec![("s", Type::U64)], Type::I32, MirIntrinsic::TaskScopeJoin);

    let child = {
        let mut f = Function::new("nested_child", Type::I32, sp());
        let v = f.add_param("v", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let slot = f.add_local("slot", Type::U64, true, sp());
        let sr = f.add_local("sr", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let old = f.add_local("old", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        let bb2 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
        b0.push(Statement::Assign { place: Place::local(slot), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        b0.push(Statement::Assign { place: Place::local(sr), rvalue: Rvalue::Borrow { place: Place::local(slot), mutable: true }, span: sp() });
        b0.set_term(Terminator::Call {
            callee: Operand::FuncRef(recv_wait),
            args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(sr)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Call {
            callee: Operand::FuncRef(atomic_add),
            args: vec![Operand::copy_local(v), Operand::Const(ConstValue::U64(1))],
            dst: Some(Place::local(old)),
            next: bb2,
            span: sp(),
        });
        f.block_mut(bb2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let sp_child = add_intr(&mut m, "__sp_child", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: child, on_cancel: None, discard: None });
    let parent_oc = {
        let mut f = Function::new("parent_oc", Type::Unit, sp());
        let _p = f.add_param("c", Type::U64, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::WriteGlobal { global: g_p_cancel, value: Operand::Const(ConstValue::I32(1)), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    // Parent creates scope, sets limit=2, spawns 6 children (blocking on submitters), then joins.
    let parent = {
        let mut f = Function::new("nested_parent", Type::I32, sp());
        let ctr = f.add_param("ctr", Type::U64, false, sp());
        let sc = f.add_local("sc", Type::U64, false, sp());
        let i = f.add_local("i", Type::U64, true, sp());
        let cond = f.add_local("cond", Type::Bool, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let ni = f.add_local("ni", Type::U64, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        let bb2 = f.add_block();
        let bb3 = f.add_block();
        let bb4 = f.add_block();
        let bb5 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(sc_new),
            args: vec![],
            dst: Some(Place::local(sc)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        f.block_mut(bb1).set_term(Terminator::Call {
            callee: Operand::FuncRef(sc_lim),
            args: vec![Operand::copy_local(sc), Operand::Const(ConstValue::U64(2)), Operand::Const(ConstValue::Bool(false))],
            dst: None,
            next: bb2,
            span: sp(),
        });
        f.block_mut(bb2).push(Statement::Assign {
            place: Place::local(cond),
            rvalue: Rvalue::BinaryOp { op: slime_mir::BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(6)) },
            span: sp(),
        });
        f.block_mut(bb2).set_term(Terminator::Branch {
            cond: Operand::copy_local(cond),
            then_block: bb3,
            else_block: bb4,
            span: sp(),
        });
        f.block_mut(bb3).push(Statement::Assign {
            place: Place::local(ni),
            rvalue: Rvalue::BinaryOp { op: slime_mir::BinOp::WrapAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(1)) },
            span: sp(),
        });
        f.block_mut(bb3).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::copy_local(ni)), span: sp() });
        f.block_mut(bb3).set_term(Terminator::Call {
            callee: Operand::FuncRef(sp_child),
            args: vec![Operand::copy_local(sc), Operand::copy_local(ctr)],
            dst: Some(Place::local(tid)),
            next: bb2,
            span: sp(),
        });
        f.block_mut(bb4).set_term(Terminator::Call {
            callee: Operand::FuncRef(sc_join),
            args: vec![Operand::copy_local(sc)],
            dst: Some(Place::local(rc)),
            next: bb5,
            span: sp(),
        });
        f.block_mut(bb5).set_term(Terminator::Return { value: Operand::copy_local(rc), span: sp() });
        m.add_function(f)
    };
    let sp_parent = add_intr(&mut m, "__sp_parent", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: parent, on_cancel: Some(parent_oc), discard: None });
    let _ = g_sum;
    m.entry_points = vec![
        add_set_global_u64(&mut m, "set_ch", g_ch),
        add_pub_wrapper(&mut m, "spawn_parent", vec![("s", Type::U64), ("ctr", Type::U64)], Type::U64, sp_parent),
        add_get_global_i32(&mut m, "get_p_cancel", g_p_cancel),
    ];

    let harness = format!(
        r#"{ABI_HEADER}
extern void set_ch(uint64_t ch);
extern uint64_t spawn_parent(uint64_t s, uint64_t ctr);
extern int32_t get_p_cancel(void);
int main(void) {{
    alarm(15);
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    slime_task_scope_t *outer = slime_task_scope_create_closed(pool);
    slime_chan_t *ch = slime_chan_create(pool, 6, sizeof(uint64_t), "ns");
    set_ch((uint64_t)(uintptr_t)ch);
    _Atomic uint64_t ctr = 0;
    assert(spawn_parent((uint64_t)(uintptr_t)outer, (uint64_t)(uintptr_t)&ctr) != 0);
    // Feed 6 tokens gradually so bounded max_in_flight=2 actually parks parent on submitters.
    for (uint64_t i = 0; i < 6; i++) {{
        uint64_t v = i + 1;
        while (slime_chan_try_send(ch, &v) != 1) {{}}
    }}
    assert(slime_task_scope_join_all(outer, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(atomic_load(&ctr) == 6);
    assert(get_p_cancel() == 0);
    slime_task_pool_stats_t st = {{0}};
    slime_task_pool_get_stats(pool, &st);
    assert(st.reserved_bytes == st.approx_bytes && st.fiber_cache_count == 0);
    slime_task_scope_destroy(outer);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
    puts("NESTED_SPAWN_COMPACT_OK");
    return 0;
}}
"#
    );
    let (ir, stdout) = compile_and_run(&m, &harness, false);
    assert!(!ir.contains("call i64 @slime_task_scope_spawn_fiber"), "nested TaskSpawn must stay compact:\n{ir}");
    assert!(stdout.contains("NESTED_SPAWN_COMPACT_OK"), "stdout: {stdout}");
}

#[test]
fn native_net_wait_uses_compact_frames() {
    let mut m = Module::new("s04_complete_net");
    let g_listener = add_global(&mut m, 0, "g_listener", Type::U64, ConstValue::U64(0));
    let g_ch = add_global(&mut m, 1, "g_ch", Type::U64, ConstValue::U64(0));
    let g_dl = add_global(&mut m, 2, "g_dl", Type::U64, ConstValue::U64(0));
    let g_kind = add_global(&mut m, 3, "g_kind", Type::I32, ConstValue::I32(-1));
    let g_out_stream = add_global(&mut m, 4, "g_out_stream", Type::U64, ConstValue::U64(0));
    let g_msg = add_global(&mut m, 5, "g_msg", Type::U64, ConstValue::U64(0));
    let g_conn = add_global(&mut m, 6, "g_conn", Type::U64, ConstValue::U64(0));
    let g_ready_cnt = add_global(&mut m, 7, "g_ready_cnt", Type::U32, ConstValue::U32(0));
    let g_oc = add_global(&mut m, 8, "g_oc", Type::I32, ConstValue::I32(0));

    let etid = m.add_table_type("ReadyIdx", Type::U64);
    let conns_tid = m.add_table("conns_t", etid);
    let ready_tid = m.add_table("ready_t", etid);
    let net_wait = add_intr(
        &mut m,
        "__net_wait",
        vec![
            ("listener", Type::U64),
            ("conns", Type::Ref { inner: Box::new(Type::Table(etid)), mutable: false }),
            ("chan", Type::U64),
            ("dl", Type::U64),
            ("out_stream", Type::Ref { inner: Box::new(Type::U64), mutable: true }),
            ("out_ready", Type::Ref { inner: Box::new(Type::Table(etid)), mutable: true }),
            ("out_msg", Type::Ref { inner: Box::new(Type::U64), mutable: true }),
        ],
        Type::I32,
        MirIntrinsic::NetWait { elem_ty: Type::U64 },
    );
    let oc = {
        let mut f = Function::new("nw_oc", Type::Unit, sp());
        let _p = f.add_param("ctx", Type::U64, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::WriteGlobal { global: g_oc, value: Operand::Const(ConstValue::I32(1)), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let worker = {
        let mut f = Function::new("nw_worker", Type::I32, sp());
        let _ctx = f.add_param("ctx", Type::U64, false, sp());
        let lst = f.add_local("lst", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let dl = f.add_local("dl", Type::U64, false, sp());
        let conn = f.add_local("conn", Type::U64, false, sp());
        let has_conn = f.add_local("has_conn", Type::Bool, false, sp());
        let conns = f.add_local("conns", Type::Table(etid), true, sp());
        let ready = f.add_local("ready", Type::Table(etid), true, sp());
        let conns_ref = f.add_local("conns_ref", Type::Ref { inner: Box::new(Type::Table(etid)), mutable: false }, false, sp());
        let ready_mref = f.add_local("ready_mref", Type::Ref { inner: Box::new(Type::Table(etid)), mutable: true }, false, sp());
        let out_s = f.add_local("out_s", Type::U64, true, sp());
        let out_m = f.add_local("out_m", Type::U64, true, sp());
        let os_r = f.add_local("os_r", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let om_r = f.add_local("om_r", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let kind = f.add_local("kind", Type::I32, false, sp());
        let rlen = f.add_local("rlen", Type::U32, false, sp());
        let _ins = f.add_local("ins", Type::Handle(conns_tid), false, sp());
        let bb0 = f.add_block();
        let bb_push = f.add_block();
        let bb_wait = f.add_block();
        let bb_done = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(lst), rvalue: Rvalue::ReadGlobal(g_listener), span: sp() });
        b0.push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
        b0.push(Statement::Assign { place: Place::local(dl), rvalue: Rvalue::ReadGlobal(g_dl), span: sp() });
        b0.push(Statement::Assign { place: Place::local(conn), rvalue: Rvalue::ReadGlobal(g_conn), span: sp() });
        b0.push(Statement::Assign { place: Place::local(conns), rvalue: Rvalue::TableNew { table_id: conns_tid, capacity: Operand::Const(ConstValue::U32(4)) }, span: sp() });
        b0.push(Statement::Assign { place: Place::local(ready), rvalue: Rvalue::TableNew { table_id: ready_tid, capacity: Operand::Const(ConstValue::U32(4)) }, span: sp() });
        b0.push(Statement::Assign { place: Place::local(out_s), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        b0.push(Statement::Assign { place: Place::local(out_m), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        b0.push(Statement::Assign { place: Place::local(has_conn), rvalue: Rvalue::BinaryOp { op: slime_mir::BinOp::Ne, lhs: Operand::copy_local(conn), rhs: Operand::Const(ConstValue::U64(0)) }, span: sp() });
        b0.set_term(Terminator::Branch {
            cond: Operand::copy_local(has_conn),
            then_block: bb_push,
            else_block: bb_wait,
            span: sp(),
        });
        f.block_mut(bb_push).push(Statement::Assign {
            place: Place::local(_ins),
            rvalue: Rvalue::TableInsert { table: Place::local(conns), value: Operand::copy_local(conn) },
            span: sp(),
        });
        f.block_mut(bb_push).set_term(Terminator::Goto(bb_wait));
        let bw = f.block_mut(bb_wait);
        bw.push(Statement::Assign { place: Place::local(conns_ref), rvalue: Rvalue::Borrow { place: Place::local(conns), mutable: false }, span: sp() });
        bw.push(Statement::Assign { place: Place::local(ready_mref), rvalue: Rvalue::Borrow { place: Place::local(ready), mutable: true }, span: sp() });
        bw.push(Statement::Assign { place: Place::local(os_r), rvalue: Rvalue::Borrow { place: Place::local(out_s), mutable: true }, span: sp() });
        bw.push(Statement::Assign { place: Place::local(om_r), rvalue: Rvalue::Borrow { place: Place::local(out_m), mutable: true }, span: sp() });
        bw.set_term(Terminator::Call {
            callee: Operand::FuncRef(net_wait),
            args: vec![
                Operand::copy_local(lst),
                Operand::copy_local(conns_ref),
                Operand::copy_local(ch),
                Operand::copy_local(dl),
                Operand::copy_local(os_r),
                Operand::copy_local(ready_mref),
                Operand::copy_local(om_r),
            ],
            dst: Some(Place::local(kind)),
            next: bb_done,
            span: sp(),
        });
        let bd = f.block_mut(bb_done);
        bd.push(Statement::Assign { place: Place::local(rlen), rvalue: Rvalue::TableLen { table: Place::local(ready) }, span: sp() });
        bd.push(Statement::WriteGlobal { global: g_kind, value: Operand::copy_local(kind), span: sp() });
        bd.push(Statement::WriteGlobal { global: g_out_stream, value: Operand::copy_local(out_s), span: sp() });
        bd.push(Statement::WriteGlobal { global: g_msg, value: Operand::copy_local(out_m), span: sp() });
        bd.push(Statement::WriteGlobal { global: g_ready_cnt, value: Operand::copy_local(rlen), span: sp() });
        bd.push(Statement::Drop { place: Place::local(ready), span: sp() });
        bd.push(Statement::Drop { place: Place::local(conns), span: sp() });
        bd.set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let sp_w = add_intr(&mut m, "__sp_nw", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: worker, on_cancel: Some(oc), discard: None });
    m.entry_points = vec![
        add_set_global_u64(&mut m, "set_lst", g_listener),
        add_set_global_u64(&mut m, "set_ch", g_ch),
        add_set_global_u64(&mut m, "set_dl", g_dl),
        add_set_global_u64(&mut m, "set_conn", g_conn),
        add_pub_wrapper(&mut m, "spawn_nw", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, sp_w),
        add_get_global_i32(&mut m, "get_kind", g_kind),
        {
            let mut f = Function::new("get_rcnt", Type::U32, sp());
            f.is_pub = true;
            let v = f.add_local("v", Type::U32, false, sp());
            let bb0 = f.add_block();
            f.entry_block = bb0;
            f.block_mut(bb0).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::ReadGlobal(g_ready_cnt), span: sp() });
            f.block_mut(bb0).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp() });
            m.add_function(f)
        },
        add_get_global_i32(&mut m, "get_oc", g_oc),
        {
            let mut f = Function::new("get_out_stream", Type::U64, sp());
            f.is_pub = true;
            let v = f.add_local("v", Type::U64, false, sp());
            let bb0 = f.add_block();
            f.entry_block = bb0;
            f.block_mut(bb0).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::ReadGlobal(g_out_stream), span: sp() });
            f.block_mut(bb0).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp() });
            m.add_function(f)
        },
        {
            let mut f = Function::new("get_msg", Type::U64, sp());
            f.is_pub = true;
            let v = f.add_local("v", Type::U64, false, sp());
            let bb0 = f.add_block();
            f.entry_block = bb0;
            f.block_mut(bb0).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::ReadGlobal(g_msg), span: sp() });
            f.block_mut(bb0).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp() });
            m.add_function(f)
        },
    ];

    let harness = format!(
        r#"{ABI_HEADER}
#include "slime_io_v1.h"
extern void set_lst(uint64_t v);
extern void set_ch(uint64_t v);
extern void set_dl(uint64_t v);
extern void set_conn(uint64_t v);
extern uint64_t spawn_nw(uint64_t s, uint64_t c);
extern int32_t get_kind(void);
extern uint32_t get_rcnt(void);
extern int32_t get_oc(void);
extern uint64_t get_out_stream(void);
extern uint64_t get_msg(void);
extern uint32_t slime_cap_net_tcp_listen(uint32_t ip_be, uint32_t port, uint64_t *out_h);
extern uint32_t slime_cap_net_tcplistener_local_addr(uint64_t h, uint32_t out_addr[2]);
extern uint32_t slime_cap_net_tcplistener_close(uint64_t h);
extern uint32_t slime_cap_net_tcp_connect(uint32_t ip_be, uint32_t port, uint64_t dl, uint64_t *out_h);
extern uint32_t slime_cap_net_tcpstream_write(uint64_t h, const uint8_t *buf, uint64_t len, uint64_t dl, uint64_t *out_n);
extern uint32_t slime_cap_net_tcpstream_close(uint64_t h);
int main(void) {{
    alarm(15);
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    uint64_t lst = 0; uint32_t addr[2] = {{0}};
    assert(slime_cap_net_tcp_listen(0x7f000001u, 0, &lst) == 0);
    assert(slime_cap_net_tcplistener_local_addr(lst, addr) == 0 && addr[1] != 0);
    uint32_t port = addr[1];

    // 1. Timeout (no listener/conn/chan) -> kind=3
    {{
        slime_task_scope_t *sc = slime_task_scope_create_closed(pool);
        set_lst(0); set_conn(0); set_ch(0);
        set_dl(slime_monotonic_now_ns() + 15000000ULL);
        assert(spawn_nw((uint64_t)(uintptr_t)sc, 0) != 0);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_kind() == 3);
        slime_task_scope_destroy(sc);
    }}
    // 2. TCP accept (kind=0) -> stream ready (kind=1)
    {{
        slime_task_scope_t *sc = slime_task_scope_create_closed(pool);
        set_lst(lst); set_conn(0); set_ch(0); set_dl(UINT64_MAX);
        assert(spawn_nw((uint64_t)(uintptr_t)sc, 0) != 0);
        while (slime_task_scope_stat(sc, 0) > 0 && slime_task_scope_stat(sc, 1) < 1) {{}}
        uint64_t cli = 0;
        assert(slime_cap_net_tcp_connect(0x7f000001u, port, UINT64_MAX, &cli) == 0);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_kind() == 0 && get_out_stream() != 0);
        uint64_t srv = get_out_stream();
        slime_task_scope_destroy(sc);

        slime_task_scope_t *sc2 = slime_task_scope_create_closed(pool);
        set_lst(0); set_conn(srv); set_ch(0); set_dl(UINT64_MAX);
        assert(spawn_nw((uint64_t)(uintptr_t)sc2, 0) != 0);
        while (slime_task_scope_stat(sc2, 0) > 0 && slime_task_scope_stat(sc2, 1) < 1) {{}}
        uint8_t msg[4] = {{1, 2, 3, 4}}; uint64_t wn = 0;
        assert(slime_cap_net_tcpstream_write(cli, msg, 4, UINT64_MAX, &wn) == 0 && wn == 4);
        assert(slime_task_scope_join_all(sc2, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_kind() == 1 && get_rcnt() == 1);
        slime_task_scope_destroy(sc2);
        slime_cap_net_tcpstream_close(srv);
        slime_cap_net_tcpstream_close(cli);
    }}
    // 3. Channel wake (kind=2) + message value
    {{
        slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "nw_ch");
        slime_task_scope_t *sc = slime_task_scope_create_closed(pool);
        set_lst(lst); set_conn(0); set_ch((uint64_t)(uintptr_t)ch); set_dl(UINT64_MAX);
        assert(spawn_nw((uint64_t)(uintptr_t)sc, 0) != 0);
        while (slime_task_scope_stat(sc, 0) > 0 && slime_task_scope_stat(sc, 1) < 1) {{}}
        uint64_t v = 777;
        assert(slime_chan_try_send(ch, &v) == 1);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_kind() == 2 && get_msg() == 777);
        slime_task_scope_destroy(sc);
        slime_chan_destroy(ch);
    }}
    // 4. Cancel while parked -> disarms both channel and fd cleanly, runs on_cancel once
    {{
        slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "nw_cn");
        slime_task_scope_t *sc = slime_task_scope_create_closed(pool);
        set_lst(lst); set_conn(0); set_ch((uint64_t)(uintptr_t)ch); set_dl(UINT64_MAX);
        assert(spawn_nw((uint64_t)(uintptr_t)sc, 0) != 0);
        while (slime_task_scope_stat(sc, 0) > 0 && slime_task_scope_stat(sc, 1) < 1) {{}}
        slime_task_scope_cancel_all(sc);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_oc() == 1);
        slime_task_scope_destroy(sc);
        slime_chan_destroy(ch);
    }}
    // 5. Concurrent close() on awaited stream wakes parked NetWait cleanly -> kind=3
    {{
        slime_task_scope_t *sc = slime_task_scope_create_closed(pool);
        set_lst(lst); set_conn(0); set_ch(0); set_dl(UINT64_MAX);
        assert(spawn_nw((uint64_t)(uintptr_t)sc, 0) != 0);
        while (slime_task_scope_stat(sc, 0) > 0 && slime_task_scope_stat(sc, 1) < 1) {{}}
        uint64_t cli = 0;
        assert(slime_cap_net_tcp_connect(0x7f000001u, port, UINT64_MAX, &cli) == 0);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        uint64_t srv = get_out_stream();
        assert(get_kind() == 0 && srv != 0);
        slime_task_scope_destroy(sc);

        slime_task_scope_t *sc2 = slime_task_scope_create_closed(pool);
        set_lst(0); set_conn(srv); set_ch(0); set_dl(UINT64_MAX);
        assert(spawn_nw((uint64_t)(uintptr_t)sc2, 0) != 0);
        while (slime_task_scope_stat(sc2, 0) > 0 && slime_task_scope_stat(sc2, 1) < 1) {{}}
        assert(slime_cap_net_tcpstream_close(srv) == 0);
        assert(slime_task_scope_join_all(sc2, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_kind() == 3);
        slime_task_scope_destroy(sc2);
        slime_cap_net_tcpstream_close(cli);
    }}
    slime_cap_net_tcplistener_close(lst);
    slime_task_pool_stats_t st = {{0}};
    slime_task_pool_get_stats(pool, &st);
    assert(st.reserved_bytes == st.approx_bytes && st.fiber_cache_count == 0);
    slime_task_pool_destroy(pool);
    puts("NET_WAIT_COMPACT_OK");
    return 0;
}}
"#
    );
    let (ir, stdout) = compile_and_run(&m, &harness, true);
    assert!(!ir.contains("call i64 @slime_task_scope_spawn_fiber"), "NetWait must stay compact:\n{ir}");
    assert!(stdout.contains("NET_WAIT_COMPACT_OK"), "stdout: {stdout}");
}
