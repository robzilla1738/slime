//! TDD proof suite for native LLVM compact coroutine parity (`S04`).
//!
//! Verifies:
//! 1. `TaskSpawn` with `discard` + `on_cancel` uses compact heap frames via
//!    `@slime_task_scope_spawn_guarded` (zero OS fiber stacks, `discard` runs
//!    once on pre-start cancel, `on_cancel` runs once on post-start cancel,
//!    never both, neither on admission rejection or normal completion).
//! 2. `ChanSelectWait` uses compact heap frames via `@slime_chan_poll_select`
//!    (empty/all-null, buffered wake, rendezvous wake + `ChanRecvState` handoff,
//!    channel close, duplicate channel pointers, deadline expiry, scope cancel
//!    with waiter cleanup and zero leaks).
//! 3. `TaskScopeJoin` and `TaskScopeRun` use compact heap frames via
//!    `@slime_task_scope_poll_join` (child completion, parent cancel draining
//!    child before parent unwind runs, `TaskScopeRun` child trap LIFO unwind,
//!    and deadline-wrapped scopes).
//! 4. Control: `NetWait` remains on OS fibers (`slime-rt-io` is outside this
//!    slice and has no non-blocking poll API yet).

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    verify_module, BinOp, ConstValue, FuncId, Function, MirIntrinsic, Module, Operand, Place,
    Projection, Rvalue, Span, Statement, Terminator, Type,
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

fn add_atomic_bump_fn(m: &mut Module, name: &str, atomic_add: FuncId, delta: u64) -> FuncId {
    let mut f = Function::new(name, Type::Unit, sp());
    let ctx = f.add_param("ctx", Type::U64, false, sp());
    let old = f.add_local("old", Type::U64, false, sp());
    let bb0 = f.add_block();
    let bb1 = f.add_block();
    f.entry_block = bb0;
    f.block_mut(bb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(atomic_add),
        args: vec![Operand::copy_local(ctx), Operand::Const(ConstValue::U64(delta))],
        dst: Some(Place::local(old)),
        next: bb1,
        span: sp(),
    });
    f.block_mut(bb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    m.add_function(f)
}

fn compile_and_run_native(m: &Module, c_harness: &str) -> (String, String) {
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
    let dir = TempDir(std::env::temp_dir().join(format!("s04_parity_{id}_{seq}")));
    fs::create_dir_all(&dir.0).expect("mkdir");
    let ll = dir.0.join("mod.ll");
    let hc = dir.0.join("harness.c");
    let bin = dir.0.join("run");
    fs::write(&ll, &emitted.llvm_ir).expect("write ll");
    fs::write(&hc, c_harness).expect("write harness");

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = Command::new("clang")
        .args(["-O0", "-pthread", "-fsanitize=address,undefined", "-fno-omit-frame-pointer"])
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
        "clang failed:\n{}\nIR:\n{}",
        String::from_utf8_lossy(&out.stderr),
        &emitted.llvm_ir[..emitted.llvm_ir.len().min(4000)]
    );

    let run = Command::new(&bin)
        .env("ASAN_OPTIONS", "detect_leaks=1:halt_on_error=1")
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

const ABI_HEADER: &str = r#"
#include <assert.h>
#include <stdatomic.h>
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

#[test]
fn native_discard_and_on_cancel_use_compact_frames_and_run_exactly_once() {
    // ctx points to an atomic counter word.
    let mut m = Module::new("s04_parity_discard");
    let g_ch = {
        let id = slime_mir::GlobalId(0);
        m.globals.push(slime_mir::GlobalDef {
            id,
            name: "g_ch".into(),
            ty: Type::U64,
            init: ConstValue::U64(0),
            is_param: false,
            is_mut: true,
            span: sp(),
        });
        id
    };
    let g_val = {
        let id = slime_mir::GlobalId(1);
        m.globals.push(slime_mir::GlobalDef {
            id,
            name: "g_val".into(),
            ty: Type::U64,
            init: ConstValue::U64(0),
            is_param: false,
            is_mut: true,
            span: sp(),
        });
        id
    };
    let g_rc = {
        let id = slime_mir::GlobalId(2);
        m.globals.push(slime_mir::GlobalDef {
            id,
            name: "g_rc".into(),
            ty: Type::I32,
            init: ConstValue::I32(0),
            is_param: false,
            is_mut: true,
            span: sp(),
        });
        id
    };
    let recv_wait = add_intr(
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
    let discard_fn = add_atomic_bump_fn(&mut m, "discard_cb", atomic_add, 1);
    let cancel_fn = add_atomic_bump_fn(&mut m, "cancel_cb", atomic_add, 100);

    let set_ch = {
        let mut f = Function::new("set_ch", Type::Unit, sp());
        f.is_pub = true;
        let ch = f.add_param("ch", Type::U64, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::WriteGlobal { global: g_ch, value: Operand::copy_local(ch), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let get_val = {
        let mut f = Function::new("get_val", Type::U64, sp());
        f.is_pub = true;
        let v = f.add_local("v", Type::U64, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::ReadGlobal(g_val), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp() });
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
    let guarded_worker = {
        let mut f = Function::new("guarded_worker", Type::I32, sp());
        let _ctx = f.add_param("ctx", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let slot = f.add_local("slot", Type::U64, true, sp());
        let sp_ref = f.add_local("sp_ref", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
        b0.push(Statement::Assign { place: Place::local(slot), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        b0.push(Statement::Assign { place: Place::local(sp_ref), rvalue: Rvalue::Borrow { place: Place::local(slot), mutable: true }, span: sp() });
        b0.set_term(Terminator::Call {
            callee: Operand::FuncRef(recv_wait),
            args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(sp_ref)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        let b1 = f.block_mut(bb1);
        b1.push(Statement::WriteGlobal { global: g_rc, value: Operand::copy_local(rc), span: sp() });
        b1.push(Statement::WriteGlobal { global: g_val, value: Operand::copy_local(slot), span: sp() });
        b1.set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let spawn_guarded_intr = add_intr(
        &mut m,
        "__spawn_guarded",
        vec![("sc", Type::U64), ("ctx", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn {
            task_fn: guarded_worker,
            on_cancel: Some(cancel_fn),
            discard: Some(discard_fn),
        },
    );
    let spawn_guarded = {
        let mut f = Function::new("spawn_guarded", Type::U64, sp());
        f.is_pub = true;
        let sc = f.add_param("sc", Type::U64, false, sp());
        let ctx = f.add_param("ctx", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(spawn_guarded_intr),
            args: vec![Operand::copy_local(sc), Operand::copy_local(ctx)],
            dst: Some(Place::local(tid)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::copy_local(tid), span: sp() });
        m.add_function(f)
    };
    m.entry_points = vec![set_ch, get_val, get_rc, spawn_guarded];

    let harness = format!(
        r#"{ABI_HEADER}
extern void set_ch(uint64_t ch);
extern uint64_t get_val(void);
extern int32_t get_rc(void);
extern uint64_t spawn_guarded(uint64_t sc, uint64_t ctx);

int main(void) {{
    // Deterministic mode guarantees pre-start cancel before first poll.
    {{
        slime_task_pool_t *det = slime_task_pool_create(0, NULL, NULL);
        assert(det);
        slime_task_scope_t *sc = slime_task_scope_create_closed(det);
        slime_chan_t *ch = slime_chan_create(det, 1, sizeof(uint64_t), "d0");
        set_ch((uint64_t)(uintptr_t)ch);
        _Atomic uint64_t ctr = 0;
        assert(spawn_guarded((uint64_t)(uintptr_t)sc, (uint64_t)(uintptr_t)&ctr) != 0);
        slime_task_scope_cancel_all(sc);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(atomic_load(&ctr) == 1); // discard once, on_cancel zero
        // Admission rejection on already-cancelled scope leaves ctx with caller.
        assert(spawn_guarded((uint64_t)(uintptr_t)sc, (uint64_t)(uintptr_t)&ctr) == 0);
        assert(atomic_load(&ctr) == 1);
        slime_task_pool_stats_t st = {{0}};
        slime_task_pool_get_stats(det, &st);
        assert(st.reserved_bytes == st.approx_bytes && st.fiber_cache_count == 0);
        slime_chan_destroy(ch);
        slime_task_scope_destroy(sc);
        slime_task_pool_destroy(det);
    }}
    // Threaded pool: post-start cancel runs on_cancel once (never discard), and normal completion runs neither.
    {{
        slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
        assert(pool);
        slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "t1");
        set_ch((uint64_t)(uintptr_t)ch);

        slime_task_scope_t *sc1 = slime_task_scope_create_closed(pool);
        _Atomic uint64_t c1 = 0;
        assert(spawn_guarded((uint64_t)(uintptr_t)sc1, (uint64_t)(uintptr_t)&c1) != 0);
        while (slime_task_pool_parked_count(pool) < 1) {{}}
        slime_task_scope_cancel_all(sc1);
        assert(slime_task_scope_join_all(sc1, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(atomic_load(&c1) == 100); // on_cancel once, discard zero
        slime_task_scope_destroy(sc1);

        slime_task_scope_t *sc2 = slime_task_scope_create_closed(pool);
        _Atomic uint64_t c2 = 0;
        assert(spawn_guarded((uint64_t)(uintptr_t)sc2, (uint64_t)(uintptr_t)&c2) != 0);
        while (slime_task_pool_parked_count(pool) < 1) {{}}
        uint64_t payload = 987654321ULL;
        assert(slime_chan_try_send(ch, &payload) == 1);
        assert(slime_task_scope_join_all(sc2, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(atomic_load(&c2) == 0);
        assert(get_rc() == 1 && get_val() == payload);
        slime_task_pool_stats_t st = {{0}};
        slime_task_pool_get_stats(pool, &st);
        assert(st.reserved_bytes == st.approx_bytes && st.fiber_cache_count == 0);
        slime_task_scope_destroy(sc2);
        slime_chan_destroy(ch);
        slime_task_pool_destroy(pool);
    }}
    puts("DISCARD_PARITY_OK");
    return 0;
}}
"#
    );

    let (ir, stdout) = compile_and_run_native(&m, &harness);
    assert!(ir.contains("call i64 @slime_task_scope_spawn_guarded("), "must use compact guarded spawn:\n{ir}");
    assert!(!ir.contains("call i64 @slime_task_scope_spawn_fiber_guarded("), "must not fall back to fiber:\n{ir}");
    assert!(stdout.contains("DISCARD_PARITY_OK"), "stdout: {stdout}");
}

#[test]
fn native_chan_select_wait_uses_compact_frames() {
    let mut m = Module::new("s04_parity_select");
    let g_c0 = {
        let id = slime_mir::GlobalId(0);
        m.globals.push(slime_mir::GlobalDef { id, name: "g_c0".into(), ty: Type::U64, init: ConstValue::U64(0), is_param: false, is_mut: true, span: sp() });
        id
    };
    let g_c1 = {
        let id = slime_mir::GlobalId(1);
        m.globals.push(slime_mir::GlobalDef { id, name: "g_c1".into(), ty: Type::U64, init: ConstValue::U64(0), is_param: false, is_mut: true, span: sp() });
        id
    };
    let g_n = {
        let id = slime_mir::GlobalId(2);
        m.globals.push(slime_mir::GlobalDef { id, name: "g_n".into(), ty: Type::U64, init: ConstValue::U64(2), is_param: false, is_mut: true, span: sp() });
        id
    };
    let g_dl = {
        let id = slime_mir::GlobalId(3);
        m.globals.push(slime_mir::GlobalDef { id, name: "g_dl".into(), ty: Type::U64, init: ConstValue::U64(u64::MAX), is_param: false, is_mut: true, span: sp() });
        id
    };
    let g_idx = {
        let id = slime_mir::GlobalId(4);
        m.globals.push(slime_mir::GlobalDef { id, name: "g_idx".into(), ty: Type::I32, init: ConstValue::I32(-99), is_param: false, is_mut: true, span: sp() });
        id
    };
    let g_item = {
        let id = slime_mir::GlobalId(5);
        m.globals.push(slime_mir::GlobalDef { id, name: "g_item".into(), ty: Type::U64, init: ConstValue::U64(0), is_param: false, is_mut: true, span: sp() });
        id
    };
    let g_rrc = {
        let id = slime_mir::GlobalId(6);
        m.globals.push(slime_mir::GlobalDef { id, name: "g_rrc".into(), ty: Type::I32, init: ConstValue::I32(0), is_param: false, is_mut: true, span: sp() });
        id
    };

    let ch_sel = add_intr(
        &mut m,
        "__chan_sel",
        vec![
            ("chs", Type::Ref { inner: Box::new(Type::U64), mutable: false }),
            ("n", Type::U64),
            ("dl", Type::U64),
        ],
        Type::I32,
        MirIntrinsic::ChanSelectWait,
    );
    let ch_recv = add_intr(
        &mut m,
        "__chan_recv_state",
        vec![
            ("ch", Type::U64),
            ("out", Type::Ref { inner: Box::new(Type::U64), mutable: true }),
        ],
        Type::I32,
        MirIntrinsic::ChanRecvState { elem_ty: Type::U64 },
    );
    let atomic_add = add_intr(
        &mut m,
        "__atomic_add",
        vec![("a", Type::U64), ("d", Type::U64)],
        Type::U64,
        MirIntrinsic::AtomicU64FetchAdd,
    );
    let on_cancel = add_atomic_bump_fn(&mut m, "sel_cancel", atomic_add, 1);

    let arr2 = Type::Array(Box::new(Type::U64), 2);
    let sel_task = {
        let mut f = Function::new("sel_task", Type::I32, sp());
        let _ctx = f.add_param("ctx", Type::U64, false, sp());
        let c0 = f.add_local("c0", Type::U64, false, sp());
        let c1 = f.add_local("c1", Type::U64, false, sp());
        let n = f.add_local("n", Type::U64, false, sp());
        let dl = f.add_local("dl", Type::U64, false, sp());
        let z0 = f.add_local("z0", Type::U64, false, sp());
        let arr = f.add_local("arr", arr2.clone(), true, sp());
        let arr_ref = f.add_local("arr_ref", Type::Ref { inner: Box::new(Type::U64), mutable: false }, false, sp());
        let idx = f.add_local("idx", Type::I32, false, sp());
        let is_zero = f.add_local("is_zero", Type::Bool, false, sp());
        let is_one = f.add_local("is_one", Type::Bool, false, sp());
        let picked = f.add_local("picked", Type::U64, false, sp());
        let slot = f.add_local("slot", Type::U64, true, sp());
        let slot_ref = f.add_local("slot_ref", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let rrc = f.add_local("rrc", Type::I32, false, sp());
        let bb0 = f.add_block();
        let bb_after = f.add_block();
        let bb_chk1 = f.add_block();
        let bb_p0 = f.add_block();
        let bb_p1 = f.add_block();
        let bb_recv = f.add_block();
        let bb_done = f.add_block();
        f.entry_block = bb0;

        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(c0), rvalue: Rvalue::ReadGlobal(g_c0), span: sp() });
        b0.push(Statement::Assign { place: Place::local(c1), rvalue: Rvalue::ReadGlobal(g_c1), span: sp() });
        b0.push(Statement::Assign { place: Place::local(n), rvalue: Rvalue::ReadGlobal(g_n), span: sp() });
        b0.push(Statement::Assign { place: Place::local(dl), rvalue: Rvalue::ReadGlobal(g_dl), span: sp() });
        b0.push(Statement::Assign { place: Place::local(z0), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        b0.push(Statement::Assign {
            place: Place::local(arr),
            rvalue: Rvalue::Aggregate {
                kind: slime_mir::AggregateKind::Array(Type::U64),
                operands: vec![Operand::copy_local(c0), Operand::copy_local(c1)],
            },
            span: sp(),
        });
        b0.push(Statement::Assign {
            place: Place::local(arr_ref),
            rvalue: Rvalue::Borrow {
                place: Place { local: arr, projections: vec![Projection::Index(z0)] },
                mutable: false,
            },
            span: sp(),
        });
        b0.set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_sel),
            args: vec![Operand::copy_local(arr_ref), Operand::copy_local(n), Operand::copy_local(dl)],
            dst: Some(Place::local(idx)),
            next: bb_after,
            span: sp(),
        });

        let ba = f.block_mut(bb_after);
        ba.push(Statement::WriteGlobal { global: g_idx, value: Operand::copy_local(idx), span: sp() });
        ba.push(Statement::WriteGlobal { global: g_rrc, value: Operand::Const(ConstValue::I32(0)), span: sp() });
        ba.push(Statement::WriteGlobal { global: g_item, value: Operand::Const(ConstValue::U64(0)), span: sp() });
        ba.push(Statement::Assign {
            place: Place::local(is_zero),
            rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(idx), rhs: Operand::Const(ConstValue::I32(0)) },
            span: sp(),
        });
        ba.set_term(Terminator::Branch { cond: Operand::copy_local(is_zero), then_block: bb_p0, else_block: bb_chk1, span: sp() });

        let bc1 = f.block_mut(bb_chk1);
        bc1.push(Statement::Assign {
            place: Place::local(is_one),
            rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(idx), rhs: Operand::Const(ConstValue::I32(1)) },
            span: sp(),
        });
        bc1.set_term(Terminator::Branch { cond: Operand::copy_local(is_one), then_block: bb_p1, else_block: bb_done, span: sp() });

        f.block_mut(bb_p0).push(Statement::Assign { place: Place::local(picked), rvalue: Rvalue::Use(Operand::copy_local(c0)), span: sp() });
        f.block_mut(bb_p0).set_term(Terminator::Goto(bb_recv));
        f.block_mut(bb_p1).push(Statement::Assign { place: Place::local(picked), rvalue: Rvalue::Use(Operand::copy_local(c1)), span: sp() });
        f.block_mut(bb_p1).set_term(Terminator::Goto(bb_recv));

        let br = f.block_mut(bb_recv);
        br.push(Statement::Assign { place: Place::local(slot), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        br.push(Statement::Assign { place: Place::local(slot_ref), rvalue: Rvalue::Borrow { place: Place::local(slot), mutable: true }, span: sp() });
        br.set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_recv),
            args: vec![Operand::copy_local(picked), Operand::copy_local(slot_ref)],
            dst: Some(Place::local(rrc)),
            next: bb_done,
            span: sp(),
        });

        let bd = f.block_mut(bb_done);
        bd.push(Statement::WriteGlobal { global: g_rrc, value: Operand::copy_local(rrc), span: sp() });
        bd.push(Statement::WriteGlobal { global: g_item, value: Operand::copy_local(slot), span: sp() });
        bd.set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };

    let set_sel = {
        let mut f = Function::new("set_sel", Type::Unit, sp());
        f.is_pub = true;
        let c0 = f.add_param("c0", Type::U64, false, sp());
        let c1 = f.add_param("c1", Type::U64, false, sp());
        let n = f.add_param("n", Type::U64, false, sp());
        let dl = f.add_param("dl", Type::U64, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        for (g, p) in [(g_c0, c0), (g_c1, c1), (g_n, n), (g_dl, dl)] {
            b0.push(Statement::WriteGlobal { global: g, value: Operand::copy_local(p), span: sp() });
        }
        b0.set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let get_idx = {
        let mut f = Function::new("get_idx", Type::I32, sp());
        f.is_pub = true;
        let v = f.add_local("v", Type::I32, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::ReadGlobal(g_idx), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp() });
        m.add_function(f)
    };
    let get_rrc = {
        let mut f = Function::new("get_rrc", Type::I32, sp());
        f.is_pub = true;
        let v = f.add_local("v", Type::I32, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::ReadGlobal(g_rrc), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp() });
        m.add_function(f)
    };
    let get_item = {
        let mut f = Function::new("get_item", Type::U64, sp());
        f.is_pub = true;
        let v = f.add_local("v", Type::U64, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::ReadGlobal(g_item), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp() });
        m.add_function(f)
    };
    let sp_sel_intr = add_intr(
        &mut m,
        "__spawn_sel",
        vec![("sc", Type::U64), ("ctx", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn { task_fn: sel_task, on_cancel: Some(on_cancel), discard: None },
    );
    let spawn_sel = {
        let mut f = Function::new("spawn_sel", Type::U64, sp());
        f.is_pub = true;
        let sc = f.add_param("sc", Type::U64, false, sp());
        let ctx = f.add_param("ctx", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(sp_sel_intr),
            args: vec![Operand::copy_local(sc), Operand::copy_local(ctx)],
            dst: Some(Place::local(tid)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::copy_local(tid), span: sp() });
        m.add_function(f)
    };
    m.entry_points = vec![set_sel, get_idx, get_rrc, get_item, spawn_sel];

    let harness = format!(
        r#"{ABI_HEADER}
extern void set_sel(uint64_t c0, uint64_t c1, uint64_t n, uint64_t dl);
extern int32_t get_idx(void);
extern int32_t get_rrc(void);
extern uint64_t get_item(void);
extern uint64_t spawn_sel(uint64_t sc, uint64_t ctx);

typedef struct {{ slime_chan_t *ch; uint64_t val; int rc; }} SendCtx;
static slime_task_poll_t sender_fiber(slime_task_frame_t *f, void *ctx) {{
    (void)f;
    SendCtx *s = (SendCtx *)ctx;
    uint64_t rej = 0;
    s->rc = slime_chan_send_wait_blocking(s->ch, &s->val, UINT64_MAX, &rej);
    return SLIME_POLL_COMPLETED;
}}

int main(void) {{
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    assert(pool);

    // 1. Empty / all-null returns -1
    {{
        slime_task_scope_t *sc = slime_task_scope_create_closed(pool);
        set_sel(0, 0, 0, UINT64_MAX);
        assert(spawn_sel((uint64_t)(uintptr_t)sc, 0) != 0);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_idx() == -1);

        set_sel(0, 0, 2, UINT64_MAX);
        assert(spawn_sel((uint64_t)(uintptr_t)sc, 0) != 0);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_idx() == -1);
        slime_task_scope_destroy(sc);
    }}

    // 2. Buffered send wakes slot 1 and consumes exact value
    {{
        slime_chan_t *c0 = slime_chan_create(pool, 1, sizeof(uint64_t), "s0");
        slime_chan_t *c1 = slime_chan_create(pool, 1, sizeof(uint64_t), "s1");
        slime_task_scope_t *sc = slime_task_scope_create_closed(pool);
        set_sel((uint64_t)(uintptr_t)c0, (uint64_t)(uintptr_t)c1, 2, UINT64_MAX);
        assert(spawn_sel((uint64_t)(uintptr_t)sc, 0) != 0);
        while (slime_task_pool_parked_count(pool) < 1) {{}}
        uint64_t v = 55555ULL;
        assert(slime_chan_try_send(c1, &v) == 1);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_idx() == 1 && get_rrc() == 1 && get_item() == v);
        slime_task_scope_destroy(sc);
        slime_chan_destroy(c0);
        slime_chan_destroy(c1);
    }}

    // 3. Rendezvous send wakes select, which receives via ChanRecvState
    {{
        slime_chan_t *c0 = slime_chan_create(pool, 1, sizeof(uint64_t), "r0");
        slime_chan_t *rz = slime_chan_create_rendezvous(pool, sizeof(uint64_t), "rz");
        slime_task_scope_t *sc_sel = slime_task_scope_create_closed(pool);
        slime_task_scope_t *sc_snd = slime_task_scope_create_closed(pool);
        set_sel((uint64_t)(uintptr_t)c0, (uint64_t)(uintptr_t)rz, 2, UINT64_MAX);
        assert(spawn_sel((uint64_t)(uintptr_t)sc_sel, 0) != 0);
        while (slime_task_pool_parked_count(pool) < 1) {{}}
        SendCtx sctx = {{ rz, 88888ULL, 0 }};
        assert(slime_task_scope_spawn_fiber(sc_snd, 0, "snd", sender_fiber, &sctx) != 0);
        assert(slime_task_scope_join_all(sc_sel, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(slime_task_scope_join_all(sc_snd, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(sctx.rc == 1 && get_idx() == 1 && get_rrc() == 1 && get_item() == 88888ULL);
        slime_task_scope_destroy(sc_sel);
        slime_task_scope_destroy(sc_snd);
        slime_chan_destroy(c0);
        slime_chan_destroy(rz);
    }}

    // 4. Close wakes select with closed slot index
    {{
        slime_chan_t *c0 = slime_chan_create(pool, 1, sizeof(uint64_t), "cl0");
        slime_chan_t *c1 = slime_chan_create(pool, 1, sizeof(uint64_t), "cl1");
        slime_task_scope_t *sc = slime_task_scope_create_closed(pool);
        set_sel((uint64_t)(uintptr_t)c0, (uint64_t)(uintptr_t)c1, 2, UINT64_MAX);
        assert(spawn_sel((uint64_t)(uintptr_t)sc, 0) != 0);
        while (slime_task_pool_parked_count(pool) < 1) {{}}
        slime_chan_close(c1, 0);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_idx() == 1 && get_rrc() == -1);
        slime_task_scope_destroy(sc);
        slime_chan_destroy(c0);
        slime_chan_destroy(c1);
    }}

    // 5. Deadline expiry returns -2; duplicate channels + cancel disarm cleanly (LSan checks leaks!)
    {{
        slime_chan_t *c0 = slime_chan_create(pool, 1, sizeof(uint64_t), "d0");
        slime_task_scope_t *sc_to = slime_task_scope_create_closed(pool);
        uint64_t dl = slime_monotonic_now_ns() + 20000000ULL;
        set_sel((uint64_t)(uintptr_t)c0, (uint64_t)(uintptr_t)c0, 2, dl);
        assert(spawn_sel((uint64_t)(uintptr_t)sc_to, 0) != 0);
        assert(slime_task_scope_join_all(sc_to, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_idx() == -2);
        slime_task_scope_destroy(sc_to);

        slime_task_scope_t *sc_cn = slime_task_scope_create_closed(pool);
        _Atomic uint64_t cn_hits = 0;
        set_sel((uint64_t)(uintptr_t)c0, (uint64_t)(uintptr_t)c0, 2, UINT64_MAX);
        assert(spawn_sel((uint64_t)(uintptr_t)sc_cn, (uint64_t)(uintptr_t)&cn_hits) != 0);
        while (slime_task_pool_parked_count(pool) < 1) {{}}
        slime_task_scope_cancel_all(sc_cn);
        assert(slime_task_scope_join_all(sc_cn, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(atomic_load(&cn_hits) == 1);
        assert(slime_chan_waiter_count(c0) == 0);
        slime_task_scope_destroy(sc_cn);
        slime_chan_destroy(c0);
    }}

    slime_task_pool_destroy(pool);
    puts("SELECT_PARITY_OK");
    return 0;
}}
"#
    );

    let (ir, stdout) = compile_and_run_native(&m, &harness);
    assert!(ir.contains("call i64 @slime_task_scope_spawn("), "select task must use compact frames:\n{ir}");
    assert!(ir.contains("@slime_chan_poll_select("), "select must call compact poller:\n{ir}");
    assert!(stdout.contains("SELECT_PARITY_OK"), "stdout: {stdout}");
}

#[test]
fn native_task_scope_join_and_run_use_compact_frames() {
    let mut m = Module::new("s04_parity_scope");
    let g_ch = {
        let id = slime_mir::GlobalId(0);
        m.globals.push(slime_mir::GlobalDef { id, name: "g_ch".into(), ty: Type::U64, init: ConstValue::U64(0), is_param: false, is_mut: true, span: sp() });
        id
    };
    let g_child_cn = {
        let id = slime_mir::GlobalId(1);
        m.globals.push(slime_mir::GlobalDef { id, name: "g_child_cn".into(), ty: Type::U64, init: ConstValue::U64(0), is_param: false, is_mut: true, span: sp() });
        id
    };
    let g_parent_ok = {
        let id = slime_mir::GlobalId(2);
        m.globals.push(slime_mir::GlobalDef { id, name: "g_parent_ok".into(), ty: Type::U64, init: ConstValue::U64(0), is_param: false, is_mut: true, span: sp() });
        id
    };
    let g_order = {
        let id = slime_mir::GlobalId(3);
        m.globals.push(slime_mir::GlobalDef { id, name: "g_order".into(), ty: Type::U64, init: ConstValue::U64(0), is_param: false, is_mut: true, span: sp() });
        id
    };
    let g_rc = {
        let id = slime_mir::GlobalId(4);
        m.globals.push(slime_mir::GlobalDef { id, name: "g_rc".into(), ty: Type::I32, init: ConstValue::I32(-99), is_param: false, is_mut: true, span: sp() });
        id
    };
    let g_trap = {
        let id = slime_mir::GlobalId(5);
        m.globals.push(slime_mir::GlobalDef { id, name: "g_trap".into(), ty: Type::I32, init: ConstValue::I32(0), is_param: false, is_mut: true, span: sp() });
        id
    };

    let ch_recv = add_intr(
        &mut m,
        "__ch_recv",
        vec![
            ("ch", Type::U64),
            ("dl", Type::U64),
            ("out", Type::Ref { inner: Box::new(Type::U64), mutable: true }),
        ],
        Type::I32,
        MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 },
    );
    let sc_join = add_intr(&mut m, "__sc_join", vec![("s", Type::U64)], Type::I32, MirIntrinsic::TaskScopeJoin);
    let atomic_add = add_intr(
        &mut m,
        "__atomic_add",
        vec![("a", Type::U64), ("d", Type::U64)],
        Type::U64,
        MirIntrinsic::AtomicU64FetchAdd,
    );

    let child_cancel = {
        let mut f = Function::new("child_cancel", Type::Unit, sp());
        let _p = f.add_param("ctx", Type::U64, false, sp());
        let p = f.add_local("p", Type::U64, false, sp());
        let old = f.add_local("old", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::Assign { place: Place::local(p), rvalue: Rvalue::ReadGlobal(g_child_cn), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(atomic_add),
            args: vec![Operand::copy_local(p), Operand::Const(ConstValue::U64(1))],
            dst: Some(Place::local(old)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let parent_cancel = {
        let mut f = Function::new("parent_cancel", Type::Unit, sp());
        let _p = f.add_param("ctx", Type::U64, false, sp());
        let p = f.add_local("p", Type::U64, false, sp());
        let old = f.add_local("old", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::Assign { place: Place::local(p), rvalue: Rvalue::ReadGlobal(g_child_cn), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(atomic_add),
            args: vec![Operand::copy_local(p), Operand::Const(ConstValue::U64(100))],
            dst: Some(Place::local(old)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).push(Statement::WriteGlobal { global: g_parent_ok, value: Operand::copy_local(old), span: sp() });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let wait_child = {
        let mut f = Function::new("wait_child", Type::I32, sp());
        let _ctx = f.add_param("ctx", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let slot = f.add_local("slot", Type::U64, true, sp());
        let sr = f.add_local("sr", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let should_trap = f.add_local("should_trap", Type::I32, false, sp());
        let is_t = f.add_local("is_t", Type::Bool, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        let bb_trap = f.add_block();
        let bb_ok = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
        b0.push(Statement::Assign { place: Place::local(slot), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        b0.push(Statement::Assign { place: Place::local(sr), rvalue: Rvalue::Borrow { place: Place::local(slot), mutable: true }, span: sp() });
        b0.set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_recv),
            args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(sr)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        let b1 = f.block_mut(bb1);
        b1.push(Statement::Assign { place: Place::local(should_trap), rvalue: Rvalue::ReadGlobal(g_trap), span: sp() });
        b1.push(Statement::Assign {
            place: Place::local(is_t),
            rvalue: Rvalue::BinaryOp { op: BinOp::Ne, lhs: Operand::copy_local(should_trap), rhs: Operand::Const(ConstValue::I32(0)) },
            span: sp(),
        });
        b1.set_term(Terminator::Branch { cond: Operand::copy_local(is_t), then_block: bb_trap, else_block: bb_ok, span: sp() });
        f.block_mut(bb_trap).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(5)), span: sp() });
        f.block_mut(bb_ok).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let srun_wait_ok = {
        let mut f = Function::new("srun_wait_ok", Type::I32, sp());
        let _ctx = f.add_param("ctx", Type::U64, false, sp());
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
            callee: Operand::FuncRef(ch_recv),
            args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(sr)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    // Rebuild order callbacks cleanly with wrapping multiply-add (order = order * 10 + digit).
    let make_oc = |m: &mut Module, name: &str, digit: u64| {
        let mut f = Function::new(name, Type::Unit, sp());
        let _p = f.add_param("ctx", Type::U64, false, sp());
        let ord = f.add_local("ord", Type::U64, false, sp());
        let t1 = f.add_local("t1", Type::U64, false, sp());
        let t2 = f.add_local("t2", Type::U64, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(ord), rvalue: Rvalue::ReadGlobal(g_order), span: sp() });
        b0.push(Statement::Assign {
            place: Place::local(t1),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapMul, lhs: Operand::copy_local(ord), rhs: Operand::Const(ConstValue::U64(10)) },
            span: sp(),
        });
        b0.push(Statement::Assign {
            place: Place::local(t2),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(t1), rhs: Operand::Const(ConstValue::U64(digit)) },
            span: sp(),
        });
        b0.push(Statement::WriteGlobal { global: g_order, value: Operand::copy_local(t2), span: sp() });
        b0.set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let srun_oc0 = make_oc(&mut m, "srun_oc_zero", 1);
    let srun_oc1 = make_oc(&mut m, "srun_oc_one", 2);
    let srun_intr = add_intr(
        &mut m,
        "__srun",
        vec![("ctx", Type::U64)],
        Type::I32,
        MirIntrinsic::TaskScopeRun {
            tasks: vec![srun_wait_ok, wait_child],
            on_cancel: vec![srun_oc0, srun_oc1],
        },
    );
    let join_parent = {
        let mut f = Function::new("join_parent", Type::I32, sp());
        let sc = f.add_param("sc", Type::U64, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(sc_join),
            args: vec![Operand::copy_local(sc)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).push(Statement::WriteGlobal { global: g_rc, value: Operand::copy_local(rc), span: sp() });
        f.block_mut(bb1).push(Statement::WriteGlobal { global: g_parent_ok, value: Operand::Const(ConstValue::U64(1)), span: sp() });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let srun_parent = {
        let mut f = Function::new("srun_parent", Type::I32, sp());
        let ctx = f.add_param("ctx", Type::U64, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(srun_intr),
            args: vec![Operand::copy_local(ctx)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).push(Statement::WriteGlobal { global: g_rc, value: Operand::copy_local(rc), span: sp() });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let spawn_child_intr = add_intr(
        &mut m,
        "__spawn_child",
        vec![("sc", Type::U64), ("ctx", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn { task_fn: wait_child, on_cancel: Some(child_cancel), discard: None },
    );
    let spawn_join_intr = add_intr(
        &mut m,
        "__spawn_join",
        vec![("sc", Type::U64), ("child_sc", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn { task_fn: join_parent, on_cancel: Some(parent_cancel), discard: None },
    );
    let spawn_srun_intr = add_intr(
        &mut m,
        "__spawn_srun",
        vec![("sc", Type::U64), ("ctx", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn { task_fn: srun_parent, on_cancel: Some(parent_cancel), discard: None },
    );

    let set_cfg = {
        let mut f = Function::new("set_cfg", Type::Unit, sp());
        f.is_pub = true;
        let ch = f.add_param("ch", Type::U64, false, sp());
        let cc = f.add_param("cc", Type::U64, false, sp());
        let tr = f.add_param("tr", Type::I32, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::WriteGlobal { global: g_ch, value: Operand::copy_local(ch), span: sp() });
        b0.push(Statement::WriteGlobal { global: g_child_cn, value: Operand::copy_local(cc), span: sp() });
        b0.push(Statement::WriteGlobal { global: g_trap, value: Operand::copy_local(tr), span: sp() });
        b0.push(Statement::WriteGlobal { global: g_order, value: Operand::Const(ConstValue::U64(0)), span: sp() });
        b0.push(Statement::WriteGlobal { global: g_parent_ok, value: Operand::Const(ConstValue::U64(0)), span: sp() });
        b0.push(Statement::WriteGlobal { global: g_rc, value: Operand::Const(ConstValue::I32(-99)), span: sp() });
        b0.set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let mut entry = vec![set_cfg];
    for (name, intr) in [
        ("spawn_child", spawn_child_intr),
        ("spawn_join", spawn_join_intr),
        ("spawn_srun", spawn_srun_intr),
    ] {
        let mut f = Function::new(name, Type::U64, sp());
        f.is_pub = true;
        let a = f.add_param("a", Type::U64, false, sp());
        let b = f.add_param("b", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(intr),
            args: vec![Operand::copy_local(a), Operand::copy_local(b)],
            dst: Some(Place::local(tid)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::copy_local(tid), span: sp() });
        entry.push(m.add_function(f));
    }
    for (name, g, ty) in [
        ("get_rc", g_rc, Type::I32),
        ("get_order", g_order, Type::U64),
        ("get_parent_ok", g_parent_ok, Type::U64),
    ] {
        let mut f = Function::new(name, ty.clone(), sp());
        f.is_pub = true;
        let v = f.add_local("v", ty, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::ReadGlobal(g), span: sp() });
        f.block_mut(bb0).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp() });
        entry.push(m.add_function(f));
    }
    m.entry_points = entry;

    let harness = format!(
        r#"{ABI_HEADER}
extern void set_cfg(uint64_t ch, uint64_t cc, int32_t tr);
extern uint64_t spawn_child(uint64_t sc, uint64_t ctx);
extern uint64_t spawn_join(uint64_t sc, uint64_t child_sc);
extern uint64_t spawn_srun(uint64_t sc, uint64_t ctx);
extern int32_t get_rc(void);
extern uint64_t get_order(void);
extern uint64_t get_parent_ok(void);

int main(void) {{
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    assert(pool);

    // 1. TaskScopeJoin normal completion (parent compacts + resumes with SLIME_SCOPE_OK)
    {{
        slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "j1");
        slime_task_scope_t *outer = slime_task_scope_create_closed(pool);
        slime_task_scope_t *inner = slime_task_scope_create_closed(pool);
        _Atomic uint64_t cc = 0;
        set_cfg((uint64_t)(uintptr_t)ch, (uint64_t)(uintptr_t)&cc, 0);
        assert(spawn_child((uint64_t)(uintptr_t)inner, 0) != 0);
        assert(spawn_join((uint64_t)(uintptr_t)outer, (uint64_t)(uintptr_t)inner) != 0);
        while (slime_task_pool_parked_count(pool) < 2) {{}}
        uint64_t v = 11;
        assert(slime_chan_try_send(ch, &v) == 1);
        assert(slime_task_scope_join_all(outer, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_rc() == 0 && get_parent_ok() == 1 && atomic_load(&cc) == 0);
        slime_task_scope_destroy(outer);
        slime_chan_destroy(ch);
    }}

    // 2. Outer cancel drains inner child scope before parent unwind runs (LSan verifies zero leaks)
    {{
        slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "j2");
        slime_task_scope_t *outer = slime_task_scope_create_closed(pool);
        slime_task_scope_t *inner = slime_task_scope_create_closed(pool);
        _Atomic uint64_t cc = 0;
        set_cfg((uint64_t)(uintptr_t)ch, (uint64_t)(uintptr_t)&cc, 0);
        assert(spawn_child((uint64_t)(uintptr_t)inner, 0) != 0);
        assert(spawn_join((uint64_t)(uintptr_t)outer, (uint64_t)(uintptr_t)inner) != 0);
        while (slime_task_pool_parked_count(pool) < 2) {{}}
        slime_task_scope_cancel_all(outer);
        assert(slime_task_scope_join_all(outer, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        // Child (1) must run strictly before parent (100): old seen by parent == 1, final == 101.
        if (!(atomic_load(&cc) == 101 && get_parent_ok() == 1)) {{
            fprintf(stderr, "join cancel mismatch: cc=%llu parent_ok=%llu rc=%d\n",
                (unsigned long long)atomic_load(&cc), (unsigned long long)get_parent_ok(), get_rc());
            abort();
        }}
        slime_task_scope_destroy(outer);
        slime_chan_destroy(ch);
    }}

    // 3. TaskScopeRun child trap unwinds [oc1, oc0] in LIFO order (order == 21)
    {{
        slime_chan_t *ch = slime_chan_create(pool, 2, sizeof(uint64_t), "sr1");
        slime_task_scope_t *outer = slime_task_scope_create_closed(pool);
        _Atomic uint64_t cc = 0;
        set_cfg((uint64_t)(uintptr_t)ch, (uint64_t)(uintptr_t)&cc, 1);
        assert(spawn_srun((uint64_t)(uintptr_t)outer, 0) != 0);
        uint64_t v = 1;
        assert(slime_chan_try_send(ch, &v) == 1);
        assert(slime_chan_try_send(ch, &v) == 1);
        assert(slime_task_scope_join_all(outer, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_rc() != 0 && get_order() == 21);
        slime_task_scope_destroy(outer);
        slime_chan_destroy(ch);
    }}

    // 4. TaskScopeRun outer cancel drains children and runs LIFO on_cancel
    {{
        slime_chan_t *ch = slime_chan_create(pool, 2, sizeof(uint64_t), "sr2");
        slime_task_scope_t *outer = slime_task_scope_create_closed(pool);
        _Atomic uint64_t cc = 0;
        set_cfg((uint64_t)(uintptr_t)ch, (uint64_t)(uintptr_t)&cc, 0);
        assert(spawn_srun((uint64_t)(uintptr_t)outer, 0) != 0);
        while (slime_task_pool_parked_count(pool) < 3) {{}}
        slime_task_scope_cancel_all(outer);
        assert(slime_task_scope_join_all(outer, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_order() == 21 && atomic_load(&cc) == 100);
        slime_task_scope_destroy(outer);
        slime_chan_destroy(ch);
    }}

    slime_task_pool_stats_t st = {{0}};
    slime_task_pool_get_stats(pool, &st);
    assert(st.reserved_bytes == st.approx_bytes && st.fiber_cache_count == 0);
    slime_task_pool_destroy(pool);
    puts("SCOPE_PARITY_OK");
    return 0;
}}
"#
    );

    let (ir, stdout) = compile_and_run_native(&m, &harness);
    assert!(ir.contains("@slime_task_scope_poll_join("), "scope join/run must use compact poller:\n{ir}");
    assert!(!ir.contains("call i64 @slime_task_scope_spawn_fiber("), "pollable scope tasks must not use fibers:\n{ir}");
    assert!(stdout.contains("SCOPE_PARITY_OK"), "stdout: {stdout}");
}

#[test]
fn native_net_wait_control_stays_on_fiber() {
    let mut m = Module::new("s04_parity_net_control");
    let etid = m.add_table_type("T", Type::U64);
    let tbl_tid = m.add_table("ts", etid);
    let tbl_ref = Type::Ref { inner: Box::new(Type::Table(etid)), mutable: true };
    let net_wait = add_intr(
        &mut m,
        "__net_wait",
        vec![
            ("net", Type::U64),
            ("conns", tbl_ref.clone()),
            ("lst", tbl_ref.clone()),
            ("dl", Type::U64),
            ("ch", Type::U64),
            ("ready", tbl_ref),
        ],
        Type::I32,
        MirIntrinsic::NetWait { elem_ty: Type::U64 },
    );
    let task = {
        let mut f = Function::new("net_task", Type::I32, sp());
        let h = f.add_param("h", Type::U64, false, sp());
        let conns = f.add_local("conns", Type::Table(etid), true, sp());
        let r = f.add_local("r", Type::Ref { inner: Box::new(Type::Table(etid)), mutable: true }, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(conns), rvalue: Rvalue::TableNew { table_id: tbl_tid, capacity: Operand::Const(ConstValue::U32(0)) }, span: sp() });
        b0.push(Statement::Assign { place: Place::local(r), rvalue: Rvalue::Borrow { place: Place::local(conns), mutable: true }, span: sp() });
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
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::copy_local(rc), span: sp() });
        m.add_function(f)
    };
    let sp_net = add_intr(
        &mut m,
        "__spawn_net",
        vec![("sc", Type::U64), ("h", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn { task_fn: task, on_cancel: None, discard: None },
    );
    let mut pub_sp = m.functions[sp_net.index()].clone();
    pub_sp.name = "spawn_net".into();
    pub_sp.is_pub = true;
    m.entry_points = vec![m.add_function(pub_sp)];

    let emitted = emit_module(
        &m,
        &CodegenOptions { target: Target::Native, opt_level: OptLevel::O0, ..CodegenOptions::default() },
    )
    .expect("emit net fallback IR");
    assert!(!emitted.llvm_ir.contains("@__slime_ncoro_"), "non-7-arg NetWait falls back to fiber");
    assert!(emitted.llvm_ir.contains("call i64 @slime_task_scope_spawn_fiber_guarded("));
}

#[test]
fn native_deadline_wrapped_scope_join_uses_compact_frames() {
    let mut m = Module::new("s04_parity_dl_join");
    let g_ch = {
        let id = slime_mir::GlobalId(0);
        m.globals.push(slime_mir::GlobalDef { id, name: "g_ch".into(), ty: Type::U64, init: ConstValue::U64(0), is_param: false, is_mut: true, span: sp() });
        id
    };
    let g_rc = {
        let id = slime_mir::GlobalId(1);
        m.globals.push(slime_mir::GlobalDef { id, name: "g_rc".into(), ty: Type::I32, init: ConstValue::I32(-99), is_param: false, is_mut: true, span: sp() });
        id
    };
    let ch_recv = add_intr(
        &mut m,
        "__ch_recv",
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
            callee: Operand::FuncRef(ch_recv),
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
    let sp_child = add_intr(&mut m, "__sp_child", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: child, on_cancel: None, discard: None });
    let sp_parent = add_intr(&mut m, "__sp_parent", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: parent, on_cancel: None, discard: None });
    let mut entry = Vec::new();
    for (name, fdef) in [
        ("mk_scope", {
            let mut f = Function::new("mk_scope", Type::U64, sp());
            f.is_pub = true;
            let s = f.add_local("s", Type::U64, false, sp());
            let bb0 = f.add_block();
            let bb1 = f.add_block();
            f.entry_block = bb0;
            f.block_mut(bb0).set_term(Terminator::Call { callee: Operand::FuncRef(sc_new), args: vec![], dst: Some(Place::local(s)), next: bb1, span: sp() });
            f.block_mut(bb1).set_term(Terminator::Return { value: Operand::copy_local(s), span: sp() });
            f
        }),
        ("arm_dl", {
            let mut f = Function::new("arm_dl", Type::Unit, sp());
            f.is_pub = true;
            let s = f.add_param("s", Type::U64, false, sp());
            let dl = f.add_param("dl", Type::U64, false, sp());
            let bb0 = f.add_block();
            let bb1 = f.add_block();
            f.entry_block = bb0;
            f.block_mut(bb0).set_term(Terminator::Call { callee: Operand::FuncRef(sc_set_dl), args: vec![Operand::copy_local(s), Operand::copy_local(dl)], dst: None, next: bb1, span: sp() });
            f.block_mut(bb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
            f
        }),
        ("set_ch", {
            let mut f = Function::new("set_ch", Type::Unit, sp());
            f.is_pub = true;
            let ch = f.add_param("ch", Type::U64, false, sp());
            let bb0 = f.add_block();
            f.entry_block = bb0;
            f.block_mut(bb0).push(Statement::WriteGlobal { global: g_ch, value: Operand::copy_local(ch), span: sp() });
            f.block_mut(bb0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
            f
        }),
    ] {
        let _ = name;
        entry.push(m.add_function(fdef));
    }
    for (name, intr) in [("spawn_dl_child", sp_child), ("spawn_dl_parent", sp_parent)] {
        let mut f = Function::new(name, Type::U64, sp());
        f.is_pub = true;
        let a = f.add_param("a", Type::U64, false, sp());
        let b = f.add_param("b", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call { callee: Operand::FuncRef(intr), args: vec![Operand::copy_local(a), Operand::copy_local(b)], dst: Some(Place::local(tid)), next: bb1, span: sp() });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::copy_local(tid), span: sp() });
        entry.push(m.add_function(f));
    }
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
    entry.push(get_rc);
    m.entry_points = entry;

    let harness = format!(
        r#"{ABI_HEADER}
extern uint64_t mk_scope(void);
extern void arm_dl(uint64_t s, uint64_t dl);
extern void set_ch(uint64_t ch);
extern uint64_t spawn_dl_child(uint64_t s, uint64_t ctx);
extern uint64_t spawn_dl_parent(uint64_t s, uint64_t inner);
extern int32_t get_rc(void);
int main(void) {{
    // 1. Deadline expires -> timer cancels child -> compact parent resumes with rc=3 (timed out), zero fibers
    {{
        uint64_t outer = mk_scope();
        uint64_t inner = mk_scope();
        slime_task_scope_t *raw_outer = (slime_task_scope_t *)(uintptr_t)outer;
        // Borrow the pool owned by __slime_default_pool() via raw_outer.
        slime_task_pool_t *pool = *(slime_task_pool_t **)((char *)raw_outer + 16);
        slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "dl1");
        set_ch((uint64_t)(uintptr_t)ch);
        arm_dl(inner, slime_monotonic_now_ns() + 25000000ULL);
        assert(spawn_dl_child(inner, 0) != 0);
        assert(spawn_dl_parent(outer, inner) != 0);
        assert(slime_task_scope_join_all(raw_outer, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_rc() == 3);
        slime_task_pool_stats_t st = {{0}};
        slime_task_pool_get_stats(pool, &st);
        assert(st.reserved_bytes == st.approx_bytes && st.fiber_cache_count == 0);
        slime_task_scope_destroy(raw_outer);
        slime_chan_destroy(ch);
    }}
    // 2. Normal completion before deadline -> joined compactly with zero fibers, rc=0
    {{
        uint64_t outer = mk_scope();
        uint64_t inner = mk_scope();
        slime_task_scope_t *raw_outer = (slime_task_scope_t *)(uintptr_t)outer;
        slime_task_scope_t *raw_inner = (slime_task_scope_t *)(uintptr_t)inner;
        slime_task_pool_t *pool = *(slime_task_pool_t **)((char *)raw_outer + 16);
        slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "dl2");
        set_ch((uint64_t)(uintptr_t)ch);
        arm_dl(inner, slime_monotonic_now_ns() + 5000000000ULL);
        assert(spawn_dl_child(inner, 0) != 0);
        assert(spawn_dl_parent(outer, inner) != 0);
        while (slime_task_scope_stat(raw_inner, 1) < 1 || slime_task_scope_stat(raw_outer, 1) < 1) {{}}
        uint64_t v = 7;
        assert(slime_chan_try_send(ch, &v) == 1);
        assert(slime_task_scope_join_all(raw_outer, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(get_rc() == 0);
        slime_task_pool_stats_t st = {{0}};
        slime_task_pool_get_stats(pool, &st);
        assert(st.reserved_bytes == st.approx_bytes && st.fiber_cache_count == 0);
        slime_task_scope_destroy(raw_outer);
        slime_chan_destroy(ch);
    }}
    puts("DL_JOIN_PARITY_OK");
    return 0;
}}
"#
    );
    let (ir, stdout) = compile_and_run_native(&m, &harness);
    assert!(!ir.contains("@__slime_scope_dl_watch"), "deadline must not spawn a watcher fiber:\n{ir}");
    assert!(!ir.contains("call i64 @slime_task_scope_spawn_fiber"), "deadline join must stay compact:\n{ir}");
    assert!(ir.contains("@slime_task_scope_arm_deadline("), "must arm timer-backed deadline:\n{ir}");
    assert!(ir.contains("@slime_task_scope_poll_join("), "must poll inner scope compactly:\n{ir}");
    assert!(stdout.contains("DL_JOIN_PARITY_OK"), "stdout: {stdout}");
}
