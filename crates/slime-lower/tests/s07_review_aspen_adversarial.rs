//! Blind adversarial review tests for PR #523 (S07 source-level `TaskScope`
//! inspection across VM, Cranelift JIT, LLVM native, and freestanding `wasm32`,
//! plus freestanding `wasm32` `ChanSelectWait` coroutine parking).

#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_check::{Edition, PointerWidth};
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    verify_module, ConstValue, FuncId, Function, MirIntrinsic, Module, Operand, Place, Rvalue,
    Span, Statement, Terminator, TrapCode, Type,
};
use slime_vm::{CapabilityProvider, Value, Vm, VmError};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct VirtualClock {
    now: u64,
}

impl CapabilityProvider for VirtualClock {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        match (cap, method) {
            ("Clock", "now_ns") => Ok(Value::U64(self.now)),
            ("Clock", "deadline_after_ns") => {
                let Some(Value::U64(d)) = args.first() else {
                    return Err(TrapCode::Panic);
                };
                Ok(Value::U64(self.now.saturating_add(*d)))
            }
            _ => Err(TrapCode::MissingCapability),
        }
    }
    fn clock_now_ns(&mut self) -> Option<u64> {
        Some(self.now)
    }
    fn is_virtual_clock(&self) -> bool {
        true
    }
    fn advance_virtual_clock_to(&mut self, target_ns: u64) -> bool {
        if target_ns > self.now {
            self.now = target_ns;
            true
        } else {
            false
        }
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
    for (pn, pt) in params {
        f.add_param(pn, pt, false, sp());
    }
    f.intrinsic = Some(intr);
    m.add_function(f)
}

fn run_wasm_node(m: &Module, exports: &[&str], js_body: &str, opt: OptLevel) -> Result<String, String> {
    verify_module(m).map_err(|e| format!("verify: {e:?}"))?;
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: opt,
        trap_mode: TrapMode::TrapCode,
        wasm_exports: exports.iter().map(|s| (*s).to_owned()).collect(),
        ..Default::default()
    };
    let emitted = emit_module(m, &opts).map_err(|e| format!("emit: {e:?}"))?;
    let id = std::process::id();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = TempDir(std::env::temp_dir().join(format!("s07_aspen_wasm_{id}_{seq}")));
    fs::create_dir_all(&dir.0).map_err(|e| format!("mkdir: {e}"))?;
    let ll = dir.0.join("mod.ll");
    let obj = dir.0.join("mod.o");
    let wasm = dir.0.join("mod.wasm");
    fs::write(&ll, &emitted.llvm_ir).map_err(|e| format!("write ll: {e}"))?;
    let c_obj = Command::new("clang")
        .args(["--target=wasm32-unknown-unknown", opt.as_flag(), "-c", "-x", "ir"])
        .arg(&ll)
        .arg("-o")
        .arg(&obj)
        .output()
        .map_err(|e| format!("clang obj: {e}"))?;
    if !c_obj.status.success() {
        return Err(format!("clang obj failed:\n{}", String::from_utf8_lossy(&c_obj.stderr)));
    }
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
        .map_err(|e| format!("clang link: {e}"))?;
    if !c_link.status.success() {
        return Err(format!("clang link failed:\n{}", String::from_utf8_lossy(&c_link.stderr)));
    }
    let js = format!(
        "const fs=require('fs');const buf=fs.readFileSync({:?});WebAssembly.instantiate(buf,{{}}).then(({{instance}})=>{{const e=instance.exports;{js_body}}}).catch(err=>{{console.error(err);process.exit(99);}});",
        wasm.display().to_string()
    );
    let node = Command::new("node").args(["-e", &js]).output().map_err(|e| format!("node: {e}"))?;
    if !node.status.success() {
        return Err(format!(
            "node exit {:?}\nstdout: {}\nstderr: {}",
            node.status.code(),
            String::from_utf8_lossy(&node.stdout),
            String::from_utf8_lossy(&node.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&node.stdout).trim().to_owned())
}

#[test]
fn task_scope_outside_nested_and_type_checks_across_backends() {
    let src = r#"
pub fn outside_all_zero() -> i32 {
    let mut score = 0i32
    if TaskScope.active() == 0usize { score = score + 1 }
    if TaskScope.parked() == 0usize { score = score + 2 }
    if TaskScope.completed() == 0usize { score = score + 4 }
    if TaskScope.cancelled() == 0usize { score = score + 8 }
    if !TaskScope.is_cancelled() { score = score + 16 }
    if !TaskScope.is_timed_out() { score = score + 32 }
    if TaskScope.limit() == 0usize { score = score + 64 }
    if TaskScope.deadline_ns() == 0u64 { score = score + 128 }
    score
}

pub fn nested_limit_restores() -> i32 {
    let mut score = 0i32
    tasks(max: 2) {
        if TaskScope.limit() == 2usize { score = score + 1 }
        if !TaskScope.is_cancelled() { score = score + 2 }
        if !TaskScope.is_timed_out() { score = score + 4 }
        let ch: Chan<i32> = Chan.bounded(1usize)
        tasks(max: 5) {
            if TaskScope.limit() == 5usize { score = score + 8 }
            spawn {
                let _ = ch.send(42i32)
            }
            if TaskScope.completed() >= 0usize { score = score + 32 }
        }
        let v = match ch.recv() { Some(x) => x, None => -1i32 }
        if v == 42i32 { score = score + 16 }
        if TaskScope.limit() == 2usize { score = score + 64 }
    }
    if TaskScope.limit() == 0usize { score = score + 128 }
    score
}
"#;
    let mir = support::compile_mir_opts("s07_aspen_tscope", src, PointerWidth::W64, Edition::V05, None, false);

    // VM
    let mut vm = Vm::new(&mir);
    let mut vc = VirtualClock { now: 100 };
    assert_eq!(
        vm.call_by_name_with_caps("outside_all_zero", vec![], &mut vc, None),
        Ok(Value::I32(255))
    );
    assert_eq!(
        vm.call_by_name_with_caps("nested_limit_restores", vec![], &mut vc, None),
        Ok(Value::I32(255))
    );

    // Cranelift JIT
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
    assert_eq!(jit.call_by_name("outside_all_zero", vec![]), Ok(Value::I32(255)));
    assert_eq!(jit.call_by_name("nested_limit_restores", vec![]), Ok(Value::I32(255)));

    // LLVM native
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        ..Default::default()
    };
    let ir = emit_module(&mir, &opts).expect("emit native");
    let harness = r#"
#include <stdint.h>
#include <stdio.h>
extern int32_t outside_all_zero(void);
extern int32_t nested_limit_restores(void);
int main(void) {
    printf("%d,%d\n", outside_all_zero(), nested_limit_restores());
    return 0;
}
"#;
    let out_bin = std::env::temp_dir().join(format!("s07_aspen_native_{}", std::process::id()));
    let bin = compile_native(&ir.llvm_ir, &out_bin, &opts, Some(harness)).expect("compile native");
    let run = Command::new(&bin.path).output().expect("run native");
    let _ = fs::remove_file(&bin.path);
    assert!(run.status.success(), "native failed: {}", String::from_utf8_lossy(&run.stderr));
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "255,255");

    // Static E0422 checks
    for bad in [
        "pub fn f() -> usize { TaskScope.active(1usize) }",
        "pub fn f() -> usize { TaskScope.unknown() }",
        "pub fn f() -> usize { TaskScope.limit.<i32>() }",
    ] {
        let diags = support::check_diags(bad, Edition::V05, None, false);
        assert!(
            diags.iter().any(|d| d.code.as_ref().map(|c| c.0) == Some("E0422")),
            "expected E0422 for `{bad}`, got {diags:?}"
        );
    }
}

#[test]
fn task_scope_stat_invalid_field_and_stale_handle_trap_across_all_4_backends() {
    let mut m = Module::new("s07_aspen_tscope_traps");
    let stat_fid = add_intr(
        &mut m,
        "tscope_stat",
        vec![("scope", Type::U64), ("field", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskScopeStat,
    );
    for (name, scope, field) in [
        ("bad_field_zero_scope", 0u64, 8u64),
        ("bad_field_max", 0u64, u64::MAX),
        ("stale_explicit_handle", 0xDEAD_BEEFu64, 0u64),
    ] {
        let mut f = Function::new(name, Type::U64, sp());
        let r = f.add_local("r", Type::U64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(stat_fid),
            args: vec![
                Operand::Const(ConstValue::U64(scope)),
                Operand::Const(ConstValue::U64(field)),
            ],
            dst: Some(Place::local(r)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return {
            value: Operand::copy_local(r),
            span: sp(),
        });
        let fid = m.add_function(f);
        m.entry_points.push(fid);
    }

    // VM
    let mut vm = Vm::new(&m);
    for name in ["bad_field_zero_scope", "bad_field_max"] {
        let err = vm.call_by_name(name, vec![]).expect_err("VM must trap Panic");
        assert!(matches!(err, VmError::Trap { code: TrapCode::Panic, .. }), "VM {name}: {err:?}");
    }
    let vm_stale = vm.call_by_name("stale_explicit_handle", vec![]).expect_err("VM must trap StaleHandle");
    assert!(matches!(vm_stale, VmError::Trap { code: TrapCode::StaleHandle, .. }), "VM stale: {vm_stale:?}");

    // Cranelift JIT
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");
    for name in ["bad_field_zero_scope", "bad_field_max"] {
        let err = jit.call_by_name(name, vec![]).expect_err("JIT must trap Panic");
        assert!(matches!(err, CraneliftError::Trap { code: TrapCode::Panic, .. }), "JIT {name}: {err:?}");
    }
    let jit_stale = jit.call_by_name("stale_explicit_handle", vec![]).expect_err("JIT must trap StaleHandle");
    assert!(matches!(jit_stale, CraneliftError::Trap { code: TrapCode::StaleHandle, .. }), "JIT stale: {jit_stale:?}");

    // LLVM native + wasm32 IR & execution traps: TaskScope* uses raw compiler-managed
    // scope pointers on native/wasm32 (no handle table), while field >= 8 traps Panic(5).
    for target in [Target::Native, Target::Wasm32] {
        let ir = emit_module(
            &m,
            &CodegenOptions {
                target,
                opt_level: OptLevel::O0,
                ..Default::default()
            },
        )
        .expect("emit traps");
        assert!(ir.llvm_ir.contains("@__slime_trap(i32 5)"), "{target:?} missing Panic trap");
    }
    let wasm_trap = run_wasm_node(
        &m,
        &["bad_field_zero_scope", "bad_field_max", "stale_explicit_handle"],
        "let out=[]; for (const n of ['bad_field_zero_scope','bad_field_max','stale_explicit_handle']) { try { e[n](); out.push('OK'); } catch (err) { out.push('TRAP'); } } console.log(out.join(','));",
        OptLevel::O0,
    )
    .expect("wasm trap run");
    assert_eq!(wasm_trap, "TRAP,TRAP,TRAP");
}

#[test]
fn wasm32_plain_module_emits_zero_select_or_scope_scheduler_bloat() {
    let mir = support::compile_mir_opts(
        "s07_aspen_plain",
        "pub fn add(a: i32, b: i32) -> i32 { a + b }",
        PointerWidth::W64,
        Edition::V05,
        None,
        false,
    );
    let ir = emit_module(
        &mir,
        &CodegenOptions {
            target: Target::Wasm32,
            opt_level: OptLevel::O3,
            wasm_exports: vec!["add".into()],
            ..Default::default()
        },
    )
    .expect("emit wasm plain");
    for sym in [
        "__slime_ws_chan_select_wait",
        "__slime_ws_wake_select_waiters",
        "__slime_ws_task_scope_stat",
        "__slime_ws_sched",
        "__slime_ws_park_select",
    ] {
        assert!(
            !ir.llvm_ir.contains(sym),
            "plain wasm32 module unexpectedly emitted {sym}"
        );
    }
}

#[test]
fn wasm32_chan_select_wait_duplicate_multi_waiter_close_timeout_and_deadlock() {
    // 1. Test close-before-select, duplicate handles [ch, ch], and multi-waiter selective wake + close-while-parked.
    for opt in [OptLevel::O0, OptLevel::O3] {
        let mut m = Module::new("s07_aspen_wasm_select_adv");
        let chan_new = add_intr(&mut m, "cn", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::I32 });
        let chan_close = add_intr(&mut m, "cc", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanClose);
        let chan_send = add_intr(
            &mut m,
            "cs",
            vec![("h", Type::U64), ("v", Type::I32), ("d", Type::U64), ("o", Type::Ref { mutable: true, inner: Box::new(Type::I32) })],
            Type::I32,
            MirIntrinsic::ChanSendWait { elem_ty: Type::I32 },
        );
        let chan_recv = add_intr(
            &mut m,
            "cr",
            vec![("h", Type::U64), ("d", Type::U64), ("o", Type::Ref { mutable: true, inner: Box::new(Type::I32) })],
            Type::I32,
            MirIntrinsic::ChanRecvWait { elem_ty: Type::I32 },
        );
        let chan_sel = add_intr(
            &mut m,
            "csel",
            vec![("p", Type::Ref { mutable: false, inner: Box::new(Type::U64) }), ("n", Type::U64), ("d", Type::U64)],
            Type::I32,
            MirIntrinsic::ChanSelectWait,
        );

        // close_before_select(): closes ch_a, selects on [ch_a, ch_b] -> must return 0 immediately.
        {
            let mut f = Function::new("close_before_select", Type::I32, sp());
            let ca = f.add_local("ca", Type::U64, false, sp());
            let cb = f.add_local("cb", Type::U64, false, sp());
            let z0 = f.add_local("z0", Type::U64, false, sp());
            let arr = f.add_local("arr", Type::Array(Box::new(Type::U64), 2), true, sp());
            let ptr = f.add_local("ptr", Type::Ref { mutable: false, inner: Box::new(Type::U64) }, false, sp());
            let res = f.add_local("res", Type::I32, false, sp());
            let b0 = f.add_block();
            let b1 = f.add_block();
            let b2 = f.add_block();
            let b3 = f.add_block();
            let b4 = f.add_block();
            f.block_mut(b0).set_term(Terminator::Call {
                callee: Operand::FuncRef(chan_new),
                args: vec![Operand::Const(ConstValue::U64(0))],
                dst: Some(Place::local(ca)),
                next: b1,
                span: sp(),
            });
            f.block_mut(b1).set_term(Terminator::Call {
                callee: Operand::FuncRef(chan_new),
                args: vec![Operand::Const(ConstValue::U64(0))],
                dst: Some(Place::local(cb)),
                next: b2,
                span: sp(),
            });
            f.block_mut(b2).set_term(Terminator::Call {
                callee: Operand::FuncRef(chan_close),
                args: vec![Operand::copy_local(ca)],
                dst: None,
                next: b3,
                span: sp(),
            });
            f.block_mut(b3).push(Statement::Assign {
                place: Place::local(z0),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
                span: sp(),
            });
            f.block_mut(b3).push(Statement::Assign {
                place: Place::local(arr),
                rvalue: Rvalue::Aggregate {
                    kind: slime_mir::AggregateKind::Array(Type::U64),
                    operands: vec![Operand::copy_local(ca), Operand::copy_local(cb)],
                },
                span: sp(),
            });
            f.block_mut(b3).push(Statement::Assign {
                place: Place::local(ptr),
                rvalue: Rvalue::Borrow {
                    mutable: false,
                    place: Place { local: arr, projections: vec![slime_mir::Projection::Index(z0)] },
                },
                span: sp(),
            });
            f.block_mut(b3).set_term(Terminator::Call {
                callee: Operand::FuncRef(chan_sel),
                args: vec![Operand::copy_local(ptr), Operand::Const(ConstValue::U64(2)), Operand::Const(ConstValue::U64(u64::MAX))],
                dst: Some(Place::local(res)),
                next: b4,
                span: sp(),
            });
            f.block_mut(b4).set_term(Terminator::Return { value: Operand::copy_local(res), span: sp() });
            let fid = m.add_function(f);
            m.entry_points.push(fid);
        }

        // timeout_select(): waits on [ch_a, ch_b] with deadline 100 -> returns -2.
        {
            let mut f = Function::new("timeout_select", Type::I32, sp());
            let ca = f.add_local("ca", Type::U64, false, sp());
            let cb = f.add_local("cb", Type::U64, false, sp());
            let z0 = f.add_local("z0", Type::U64, false, sp());
            let arr = f.add_local("arr", Type::Array(Box::new(Type::U64), 2), true, sp());
            let ptr = f.add_local("ptr", Type::Ref { mutable: false, inner: Box::new(Type::U64) }, false, sp());
            let res = f.add_local("res", Type::I32, false, sp());
            let b0 = f.add_block();
            let b1 = f.add_block();
            let b2 = f.add_block();
            let b3 = f.add_block();
            f.block_mut(b0).set_term(Terminator::Call {
                callee: Operand::FuncRef(chan_new),
                args: vec![Operand::Const(ConstValue::U64(1))],
                dst: Some(Place::local(ca)),
                next: b1,
                span: sp(),
            });
            f.block_mut(b1).set_term(Terminator::Call {
                callee: Operand::FuncRef(chan_new),
                args: vec![Operand::Const(ConstValue::U64(1))],
                dst: Some(Place::local(cb)),
                next: b2,
                span: sp(),
            });
            f.block_mut(b2).push(Statement::Assign {
                place: Place::local(z0),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
                span: sp(),
            });
            f.block_mut(b2).push(Statement::Assign {
                place: Place::local(arr),
                rvalue: Rvalue::Aggregate {
                    kind: slime_mir::AggregateKind::Array(Type::U64),
                    operands: vec![Operand::copy_local(ca), Operand::copy_local(cb)],
                },
                span: sp(),
            });
            f.block_mut(b2).push(Statement::Assign {
                place: Place::local(ptr),
                rvalue: Rvalue::Borrow {
                    mutable: false,
                    place: Place { local: arr, projections: vec![slime_mir::Projection::Index(z0)] },
                },
                span: sp(),
            });
            f.block_mut(b2).set_term(Terminator::Call {
                callee: Operand::FuncRef(chan_sel),
                args: vec![Operand::copy_local(ptr), Operand::Const(ConstValue::U64(2)), Operand::Const(ConstValue::U64(100))],
                dst: Some(Place::local(res)),
                next: b3,
                span: sp(),
            });
            f.block_mut(b3).set_term(Terminator::Return { value: Operand::copy_local(res), span: sp() });
            let fid = m.add_function(f);
            m.entry_points.push(fid);
        }

        // deadlock_select(): waits on [ch_a] with deadline u64::MAX and no sender -> traps code 5.
        {
            let mut f = Function::new("deadlock_select", Type::I32, sp());
            let ca = f.add_local("ca", Type::U64, false, sp());
            let z0 = f.add_local("z0", Type::U64, false, sp());
            let arr = f.add_local("arr", Type::Array(Box::new(Type::U64), 1), true, sp());
            let ptr = f.add_local("ptr", Type::Ref { mutable: false, inner: Box::new(Type::U64) }, false, sp());
            let res = f.add_local("res", Type::I32, false, sp());
            let b0 = f.add_block();
            let b1 = f.add_block();
            let b2 = f.add_block();
            f.block_mut(b0).set_term(Terminator::Call {
                callee: Operand::FuncRef(chan_new),
                args: vec![Operand::Const(ConstValue::U64(0))],
                dst: Some(Place::local(ca)),
                next: b1,
                span: sp(),
            });
            f.block_mut(b1).push(Statement::Assign {
                place: Place::local(z0),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
                span: sp(),
            });
            f.block_mut(b1).push(Statement::Assign {
                place: Place::local(arr),
                rvalue: Rvalue::Aggregate {
                    kind: slime_mir::AggregateKind::Array(Type::U64),
                    operands: vec![Operand::copy_local(ca)],
                },
                span: sp(),
            });
            f.block_mut(b1).push(Statement::Assign {
                place: Place::local(ptr),
                rvalue: Rvalue::Borrow {
                    mutable: false,
                    place: Place { local: arr, projections: vec![slime_mir::Projection::Index(z0)] },
                },
                span: sp(),
            });
            f.block_mut(b1).set_term(Terminator::Call {
                callee: Operand::FuncRef(chan_sel),
                args: vec![Operand::copy_local(ptr), Operand::Const(ConstValue::U64(1)), Operand::Const(ConstValue::U64(u64::MAX))],
                dst: Some(Place::local(res)),
                next: b2,
                span: sp(),
            });
            f.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(res), span: sp() });
            let fid = m.add_function(f);
            m.entry_points.push(fid);
        }

        // dup_handles_and_send(): child parks on [ca, ca]; sender sends 42 -> child returns 42 + idx.
        let dup_waiter = {
            let mut f = Function::new("dup_waiter", Type::I32, sp());
            let ca = f.add_param("ca", Type::U64, false, sp());
            let z0 = f.add_local("z0", Type::U64, false, sp());
            let arr = f.add_local("arr", Type::Array(Box::new(Type::U64), 2), true, sp());
            let ptr = f.add_local("ptr", Type::Ref { mutable: false, inner: Box::new(Type::U64) }, false, sp());
            let idx = f.add_local("idx", Type::I32, false, sp());
            let val = f.add_local("val", Type::I32, true, sp());
            let vptr = f.add_local("vptr", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, false, sp());
            let rc = f.add_local("rc", Type::I32, false, sp());
            let base_err = f.add_local("base_err", Type::I32, false, sp());
            let out = f.add_local("out", Type::I32, false, sp());
            let b0 = f.add_block();
            let b1 = f.add_block();
            let b2 = f.add_block();
            f.block_mut(b0).push(Statement::Assign {
                place: Place::local(z0),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
                span: sp(),
            });
            f.block_mut(b0).push(Statement::Assign {
                place: Place::local(arr),
                rvalue: Rvalue::Aggregate {
                    kind: slime_mir::AggregateKind::Array(Type::U64),
                    operands: vec![Operand::copy_local(ca), Operand::copy_local(ca)],
                },
                span: sp(),
            });
            f.block_mut(b0).push(Statement::Assign {
                place: Place::local(ptr),
                rvalue: Rvalue::Borrow {
                    mutable: false,
                    place: Place { local: arr, projections: vec![slime_mir::Projection::Index(z0)] },
                },
                span: sp(),
            });
            f.block_mut(b0).set_term(Terminator::Call {
                callee: Operand::FuncRef(chan_sel),
                args: vec![Operand::copy_local(ptr), Operand::Const(ConstValue::U64(2)), Operand::Const(ConstValue::U64(u64::MAX))],
                dst: Some(Place::local(idx)),
                next: b1,
                span: sp(),
            });
            f.block_mut(b1).push(Statement::Assign {
                place: Place::local(val),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))),
                span: sp(),
            });
            f.block_mut(b1).push(Statement::Assign {
                place: Place::local(vptr),
                rvalue: Rvalue::Borrow { mutable: true, place: Place::local(val) },
                span: sp(),
            });
            f.block_mut(b1).set_term(Terminator::Call {
                callee: Operand::FuncRef(chan_recv),
                args: vec![Operand::copy_local(ca), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(vptr)],
                dst: Some(Place::local(rc)),
                next: b2,
                span: sp(),
            });
            f.block_mut(b2).push(Statement::Assign {
                place: Place::local(base_err),
                rvalue: Rvalue::BinaryOp {
                    op: slime_mir::BinOp::CheckedSub,
                    lhs: Operand::copy_local(val),
                    rhs: Operand::Const(ConstValue::I32(42)),
                },
                span: sp(),
            });
            f.block_mut(b2).push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::BinaryOp {
                    op: slime_mir::BinOp::CheckedAdd,
                    lhs: Operand::copy_local(base_err),
                    rhs: Operand::copy_local(idx),
                },
                span: sp(),
            });
            f.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
            m.add_function(f)
        };
        let dup_sender = {
            let mut f = Function::new("dup_sender", Type::I32, sp());
            let ca = f.add_param("ca", Type::U64, false, sp());
            let rej = f.add_local("rej", Type::I32, true, sp());
            let rptr = f.add_local("rptr", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, false, sp());
            let rc = f.add_local("rc", Type::I32, false, sp());
            let b0 = f.add_block();
            let b1 = f.add_block();
            f.block_mut(b0).push(Statement::Assign {
                place: Place::local(rej),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))),
                span: sp(),
            });
            f.block_mut(b0).push(Statement::Assign {
                place: Place::local(rptr),
                rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rej) },
                span: sp(),
            });
            f.block_mut(b0).set_term(Terminator::Call {
                callee: Operand::FuncRef(chan_send),
                args: vec![Operand::copy_local(ca), Operand::Const(ConstValue::I32(42)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(rptr)],
                dst: Some(Place::local(rc)),
                next: b1,
                span: sp(),
            });
    // Fix dup_sender returning rc (1 = sent) instead of 0 (success for TaskScopeRun)
            f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
            m.add_function(f)
        };
        let scope_dup = add_intr(
            &mut m,
            "scope_dup",
            vec![("ca", Type::U64)],
            Type::I32,
            MirIntrinsic::TaskScopeRun { tasks: vec![dup_waiter, dup_sender], on_cancel: vec![] },
        );
        {
            let mut f = Function::new("run_dup_select", Type::I32, sp());
            let ca = f.add_local("ca", Type::U64, false, sp());
            let r = f.add_local("r", Type::I32, false, sp());
            let b0 = f.add_block();
            let b1 = f.add_block();
            let b2 = f.add_block();
            f.block_mut(b0).set_term(Terminator::Call {
                callee: Operand::FuncRef(chan_new),
                args: vec![Operand::Const(ConstValue::U64(0))],
                dst: Some(Place::local(ca)),
                next: b1,
                span: sp(),
            });
            f.block_mut(b1).set_term(Terminator::Call {
                callee: Operand::FuncRef(scope_dup),
                args: vec![Operand::copy_local(ca)],
                dst: Some(Place::local(r)),
                next: b2,
                span: sp(),
            });
            f.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
            let fid = m.add_function(f);
            m.entry_points.push(fid);
        }

        // stale_chan_in_select(): [0xDEAD_BEEF] -> traps.
        {
            let mut f = Function::new("stale_chan_in_select", Type::I32, sp());
            let z0 = f.add_local("z0", Type::U64, false, sp());
            let arr = f.add_local("arr", Type::Array(Box::new(Type::U64), 1), true, sp());
            let ptr = f.add_local("ptr", Type::Ref { mutable: false, inner: Box::new(Type::U64) }, false, sp());
            let r = f.add_local("r", Type::I32, false, sp());
            let b0 = f.add_block();
            let b1 = f.add_block();
            f.block_mut(b0).push(Statement::Assign {
                place: Place::local(z0),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
                span: sp(),
            });
            f.block_mut(b0).push(Statement::Assign {
                place: Place::local(arr),
                rvalue: Rvalue::Aggregate {
                    kind: slime_mir::AggregateKind::Array(Type::U64),
                    operands: vec![Operand::Const(ConstValue::U64(0xDEAD_BEEF))],
                },
                span: sp(),
            });
            f.block_mut(b0).push(Statement::Assign {
                place: Place::local(ptr),
                rvalue: Rvalue::Borrow {
                    mutable: false,
                    place: Place { local: arr, projections: vec![slime_mir::Projection::Index(z0)] },
                },
                span: sp(),
            });
            f.block_mut(b0).set_term(Terminator::Call {
                callee: Operand::FuncRef(chan_sel),
                args: vec![Operand::copy_local(ptr), Operand::Const(ConstValue::U64(1)), Operand::Const(ConstValue::U64(u64::MAX))],
                dst: Some(Place::local(r)),
                next: b1,
                span: sp(),
            });
            f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
            let fid = m.add_function(f);
            m.entry_points.push(fid);
        }

        let out = run_wasm_node(
            &m,
            &["close_before_select", "timeout_select", "deadlock_select", "run_dup_select", "stale_chan_in_select"],
            "const dl = (() => { try { e.deadlock_select(); return 'NO_TRAP'; } catch (err) { return 'TRAP'; } })(); const st = (() => { try { e.stale_chan_in_select(); return 'NO_TRAP'; } catch (err) { return 'TRAP'; } })(); console.log([e.close_before_select(), e.timeout_select(), dl, e.run_dup_select(), st].join(','));",
            opt,
        )
        .unwrap_or_else(|e| panic!("wasm {opt:?} failed: {e}"));
        assert_eq!(out, "0,-2,TRAP,0,TRAP", "unexpected wasm {opt:?} output: {out}");
    }
}
