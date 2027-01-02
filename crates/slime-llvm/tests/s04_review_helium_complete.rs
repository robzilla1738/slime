//! Independent blind-first adversarial review tests for `helium-s04-complete` (`72ff2c8f`):
//! 1. Compact `NetWait` on a listener with `closing == 1` (`SLIME_IO_ERR_CLOSED == 15`):
//!    must return promptly instead of missing `15` (checked as `2` in `native_coro.rs`)
//!    and stalling until the deadline expires (or forever when `dl == UINT64_MAX`).
//! 2. Compact `NetWait` with idle listener + idle stream + channel + `dl == UINT64_MAX`
//!    under a fiber-free scope deadline (`slime_task_scope_arm_deadline`), and channel-wins race.
//! 3. Compact nested `TaskSpawn` into a bounded child scope (`max_in_flight = 1`)
//!    cancelled by an outer scope deadline while parked inside `slime_task_scope_poll_spawn`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    verify_module, ConstValue, FuncId, Function, MirIntrinsic, Module, Operand, Place, Rvalue,
    Span, Statement, Terminator, Type,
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

fn compile_and_run_opts(m: &Module, c_harness: &str, with_net: bool, detect_leaks: bool) -> (String, String) {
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
    let dir = TempDir(std::env::temp_dir().join(format!("s04_rev_hc_{id}_{seq}")));
    fs::create_dir_all(&dir.0).expect("mkdir");
    let ll = dir.0.join("mod.ll");
    let hc = dir.0.join("harness.c");
    let bin = dir.0.join("run");
    fs::write(&ll, &emitted.llvm_ir).expect("write ll");
    fs::write(&hc, c_harness).expect("write harness");

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut cmd = Command::new("clang");
    cmd.args(["-O0", "-pthread", "-DSLIME_HAS_TASKS", "-fsanitize=address,undefined", "-fno-omit-frame-pointer"])
        .arg("-I")
        .arg(root.join("runtime/slime-rt-tasks"))
        .arg("-I")
        .arg(root.join("runtime/slime-rt-io"))
        .arg("-I")
        .arg(root.join("runtime/slime-rt-c"))
        .arg(&ll)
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
        &emitted.llvm_ir[..emitted.llvm_ir.len().min(4000)]
    );

    let asan_opts = if detect_leaks { "detect_leaks=1:halt_on_error=1" } else { "detect_leaks=0:halt_on_error=1" };
    let run = Command::new(&bin)
        .env("SLIME_GRANT_NET", "loopback")
        .env("ASAN_OPTIONS", asan_opts)
        .output()
        .expect("run native binary");
    assert!(
        run.status.success(),
        "binary failed ({:?}):\nstdout: {}\nstderr: {}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    (emitted.llvm_ir, String::from_utf8_lossy(&run.stdout).into_owned())
}

fn compile_and_run_net(m: &Module, c_harness: &str) -> (String, String) {
    compile_and_run_opts(m, c_harness, true, false)
}

fn build_net_wait_module() -> Module {
    let mut m = Module::new("s04_rev_netwait");
    let etid = m.add_table_type("U64Tbl", Type::U64);
    let tbl_tid = m.add_table("u64_tbl", etid);
    let tbl_ref = Type::Ref { inner: Box::new(Type::Table(etid)), mutable: true };
    let u64_ref = Type::Ref { inner: Box::new(Type::U64), mutable: true };

    let g_lst = m.globals.len();
    m.globals.push(slime_mir::GlobalDef {
        id: slime_mir::GlobalId(g_lst as u32),
        name: "g_lst".into(),
        ty: Type::U64,
        init: ConstValue::U64(0),
        is_param: false,
        is_mut: true,
        span: sp(),
    });
    let g_ch = m.globals.len();
    m.globals.push(slime_mir::GlobalDef {
        id: slime_mir::GlobalId(g_ch as u32),
        name: "g_ch".into(),
        ty: Type::U64,
        init: ConstValue::U64(0),
        is_param: false,
        is_mut: true,
        span: sp(),
    });
    let g_dl = m.globals.len();
    m.globals.push(slime_mir::GlobalDef {
        id: slime_mir::GlobalId(g_dl as u32),
        name: "g_dl".into(),
        ty: Type::U64,
        init: ConstValue::U64(0),
        is_param: false,
        is_mut: true,
        span: sp(),
    });
    let g_conn = m.globals.len();
    m.globals.push(slime_mir::GlobalDef {
        id: slime_mir::GlobalId(g_conn as u32),
        name: "g_conn".into(),
        ty: Type::U64,
        init: ConstValue::U64(0),
        is_param: false,
        is_mut: true,
        span: sp(),
    });
    let g_kind = m.globals.len();
    m.globals.push(slime_mir::GlobalDef {
        id: slime_mir::GlobalId(g_kind as u32),
        name: "g_kind".into(),
        ty: Type::I32,
        init: ConstValue::I32(-1),
        is_param: false,
        is_mut: true,
        span: sp(),
    });
    let g_msg = m.globals.len();
    m.globals.push(slime_mir::GlobalDef {
        id: slime_mir::GlobalId(g_msg as u32),
        name: "g_msg".into(),
        ty: Type::U64,
        init: ConstValue::U64(0),
        is_param: false,
        is_mut: true,
        span: sp(),
    });

    let net_wait = add_intr(
        &mut m,
        "__nw7",
        vec![
            ("lst", Type::U64),
            ("conns", tbl_ref.clone()),
            ("ch", Type::U64),
            ("dl", Type::U64),
            ("out_stream", u64_ref.clone()),
            ("out_ready", tbl_ref),
            ("out_msg", u64_ref),
        ],
        Type::I32,
        MirIntrinsic::NetWait { elem_ty: Type::U64 },
    );
    let sc_new = add_intr(&mut m, "__sc_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let sc_dl = add_intr(&mut m, "__sc_dl", vec![("s", Type::U64), ("dl", Type::U64)], Type::Unit, MirIntrinsic::TaskScopeSetDeadline);

    let waiter = {
        let mut f = Function::new("waiter", Type::Unit, sp());
        let _ctx = f.add_param("ctx", Type::U64, false, sp());
        let conns = f.add_local("conns", Type::Table(etid), true, sp());
        let ready = f.add_local("ready", Type::Table(etid), true, sp());
        let out_s = f.add_local("out_s", Type::U64, true, sp());
        let out_m = f.add_local("out_m", Type::U64, true, sp());
        let lst = f.add_local("lst", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let dl = f.add_local("dl", Type::U64, false, sp());
        let cn = f.add_local("cn", Type::U64, false, sp());
        let has_c = f.add_local("has_c", Type::Bool, false, sp());
        let c_ref = f.add_local("c_ref", Type::Ref { inner: Box::new(Type::Table(etid)), mutable: true }, false, sp());
        let r_ref = f.add_local("r_ref", Type::Ref { inner: Box::new(Type::Table(etid)), mutable: true }, false, sp());
        let os_ref = f.add_local("os_ref", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let om_ref = f.add_local("om_ref", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let kind = f.add_local("kind", Type::I32, false, sp());
        let bb0 = f.add_block();
        let bb_push = f.add_block();
        let bb_call = f.add_block();
        let bb_done = f.add_block();
        f.entry_block = bb0;

        let b = f.block_mut(bb0);
        b.push(Statement::Assign { place: Place::local(conns), rvalue: Rvalue::TableNew { table_id: tbl_tid, capacity: Operand::Const(ConstValue::U32(4)) }, span: sp() });
        b.push(Statement::Assign { place: Place::local(ready), rvalue: Rvalue::TableNew { table_id: tbl_tid, capacity: Operand::Const(ConstValue::U32(4)) }, span: sp() });
        b.push(Statement::Assign { place: Place::local(out_s), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        b.push(Statement::Assign { place: Place::local(out_m), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        b.push(Statement::Assign { place: Place::local(lst), rvalue: Rvalue::ReadGlobal(slime_mir::GlobalId(g_lst as u32)), span: sp() });
        b.push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(slime_mir::GlobalId(g_ch as u32)), span: sp() });
        b.push(Statement::Assign { place: Place::local(dl), rvalue: Rvalue::ReadGlobal(slime_mir::GlobalId(g_dl as u32)), span: sp() });
        b.push(Statement::Assign { place: Place::local(cn), rvalue: Rvalue::ReadGlobal(slime_mir::GlobalId(g_conn as u32)), span: sp() });
        b.push(Statement::Assign {
            place: Place::local(has_c),
            rvalue: Rvalue::BinaryOp {
                op: slime_mir::BinOp::Ne,
                lhs: Operand::copy_local(cn),
                rhs: Operand::Const(ConstValue::U64(0)),
            },
            span: sp(),
        });
        b.set_term(Terminator::Branch { cond: Operand::copy_local(has_c), then_block: bb_push, else_block: bb_call, span: sp() });

        let row_h = f.add_local("row_h", Type::Handle(tbl_tid), false, sp());
        f.block_mut(bb_push).push(Statement::Assign {
            place: Place::local(row_h),
            rvalue: Rvalue::TableInsert { table: Place::local(conns), value: Operand::copy_local(cn) },
            span: sp(),
        });
        f.block_mut(bb_push).set_term(Terminator::Goto(bb_call));

        let bc = f.block_mut(bb_call);
        bc.push(Statement::Assign { place: Place::local(c_ref), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(conns) }, span: sp() });
        bc.push(Statement::Assign { place: Place::local(r_ref), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(ready) }, span: sp() });
        bc.push(Statement::Assign { place: Place::local(os_ref), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(out_s) }, span: sp() });
        bc.push(Statement::Assign { place: Place::local(om_ref), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(out_m) }, span: sp() });
        bc.set_term(Terminator::Call {
            callee: Operand::FuncRef(net_wait),
            args: vec![
                Operand::copy_local(lst),
                Operand::copy_local(c_ref),
                Operand::copy_local(ch),
                Operand::copy_local(dl),
                Operand::copy_local(os_ref),
                Operand::copy_local(r_ref),
                Operand::copy_local(om_ref),
            ],
            dst: Some(Place::local(kind)),
            next: bb_done,
            span: sp(),
        });

        let bd = f.block_mut(bb_done);
        bd.push(Statement::WriteGlobal { global: slime_mir::GlobalId(g_kind as u32), value: Operand::copy_local(kind), span: sp() });
        bd.push(Statement::WriteGlobal { global: slime_mir::GlobalId(g_msg as u32), value: Operand::copy_local(out_m), span: sp() });
        bd.push(Statement::Drop { place: Place::local(conns), span: sp() });
        bd.push(Statement::Drop { place: Place::local(ready), span: sp() });
        bd.set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let sp_w = add_intr(&mut m, "__sp_w", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: waiter, on_cancel: None, discard: None });

    let mut entries = Vec::new();
    entries.push({
        let mut f = Function::new("mk_scope", Type::U64, sp());
        f.is_pub = true;
        let s = f.add_local("s", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call { callee: Operand::FuncRef(sc_new), args: vec![], dst: Some(Place::local(s)), next: bb1, span: sp() });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::copy_local(s), span: sp() });
        m.add_function(f)
    });
    entries.push({
        let mut f = Function::new("arm_dl", Type::Unit, sp());
        f.is_pub = true;
        let s = f.add_param("s", Type::U64, false, sp());
        let dl = f.add_param("dl", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call { callee: Operand::FuncRef(sc_dl), args: vec![Operand::copy_local(s), Operand::copy_local(dl)], dst: None, next: bb1, span: sp() });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    });
    entries.push({
        let mut f = Function::new("cfg_wait", Type::Unit, sp());
        f.is_pub = true;
        let l = f.add_param("l", Type::U64, false, sp());
        let c = f.add_param("c", Type::U64, false, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let dl = f.add_param("dl", Type::U64, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        let b = f.block_mut(bb0);
        b.push(Statement::WriteGlobal { global: slime_mir::GlobalId(g_lst as u32), value: Operand::copy_local(l), span: sp() });
        b.push(Statement::WriteGlobal { global: slime_mir::GlobalId(g_conn as u32), value: Operand::copy_local(c), span: sp() });
        b.push(Statement::WriteGlobal { global: slime_mir::GlobalId(g_ch as u32), value: Operand::copy_local(ch), span: sp() });
        b.push(Statement::WriteGlobal { global: slime_mir::GlobalId(g_dl as u32), value: Operand::copy_local(dl), span: sp() });
        b.push(Statement::WriteGlobal { global: slime_mir::GlobalId(g_kind as u32), value: Operand::Const(ConstValue::I32(-1)), span: sp() });
        b.push(Statement::WriteGlobal { global: slime_mir::GlobalId(g_msg as u32), value: Operand::Const(ConstValue::U64(0)), span: sp() });
        b.set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    });
    entries.push({
        let mut f = Function::new("spawn_w", Type::U64, sp());
        f.is_pub = true;
        let s = f.add_param("s", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(sp_w),
            args: vec![Operand::copy_local(s), Operand::Const(ConstValue::U64(0))],
            dst: Some(Place::local(tid)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::copy_local(tid), span: sp() });
        m.add_function(f)
    });
    entries.push({
        let mut f = Function::new("get_kind", Type::I32, sp());
        f.is_pub = true;
        let v = f.add_local("v", Type::I32, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::ReadGlobal(slime_mir::GlobalId(g_kind as u32)), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp() });
        m.add_function(f)
    });
    entries.push({
        let mut f = Function::new("get_msg", Type::U64, sp());
        f.is_pub = true;
        let v = f.add_local("v", Type::U64, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::ReadGlobal(slime_mir::GlobalId(g_msg as u32)), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp() });
        m.add_function(f)
    });
    m.entry_points = entries;
    m
}

const NET_HARNESS_HDR: &str = r#"
#include <assert.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
#include "slime_rt.h"
#include "slime_tasks.h"
#include "slime_io_v1.h"

extern uint32_t slime_cap_net_tcp_listen(uint32_t ip_be, uint32_t port, uint64_t *out_h);
extern uint32_t slime_cap_net_tcplistener_local_addr(uint64_t h, uint32_t out_addr[2]);
extern uint32_t slime_cap_net_tcplistener_accept(uint64_t h, uint64_t dl, uint64_t *out_stream, uint32_t out_addr[2]);
extern uint32_t slime_cap_net_tcplistener_close(uint64_t h);
extern uint32_t slime_cap_net_tcp_connect(uint32_t ip_be, uint32_t port, uint64_t dl, uint64_t *out_h);
extern uint32_t slime_cap_net_tcpstream_close(uint64_t h);
extern uint32_t slime_cap_net_wait_probe(uint64_t, const uint64_t*, uint64_t, uint32_t*, uint64_t*, uint64_t*, uint64_t, uint64_t*, int*, short*, uint64_t, uint64_t*, int*);

extern uint64_t mk_scope(void);
extern void arm_dl(uint64_t s, uint64_t dl);
extern void cfg_wait(uint64_t l, uint64_t c, uint64_t ch, uint64_t dl);
extern uint64_t spawn_w(uint64_t s);
extern int32_t get_kind(void);
extern uint64_t get_msg(void);

void __slime_trap(int32_t code) {
    fprintf(stderr, "unexpected trap %d\n", code);
    abort();
}
"#;

#[test]
fn compact_net_wait_closing_listener_must_return_promptly() {
    // `slime_net_v1_wait_probe` (06_wait_reactor.inc:243) returns `SLIME_IO_ERR_CLOSED` (15)
    // when a listener slot has `closing == 1`. `__slime_nwait_poll` in `native_coro.rs`
    // compares against `2` (`SLIME_IO_ERR_ALREADY_EXISTS`) instead of `15` (`SLIME_IO_ERR_CLOSED`),
    // so `15` falls through into `slime_task_poll_fds(..., count=0, dl)` and stalls until `dl`
    // (or hangs indefinitely when `dl == UINT64_MAX`).
    let m = build_net_wait_module();
    let harness = r#"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include "slime_rt.h"
#include "slime_tasks.h"
#include "slime_io.h"

uint32_t slime_cap_net_wait(void) { abort(); }
uint32_t slime_cap_net_wait_probe(
    uint64_t listener, const uint64_t *conns, uint64_t conn_count,
    uint32_t *out_kind, uint64_t *out_stream, uint64_t *out_ready_indices,
    uint64_t ready_cap, uint64_t *out_ready_count, int *out_fds, short *out_events,
    uint64_t fds_cap, uint64_t *out_fd_count, int *out_ready_flag) {
    (void)conns; (void)conn_count; (void)out_stream; (void)out_ready_indices;
    (void)ready_cap; (void)out_fds; (void)out_events; (void)fds_cap;
    if (out_ready_count) *out_ready_count = 0;
    if (out_fd_count) *out_fd_count = 0;
    if (out_ready_flag) *out_ready_flag = 0;
    if (out_kind) *out_kind = 3;
    if (listener == 1u) return SLIME_IO_ERR_CLOSED;         /* 15 */
    if (listener == 2u) return SLIME_IO_ERR_STALE_HANDLE;   /* 16 */
    if (listener == 3u) return SLIME_IO_ERR_ALREADY_EXISTS; /* 2 */
    return SLIME_IO_OK;
}

extern uint64_t mk_scope(void);
extern void cfg_wait(uint64_t l, uint64_t c, uint64_t ch, uint64_t dl);
extern uint64_t spawn_w(uint64_t s);
extern int32_t get_kind(void);

void __slime_trap(int32_t code) {
    fprintf(stderr, "unexpected trap %d\n", code);
    abort();
}

int main(void) {
    /* Control 1: STALE_HANDLE (16) traps promptly with code 4 */
    {
        uint64_t sc = mk_scope();
        slime_task_scope_t *raw = (slime_task_scope_t *)(uintptr_t)sc;
        uint64_t t0 = slime_monotonic_now_ns();
        cfg_wait(2u, 0, 0, t0 + 1500000000ULL);
        assert(spawn_w(sc) != 0);
        assert(slime_task_scope_join_all(raw, NULL, NULL, NULL) == SLIME_SCOPE_TRAPPED);
        uint64_t ms = (slime_monotonic_now_ns() - t0) / 1000000ULL;
        printf("stale_ms=%llu\n", (unsigned long long)ms);
        assert(ms < 400ULL);
        slime_task_scope_destroy(raw);
    }
    /* Probe: CLOSED (15) must return promptly, NOT stall 1500ms */
    {
        uint64_t sc = mk_scope();
        slime_task_scope_t *raw = (slime_task_scope_t *)(uintptr_t)sc;
        uint64_t t0 = slime_monotonic_now_ns();
        cfg_wait(1u, 0, 0, t0 + 1500000000ULL);
        assert(spawn_w(sc) != 0);
        slime_scope_status_t st = slime_task_scope_join_all(raw, NULL, NULL, NULL);
        uint64_t ms = (slime_monotonic_now_ns() - t0) / 1000000ULL;
        printf("closed15_st=%d closed15_ms=%llu kind=%d\n", (int)st, (unsigned long long)ms, get_kind());
        slime_task_scope_destroy(raw);
        assert(ms < 400ULL);
    }
    puts("CLOSED_LISTENER_PROMPT_OK");
    return 0;
}
"#;
    let (ir, stdout) = compile_and_run_opts(&m, harness, false, false);
    assert!(ir.contains("@__slime_nwait_poll"), "expected compact NetWait IR");
    assert!(!ir.contains("call i64 @slime_task_scope_spawn_fiber"), "expected zero fiber fallback");
    assert!(stdout.contains("CLOSED_LISTENER_PROMPT_OK"), "stdout: {stdout}");
}

#[test]
fn compact_net_wait_scope_deadline_and_channel_race_zero_fibers() {
    let m = build_net_wait_module();
    let harness = format!(
        r#"{NET_HARNESS_HDR}
int main(void) {{
    uint64_t lst = 0;
    assert(slime_cap_net_tcp_listen(0x7f000001u, 0, &lst) == 0);
    uint32_t addr[2] = {{0}};
    assert(slime_cap_net_tcplistener_local_addr(lst, addr) == 0);
    uint64_t cli = 0;
    assert(slime_cap_net_tcp_connect(0x7f000001u, addr[1], slime_monotonic_now_ns() + 2000000000ULL, &cli) == 0);
    uint64_t srv = 0; uint32_t peer[2] = {{0}};
    assert(slime_cap_net_tcplistener_accept(lst, slime_monotonic_now_ns() + 2000000000ULL, &srv, peer) == 0);

    // Case A: idle listener + idle stream + open chan + dl=UINT64_MAX under 50ms scope deadline
    {{
        uint64_t sc = mk_scope();
        slime_task_scope_t *raw = (slime_task_scope_t *)(uintptr_t)sc;
        slime_task_pool_t *pool = *(slime_task_pool_t **)((char *)raw + 16);
        slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "nw_dl");
        uint64_t t0 = slime_monotonic_now_ns();
        arm_dl(sc, t0 + 50000000ULL);
        cfg_wait(lst, srv, (uint64_t)(uintptr_t)ch, UINT64_MAX);
        assert(spawn_w(sc) != 0);
        assert(slime_task_scope_join_all(raw, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        uint64_t elapsed_ms = (slime_monotonic_now_ns() - t0) / 1000000ULL;
        assert(slime_task_scope_stat(raw, 5) == 1);
        assert(elapsed_ms < 500ULL);
        slime_task_pool_stats_t st = {{0}};
        slime_task_pool_get_stats(pool, &st);
        assert(st.reserved_bytes == st.approx_bytes && st.fiber_cache_count == 0);
        slime_task_scope_destroy(raw);
        slime_chan_destroy(ch);
    }}
    // Case B: channel send wakes compact NetWait while listener + stream stay idle
    {{
        uint64_t sc = mk_scope();
        slime_task_scope_t *raw = (slime_task_scope_t *)(uintptr_t)sc;
        slime_task_pool_t *pool = *(slime_task_pool_t **)((char *)raw + 16);
        slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "nw_ch");
        cfg_wait(lst, srv, (uint64_t)(uintptr_t)ch, UINT64_MAX);
        assert(spawn_w(sc) != 0);
        while (slime_task_scope_stat(raw, 1) < 1) {{ usleep(1000); }}
        uint64_t v = 0xfeedfaceULL;
        assert(slime_chan_try_send(ch, &v) == 1);
        assert(slime_task_scope_join_all(raw, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_kind() == 2);
        assert(get_msg() == 0xfeedfaceULL);
        slime_task_pool_stats_t st = {{0}};
        slime_task_pool_get_stats(pool, &st);
        assert(st.reserved_bytes == st.approx_bytes && st.fiber_cache_count == 0);
        slime_task_scope_destroy(raw);
        slime_chan_destroy(ch);
    }}
    assert(slime_cap_net_tcpstream_close(srv) == 0);
    assert(slime_cap_net_tcpstream_close(cli) == 0);
    assert(slime_cap_net_tcplistener_close(lst) == 0);
    puts("NETWAIT_RACE_OK");
    return 0;
}}
"#
    );
    let (ir, stdout) = compile_and_run_net(&m, &harness);
    assert!(ir.contains("@__slime_nwait_poll"), "expected compact NetWait IR");
    assert!(!ir.contains("@__slime_scope_dl_watch"), "expected zero watcher fibers");
    assert!(stdout.contains("NETWAIT_RACE_OK"), "stdout: {stdout}");
}

#[test]
fn compact_nested_task_spawn_cancel_while_blocked_on_limit() {
    let mut m = Module::new("s04_rev_nested_spawn");
    let g_ch = slime_mir::GlobalId(0);
    m.globals.push(slime_mir::GlobalDef {
        id: g_ch,
        name: "g_ch".into(),
        ty: Type::U64,
        init: ConstValue::U64(0),
        is_param: false,
        is_mut: true,
        span: sp(),
    });
    let g_inner = slime_mir::GlobalId(1);
    m.globals.push(slime_mir::GlobalDef {
        id: g_inner,
        name: "g_inner".into(),
        ty: Type::U64,
        init: ConstValue::U64(0),
        is_param: false,
        is_mut: true,
        span: sp(),
    });
    let g_discard = slime_mir::GlobalId(2);
    m.globals.push(slime_mir::GlobalDef {
        id: g_discard,
        name: "g_discard".into(),
        ty: Type::U64,
        init: ConstValue::U64(0),
        is_param: false,
        is_mut: true,
        span: sp(),
    });
    let g_ret2 = slime_mir::GlobalId(3);
    m.globals.push(slime_mir::GlobalDef {
        id: g_ret2,
        name: "g_ret2".into(),
        ty: Type::U64,
        init: ConstValue::U64(999),
        is_param: false,
        is_mut: true,
        span: sp(),
    });

    let atomic_add = add_intr(&mut m, "__aadd", vec![("p", Type::U64), ("d", Type::U64)], Type::U64, MirIntrinsic::AtomicU64FetchAdd);
    let ch_recv = add_intr(
        &mut m,
        "__crw",
        vec![("c", Type::U64), ("dl", Type::U64), ("out", Type::Ref { inner: Box::new(Type::U64), mutable: true })],
        Type::I32,
        MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 },
    );
    let sc_new = add_intr(&mut m, "__sc_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let sc_lim = add_intr(&mut m, "__sc_lim", vec![("s", Type::U64), ("n", Type::U64), ("r", Type::Bool)], Type::Unit, MirIntrinsic::TaskScopeSetLimit);
    let sc_dl = add_intr(&mut m, "__sc_dl", vec![("s", Type::U64), ("dl", Type::U64)], Type::Unit, MirIntrinsic::TaskScopeSetDeadline);

    let child = {
        let mut f = Function::new("child", Type::Unit, sp());
        let _ctx = f.add_param("ctx", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let out_v = f.add_local("out_v", Type::U64, true, sp());
        let out_r = f.add_local("out_r", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
        f.block_mut(bb0).push(Statement::Assign { place: Place::local(out_v), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        f.block_mut(bb0).push(Statement::Assign { place: Place::local(out_r), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(out_v) }, span: sp() });
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_recv),
            args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(out_r)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let discard2 = {
        let mut f = Function::new("discard2", Type::Unit, sp());
        let ctx = f.add_param("ctx", Type::U64, false, sp());
        let old = f.add_local("old", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(atomic_add),
            args: vec![Operand::copy_local(ctx), Operand::Const(ConstValue::U64(1))],
            dst: Some(Place::local(old)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let sp_child = add_intr(
        &mut m,
        "__sp_child",
        vec![("s", Type::U64), ("c", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn { task_fn: child, on_cancel: None, discard: Some(discard2) },
    );
    let parent = {
        let mut f = Function::new("parent", Type::Unit, sp());
        let ctx = f.add_param("ctx", Type::U64, false, sp());
        let inner = f.add_local("inner", Type::U64, false, sp());
        let t1 = f.add_local("t1", Type::U64, false, sp());
        let t2 = f.add_local("t2", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        let bb2 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::Assign { place: Place::local(inner), rvalue: Rvalue::ReadGlobal(g_inner), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(sp_child),
            args: vec![Operand::copy_local(inner), Operand::copy_local(ctx)],
            dst: Some(Place::local(t1)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Call {
            callee: Operand::FuncRef(sp_child),
            args: vec![Operand::copy_local(inner), Operand::copy_local(ctx)],
            dst: Some(Place::local(t2)),
            next: bb2,
            span: sp(),
        });
        f.block_mut(bb2).push(Statement::WriteGlobal { global: g_ret2, value: Operand::copy_local(t2), span: sp() });
        f.block_mut(bb2).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let sp_parent = add_intr(
        &mut m,
        "__sp_parent",
        vec![("s", Type::U64), ("c", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn { task_fn: parent, on_cancel: None, discard: None },
    );
    let mut entries = Vec::new();
    entries.push({
        let mut f = Function::new("mk_scope", Type::U64, sp());
        f.is_pub = true;
        let s = f.add_local("s", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call { callee: Operand::FuncRef(sc_new), args: vec![], dst: Some(Place::local(s)), next: bb1, span: sp() });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::copy_local(s), span: sp() });
        m.add_function(f)
    });
    entries.push({
        let mut f = Function::new("set_lim", Type::Unit, sp());
        f.is_pub = true;
        let s = f.add_param("s", Type::U64, false, sp());
        let n = f.add_param("n", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call { callee: Operand::FuncRef(sc_lim), args: vec![Operand::copy_local(s), Operand::copy_local(n), Operand::Const(ConstValue::Bool(false))], dst: None, next: bb1, span: sp() });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    });
    entries.push({
        let mut f = Function::new("arm_dl", Type::Unit, sp());
        f.is_pub = true;
        let s = f.add_param("s", Type::U64, false, sp());
        let dl = f.add_param("dl", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call { callee: Operand::FuncRef(sc_dl), args: vec![Operand::copy_local(s), Operand::copy_local(dl)], dst: None, next: bb1, span: sp() });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    });
    entries.push({
        let mut f = Function::new("cfg_nest", Type::Unit, sp());
        f.is_pub = true;
        let ch = f.add_param("ch", Type::U64, false, sp());
        let inner = f.add_param("inner", Type::U64, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::WriteGlobal { global: g_ch, value: Operand::copy_local(ch), span: sp() });
        f.block_mut(bb0).push(Statement::WriteGlobal { global: g_inner, value: Operand::copy_local(inner), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    });
    entries.push({
        let mut f = Function::new("spawn_p", Type::U64, sp());
        f.is_pub = true;
        let s = f.add_param("s", Type::U64, false, sp());
        let c = f.add_param("c", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(sp_parent),
            args: vec![Operand::copy_local(s), Operand::copy_local(c)],
            dst: Some(Place::local(tid)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::copy_local(tid), span: sp() });
        m.add_function(f)
    });
    m.entry_points = entries;
    let _ = g_discard;

    let harness = format!(
        r#"{NET_HARNESS_HDR}
extern void set_lim(uint64_t s, uint64_t n);
extern void cfg_nest(uint64_t ch, uint64_t inner);
extern uint64_t spawn_p(uint64_t s, uint64_t c);
int main(void) {{
    uint64_t outer = mk_scope();
    uint64_t inner = mk_scope();
    slime_task_scope_t *ro = (slime_task_scope_t *)(uintptr_t)outer;
    slime_task_scope_t *ri = (slime_task_scope_t *)(uintptr_t)inner;
    slime_task_pool_t *pool = *(slime_task_pool_t **)((char *)ro + 16);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "nest_lim");
    _Atomic uint64_t disc_cnt = 0;
    set_lim(inner, 1);
    cfg_nest((uint64_t)(uintptr_t)ch, inner);
    arm_dl(outer, slime_monotonic_now_ns() + 50000000ULL);
    assert(spawn_p(outer, (uint64_t)(uintptr_t)&disc_cnt) != 0);
    while (slime_task_scope_stat(ri, 1) < 1 || slime_task_scope_stat(ro, 1) < 1) {{ usleep(1000); }}
    assert(slime_task_scope_join_all(ro, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(slime_task_scope_join_all(ri, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(slime_task_scope_stat(ro, 5) == 1);
    uint64_t d = atomic_load(&disc_cnt);
    slime_task_pool_stats_t st = {{0}};
    slime_task_pool_get_stats(pool, &st);
    printf("disc_cnt=%llu reserved=%llu approx=%llu fibers=%llu\n",
        (unsigned long long)d, (unsigned long long)st.reserved_bytes,
        (unsigned long long)st.approx_bytes, (unsigned long long)st.fiber_cache_count);
    assert(st.reserved_bytes == st.approx_bytes && st.fiber_cache_count == 0);
    // Child 2 was never admitted, so discard2 must NOT run for child 2 (0 or 1 if child 1 discarded).
    assert(d <= 1);
    slime_task_scope_destroy(ri);
    slime_task_scope_destroy(ro);
    slime_chan_destroy(ch);
    puts("NESTED_SPAWN_CANCEL_OK");
    return 0;
}}
"#
    );
    let (ir, stdout) = compile_and_run_opts(&m, &harness, false, true);
    assert!(ir.contains("@slime_task_scope_poll_spawn("), "expected compact TaskSpawn IR");
    assert!(!ir.contains("call i64 @slime_task_scope_spawn_fiber"), "expected zero OS fibers");
    assert!(stdout.contains("NESTED_SPAWN_CANCEL_OK"), "stdout: {stdout}");
}
