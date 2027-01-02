//! Blind adversarial review tests for PR #531 (S04 native heap-frame coroutines).

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_llvm::driver::compile_native;
use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    AggregateKind, BinOp, BuildProfile, ConstValue, Function, MirIntrinsic, Module, Operand,
    Place, Rvalue, Span, Statement, Terminator, Type,
};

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
        "slime_s04_birch_{label}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |t| t.as_nanos())
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    CleanDir(d)
}

fn add_intr(
    m: &mut Module,
    name: &str,
    params: Vec<(&str, Type)>,
    ret: Type,
    intr: MirIntrinsic,
) -> slime_mir::FuncId {
    let mut f = Function::new(name, ret, sp());
    for (pn, pt) in params {
        f.add_param(pn, pt, false, sp());
    }
    f.intrinsic = Some(intr);
    m.add_function(f)
}

fn build_nested_lock_with_and_cancel_module() -> Module {
    let mut m = Module::new("s04_birch_nested");
    let u64_mut = Type::Ref { mutable: true, inner: Box::new(Type::U64) };

    let au_load = add_intr(&mut m, "au_load", vec![("h", Type::U64)], Type::U64, MirIntrinsic::AtomicU64Load);
    let au_store = add_intr(&mut m, "au_store", vec![("h", Type::U64), ("v", Type::U64)], Type::Unit, MirIntrinsic::AtomicU64Store);
    let ch_recv_wait = add_intr(
        &mut m,
        "ch_recv_wait",
        vec![("h", Type::U64), ("dl", Type::I64), ("out", u64_mut.clone())],
        Type::I32,
        MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 },
    );

    // Helper C: parks on ChanRecvWait with live local array `[u64; 3]`.
    let leaf_c = {
        let mut f = Function::new("leaf_c", Type::U64, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let seed = f.add_param("seed", Type::U64, false, sp());
        let stage = f.add_param("stage", Type::U64, false, sp());
        let slot = f.add_local("slot", Type::U64, true, sp());
        let rslot = f.add_local("rslot", u64_mut.clone(), false, sp());
        let live_arr = f.add_local("live_arr", Type::Array(Box::new(Type::U64), 3), true, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let a0 = f.add_local("a0", Type::U64, false, sp());
        let a2 = f.add_local("a2", Type::U64, false, sp());
        let sum1 = f.add_local("sum1", Type::U64, false, sp());
        let sum2 = f.add_local("sum2", Type::U64, false, sp());
        let idx0 = f.add_local("idx0", Type::U64, false, sp());
        let idx2 = f.add_local("idx2", Type::U64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        f.block_mut(b0).push(Statement::Assign { place: Place::local(slot), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(idx0), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(idx2), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(2))), span: sp() });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(live_arr),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Array(Type::U64),
                operands: vec![
                    Operand::copy_local(seed),
                    Operand::Const(ConstValue::U64(100)),
                    Operand::Const(ConstValue::U64(23)),
                ],
            },
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(rslot), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(slot) }, span: sp() });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(au_store),
            args: vec![Operand::copy_local(stage), Operand::Const(ConstValue::U64(2))],
            dst: None,
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_recv_wait),
            args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::I64(-1)), Operand::copy_local(rslot)],
            dst: Some(Place::local(rc)),
            next: b2,
            span: sp(),
        });
        f.block_mut(b2).push(Statement::Assign {
            place: Place::local(a0),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(live_arr).index_local(idx0))),
            span: sp(),
        });
        f.block_mut(b2).push(Statement::Assign {
            place: Place::local(a2),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(live_arr).index_local(idx2))),
            span: sp(),
        });
        f.block_mut(b2).push(Statement::Assign {
            place: Place::local(sum1),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(slot), rhs: Operand::copy_local(a0) },
            span: sp(),
        });
        f.block_mut(b2).push(Statement::Assign {
            place: Place::local(sum2),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(sum1), rhs: Operand::copy_local(a2) },
            span: sp(),
        });
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(sum2), span: sp() });
        m.add_function(f)
    };

    // Inner LockWith callback B: holds lock2, calls suspending leaf_c, adds locked value.
    let cb_inner = {
        let mut f = Function::new("cb_inner", Type::U64, sp());
        let p = f.add_param("p", u64_mut.clone(), false, sp());
        let ctx_i64 = f.add_param("ctx_i64", Type::U64, false, sp());
        let ch_addr = f.add_local("ch_addr", Type::U64, false, sp());
        let st_addr = f.add_local("st_addr", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let st = f.add_local("st", Type::U64, false, sp());
        let old = f.add_local("old", Type::U64, false, sp());
        let got = f.add_local("got", Type::U64, false, sp());
        let tot = f.add_local("tot", Type::U64, false, sp());
        let b0 = f.add_block();
        let b0b = f.add_block();
        let b0c = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).push(Statement::Assign { place: Place::local(ch_addr), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(ctx_i64), rhs: Operand::Const(ConstValue::U64(16)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(st_addr), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(ctx_i64), rhs: Operand::Const(ConstValue::U64(24)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(old), rvalue: Rvalue::Use(Operand::Copy(Place::local(p).deref())), span: sp() });
        f.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(au_load), args: vec![Operand::copy_local(ch_addr)], dst: Some(Place::local(ch)), next: b0b, span: sp() });
        f.block_mut(b0b).set_term(Terminator::Call { callee: Operand::FuncRef(au_load), args: vec![Operand::copy_local(st_addr)], dst: Some(Place::local(st)), next: b0c, span: sp() });
        f.block_mut(b0c).set_term(Terminator::Call {
            callee: Operand::FuncRef(leaf_c),
            args: vec![Operand::copy_local(ch), Operand::copy_local(old), Operand::copy_local(st)],
            dst: Some(Place::local(got)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).push(Statement::Assign { place: Place::local(tot), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(got), rhs: Operand::Const(ConstValue::U64(10)) }, span: sp() });
        f.block_mut(b1).push(Statement::Assign { place: Place::local(p).deref(), rvalue: Rvalue::Use(Operand::copy_local(tot)), span: sp() });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(tot), span: sp() });
        m.add_function(f)
    };
    let lk_with_inner = add_intr(&mut m, "lk_with_inner", vec![("h", Type::U64), ("ctx", Type::U64)], Type::U64, MirIntrinsic::LockWith { elem_ty: Type::U64, callback: cb_inner });

    // Outer LockWith callback A: holds lock1, acquires lock2 via LockWith (nested slot=1!).
    let cb_outer = {
        let mut f = Function::new("cb_outer", Type::U64, sp());
        let p = f.add_param("p", u64_mut, false, sp());
        let ctx_i64 = f.add_param("ctx_i64", Type::U64, false, sp());
        let lk2_addr = f.add_local("lk2_addr", Type::U64, false, sp());
        let lk2 = f.add_local("lk2", Type::U64, false, sp());
        let outer_v = f.add_local("outer_v", Type::U64, false, sp());
        let inner_v = f.add_local("inner_v", Type::U64, false, sp());
        let final_v = f.add_local("final_v", Type::U64, false, sp());
        let b0 = f.add_block();
        let b0b = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).push(Statement::Assign { place: Place::local(lk2_addr), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(ctx_i64), rhs: Operand::Const(ConstValue::U64(8)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(outer_v), rvalue: Rvalue::Use(Operand::Copy(Place::local(p).deref())), span: sp() });
        f.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(au_load), args: vec![Operand::copy_local(lk2_addr)], dst: Some(Place::local(lk2)), next: b0b, span: sp() });
        f.block_mut(b0b).set_term(Terminator::Call {
            callee: Operand::FuncRef(lk_with_inner),
            args: vec![Operand::copy_local(lk2), Operand::copy_local(ctx_i64)],
            dst: Some(Place::local(inner_v)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).push(Statement::Assign { place: Place::local(final_v), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(inner_v), rhs: Operand::copy_local(outer_v) }, span: sp() });
        f.block_mut(b1).push(Statement::Assign { place: Place::local(p).deref(), rvalue: Rvalue::Use(Operand::copy_local(final_v)), span: sp() });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(final_v), span: sp() });
        m.add_function(f)
    };
    let lk_with_outer = add_intr(&mut m, "lk_with_outer", vec![("h", Type::U64), ("ctx", Type::U64)], Type::U64, MirIntrinsic::LockWith { elem_ty: Type::U64, callback: cb_outer });

    let on_cancel_fn = {
        let mut f = Function::new("on_cancel_nested", Type::Unit, sp());
        let ctx_i64 = f.add_param("ctx_i64", Type::U64, false, sp());
        let cn_addr = f.add_local("cn_addr", Type::U64, false, sp());
        let cn = f.add_local("cn", Type::U64, false, sp());
        let b0 = f.add_block();
        let b0b = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).push(Statement::Assign { place: Place::local(cn_addr), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(ctx_i64), rhs: Operand::Const(ConstValue::U64(40)) }, span: sp() });
        f.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(au_load), args: vec![Operand::copy_local(cn_addr)], dst: Some(Place::local(cn)), next: b0b, span: sp() });
        f.block_mut(b0b).set_term(Terminator::Call {
            callee: Operand::FuncRef(au_store),
            args: vec![Operand::copy_local(cn), Operand::Const(ConstValue::U64(1))],
            dst: None,
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };

    let task_root = {
        let mut f = Function::new("nested_task_root", Type::Unit, sp());
        let ctx_i64 = f.add_param("ctx_i64", Type::U64, false, sp());
        let out_addr = f.add_local("out_addr", Type::U64, false, sp());
        let lk1 = f.add_local("lk1", Type::U64, false, sp());
        let out_h = f.add_local("out_h", Type::U64, false, sp());
        let res = f.add_local("res", Type::U64, false, sp());
        let b0 = f.add_block();
        let b0b = f.add_block();
        let b0c = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        f.block_mut(b0).push(Statement::Assign { place: Place::local(out_addr), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(ctx_i64), rhs: Operand::Const(ConstValue::U64(32)) }, span: sp() });
        f.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(au_load), args: vec![Operand::copy_local(ctx_i64)], dst: Some(Place::local(lk1)), next: b0b, span: sp() });
        f.block_mut(b0b).set_term(Terminator::Call { callee: Operand::FuncRef(au_load), args: vec![Operand::copy_local(out_addr)], dst: Some(Place::local(out_h)), next: b0c, span: sp() });
        f.block_mut(b0c).set_term(Terminator::Call {
            callee: Operand::FuncRef(lk_with_outer),
            args: vec![Operand::copy_local(lk1), Operand::copy_local(ctx_i64)],
            dst: Some(Place::local(res)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Call {
            callee: Operand::FuncRef(au_store),
            args: vec![Operand::copy_local(out_h), Operand::copy_local(res)],
            dst: None,
            next: b2,
            span: sp(),
        });
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };

    let spawn_nested = add_intr(
        &mut m,
        "spawn_nested",
        vec![("scope", Type::U64), ("ctx", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn { task_fn: task_root, on_cancel: Some(on_cancel_fn), discard: None },
    );
    let mut sp_pub = Function::new("spawn_nested_pub", Type::U64, sp());
    sp_pub.is_pub = true;
    let ps = sp_pub.add_param("scope", Type::U64, false, sp());
    let pc = sp_pub.add_param("ctx", Type::U64, false, sp());
    let tid = sp_pub.add_local("tid", Type::U64, false, sp());
    let b0 = sp_pub.add_block();
    let b1 = sp_pub.add_block();
    sp_pub.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(spawn_nested),
        args: vec![Operand::copy_local(ps), Operand::copy_local(pc)],
        dst: Some(Place::local(tid)),
        next: b1,
        span: sp(),
    });
    sp_pub.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(tid), span: sp() });
    let sp_pub_id = m.add_function(sp_pub);
    m.entry_points = vec![sp_pub_id];
    m
}

trait PlaceExt {
    fn index_local(self, idx: slime_mir::LocalId) -> Place;
}
impl PlaceExt for Place {
    fn index_local(mut self, idx: slime_mir::LocalId) -> Place {
        self.projections.push(slime_mir::Projection::Index(idx));
        self
    }
}

#[test]
fn pure_module_emits_zero_ncoro_symbols() {
    let mut m = Module::new("pure_tiny");
    let mut f = Function::new("add1", Type::I32, sp());
    f.is_pub = true;
    let x = f.add_param("x", Type::I32, false, sp());
    let y = f.add_local("y", Type::I32, false, sp());
    let bb = f.add_block();
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(y),
        rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::I32(1)) },
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(y), span: sp() });
    m.entry_points = vec![m.add_function(f)];
    let ir = emit_module(&m, &CodegenOptions { target: Target::Native, opt_level: OptLevel::O2, profile: BuildProfile::Release, ..CodegenOptions::default() })
        .expect("emit pure").llvm_ir;
    for s in ["__slime_ncoro_", "slime_chan_poll_", "slime_lock_poll_", "slime_frame_disarm_on_cancel"] {
        assert!(!ir.contains(s), "pure module emitted `{s}`");
    }
}

#[test]
fn nested_lock_with_coro_runs_and_cancels_cleanly_under_asan_ubsan() {
    let m = build_nested_lock_with_and_cancel_module();
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapSite,
        ..CodegenOptions::default()
    };
    let ir = emit_module(&m, &opts).expect("emit nested").llvm_ir;
    assert!(ir.contains("@slime_task_scope_spawn("), "expected non-fiber heap-frame spawn:\n{}", &ir[..ir.len().min(2000)]);
    assert!(ir.contains("@__slime_ncoro_"), "expected __slime_ncoro_ poll fn");
    assert!(ir.contains("@__slime_ncoro_free_children"), "expected nested child cleanup");
    assert!(ir.contains("@__slime_ncoro_unlock_cb"), "expected unlock callback");

    let harness = r#"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdatomic.h>
#include <string.h>
#include <time.h>

extern void *slime_task_pool_create_default(void);
extern void *slime_task_scope_create_closed(void *pool);
extern void slime_task_scope_cancel_all(void *scope);
extern int32_t slime_task_scope_join_all(void *scope, uint64_t *out_tid, const char **out_msg, int32_t *out_code);
extern void slime_task_scope_destroy(void *scope);
extern void *slime_chan_create(void *pool, uint64_t cap, uint64_t elem_size, void *drop_fn);
extern int32_t slime_chan_try_send(void *ch, const void *item);
extern void slime_chan_destroy(void *ch);
extern void *slime_lock_create(void *pool, void *drop_fn);
extern void slime_lock_destroy(void *lk);
extern uint64_t spawn_nested_pub(uint64_t scope, uint64_t ctx);

typedef struct Ctx {
    uint64_t lock1;
    uint64_t lock2;
    uint64_t ch;
    uint64_t stage;
    uint64_t out;
    uint64_t cancelled;
} Ctx;

static uint64_t make_lock(void *pool, uint64_t init) {
    uint8_t *blk = (uint8_t *)calloc(1, 40);
    void *lk = slime_lock_create(pool, NULL);
    memcpy(blk, &lk, 8);
    memcpy(blk + 32, &init, 8);
    return (uint64_t)(uintptr_t)blk;
}

static uint64_t lock_val(uint64_t h) {
    uint64_t v = 0;
    memcpy(&v, (uint8_t *)(uintptr_t)h + 32, 8);
    return v;
}

static uint64_t lock_poison(uint64_t h) {
    uint64_t v = 0;
    memcpy(&v, (uint8_t *)(uintptr_t)h + 16, 8);
    return v;
}

static uint64_t lock_owner(uint64_t h) {
    uint64_t v = 0;
    memcpy(&v, (uint8_t *)(uintptr_t)h + 8, 8);
    return v;
}

int main(void) {
    void *pool = slime_task_pool_create_default();
    uint64_t tt = 0; const char *tm = NULL; int32_t tc = 0;
    _Atomic uint64_t stage1 = 0, out1 = 0, cn1 = 0;
    Ctx c1 = {
        make_lock(pool, 7),
        make_lock(pool, 100),
        (uint64_t)(uintptr_t)slime_chan_create(pool, 1, 8, NULL),
        (uint64_t)(uintptr_t)&stage1,
        (uint64_t)(uintptr_t)&out1,
        (uint64_t)(uintptr_t)&cn1,
    };
    void *s1 = slime_task_scope_create_closed(pool);
    spawn_nested_pub((uint64_t)(uintptr_t)s1, (uint64_t)(uintptr_t)&c1);
    while (atomic_load(&stage1) != 2) {
        struct timespec ts = {0, 100000};
        nanosleep(&ts, NULL);
    }
    uint64_t sent = 1000;
    slime_chan_try_send((void *)(uintptr_t)c1.ch, &sent);
    if (slime_task_scope_join_all(s1, &tt, &tm, &tc) != 0) return 11;
    slime_task_scope_destroy(s1);
    // leaf_c: sent(1000) + old_lk2(100) + live_arr[2](23) = 1123
    // cb_inner: 1123 + 10 = 1133
    // cb_outer: 1133 + old_lk1(7) = 1140
    if (atomic_load(&out1) != 1140 || atomic_load(&cn1) != 0) {
        fprintf(stderr, "normal mismatch out=%llu cn=%llu\n", (unsigned long long)out1, (unsigned long long)cn1);
        return 12;
    }
    if (lock_owner(c1.lock1) != 0 || lock_owner(c1.lock2) != 0 || lock_poison(c1.lock1) != 0 || lock_poison(c1.lock2) != 0) {
        fprintf(stderr, "normal lock leak\n");
        return 13;
    }

    // Cancel mid-suspension while holding BOTH lock1 and lock2!
    _Atomic uint64_t stage2 = 0, out2 = 0, cn2 = 0;
    Ctx c2 = {
        make_lock(pool, 9),
        make_lock(pool, 200),
        (uint64_t)(uintptr_t)slime_chan_create(pool, 1, 8, NULL),
        (uint64_t)(uintptr_t)&stage2,
        (uint64_t)(uintptr_t)&out2,
        (uint64_t)(uintptr_t)&cn2,
    };
    void *s2 = slime_task_scope_create_closed(pool);
    spawn_nested_pub((uint64_t)(uintptr_t)s2, (uint64_t)(uintptr_t)&c2);
    while (atomic_load(&stage2) != 2) {
        struct timespec ts = {0, 100000};
        nanosleep(&ts, NULL);
    }
    slime_task_scope_cancel_all(s2);
    slime_task_scope_join_all(s2, &tt, &tm, &tc);
    slime_task_scope_destroy(s2);
    if (atomic_load(&cn2) != 1) {
        fprintf(stderr, "cancel hook did not fire: cn=%llu\n", (unsigned long long)cn2);
        return 14;
    }
    if (lock_owner(c2.lock1) != 0 || lock_owner(c2.lock2) != 0 || lock_poison(c2.lock1) != 0 || lock_poison(c2.lock2) != 0) {
        fprintf(stderr, "cancel left lock held/poisoned: o1=%llu o2=%llu p1=%llu p2=%llu\n",
                (unsigned long long)lock_owner(c2.lock1),
                (unsigned long long)lock_owner(c2.lock2),
                (unsigned long long)lock_poison(c2.lock1),
                (unsigned long long)lock_poison(c2.lock2));
        return 15;
    }
    // Verify both lock1 and lock2 can actually be re-acquired by a fresh task without deadlocking!
    _Atomic uint64_t stage3 = 0, out3 = 0, cn3 = 0;
    c2.stage = (uint64_t)(uintptr_t)&stage3;
    c2.out = (uint64_t)(uintptr_t)&out3;
    c2.cancelled = (uint64_t)(uintptr_t)&cn3;
    void *s3 = slime_task_scope_create_closed(pool);
    spawn_nested_pub((uint64_t)(uintptr_t)s3, (uint64_t)(uintptr_t)&c2);
    while (atomic_load(&stage3) != 2) {
        struct timespec ts = {0, 100000};
        nanosleep(&ts, NULL);
    }
    uint64_t sent3 = 1;
    slime_chan_try_send((void *)(uintptr_t)c2.ch, &sent3);
    if (slime_task_scope_join_all(s3, &tt, &tm, &tc) != 0) return 16;
    slime_task_scope_destroy(s3);
    // 1 + 200 + 23 + 10 + 9 = 243
    if (atomic_load(&out3) != 243 || lock_val(c2.lock1) != 243) {
        fprintf(stderr, "reacquire mismatch out=%llu lv=%llu\n", (unsigned long long)out3, (unsigned long long)lock_val(c2.lock1));
        return 17;
    }
    puts("S04_BIRCH_NESTED_OK");
    return 0;
}
"#;
    let dir = temp_dir("nested");
    let bin = dir.0.join("nested_bin");
    compile_native(&ir, &bin, &opts, Some(harness)).expect("compile nested");
    let run = Command::new(&bin).output().expect("run nested");
    assert!(
        run.status.success(),
        "nested failed ({:?}):\n{}\n{}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(String::from_utf8_lossy(&run.stdout).contains("S04_BIRCH_NESTED_OK"));
}

#[test]
fn non_pollable_roots_stay_on_fibers() {
    let mut m = Module::new("s04_birch_fallback");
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
    let task_net = {
        let mut f = Function::new("task_net", Type::Unit, sp());
        let h = f.add_param("h", Type::U64, false, sp());
        let conns = f.add_local("conns", Type::Table(etid), true, sp());
        let r = f.add_local("r", Type::Ref { inner: Box::new(Type::Table(etid)), mutable: true }, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(conns),
            rvalue: Rvalue::TableNew { table_id: tbl_tid, capacity: Operand::Const(ConstValue::U32(0)) },
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(r),
            rvalue: Rvalue::Borrow { place: Place::local(conns), mutable: true },
            span: sp(),
        });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(net_wait),
            args: vec![
                Operand::copy_local(h),
                Operand::copy_local(r),
                Operand::copy_local(r),
                Operand::Const(ConstValue::U64(u64::MAX)),
                Operand::Const(ConstValue::U64(0)),
                Operand::copy_local(r),
            ],
            dst: None,
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let spawn_net = add_intr(
        &mut m,
        "spawn_net",
        vec![("s", Type::U64), ("h", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn { task_fn: task_net, on_cancel: None, discard: None },
    );
    let mut sp_pub = m.functions[spawn_net.index()].clone();
    sp_pub.name = "spawn_net_pub".into();
    sp_pub.is_pub = true;
    m.entry_points = vec![m.add_function(sp_pub)];

    let ir = emit_module(&m, &CodegenOptions { target: Target::Native, opt_level: OptLevel::O2, ..CodegenOptions::default() })
        .expect("emit fallback").llvm_ir;
    assert!(!ir.contains("@__slime_ncoro_"), "extern_c root must stay on fiber:\n{ir}");
    assert!(ir.contains("slime_task_scope_spawn_fiber"), "expected fiber fallback");
}
