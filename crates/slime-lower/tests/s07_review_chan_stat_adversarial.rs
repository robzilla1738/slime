//! Independent adversarial review tests for `MirIntrinsic::ChanStat` and
//! `Chan.{len, cap, is_closed, send_waiters, recv_waiters}` across all 4 backends.

#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

use std::fs;
use std::process::Command;

use slime_check::{Edition, PointerWidth};
use slime_cranelift::{CraneliftError, JitOptions, LiveSession, VerifyMode};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target, TrapMode};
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
fn chan_stat_edge_cases_parity_all_4_backends() {
    let src = r#"
pub fn check_bounded_zero_and_full() -> i32 {
    let mut score = 0i32
    let z: Chan<i64> = Chan.bounded(0usize)
    let zcap: usize = z.cap()
    if zcap == 1usize { score = score + 1 }
    if z.len() == 0usize { score = score + 2 }
    if !z.is_closed() { score = score + 4 }
    let ok1: bool = z.send(11i64)
    let ok2: bool = z.send(22i64)
    if ok1 && !ok2 && z.len() == 1usize { score = score + 8 }
    let _ = z.recv()
    if z.len() == 0usize { score = score + 16 }
    z.close()
    let cl: bool = z.is_closed()
    if cl && z.len() == 0usize && z.send_waiters() == 0usize && z.recv_waiters() == 0usize {
        score = score + 32
    }
    // Double close remains idempotent.
    z.close()
    if z.is_closed() { score = score + 64 }
    score
}

pub fn check_close_while_nonempty_and_rendezvous() -> i32 {
    let mut score = 0i32
    let b: Chan<i32> = Chan.bounded(4usize)
    let _ = b.send(1)
    let _ = b.send(2)
    let _ = b.send(3)
    b.close()
    if b.is_closed() && b.len() == 3usize && b.cap() == 4usize { score = score + 1 }
    let _ = b.recv()
    if b.is_closed() && b.len() == 2usize { score = score + 2 }
    let _ = b.recv()
    let _ = b.recv()
    if b.is_closed() && b.len() == 0usize { score = score + 4 }
    let r: Chan<i32> = Chan.rendezvous()
    if r.cap() == 0usize && r.len() == 0usize && !r.is_closed() && r.send_waiters() == 0usize && r.recv_waiters() == 0usize {
        score = score + 8
    }
    r.close()
    if r.is_closed() && r.cap() == 0usize && r.len() == 0usize { score = score + 16 }
    score
}
"#;
    support::run_4_backends_i32(
        "s07_rev_chan_edges",
        src,
        &[
            ("check_bounded_zero_and_full", 127),
            ("check_close_while_nonempty_and_rendezvous", 31),
        ],
        true,
    );
}

#[test]
fn chan_stat_waiters_rendezvous_multi_and_native_o3_no_hoist() {
    let src = r#"
pub fn check_multi_and_rdv_waiters() -> i32 {
    let mut score = 0i32

    // 1. Bounded channel with 2 concurrent waiting receivers.
    let rch: Chan<u64> = Chan.bounded(2usize)
    let r2_seen = AtomicU64.new(0u64)
    tasks {
        spawn {
            match rch.recv_wait(18446744073709551615u64) {
                RecvWaitResult.Item(v) => { assert v == 10u64 || v == 20u64 },
                _ => { assert false }
            }
        }
        spawn {
            match rch.recv_wait(18446744073709551615u64) {
                RecvWaitResult.Item(v) => { assert v == 10u64 || v == 20u64 },
                _ => { assert false }
            }
        }
        spawn {
            while rch.recv_waiters() < 2usize {}
            if rch.recv_waiters() == 2usize && rch.len() == 0usize && rch.cap() == 2usize {
                r2_seen.store(1u64)
            }
            let _ = rch.send_wait(10u64, 18446744073709551615u64)
            let _ = rch.send_wait(20u64, 18446744073709551615u64)
        }
    }
    if r2_seen.load() == 1u64 && rch.recv_waiters() == 0usize { score = score + 1 }

    // 2. Bounded full channel with 2 concurrent waiting senders.
    let sch: Chan<u64> = Chan.bounded(1usize)
    let _ = sch.send(1u64)
    let s2_seen = AtomicU64.new(0u64)
    tasks {
        spawn {
            match sch.send_wait(2u64, 18446744073709551615u64) {
                SendWaitResult.Ok => (),
                _ => { assert false }
            }
        }
        spawn {
            match sch.send_wait(3u64, 18446744073709551615u64) {
                SendWaitResult.Ok => (),
                _ => { assert false }
            }
        }
        spawn {
            while sch.send_waiters() < 2usize {}
            if sch.send_waiters() == 2usize && sch.len() == 1usize {
                s2_seen.store(1u64)
            }
            let _ = sch.recv_wait(18446744073709551615u64)
            let _ = sch.recv_wait(18446744073709551615u64)
            let _ = sch.recv_wait(18446744073709551615u64)
        }
    }
    if s2_seen.load() == 1u64 && sch.send_waiters() == 0usize { score = score + 2 }

    // 3. Rendezvous channel: waiting sender (len == 0, cap == 0, send_waiters == 1).
    let rdv_s: Chan<u64> = Chan.rendezvous()
    let rdv_s_seen = AtomicU64.new(0u64)
    tasks {
        spawn {
            match rdv_s.send_wait(77u64, 18446744073709551615u64) {
                SendWaitResult.Ok => (),
                _ => { assert false }
            }
        }
        spawn {
            while rdv_s.send_waiters() == 0usize {}
            if rdv_s.send_waiters() == 1usize && rdv_s.len() == 0usize && rdv_s.cap() == 0usize {
                rdv_s_seen.store(1u64)
            }
            match rdv_s.recv_wait(18446744073709551615u64) {
                RecvWaitResult.Item(v) => { assert v == 77u64 },
                _ => { assert false }
            }
        }
    }
    if rdv_s_seen.load() == 1u64 && rdv_s.send_waiters() == 0usize { score = score + 4 }

    // 4. Rendezvous channel: waiting receiver woken by close (recv_waiters -> 0, is_closed -> true).
    let rdv_r: Chan<u64> = Chan.rendezvous()
    let rdv_r_seen = AtomicU64.new(0u64)
    tasks {
        spawn {
            match rdv_r.recv_wait(18446744073709551615u64) {
                RecvWaitResult.Closed => (),
                _ => { assert false }
            }
        }
        spawn {
            while rdv_r.recv_waiters() == 0usize {}
            if rdv_r.recv_waiters() == 1usize && rdv_r.len() == 0usize && rdv_r.cap() == 0usize {
                rdv_r_seen.store(1u64)
            }
            rdv_r.close()
        }
    }
    if rdv_r_seen.load() == 1u64 && rdv_r.recv_waiters() == 0usize && rdv_r.is_closed() {
        score = score + 8
    }

    score
}
"#;
    let mir = support::compile_mir_opts(
        "s07_rev_waiters",
        src,
        PointerWidth::W64,
        Edition::V05,
        None,
        false,
    );
    // VM
    let mut vm = Vm::new(&mir);
    assert_eq!(
        support::as_i32(vm.call_by_name("check_multi_and_rdv_waiters", vec![]).expect("vm waiters")),
        15
    );
    assert_eq!(vm.alloc_count, vm.free_count, "VM handle leak");

    // Cranelift JIT with verification
    let mut jit = LiveSession::new(
        mir.clone(),
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: true,
            ..Default::default()
        },
    )
    .expect("jit compile");
    assert_eq!(
        support::as_i32(jit.call_by_name("check_multi_and_rdv_waiters", vec![]).expect("jit call")),
        15
    );

    // Native LLVM: BOTH -O0 ASan/UBSan/LSan AND -O3 (checks no loop hoist of ChanStat!)
    let harness = "#include <stdint.h>\nextern int32_t check_multi_and_rdv_waiters(void);\nint main(void) { return check_multi_and_rdv_waiters() == 15 ? 0 : 1; }\n";
    let san_harness = format!("{}\n{harness}", include_str!("sanitizer_trap.h"));

    // -O0 ASan+UBSan+LSan
    {
        let opts = CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O0,
            ..Default::default()
        };
        let ir = emit_module(&mir, &opts).expect("emit native o0");
        let dir = std::env::temp_dir().join(format!("s07_rev_waiters_asan_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let ll = dir.join("mod.ll");
        let mc = dir.join("main.c");
        let bin = dir.join(if cfg!(windows) { "bin.exe" } else { "bin" });
        fs::write(&ll, &ir.llvm_ir).expect("write ll");
        fs::write(&mc, &san_harness).expect("write c");
        let rt = support::rt_tasks_dir();
        let mut cmd = Command::new("clang");
        // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan runtime
        // (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND); run the same harness
        // uninstrumented on Windows so the waiter assertions still execute.
        cmd.args(["-O1", "-g", "-Wno-override-module"]);
        #[cfg(not(target_os = "windows"))]
        cmd.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
        cmd.arg(&ll)
            .arg(&mc)
            .args(["-std=c11", "-I"])
            .arg(&rt)
            .arg(rt.join("slime_tasks.c"));
        if !cfg!(windows) {
            cmd.args(["-lpthread", "-lm"]);
        }
        let b = cmd.arg("-o").arg(&bin).output().expect("clang asan");
        assert!(b.status.success(), "ASan build failed:\n{}", String::from_utf8_lossy(&b.stderr));
        let r = Command::new(&bin)
            .env("ASAN_OPTIONS", "halt_on_error=1:detect_leaks=1")
            .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
            .output()
            .expect("run asan");
        let _ = fs::remove_dir_all(&dir);
        assert!(r.status.success(), "ASan/LSan run failed: {:?} {}", r.status, String::from_utf8_lossy(&r.stderr));
    }

    // -O3 native execution (proves LLVM does not hoist ChanStat out of spin loops)
    {
        let opts = CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O3,
            ..Default::default()
        };
        let ir = emit_module(&mir, &opts).expect("emit native o3");
        let out_bin = std::env::temp_dir().join(format!("s07_rev_waiters_o3_{}", std::process::id()));
        let bin = compile_native(&ir.llvm_ir, &out_bin, &opts, Some(harness)).expect("compile o3");
        let r = Command::new(&bin.path).output().expect("run o3");
        let _ = fs::remove_file(&bin.path);
        assert!(r.status.success(), "O3 native failed: {:?} {}", r.status, String::from_utf8_lossy(&r.stderr));
    }
}

#[test]
fn chan_stat_runtime_traps_executed_on_all_4_backends() {
    let mut m = Module::new("s07_rev_chan_stat_traps");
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
    let close_fid = add_intr(
        &mut m,
        "chan_close",
        vec![("h", Type::U64)],
        Type::Unit,
        MirIntrinsic::ChanClose,
    );
    let drop_fid = add_intr(
        &mut m,
        "chan_drop",
        vec![("h", Type::U64)],
        Type::Unit,
        MirIntrinsic::ChanDrop,
    );

    let add_bad_field = |m: &mut Module, name: &str, field: u64| {
        let mut f = Function::new(name, Type::U64, sp());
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
            args: vec![Operand::copy_local(h), Operand::Const(ConstValue::U64(field))],
            dst: Some(Place::local(r)),
            next: b2,
            span: sp(),
        });
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
        let id = m.add_function(f);
        m.entry_points.push(id);
    };
    let add_null_handle = |m: &mut Module, name: &str, field: u64| {
        let mut f = Function::new(name, Type::U64, sp());
        let r = f.add_local("r", Type::U64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(stat_fid),
            args: vec![Operand::Const(ConstValue::U64(0)), Operand::Const(ConstValue::U64(field))],
            dst: Some(Place::local(r)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
        let id = m.add_function(f);
        m.entry_points.push(id);
    };

    add_bad_field(&mut m, "bad_field_5", 5);
    add_bad_field(&mut m, "bad_field_max", u64::MAX);
    add_null_handle(&mut m, "null_handle_0", 0);
    // Handle validation must take precedence over invalid field index.
    add_null_handle(&mut m, "null_handle_5", 5);

    // Valid closed channel stat read (must NOT trap).
    {
        let mut f = Function::new("closed_is_closed", Type::U64, sp());
        let h = f.add_local("h", Type::U64, false, sp());
        let r = f.add_local("r", Type::U64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        let b3 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(new_fid),
            args: vec![Operand::Const(ConstValue::U64(2))],
            dst: Some(Place::local(h)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Call {
            callee: Operand::FuncRef(close_fid),
            args: vec![Operand::copy_local(h)],
            dst: None,
            next: b2,
            span: sp(),
        });
        f.block_mut(b2).set_term(Terminator::Call {
            callee: Operand::FuncRef(stat_fid),
            args: vec![Operand::copy_local(h), Operand::Const(ConstValue::U64(2))],
            dst: Some(Place::local(r)),
            next: b3,
            span: sp(),
        });
        f.block_mut(b3).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
        let id = m.add_function(f);
        m.entry_points.push(id);
    }

    // Dropped non-null handle (tested on VM & Cranelift JIT; native/wasm raw handle drop is UAF).
    let mut m_vm_jit = m.clone();
    {
        let mut f = Function::new("after_drop", Type::U64, sp());
        let h = f.add_local("h", Type::U64, false, sp());
        let r = f.add_local("r", Type::U64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        let b3 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(new_fid),
            args: vec![Operand::Const(ConstValue::U64(2))],
            dst: Some(Place::local(h)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Call {
            callee: Operand::FuncRef(drop_fid),
            args: vec![Operand::copy_local(h)],
            dst: None,
            next: b2,
            span: sp(),
        });
        f.block_mut(b2).set_term(Terminator::Call {
            callee: Operand::FuncRef(stat_fid),
            args: vec![Operand::copy_local(h), Operand::Const(ConstValue::U64(0))],
            dst: Some(Place::local(r)),
            next: b3,
            span: sp(),
        });
        f.block_mut(b3).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
        let id = m_vm_jit.add_function(f);
        m_vm_jit.entry_points.push(id);
    }

    // 1. VM
    let mut vm = Vm::new(&m_vm_jit);
    assert!(matches!(vm.call_by_name("bad_field_5", vec![]), Err(VmError::Trap { code: TrapCode::Panic, .. })));
    assert!(matches!(vm.call_by_name("bad_field_max", vec![]), Err(VmError::Trap { code: TrapCode::Panic, .. })));
    assert!(matches!(vm.call_by_name("null_handle_0", vec![]), Err(VmError::Trap { code: TrapCode::StaleHandle, .. })));
    assert!(matches!(vm.call_by_name("null_handle_5", vec![]), Err(VmError::Trap { code: TrapCode::StaleHandle, .. })));
    assert!(matches!(vm.call_by_name("after_drop", vec![]), Err(VmError::Trap { code: TrapCode::StaleHandle, .. })));
    assert_eq!(vm.call_by_name("closed_is_closed", vec![]).expect("vm closed"), slime_vm::Value::U64(1));

    // 2. Cranelift JIT
    let mut jit = LiveSession::new(m_vm_jit, JitOptions::default()).expect("jit");
    assert!(matches!(jit.call_by_name("bad_field_5", vec![]), Err(CraneliftError::Trap { code: TrapCode::Panic, .. })));
    assert!(matches!(jit.call_by_name("bad_field_max", vec![]), Err(CraneliftError::Trap { code: TrapCode::Panic, .. })));
    assert!(matches!(jit.call_by_name("null_handle_0", vec![]), Err(CraneliftError::Trap { code: TrapCode::StaleHandle, .. })));
    assert!(matches!(jit.call_by_name("null_handle_5", vec![]), Err(CraneliftError::Trap { code: TrapCode::StaleHandle, .. })));
    assert!(matches!(jit.call_by_name("after_drop", vec![]), Err(CraneliftError::Trap { code: TrapCode::StaleHandle, .. })));
    assert_eq!(jit.call_by_name("closed_is_closed", vec![]).expect("jit closed"), slime_vm::Value::U64(1));

    // 3. Native LLVM runtime trap execution (TrapMode::TrapCode exits with exact TrapCode!)
    let n_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let n_ir = emit_module(&m, &n_opts).expect("emit native traps");
    let cases = [
        ("bad_field_5", 5),
        ("bad_field_max", 5),
        ("null_handle_0", 4),
        ("null_handle_5", 4),
        ("closed_is_closed", 0),
    ];
    let dir = std::env::temp_dir().join(format!("s07_rev_native_traps_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let ll = dir.join("mod.ll");
    let mc = dir.join("main.c");
    let bin = dir.join(if cfg!(windows) { "bin.exe" } else { "bin" });
    fs::write(&ll, &n_ir.llvm_ir).expect("write ll");
    let harness = r#"#include <stdint.h>
#include <stdlib.h>
#include <string.h>
void __slime_trap(int32_t code) { exit(code); }
extern uint64_t bad_field_5(void);
extern uint64_t bad_field_max(void);
extern uint64_t null_handle_0(void);
extern uint64_t null_handle_5(void);
extern uint64_t closed_is_closed(void);
int main(int argc, char **argv) {
    if (argc < 2) return 99;
    if (strcmp(argv[1], "bad_field_5") == 0) { (void)bad_field_5(); return 98; }
    if (strcmp(argv[1], "bad_field_max") == 0) { (void)bad_field_max(); return 98; }
    if (strcmp(argv[1], "null_handle_0") == 0) { (void)null_handle_0(); return 98; }
    if (strcmp(argv[1], "null_handle_5") == 0) { (void)null_handle_5(); return 98; }
    if (strcmp(argv[1], "closed_is_closed") == 0) { return closed_is_closed() == 1 ? 0 : 97; }
    return 96;
}
"#;
    fs::write(&mc, harness).expect("write c");
    let rt = support::rt_tasks_dir();
    let mut cmd = Command::new("clang");
    cmd.args(["-O0", "-g", "-Wno-override-module"])
        .arg(&ll)
        .arg(&mc)
        .args(["-std=c11", "-I"])
        .arg(&rt)
        .arg(rt.join("slime_tasks.c"));
    if !cfg!(windows) {
        cmd.args(["-lpthread", "-lm"]);
    }
    let b = cmd.arg("-o").arg(&bin).output().expect("clang native traps");
    assert!(b.status.success(), "native traps build failed:\n{}", String::from_utf8_lossy(&b.stderr));
    for (name, want_code) in cases {
        let r = Command::new(&bin).arg(name).output().expect("run native trap");
        assert_eq!(
            r.status.code(),
            Some(want_code),
            "native {name}: got {:?}, want exit {want_code}",
            r.status
        );
    }
    let _ = fs::remove_dir_all(&dir);

    // 4. Native TrapMode::Unreachable compiles cleanly (ensures __slime_trap inline definition matches).
    let n_unreach = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::Unreachable,
        ..Default::default()
    };
    let _ = emit_module(&m, &n_unreach).expect("emit native unreachable");

    // 5. Wasm32 runtime trap execution in Node.js (TrapMode::TrapCode).
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let w_ir = emit_module(&m, &w_opts).expect("emit wasm traps");
    let w_dir = std::env::temp_dir().join(format!("s07_rev_wasm_traps_{}", std::process::id()));
    let _ = fs::remove_dir_all(&w_dir);
    fs::create_dir_all(&w_dir).expect("mkdir wasm");
    let w_path = w_dir.join("mod.wasm");
    let wasm = compile_wasm(&w_ir.llvm_ir, &w_path, &w_opts).expect("compile wasm traps");
    let js = format!(
        r#"const fs = require('fs');
const bytes = fs.readFileSync({:?});
const cases = [
  ['bad_field_5', 5],
  ['bad_field_max', 5],
  ['null_handle_0', 4],
  ['null_handle_5', 4],
];
(async () => {{
  const {{instance}} = await WebAssembly.instantiate(bytes, {{}});
  const ex = instance.exports;
  const cl = ex.closed_is_closed();
  if (cl !== 1n) {{ console.error('closed_is_closed:', cl); process.exit(1); }}
  for (const [name, want] of cases) {{
    let trapped = false;
    try {{
      ex[name]();
    }} catch (e) {{
      trapped = true;
      const dv = new DataView(ex.memory.buffer);
      const code = dv.getUint32(ex.__slime_trap_code.value, true);
      if (code !== want) {{
        console.error(name + ': trap code ' + code + ' != ' + want);
        process.exit(1);
      }}
    }}
    if (!trapped) {{ console.error(name + ': did not trap'); process.exit(1); }}
  }}
}})().catch(e => {{ console.error(e); process.exit(1); }});
"#,
        wasm.path.to_string_lossy()
    );
    let node = Command::new("node").args(["-e", &js]).output().expect("run node");
    let _ = fs::remove_dir_all(&w_dir);
    assert!(
        node.status.success(),
        "wasm32 trap test failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&node.stdout),
        String::from_utf8_lossy(&node.stderr)
    );
}
