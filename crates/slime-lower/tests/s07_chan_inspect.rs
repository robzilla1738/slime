//! S07 PR-1 parity tests for source-level `Chan.{len, cap, is_closed, send_waiters, recv_waiters}`
//! across VM, Cranelift JIT, LLVM native, and freestanding Wasm32.

#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

use slime_check::{Edition, PointerWidth};
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_mir::{
    ConstValue, FuncId, Function, MirIntrinsic, Module, Operand, Place, Span, Terminator, TrapCode,
    Type,
};
use slime_vm::{Vm, VmError};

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
fn chan_inspect_stats_match_across_all_4_backends() {
    let src = r#"
pub fn check_bounded() -> i32 {
    let ch: Chan<i32> = Chan.bounded(3usize)
    let mut score = 0i32
    if ch.len() == 0usize { score = score + 1 }
    if ch.cap() == 3usize { score = score + 2 }
    if !ch.is_closed() { score = score + 4 }
    if ch.send_waiters() == 0usize { score = score + 8 }
    if ch.recv_waiters() == 0usize { score = score + 16 }
    let _ = ch.send(10)
    let _ = ch.send(20)
    if ch.len() == 2usize { score = score + 32 }
    let _ = ch.recv()
    if ch.len() == 1usize { score = score + 64 }
    ch.close()
    if ch.is_closed() { score = score + 128 }
    if ch.len() == 1usize { score = score + 256 }
    let _ = ch.recv()
    if ch.len() == 0usize { score = score + 512 }
    if ch.is_closed() { score = score + 1024 }
    score
}

pub fn check_rendezvous() -> i32 {
    let ch: Chan<i32> = Chan.rendezvous()
    let mut score = 0i32
    if ch.cap() == 0usize { score = score + 1 }
    if ch.len() == 0usize { score = score + 2 }
    if !ch.is_closed() { score = score + 4 }
    ch.close()
    if ch.is_closed() { score = score + 8 }
    score
}
"#;
    support::run_4_backends_i32(
        "s07_chan_inspect",
        src,
        &[("check_bounded", 2047), ("check_rendezvous", 15)],
        true,
    );
}

#[test]
fn chan_inspect_reports_live_send_and_recv_waiters() {
    let src = r#"
pub fn check_waiters() -> i32 {
    let rch: Chan<u64> = Chan.bounded(1usize)
    let r_seen = AtomicU64.new(0u64)
    tasks {
        spawn {
            match rch.recv_wait(18446744073709551615u64) {
                RecvWaitResult.Item(v) => { assert v == 7u64 },
                _ => { assert false }
            }
        }
        spawn {
            while rch.recv_waiters() == 0usize {}
            if rch.recv_waiters() == 1usize {
                r_seen.store(1u64)
            }
            match rch.send_wait(7u64, 18446744073709551615u64) {
                SendWaitResult.Ok => (),
                _ => { assert false }
            }
        }
    }

    let sch: Chan<u64> = Chan.bounded(1usize)
    let _ = sch.send(1u64)
    let s_seen = AtomicU64.new(0u64)
    tasks {
        spawn {
            match sch.send_wait(2u64, 18446744073709551615u64) {
                SendWaitResult.Ok => (),
                _ => { assert false }
            }
        }
        spawn {
            while sch.send_waiters() == 0usize {}
            if sch.send_waiters() == 1usize {
                s_seen.store(1u64)
            }
            match sch.recv_wait(18446744073709551615u64) {
                RecvWaitResult.Item(v) => { assert v == 1u64 },
                _ => { assert false }
            }
            match sch.recv_wait(18446744073709551615u64) {
                RecvWaitResult.Item(v) => { assert v == 2u64 },
                _ => { assert false }
            }
        }
    }

    let mut out = 0i32
    if r_seen.load() == 1u64 { out = out + 1 }
    if s_seen.load() == 1u64 { out = out + 2 }
    if rch.recv_waiters() == 0usize { out = out + 4 }
    if sch.send_waiters() == 0usize { out = out + 8 }
    out
}
"#;
    let mir = support::compile_mir_opts(
        "s07_chan_waiters",
        src,
        PointerWidth::W64,
        Edition::V05,
        None,
        false,
    );
    let mut vm = Vm::new(&mir);
    assert_eq!(
        support::as_i32(vm.call_by_name("check_waiters", vec![]).expect("vm waiters")),
        15
    );
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit waiters");
    assert_eq!(
        support::as_i32(jit.call_by_name("check_waiters", vec![]).expect("jit call")),
        15
    );

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        ..Default::default()
    };
    let ir = emit_module(&mir, &opts).expect("emit native waiters");
    let harness = "#include <stdint.h>\nextern int32_t check_waiters(void);\nint main(void) { return check_waiters() == 15 ? 0 : 1; }\n";
    let out_bin = std::env::temp_dir().join(format!("s07_chan_waiters_{}", std::process::id()));
    let bin = compile_native(&ir.llvm_ir, &out_bin, &opts, Some(harness)).expect("compile native");
    let run = std::process::Command::new(&bin.path).output().expect("run native");
    let _ = std::fs::remove_file(&bin.path);
    assert!(
        run.status.success(),
        "native waiters failed: {:?} {}",
        run.status,
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn chan_stat_invalid_field_and_stale_handle_trap_across_backends() {
    let mut m = Module::new("s07_chan_stat_traps");
    let stat_fid = add_intr(
        &mut m,
        "chan_stat",
        vec![("h", Type::U64), ("f", Type::U64)],
        Type::U64,
        MirIntrinsic::ChanStat,
    );
    let new_fid = add_intr(
        &mut m,
        "chan_new",
        vec![("cap", Type::U64)],
        Type::U64,
        MirIntrinsic::ChanNew { elem_ty: Type::I32 },
    );

    // bad_field(): allocates chan, calls ChanStat(h, 5) -> must trap Panic (5).
    {
        let mut f = Function::new("bad_field", Type::U64, sp());
        let h = f.add_local("h", Type::U64, false, sp());
        let r = f.add_local("r", Type::U64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(new_fid),
            args: vec![Operand::Const(ConstValue::U64(2))],
            dst: Some(Place::local(h)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Call {
            callee: Operand::FuncRef(stat_fid),
            args: vec![Operand::copy_local(h), Operand::Const(ConstValue::U64(5))],
            dst: Some(Place::local(r)),
            next: b2,
            span: sp(),
        });
        f.block_mut(b2).set_term(Terminator::Return {
            value: Operand::copy_local(r),
            span: sp(),
        });
        let bad_id = m.add_function(f);
        m.entry_points.push(bad_id);
    }

    // stale_handle(): calls ChanStat(0, 0) -> must trap StaleHandle (4).
    {
        let mut f = Function::new("stale_handle", Type::U64, sp());
        let r = f.add_local("r", Type::U64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(stat_fid),
            args: vec![
                Operand::Const(ConstValue::U64(0)),
                Operand::Const(ConstValue::U64(0)),
            ],
            dst: Some(Place::local(r)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return {
            value: Operand::copy_local(r),
            span: sp(),
        });
        let stale_id = m.add_function(f);
        m.entry_points.push(stale_id);
    }

    let mut vm = Vm::new(&m);
    let vm_bad = vm.call_by_name("bad_field", vec![]).expect_err("VM must trap on field >= 5");
    assert!(matches!(vm_bad, VmError::Trap { code: TrapCode::Panic, .. }), "VM bad_field: {vm_bad:?}");
    let vm_stale = vm.call_by_name("stale_handle", vec![]).expect_err("VM must trap on stale handle");
    assert!(matches!(vm_stale, VmError::Trap { code: TrapCode::StaleHandle, .. }), "VM stale_handle: {vm_stale:?}");

    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit traps");
    let jit_bad = jit.call_by_name("bad_field", vec![]).expect_err("JIT must trap on field >= 5");
    assert!(matches!(jit_bad, CraneliftError::Trap { code: TrapCode::Panic, .. }), "JIT bad_field: {jit_bad:?}");
    let jit_stale = jit.call_by_name("stale_handle", vec![]).expect_err("JIT must trap on stale handle");
    assert!(matches!(jit_stale, CraneliftError::Trap { code: TrapCode::StaleHandle, .. }), "JIT stale_handle: {jit_stale:?}");

    for target in [Target::Native, Target::Wasm32] {
        let ir = emit_module(
            &m,
            &CodegenOptions {
                target,
                opt_level: OptLevel::O0,
                ..Default::default()
            },
        )
        .expect("emit trap module");
        assert!(ir.llvm_ir.contains("@__slime_trap(i32 4)"), "{target:?} missing StaleHandle trap");
        assert!(ir.llvm_ir.contains("@__slime_trap(i32 5)"), "{target:?} missing Panic trap");
    }
}
