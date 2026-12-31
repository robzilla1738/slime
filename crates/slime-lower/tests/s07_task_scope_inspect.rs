//! S07 parity and negative tests for source-level `TaskScope` inspection:
//! `active()`, `parked()`, `completed()`, `cancelled()`, `is_cancelled()`,
//! `is_timed_out()`, `limit()`, and `deadline_ns()` across VM, Cranelift JIT,
//! LLVM native, and freestanding Wasm32.

#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

use std::fs;
use std::process::Command;

use slime_check::{Edition, PointerWidth};
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    ConstValue, FuncId, Function, MirIntrinsic, Module, Operand, Place, Span, Terminator, TrapCode,
    Type,
};
use slime_vm::{CapabilityProvider, Value, Vm, VmError};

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

#[test]
fn task_scope_outside_scope_returns_zeros_all_4_backends() {
    let src = r#"
pub fn outside_scope() -> i32 {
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
"#;
    support::run_4_backends_i32("s07_tscope_out", src, &[("outside_scope", 255)], true);
}

#[test]
fn task_scope_live_counts_limit_deadline_and_cancel_across_4_backends() {
    let src = r#"
pub fn inspect_tasks_basic() -> i32 {
    let gate: Chan<u64> = Chan.bounded(1usize)
    let saw_active = AtomicU64.new(0u64)
    let saw_parked = AtomicU64.new(0u64)
    let saw_completed = AtomicU64.new(0u64)
    let saw_flags = AtomicU64.new(0u64)
    tasks {
        spawn {
            let _ = gate.recv_wait(18446744073709551615u64)
        }
        spawn {
            let mut spins = 0u64
            while TaskScope.parked() == 0usize && spins < 1000000u64 {
                spins = spins + 1u64
            }
            if TaskScope.active() == 3usize { saw_active.store(1u64) }
            if TaskScope.parked() >= 1usize { saw_parked.store(1u64) }
            if !TaskScope.is_cancelled() && !TaskScope.is_timed_out() && TaskScope.limit() == 0usize && TaskScope.deadline_ns() == 0u64 {
                saw_flags.store(1u64)
            }
            let _ = gate.send(1u64)
        }
        spawn {
            let mut spins = 0u64
            while TaskScope.completed() == 0usize && spins < 1000000u64 {
                spins = spins + 1u64
            }
            if TaskScope.completed() >= 1usize { saw_completed.store(1u64) }
        }
    }
    let mut score = 0i32
    if saw_active.load() == 1u64 { score = score + 1 }
    if saw_parked.load() == 1u64 { score = score + 2 }
    if saw_completed.load() == 1u64 { score = score + 4 }
    if saw_flags.load() == 1u64 { score = score + 8 }
    if TaskScope.active() == 0usize { score = score + 16 }
    score
}

pub fn inspect_bounded_deadline_and_race_cancel() -> i32 {
    let mut score = 0i32
    let lim_ok = AtomicU64.new(0u64)
    let dl_ok = AtomicU64.new(0u64)
    tasks(max: 2usize, deadline: 9000000000000000000u64) {
        if TaskScope.limit() == 2usize {
            lim_ok.store(1u64)
        }
        if TaskScope.deadline_ns() == 9000000000000000000u64 {
            dl_ok.store(1u64)
        }
        spawn {
            if TaskScope.limit() == 2usize && TaskScope.deadline_ns() == 9000000000000000000u64 && !TaskScope.is_timed_out() {
                lim_ok.fetch_add(1u64)
            }
        }
    }
    if lim_ok.load() == 2u64 { score = score + 1 }
    if dl_ok.load() == 1u64 { score = score + 2 }

    let ch: Chan<u64> = Chan.bounded(1usize)
    let saw_cancel = AtomicU64.new(0u64)
    let _winner = race {
        spawn {
            match ch.recv_wait(18446744073709551615u64) {
                RecvWaitResult.Cancelled => {
                    if TaskScope.is_cancelled() {
                        saw_cancel.store(1u64)
                    }
                    0i32
                },
                _ => 0i32,
            }
        }
        spawn {
            while TaskScope.parked() == 0usize {}
            1i32
        }
    }
    if saw_cancel.load() == 1u64 { score = score + 4 }
    score
}
"#;
    let mir64 = support::compile_mir_opts("s07_tscope64", src, PointerWidth::W64, Edition::V05, None, false);

    // 1. VM
    let mut vm = Vm::new(&mir64);
    let mut vclk = VirtualClock { now: 0 };
    assert_eq!(support::as_i32(vm.call_by_name_with_caps("inspect_tasks_basic", vec![], &mut vclk, None).expect("vm basic")), 31);
    assert_eq!(support::as_i32(vm.call_by_name_with_caps("inspect_bounded_deadline_and_race_cancel", vec![], &mut vclk, None).expect("vm bounded")), 7);

    // 2. Cranelift JIT
    let mut jit = LiveSession::new(mir64.clone(), JitOptions::default()).expect("jit");
    assert_eq!(support::as_i32(jit.call_by_name("inspect_tasks_basic", vec![]).expect("jit basic")), 31);
    assert_eq!(support::as_i32(jit.call_by_name("inspect_bounded_deadline_and_race_cancel", vec![]).expect("jit bounded")), 7);

    // 3. Native LLVM (-O3 to confirm reads are not hoisted across loops)
    let n_opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let n_ir = emit_module(&mir64, &n_opts).expect("emit native");
    let harness = r#"#include <stdint.h>
#include <stdio.h>
extern int32_t inspect_tasks_basic(void);
extern int32_t inspect_bounded_deadline_and_race_cancel(void);
int main(void) {
    int32_t a = inspect_tasks_basic();
    int32_t b = inspect_bounded_deadline_and_race_cancel();
    printf("%d,%d\n", a, b);
    return (a == 31 && b == 7) ? 0 : 1;
}
"#;
    let out_bin = std::env::temp_dir().join(format!("s07_tscope_nat_{}", std::process::id()));
    let bin = compile_native(&n_ir.llvm_ir, &out_bin, &n_opts, Some(harness)).expect("compile native");
    let run = Command::new(&bin.path).output().expect("run native");
    let _ = fs::remove_file(&bin.path);
    assert!(
        run.status.success(),
        "native failed: {:?} out={} err={}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );

    // 4. Freestanding Wasm32 (single-threaded cooperative scheduler).
    let w_src = r#"
pub fn inspect_wasm_scope() -> i32 {
    let gate: Chan<u64> = Chan.bounded(1usize)
    let saw_active = AtomicU64.new(0u64)
    let saw_parked = AtomicU64.new(0u64)
    let saw_completed = AtomicU64.new(0u64)
    tasks {
        spawn {
            let _ = gate.recv_wait(18446744073709551615u64)
        }
        spawn {
            if TaskScope.active() == 3usize { saw_active.store(1u64) }
            if TaskScope.parked() == 1usize { saw_parked.store(1u64) }
            let _ = gate.send(1u64)
        }
        spawn {
            if TaskScope.completed() >= 1usize { saw_completed.store(1u64) }
        }
    }
    let mut score = 0i32
    if saw_active.load() == 1u64 { score = score + 1 }
    if saw_parked.load() == 1u64 { score = score + 2 }
    if saw_completed.load() == 1u64 { score = score + 4 }
    let lim_ok = AtomicU64.new(0u64)
    tasks(max: 2usize, deadline: 9000000000000000000u64) {
        if TaskScope.limit() == 2usize && TaskScope.deadline_ns() == 9000000000000000000u64 {
            lim_ok.store(1u64)
        }
    }
    if lim_ok.load() == 1u64 { score = score + 8 }
    let ch: Chan<u64> = Chan.bounded(1usize)
    let saw_cancel = AtomicU64.new(0u64)
    let _winner = race {
        spawn {
            match ch.recv_wait(18446744073709551615u64) {
                RecvWaitResult.Cancelled => {
                    if TaskScope.is_cancelled() {
                        saw_cancel.store(1u64)
                    }
                    0i32
                },
                _ => 0i32,
            }
        }
        spawn {
            while TaskScope.parked() == 0usize {}
            1i32
        }
    }
    if saw_cancel.load() == 1u64 { score = score + 16 }
    score
}
"#;
    let mir32 = support::compile_mir_opts("s07_tscope32", w_src, PointerWidth::W32, Edition::V05, None, false);
    let w_opts = CodegenOptions { target: Target::Wasm32, opt_level: OptLevel::O3, trap_mode: TrapMode::TrapCode, ..Default::default() };
    let w_ir = emit_module(&mir32, &w_opts).expect("emit wasm");
    let w_dir = std::env::temp_dir().join(format!("s07_tscope_wasm_{}", std::process::id()));
    let _ = fs::remove_dir_all(&w_dir);
    fs::create_dir_all(&w_dir).expect("mkdir wasm");
    let wasm = compile_wasm(&w_ir.llvm_ir, &w_dir.join("mod.wasm"), &w_opts).expect("compile wasm");
    let js = format!(
        "const fs=require('fs');const buf=fs.readFileSync({:?});WebAssembly.instantiate(buf,{{}}).then(({{instance}})=>{{const got=instance.exports.inspect_wasm_scope();if(got!==31){{console.error('got',got);process.exit(1);}}}});",
        wasm.path.to_string_lossy()
    );
    let node = Command::new("node").args(["-e", &js]).output().expect("run node");
    let _ = fs::remove_dir_all(&w_dir);
    assert!(node.status.success(), "wasm32 failed: {:?} {}", node.status, String::from_utf8_lossy(&node.stderr));
}

#[test]
fn task_scope_stat_invalid_field_and_stale_handle_trap_all_4_backends() {
    let mut m = Module::new("s07_tscope_stat_traps");
    let stat_fid = add_intr(
        &mut m,
        "scope_stat",
        vec![("s", Type::U64), ("f", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskScopeStat,
    );
    let new_fid = add_intr(&mut m, "scope_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let join_fid = add_intr(&mut m, "scope_join", vec![("s", Type::U64)], Type::I32, MirIntrinsic::TaskScopeJoin);

    // bad_field: current scope sentinel 0, field 8 -> Panic (5).
    {
        let mut f = Function::new("bad_field", Type::U64, sp());
        let r = f.add_local("r", Type::U64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(stat_fid),
            args: vec![Operand::Const(ConstValue::U64(0)), Operand::Const(ConstValue::U64(8))],
            dst: Some(Place::local(r)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
        let id = m.add_function(f);
        m.entry_points.push(id);
    }

    // outside_zero: current scope sentinel 0, field 0 -> 0 (no trap).
    {
        let mut f = Function::new("outside_zero", Type::U64, sp());
        let r = f.add_local("r", Type::U64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(stat_fid),
            args: vec![Operand::Const(ConstValue::U64(0)), Operand::Const(ConstValue::U64(0))],
            dst: Some(Place::local(r)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
        let id = m.add_function(f);
        m.entry_points.push(id);
    }

    // after_join: VM & Cranelift trap StaleHandle (4).
    let mut m_vm_jit = m.clone();
    {
        let mut f = Function::new("after_join", Type::U64, sp());
        let s = f.add_local("s", Type::U64, false, sp());
        let st = f.add_local("st", Type::I32, false, sp());
        let r = f.add_local("r", Type::U64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        let b3 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(new_fid),
            args: vec![],
            dst: Some(Place::local(s)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Call {
            callee: Operand::FuncRef(join_fid),
            args: vec![Operand::copy_local(s)],
            dst: Some(Place::local(st)),
            next: b2,
            span: sp(),
        });
        f.block_mut(b2).set_term(Terminator::Call {
            callee: Operand::FuncRef(stat_fid),
            args: vec![Operand::copy_local(s), Operand::Const(ConstValue::U64(0))],
            dst: Some(Place::local(r)),
            next: b3,
            span: sp(),
        });
        f.block_mut(b3).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
        let id = m_vm_jit.add_function(f);
        m_vm_jit.entry_points.push(id);
    }

    let mut vm = Vm::new(&m_vm_jit);
    assert_eq!(vm.call_by_name("outside_zero", vec![]).expect("vm zero"), Value::U64(0));
    assert!(matches!(vm.call_by_name("bad_field", vec![]), Err(VmError::Trap { code: TrapCode::Panic, .. })));
    assert!(matches!(vm.call_by_name("after_join", vec![]), Err(VmError::Trap { code: TrapCode::StaleHandle, .. })));

    let mut jit = LiveSession::new(m_vm_jit, JitOptions::default()).expect("jit");
    assert_eq!(jit.call_by_name("outside_zero", vec![]).expect("jit zero"), Value::U64(0));
    assert!(matches!(jit.call_by_name("bad_field", vec![]), Err(CraneliftError::Trap { code: TrapCode::Panic, .. })));
    let got = jit.call_by_name("after_join", vec![]);
    assert!(matches!(got, Err(CraneliftError::Trap { code: TrapCode::StaleHandle, .. })), "jit after_join got: {got:?}");

    for target in [Target::Native, Target::Wasm32] {
        let ir = emit_module(&m, &CodegenOptions { target, opt_level: OptLevel::O0, ..Default::default() })
            .expect("emit trap ir");
        assert!(ir.llvm_ir.contains("@__slime_trap(i32 5)"), "{target:?} missing Panic trap");
    }
}

#[test]
fn task_scope_rejects_bad_method_and_args() {
    for (src, code) in [
        ("pub fn f() -> usize { TaskScope.unknown() }", "E0422"),
        ("pub fn f() -> usize { TaskScope.active(1usize) }", "E0422"),
        ("pub fn f() -> usize { TaskScope.limit.<i32>() }", "E0422"),
    ] {
        let codes = support::diag_codes(&support::check_diags(src, Edition::V05, None, false));
        assert!(codes.iter().any(|c| c == code), "expected {code} for `{src}`, got {codes:?}");
    }
}
