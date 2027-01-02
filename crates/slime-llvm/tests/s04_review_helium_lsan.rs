//! Independent adversarial review tests for `helium-s04-lsan-fix` (`81d419ae`):
//! 1. Nested `CoroCall` chain (`root` with Table -> `mid` with no frame drops ->
//!    `leaf` with Table parked in `ChanRecvWait`), cancelled via scope under
//!    `on_cancel: Some(oc)` (`step_on_cancel == false`), exercising
//!    `__slime_ncoro_free_children` + `__slime_ncoro_drop_frame`.
//! 2. `step_on_cancel == true` (`on_cancel: None`) nested `CoroCall` owning
//!    Tables in both `root` and `child`, cancelled while `child` parks on
//!    `LockAcquire` (exercises `emit_fail_cleanup_and_ret` + subsequent
//!    `run_on_cancel_lifo` with `state == 0` guard against double-drop).
//! 3. Compact coroutine with `m.contains_secrets = true` holding a live
//!    heap-allocated `Type::Ref` (`Rvalue::Alloc`) across `ChanRecvWait`:
//!    checks that `@__slime_ncoro_drop_<fid>` compiles as valid LLVM IR and
//!    does not reference an undefined `%alloc_sz_<idx>` from the poll body.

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

fn add_pub_wrapper(
    m: &mut Module,
    name: &str,
    params: Vec<(&str, Type)>,
    ret: Type,
    callee: FuncId,
) -> FuncId {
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

fn emit_and_compile(m: &Module, c_harness: Option<&str>) -> (String, Option<String>) {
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
    let dir = TempDir(std::env::temp_dir().join(format!("s04_rev_lsan_{id}_{seq}")));
    fs::create_dir_all(&dir.0).expect("mkdir");
    let ll = dir.0.join("mod.ll");
    fs::write(&ll, &emitted.llvm_ir).expect("write ll");

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    if let Some(harness) = c_harness {
        let hc = dir.0.join("harness.c");
        let bin = dir.0.join("run");
        fs::write(&hc, harness).expect("write harness");
        let out = Command::new("clang")
            .args([
                "-O0",
                "-pthread",
                "-fsanitize=address,undefined",
                "-fno-omit-frame-pointer",
            ])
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
            emitted.llvm_ir
        );
        let run = Command::new(&bin)
            .env("ASAN_OPTIONS", "detect_leaks=1:halt_on_error=1")
            .output()
            .expect("run binary");
        assert!(
            run.status.success(),
            "binary failed ({:?}):\nstdout:\n{}\nstderr:\n{}",
            run.status,
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        (emitted.llvm_ir, Some(String::from_utf8_lossy(&run.stdout).into_owned()))
    } else {
        let obj = dir.0.join("mod.o");
        let out = Command::new("clang")
            .args(["-c", "-O0"])
            .arg(&ll)
            .arg("-o")
            .arg(&obj)
            .output()
            .expect("spawn clang -c");
        assert!(
            out.status.success(),
            "clang -c failed on emitted LLVM IR:\n{}\nIR:\n{}",
            String::from_utf8_lossy(&out.stderr),
            emitted.llvm_ir
        );
        (emitted.llvm_ir, None)
    }
}

const ABI_HEADER: &str = r#"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
#include "slime_tasks.h"
void __slime_trap(int32_t code) {
    fprintf(stderr, "unexpected trap %d\n", code);
    abort();
}
"#;

#[test]
fn compact_nested_corocall_drops_root_and_leaf_tables_on_cancel_free_children() {
    let mut m = Module::new("s04_rev_lsan_nested_oc");
    let etid = m.add_table_type("U64Tbl", Type::U64);
    let tid_tbl = m.add_table("u64_tbl", etid);
    let g_ch = add_global(&mut m, 0, "g_ch", Type::U64, ConstValue::U64(0));
    let g_oc = add_global(&mut m, 1, "g_oc", Type::I32, ConstValue::I32(0));
    let g_len = add_global(&mut m, 2, "g_len", Type::U32, ConstValue::U32(u32::MAX));
    let recv_wait = add_intr(
        &mut m,
        "__rv",
        vec![
            ("ch", Type::U64),
            ("dl", Type::U64),
            ("out", Type::Ref { inner: Box::new(Type::U64), mutable: true }),
        ],
        Type::I32,
        MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 },
    );

    let leaf = {
        let mut f = Function::new("leaf", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let tbl = f.add_local("leaf_tbl", Type::Table(etid), true, sp());
        let _h = f.add_local("h", Type::Handle(tid_tbl), false, sp());
        let out = f.add_local("out", Type::U64, true, sp());
        let out_r = f.add_local("out_r", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let len = f.add_local("len", Type::U32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign {
            place: Place::local(tbl),
            rvalue: Rvalue::TableNew { table_id: tid_tbl, capacity: Operand::Const(ConstValue::U32(8)) },
            span: sp(),
        });
        b0.push(Statement::Assign {
            place: Place::local(_h),
            rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::U64(42)) },
            span: sp(),
        });
        b0.push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
            span: sp(),
        });
        b0.push(Statement::Assign {
            place: Place::local(out_r),
            rvalue: Rvalue::Borrow { place: Place::local(out), mutable: true },
            span: sp(),
        });
        b0.set_term(Terminator::Call {
            callee: Operand::FuncRef(recv_wait),
            args: vec![
                Operand::copy_local(ch),
                Operand::Const(ConstValue::U64(u64::MAX)),
                Operand::copy_local(out_r),
            ],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        let b1 = f.block_mut(bb1);
        b1.push(Statement::Assign {
            place: Place::local(len),
            rvalue: Rvalue::TableLen { table: Place::local(tbl) },
            span: sp(),
        });
        b1.push(Statement::Drop { place: Place::local(tbl), span: sp() });
        b1.set_term(Terminator::Return { value: Operand::copy_local(rc), span: sp() });
        m.add_function(f)
    };

    // Middle coroutine intentionally holds zero owned frame locals.
    let mid = {
        let mut f = Function::new("mid", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(leaf),
            args: vec![Operand::copy_local(ch)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        f.block_mut(bb1).set_term(Terminator::Return { value: Operand::copy_local(rc), span: sp() });
        m.add_function(f)
    };

    let oc = {
        let mut f = Function::new("oc", Type::Unit, sp());
        let _ctx = f.add_param("ctx", Type::U64, false, sp());
        let bb0 = f.add_block();
        f.entry_block = bb0;
        f.block_mut(bb0).push(Statement::WriteGlobal {
            global: g_oc,
            value: Operand::Const(ConstValue::I32(1)),
            span: sp(),
        });
        f.block_mut(bb0).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp(),
        });
        m.add_function(f)
    };

    let root = {
        let mut f = Function::new("root", Type::I32, sp());
        let _ctx = f.add_param("ctx", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let tbl = f.add_local("root_tbl", Type::Table(etid), true, sp());
        let _h = f.add_local("h", Type::Handle(tid_tbl), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let len = f.add_local("len", Type::U32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
        b0.push(Statement::Assign {
            place: Place::local(tbl),
            rvalue: Rvalue::TableNew { table_id: tid_tbl, capacity: Operand::Const(ConstValue::U32(8)) },
            span: sp(),
        });
        b0.push(Statement::Assign {
            place: Place::local(_h),
            rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::U64(99)) },
            span: sp(),
        });
        b0.set_term(Terminator::Call {
            callee: Operand::FuncRef(mid),
            args: vec![Operand::copy_local(ch)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        let b1 = f.block_mut(bb1);
        b1.push(Statement::Assign {
            place: Place::local(len),
            rvalue: Rvalue::TableLen { table: Place::local(tbl) },
            span: sp(),
        });
        b1.push(Statement::WriteGlobal { global: g_len, value: Operand::copy_local(len), span: sp() });
        b1.push(Statement::Drop { place: Place::local(tbl), span: sp() });
        b1.set_term(Terminator::Return { value: Operand::copy_local(rc), span: sp() });
        m.add_function(f)
    };
    let sp_fn = add_intr(
        &mut m,
        "__sp",
        vec![("s", Type::U64), ("c", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn { task_fn: root, on_cancel: Some(oc), discard: None },
    );
    m.entry_points = vec![
        add_set_global_u64(&mut m, "set_ch", g_ch),
        add_pub_wrapper(&mut m, "spawn_root", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, sp_fn),
        add_get_global_i32(&mut m, "get_oc", g_oc),
        {
            let mut f = Function::new("get_len", Type::U32, sp());
            f.is_pub = true;
            let v = f.add_local("v", Type::U32, false, sp());
            let bb0 = f.add_block();
            f.entry_block = bb0;
            f.block_mut(bb0).push(Statement::Assign {
                place: Place::local(v),
                rvalue: Rvalue::ReadGlobal(g_len),
                span: sp(),
            });
            f.block_mut(bb0).set_term(Terminator::Return {
                value: Operand::copy_local(v),
                span: sp(),
            });
            m.add_function(f)
        },
    ];

    let harness = format!(
        r#"{ABI_HEADER}
extern void set_ch(uint64_t v);
extern uint64_t spawn_root(uint64_t s, uint64_t c);
extern int32_t get_oc(void);
extern uint32_t get_len(void);
int main(void) {{
    alarm(15);
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "ch");
    set_ch((uint64_t)(uintptr_t)ch);
    slime_task_scope_t *sc = slime_task_scope_create_closed(pool);
    assert(spawn_root((uint64_t)(uintptr_t)sc, 0) != 0);
    while (slime_task_scope_stat(sc, 0) > 0 && slime_task_scope_stat(sc, 1) < 1) {{}}
    slime_task_scope_cancel_all(sc);
    assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_pool_stats_t st = {{0}};
    slime_task_pool_get_stats(pool, &st);
    assert(st.reserved_bytes == st.approx_bytes && st.fiber_cache_count == 0);
    assert(get_oc() == 1);
    assert(get_len() == UINT32_MAX);
    slime_task_scope_destroy(sc);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
    printf("OK\n");
    return 0;
}}
"#
    );
    let (ir, out) = emit_and_compile(&m, Some(&harness));
    assert!(ir.contains("@__slime_ncoro_drop_frame("), "missing drop_frame helper");
    assert!(ir.contains(&format!("@__slime_ncoro_drop_{}(", root.0)), "missing root drop fn");
    assert!(ir.contains(&format!("@__slime_ncoro_drop_{}(", leaf.0)), "missing leaf drop fn");
    assert!(!ir.contains(&format!("@__slime_ncoro_drop_{}(", mid.0)), "unexpected mid drop fn");
    assert_eq!(out.as_deref(), Some("OK\n"));
}

#[test]
fn compact_step_on_cancel_nested_lock_acquire_no_double_drop() {
    let mut m = Module::new("s04_rev_lsan_step_cancel");
    let etid = m.add_table_type("U64Tbl", Type::U64);
    let tid_tbl = m.add_table("u64_tbl", etid);
    let g_lk = add_global(&mut m, 0, "g_lk", Type::U64, ConstValue::U64(0));
    let lock_acq = add_intr(&mut m, "__la", vec![("lk", Type::U64)], Type::Unit, MirIntrinsic::LockAcquire);

    let child = {
        let mut f = Function::new("child", Type::I32, sp());
        let lk = f.add_param("lk", Type::U64, false, sp());
        let tbl = f.add_local("child_tbl", Type::Table(etid), true, sp());
        let _h = f.add_local("h", Type::Handle(tid_tbl), false, sp());
        let len = f.add_local("len", Type::U32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign {
            place: Place::local(tbl),
            rvalue: Rvalue::TableNew { table_id: tid_tbl, capacity: Operand::Const(ConstValue::U32(8)) },
            span: sp(),
        });
        b0.push(Statement::Assign {
            place: Place::local(_h),
            rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::U64(7)) },
            span: sp(),
        });
        b0.set_term(Terminator::Call {
            callee: Operand::FuncRef(lock_acq),
            args: vec![Operand::copy_local(lk)],
            dst: None,
            next: bb1,
            span: sp(),
        });
        let b1 = f.block_mut(bb1);
        b1.push(Statement::Assign {
            place: Place::local(len),
            rvalue: Rvalue::TableLen { table: Place::local(tbl) },
            span: sp(),
        });
        b1.push(Statement::Drop { place: Place::local(tbl), span: sp() });
        b1.set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };

    let root = {
        let mut f = Function::new("root", Type::I32, sp());
        let _ctx = f.add_param("ctx", Type::U64, false, sp());
        let lk = f.add_local("lk", Type::U64, false, sp());
        let tbl = f.add_local("root_tbl", Type::Table(etid), true, sp());
        let _h = f.add_local("h", Type::Handle(tid_tbl), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let len = f.add_local("len", Type::U32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(lk), rvalue: Rvalue::ReadGlobal(g_lk), span: sp() });
        b0.push(Statement::Assign {
            place: Place::local(tbl),
            rvalue: Rvalue::TableNew { table_id: tid_tbl, capacity: Operand::Const(ConstValue::U32(8)) },
            span: sp(),
        });
        b0.push(Statement::Assign {
            place: Place::local(_h),
            rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::U64(11)) },
            span: sp(),
        });
        b0.set_term(Terminator::Call {
            callee: Operand::FuncRef(child),
            args: vec![Operand::copy_local(lk)],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        let b1 = f.block_mut(bb1);
        b1.push(Statement::Assign {
            place: Place::local(len),
            rvalue: Rvalue::TableLen { table: Place::local(tbl) },
            span: sp(),
        });
        b1.push(Statement::Drop { place: Place::local(tbl), span: sp() });
        b1.set_term(Terminator::Return { value: Operand::copy_local(rc), span: sp() });
        m.add_function(f)
    };
    let sp_fn = add_intr(
        &mut m,
        "__sp",
        vec![("s", Type::U64), ("c", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn { task_fn: root, on_cancel: None, discard: None },
    );
    m.entry_points = vec![
        add_set_global_u64(&mut m, "set_lk", g_lk),
        add_pub_wrapper(&mut m, "spawn_root", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, sp_fn),
    ];

    let harness = format!(
        r#"{ABI_HEADER}
extern void set_lk(uint64_t v);
extern uint64_t spawn_root(uint64_t s, uint64_t c);
struct lock_blk {{ slime_lock_t *lk; uint64_t owner; uint64_t poison; uint64_t pad; }};
int main(void) {{
    alarm(15);
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    slime_lock_t *lk = slime_lock_create(pool, "lk");
    assert(slime_lock_poll_acquire(lk, 999999ULL));
    struct lock_blk blk = {{ lk, 999999ULL, 0, 0 }};
    set_lk((uint64_t)(uintptr_t)&blk);
    slime_task_scope_t *sc = slime_task_scope_create_closed(pool);
    assert(spawn_root((uint64_t)(uintptr_t)sc, 0) != 0);
    while (slime_task_scope_stat(sc, 0) > 0 && slime_task_scope_stat(sc, 1) < 1) {{}}
    slime_task_scope_cancel_all(sc);
    assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_pool_stats_t st = {{0}};
    slime_task_pool_get_stats(pool, &st);
    assert(st.reserved_bytes == st.approx_bytes && st.fiber_cache_count == 0);
    assert(slime_lock_release(lk, 999999ULL));
    slime_task_scope_destroy(sc);
    slime_lock_destroy(lk);
    slime_task_pool_destroy(pool);
    printf("OK\n");
    return 0;
}}
"#
    );
    let (_ir, out) = emit_and_compile(&m, Some(&harness));
    assert_eq!(out.as_deref(), Some("OK\n"));
}

#[test]
fn compact_coro_secret_heap_ref_drop_def_emits_valid_ir() {
    let mut m = Module::new("s04_rev_lsan_secret_ref");
    m.contains_secrets = true;
    let g_ch = add_global(&mut m, 0, "g_ch", Type::U64, ConstValue::U64(0));
    let recv_wait = add_intr(
        &mut m,
        "__rv",
        vec![
            ("ch", Type::U64),
            ("dl", Type::U64),
            ("out", Type::Ref { inner: Box::new(Type::U64), mutable: true }),
        ],
        Type::I32,
        MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 },
    );

    let root = {
        let mut f = Function::new("secret_root", Type::I32, sp());
        let _ctx = f.add_param("ctx", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let buf = f.add_local(
            "secret_buf",
            Type::Ref { inner: Box::new(Type::U64), mutable: true },
            true,
            sp(),
        );
        let out = f.add_local("out", Type::U64, true, sp());
        let out_r = f.add_local("out_r", Type::Ref { inner: Box::new(Type::U64), mutable: true }, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let bb0 = f.add_block();
        let bb1 = f.add_block();
        f.entry_block = bb0;
        let b0 = f.block_mut(bb0);
        b0.push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(g_ch), span: sp() });
        b0.push(Statement::Assign {
            place: Place::local(buf),
            rvalue: Rvalue::Alloc { ty: Type::U64, count: Operand::Const(ConstValue::U32(4)) },
            span: sp(),
        });
        b0.push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
            span: sp(),
        });
        b0.push(Statement::Assign {
            place: Place::local(out_r),
            rvalue: Rvalue::Borrow { place: Place::local(out), mutable: true },
            span: sp(),
        });
        b0.set_term(Terminator::Call {
            callee: Operand::FuncRef(recv_wait),
            args: vec![
                Operand::copy_local(ch),
                Operand::Const(ConstValue::U64(u64::MAX)),
                Operand::copy_local(out_r),
            ],
            dst: Some(Place::local(rc)),
            next: bb1,
            span: sp(),
        });
        let b1 = f.block_mut(bb1);
        b1.push(Statement::Drop { place: Place::local(buf), span: sp() });
        b1.set_term(Terminator::Return { value: Operand::copy_local(rc), span: sp() });
        m.add_function(f)
    };
    let sp_fn = add_intr(
        &mut m,
        "__sp",
        vec![("s", Type::U64), ("c", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn { task_fn: root, on_cancel: None, discard: None },
    );
    m.entry_points = vec![
        add_set_global_u64(&mut m, "set_ch", g_ch),
        add_pub_wrapper(&mut m, "spawn_root", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, sp_fn),
    ];

    let _ = emit_and_compile(&m, None);
}
