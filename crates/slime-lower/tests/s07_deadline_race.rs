//! S07 PR-2 parity and negative tests for `tasks(deadline: <ns>) { ... }`,
//! `race { spawn { ... } ... }`, `race(deadline: <ns>) { ... }`,
//! `MirIntrinsic::TaskScopeSetDeadline`, and `MirIntrinsic::TaskScopeCancel`.

#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

use std::time::{Duration, Instant};

use slime_check::{Edition, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_mir::TrapCode;
use slime_vm::{CapabilityProvider, Value, Vm};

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

struct RealClock;

impl CapabilityProvider for RealClock {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        match (cap, method) {
            ("Clock", "now_ns") => Ok(Value::U64(slime_cranelift::monotonic_now_ns())),
            ("Clock", "deadline_after_ns") => {
                let Some(Value::U64(d)) = args.first() else {
                    return Err(TrapCode::Panic);
                };
                Ok(Value::U64(slime_cranelift::monotonic_now_ns().saturating_add(*d)))
            }
            _ => Err(TrapCode::MissingCapability),
        }
    }
}

fn run_native_i32_clock(label: &str, src: &str, fn_name: &str) -> Result<i32, String> {
    let mir = support::compile_mir_opts(label, src, PointerWidth::W64, Edition::V05, None, false);
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        ..Default::default()
    };
    let ir = emit_module(&mir, &opts).map_err(|e| format!("emit: {e:?}"))?;
    let dir = std::env::temp_dir().join(format!("{label}_clk_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir: {e}"))?;
    let ll = dir.join("mod.ll");
    let mc = dir.join("main.c");
    let bin = dir.join(format!("bin{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&ll, &ir.llvm_ir).map_err(|e| format!("write ll: {e}"))?;
    let harness = format!(
        "#include <stdint.h>\n#include <stdio.h>\n#include <stdlib.h>\nvoid __slime_trap(int32_t code) {{ exit(code ? code : 1); }}\nextern int32_t {fn_name}(void);\nint main(void) {{ printf(\"%d\\n\", {fn_name}()); return 0; }}\n"
    );
    std::fs::write(&mc, harness).map_err(|e| format!("write c: {e}"))?;
    let rt = support::rt_tasks_dir();
    let mut cc = std::process::Command::new("clang");
    cc.args(["-O1", "-std=c11", "-Wno-override-module"])
        .arg(&ll)
        .arg(&mc)
        .arg("-I")
        .arg(&rt)
        .arg(rt.join("slime_tasks.c"))
        .arg(rt.join("../slime-rt-io/slime_cap_clock.c"));
    if cfg!(windows) {
        cc.arg("-D_CRT_SECURE_NO_WARNINGS")
            .arg("-I")
            .arg(rt.join("../win32-compat"));
    } else {
        cc.args(["-lpthread", "-lm"]);
    }
    let b = cc
        .arg("-o")
        .arg(&bin)
        .output()
        .map_err(|e| format!("clang: {e}"))?;
    if !b.status.success() {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(format!("clang failed: {}", String::from_utf8_lossy(&b.stderr)));
    }
    let run = std::process::Command::new(&bin)
        .output()
        .map_err(|e| format!("run: {e}"))?;
    let _ = std::fs::remove_dir_all(&dir);
    if !run.status.success() {
        return Err(format!(
            "exit {:?}: {}",
            run.status,
            String::from_utf8_lossy(&run.stderr)
        ));
    }
    String::from_utf8_lossy(&run.stdout)
        .trim()
        .parse::<i32>()
        .map_err(|e| format!("parse: {e}"))
}

fn run_native_i32(label: &str, src: &str, fn_name: &str) -> Result<i32, String> {
    let mir = support::compile_mir_opts(label, src, PointerWidth::W64, Edition::V05, None, false);
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        ..Default::default()
    };
    let ir = emit_module(&mir, &opts).map_err(|e| format!("emit: {e:?}"))?;
    let harness = format!(
        "#include <stdint.h>\n#include <stdio.h>\nextern int32_t {fn_name}(void);\nint main(void) {{ printf(\"%d\\n\", {fn_name}()); return 0; }}\n"
    );
    let out_bin = std::env::temp_dir().join(format!("{label}_{}", std::process::id()));
    let bin = compile_native(&ir.llvm_ir, &out_bin, &opts, Some(&harness))
        .map_err(|e| format!("compile: {e:?}"))?;
    let run = std::process::Command::new(&bin.path)
        .output()
        .map_err(|e| format!("run: {e}"))?;
    let _ = std::fs::remove_file(&bin.path);
    if !run.status.success() {
        return Err(format!(
            "exit {:?}: {}",
            run.status,
            String::from_utf8_lossy(&run.stderr)
        ));
    }
    String::from_utf8_lossy(&run.stdout)
        .trim()
        .parse::<i32>()
        .map_err(|e| format!("parse: {e}"))
}

#[test]
fn race_returns_value_identically_across_all_4_backends() {
    let src = r#"
pub fn race_scalars() -> i32 {
    let a = 11i32
    let b = 22i32
    let v = race {
        spawn { a + b }
        spawn { a + b }
    }
    v
}
"#;
    support::run_4_backends_i32("s07_race_4", src, &[("race_scalars", 33)], true);
}

#[test]
fn race_cancels_parked_loser_and_supports_owned_string_and_unit() {
    let src = r#"
pub fn race_cancel_loser() -> i32 {
    let ch: Chan<i32> = Chan.bounded(1usize)
    let cancelled = AtomicBool.new(false)
    let v = race {
        spawn {
            match ch.recv_wait(18446744073709551615u64) {
                RecvWaitResult.Cancelled => { cancelled.store(true); 99i32 },
                _ => 0i32,
            }
        }
        spawn {
            while ch.recv_waiters() == 0usize {}
            42i32
        }
    }
    if cancelled.load() { v } else { 0i32 }
}

pub fn race_string() -> i32 {
    let s: String = race {
        spawn { String.from("winner") }
        spawn { String.from("winner") }
    }
    if s == "winner" { 1i32 } else { 0i32 }
}

pub fn race_unit() -> i32 {
    let hit = AtomicBool.new(false)
    race {
        spawn { hit.store(true) }
        spawn { hit.store(true) }
    }
    if hit.load() { 1i32 } else { 0i32 }
}
"#;
    let mir = support::compile_mir_opts("s07_race_cancel", src, PointerWidth::W64, Edition::V05, None, false);
    let mut vm = Vm::new(&mir);
    assert_eq!(support::as_i32(vm.call_by_name("race_cancel_loser", vec![]).expect("vm cancel")), 42);
    assert_eq!(support::as_i32(vm.call_by_name("race_string", vec![]).expect("vm string")), 1);
    assert_eq!(support::as_i32(vm.call_by_name("race_unit", vec![]).expect("vm unit")), 1);

    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit race");
    assert_eq!(support::as_i32(jit.call_by_name("race_cancel_loser", vec![]).expect("jit cancel")), 42);
    assert_eq!(support::as_i32(jit.call_by_name("race_string", vec![]).expect("jit string")), 1);
    assert_eq!(support::as_i32(jit.call_by_name("race_unit", vec![]).expect("jit unit")), 1);

    assert_eq!(run_native_i32("s07_race_cancel_nat", src, "race_cancel_loser").expect("nat cancel"), 42);
    assert_eq!(run_native_i32("s07_race_str_nat", src, "race_string").expect("nat string"), 1);
    assert_eq!(run_native_i32("s07_race_unit_nat", src, "race_unit").expect("nat unit"), 1);
}

#[test]
fn chan_transfers_owned_string_and_nested_vec_across_tasks() {
    let src = r#"
pub fn chan_string_and_nested() -> i32 {
    let ch: Chan<Vec<String>> = Chan.bounded(1usize)
    tasks {
        spawn {
            let mut xs: Vec<String> = Vec.new()
            xs.push(String.from("alpha"))
            xs.push(String.from("beta"))
            let _ = ch.send(xs)
        }
    }
    let got = match ch.recv_wait(18446744073709551615u64) {
        RecvWaitResult.Item(v) => v,
        _ => Vec.new(),
    }
    let ok_vec = got.len() == 2usize && got[0usize] == "alpha" && got[1usize] == "beta"

    let full_ch: Chan<String> = Chan.bounded(1usize)
    let _ = full_ch.send(String.from("first"))
    let bounced = match full_ch.try_send_owned(String.from("second")) {
        SendOwnedResult.Full(s) => s,
        _ => String.from("wrong"),
    }
    let ok_bounce = bounced == "second"
    let first = match full_ch.recv_wait(18446744073709551615u64) {
        RecvWaitResult.Item(s) => s,
        _ => String.from("missing"),
    }
    if ok_vec && ok_bounce && first == "first" { 1i32 } else { 0i32 }
}
"#;
    let mir = support::compile_mir_opts("s07_chan_own", src, PointerWidth::W64, Edition::V05, None, false);
    let mut vm = Vm::new(&mir);
    assert_eq!(support::as_i32(vm.call_by_name("chan_string_and_nested", vec![]).expect("vm chan own")), 1);

    let mut jit = LiveSession::new(mir, JitOptions::default()).expect("jit chan own");
    assert_eq!(support::as_i32(jit.call_by_name("chan_string_and_nested", vec![]).expect("jit chan own")), 1);

    assert_eq!(run_native_i32("s07_chan_own_nat", src, "chan_string_and_nested").expect("nat chan own"), 1);
}

#[test]
fn tasks_deadline_cancels_expired_and_finishes_promptly_before_far_deadline() {
    // 1. Expired deadline (0ns) cancels parked child and empty scope consistently across VM/JIT/Native.
    let expired_src = r#"
pub fn expired_scope() -> i32 {
    let ch: Chan<i32> = Chan.bounded(1usize)
    tasks(deadline: 0u64) {
        spawn {
            let _ = ch.recv_wait(18446744073709551615u64)
        }
    }
    1i32
}

pub fn expired_empty_scope() -> i32 {
    tasks(deadline: 0u64) {}
    1i32
}

pub fn expired_race() -> i32 {
    let ch: Chan<i32> = Chan.bounded(1usize)
    race(deadline: 0u64) {
        spawn {
            match ch.recv_wait(18446744073709551615u64) {
                RecvWaitResult.Cancelled => 7i32,
                _ => 0i32,
            }
        }
    }
}
"#;
    let emir = support::compile_mir_opts("s07_dl_exp", expired_src, PointerWidth::W64, Edition::V05, None, false);
    let mut evm = Vm::new(&emir);
    assert!(evm.call_by_name("expired_scope", vec![]).is_err(), "VM expired_scope must trap");
    assert!(evm.call_by_name("expired_empty_scope", vec![]).is_err(), "VM expired_empty_scope must trap");
    assert!(evm.call_by_name("expired_race", vec![]).is_err(), "VM expired_race must trap");

    let mut ejit = LiveSession::new(emir, JitOptions::default()).expect("jit exp");
    assert!(ejit.call_by_name("expired_scope", vec![]).is_err(), "JIT expired_scope must trap");
    assert!(ejit.call_by_name("expired_empty_scope", vec![]).is_err(), "JIT expired_empty_scope must trap");
    assert!(ejit.call_by_name("expired_race", vec![]).is_err(), "JIT expired_race must trap");

    assert!(run_native_i32("s07_dl_exp_scope", expired_src, "expired_scope").is_err(), "native expired_scope must fail");
    assert!(run_native_i32("s07_dl_exp_empty", expired_src, "expired_empty_scope").is_err(), "native expired_empty_scope must fail");
    assert!(run_native_i32("s07_dl_exp_race", expired_src, "expired_race").is_err(), "native expired_race must fail");

    // 2. Far future deadline exits immediately once children finish (watcher is woken promptly, no 60s sleep).
    let fast_src = r#"
pub fn fast_with_far_deadline() -> i32 uses { Clock } {
    let dl = Clock.deadline_after_ns(60000000000u64)
    let hit = AtomicBool.new(false)
    tasks(deadline: dl) {
        spawn { hit.store(true) }
    }
    if hit.load() { 1i32 } else { 0i32 }
}
"#;
    let fmir = support::compile_mir_opts("s07_dl_fast", fast_src, PointerWidth::W64, Edition::V05, None, false);
    let t0 = Instant::now();
    let mut fvm = Vm::new(&fmir);
    let mut fvclk = VirtualClock { now: 0 };
    assert_eq!(
        support::as_i32(fvm.call_by_name_with_caps("fast_with_far_deadline", vec![], &mut fvclk, None).expect("vm fast")),
        1
    );
    assert!(t0.elapsed() < Duration::from_secs(5), "VM waited for far deadline: {:?}", t0.elapsed());

    let t1 = Instant::now();
    let mut fjit = LiveSession::new(fmir, JitOptions::default()).expect("jit fast");
    let mut frclk = RealClock;
    assert_eq!(
        support::as_i32(fjit.call_by_name_with_caps("fast_with_far_deadline", vec![], &mut frclk).expect("jit fast")),
        1
    );
    assert!(t1.elapsed() < Duration::from_secs(5), "JIT waited for far deadline: {:?}", t1.elapsed());

    let t2 = Instant::now();
    assert_eq!(run_native_i32_clock("s07_dl_fast_nat", fast_src, "fast_with_far_deadline").expect("nat fast"), 1);
    assert!(t2.elapsed() < Duration::from_secs(5), "native waited for far deadline: {:?}", t2.elapsed());

    // 3. Real short future deadline cancels a parked child without hanging (VM virtual clock jumps instantaneously).
    let short_src = r#"
pub fn short_deadline_cancels() -> i32 uses { Clock } {
    let ch: Chan<i32> = Chan.bounded(1usize)
    let dl = Clock.deadline_after_ns(20000000u64)
    tasks(deadline: dl, max: 1usize) {
        spawn {
            let _ = ch.recv_wait(18446744073709551615u64)
        }
    }
    1i32
}
"#;
    let smir = support::compile_mir_opts("s07_dl_short", short_src, PointerWidth::W64, Edition::V05, None, false);
    let ts0 = Instant::now();
    let mut svm = Vm::new(&smir);
    let mut svclk = VirtualClock { now: 0 };
    assert!(
        svm.call_by_name_with_caps("short_deadline_cancels", vec![], &mut svclk, None).is_err(),
        "VM short deadline must cancel & trap"
    );
    assert!(ts0.elapsed() < Duration::from_secs(5), "VM short deadline hung: {:?}", ts0.elapsed());

    let ts1 = Instant::now();
    let mut sjit = LiveSession::new(smir, JitOptions::default()).expect("jit short");
    let mut srclk = RealClock;
    assert!(
        sjit.call_by_name_with_caps("short_deadline_cancels", vec![], &mut srclk).is_err(),
        "JIT short deadline must cancel & trap"
    );
    assert!(ts1.elapsed() < Duration::from_secs(5), "JIT short deadline hung: {:?}", ts1.elapsed());

    let ts2 = Instant::now();
    assert!(run_native_i32_clock("s07_dl_short_nat", short_src, "short_deadline_cancels").is_err(), "native short deadline must fail");
    assert!(ts2.elapsed() < Duration::from_secs(5), "native short deadline hung: {:?}", ts2.elapsed());
}

#[test]
fn double_deadline_traps_across_vm_jit_native() {
    use slime_mir::{
        ConstValue, Function, MirIntrinsic, Module, Operand, Place, Span, Terminator, Type,
    };
    let sp = Span::synthetic();
    let mut m = Module::new("s07_double_dl");
    let mut f_new = Function::new("__new", Type::U64, sp);
    f_new.intrinsic = Some(MirIntrinsic::TaskScopeNew);
    let new_id = m.add_function(f_new);
    let mut f_dl = Function::new("__dl", Type::Unit, sp);
    f_dl.add_param("s", Type::U64, false, sp);
    f_dl.add_param("d", Type::U64, false, sp);
    f_dl.intrinsic = Some(MirIntrinsic::TaskScopeSetDeadline);
    let dl_id = m.add_function(f_dl);
    let mut f_join = Function::new("__join", Type::I32, sp);
    f_join.add_param("s", Type::U64, false, sp);
    f_join.intrinsic = Some(MirIntrinsic::TaskScopeJoin);
    let join_id = m.add_function(f_join);

    let mut main_f = Function::new("double_dl", Type::I32, sp);
    let b0 = main_f.add_block();
    let b1 = main_f.add_block();
    let b2 = main_f.add_block();
    let b3 = main_f.add_block();
    let b4 = main_f.add_block();
    main_f.entry_block = b0;
    let sc = main_f.add_local("sc", Type::U64, false, sp);
    let rc = main_f.add_local("rc", Type::I32, false, sp);
    main_f.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(new_id),
        args: Vec::new(),
        dst: Some(Place::local(sc)),
        next: b1,
        span: sp,
    });
    main_f.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(dl_id),
        args: vec![Operand::copy_local(sc), Operand::Const(ConstValue::U64(u64::MAX - 1))],
        dst: None,
        next: b2,
        span: sp,
    });
    main_f.block_mut(b2).set_term(Terminator::Call {
        callee: Operand::FuncRef(dl_id),
        args: vec![Operand::copy_local(sc), Operand::Const(ConstValue::U64(u64::MAX - 1))],
        dst: None,
        next: b3,
        span: sp,
    });
    main_f.block_mut(b3).set_term(Terminator::Call {
        callee: Operand::FuncRef(join_id),
        args: vec![Operand::copy_local(sc)],
        dst: Some(Place::local(rc)),
        next: b4,
        span: sp,
    });
    main_f.block_mut(b4).set_term(Terminator::Return {
        value: Operand::copy_local(rc),
        span: sp,
    });
    let main_id = m.add_function(main_f);
    m.entry_points.push(main_id);

    let mut vm = Vm::new(&m);
    assert!(vm.call_by_name("double_dl", vec![]).is_err(), "VM double deadline must trap");
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit double dl");
    assert!(jit.call_by_name("double_dl", vec![]).is_err(), "JIT double deadline must trap");
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O0, ..Default::default() };
    let ir = emit_module(&m, &opts).expect("emit double dl");
    let harness = "#include <stdint.h>\n#include <stdio.h>\nextern int32_t double_dl(void);\nint main(void) { printf(\"%d\\n\", double_dl()); return 0; }\n";
    let out_bin = std::env::temp_dir().join(format!("s07_double_dl_{}", std::process::id()));
    let bin = compile_native(&ir.llvm_ir, &out_bin, &opts, Some(harness)).expect("compile double dl");
    let run = std::process::Command::new(&bin.path).output().expect("run double dl");
    let _ = std::fs::remove_file(&bin.path);
    assert!(!run.status.success(), "native double deadline must fail");

    let wasm_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O0,
        wasm_exports: vec!["double_dl".into()],
        ..Default::default()
    };
    let wasm_em = emit_module(&m, &wasm_opts).expect("wasm deadline must emit cooperative scheduler IR");
    assert!(
        wasm_em.llvm_ir.contains("@__slime_ws_scope_set_deadline("),
        "expected cooperative scope deadline helper in wasm32 IR"
    );
    let w_dir = std::env::temp_dir().join(format!("s07_double_dl_wasm_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&w_dir);
    let w_ll = w_dir.join("double_dl.ll");
    let w_obj = w_dir.join("double_dl.o");
    let w_wasm = w_dir.join("double_dl.wasm");
    std::fs::write(&w_ll, &wasm_em.llvm_ir).expect("write wasm ll");
    let obj_ok = std::process::Command::new("clang")
        .args(["--target=wasm32-unknown-unknown", "-O0", "-c", "-x", "ir"])
        .arg(&w_ll)
        .arg("-o")
        .arg(&w_obj)
        .output()
        .expect("clang wasm32 obj");
    assert!(obj_ok.status.success(), "clang wasm obj failed: {}", String::from_utf8_lossy(&obj_ok.stderr));
    let link_ok = std::process::Command::new("clang")
        .args([
            "--target=wasm32-unknown-unknown",
            "-nostdlib",
            "-Wl,--no-entry",
            "-Wl,--export=double_dl",
            "-Wl,--strip-all",
        ])
        .arg(&w_obj)
        .arg("-o")
        .arg(&w_wasm)
        .output()
        .expect("clang wasm32 link");
    assert!(link_ok.status.success(), "clang wasm link failed: {}", String::from_utf8_lossy(&link_ok.stderr));
    let js = format!(
        "const fs=require('fs');WebAssembly.instantiate(fs.readFileSync({:?}),{{}}).then(({{instance}})=>{{let trapped=false;try{{instance.exports.double_dl();}}catch(e){{trapped=true;}}if(!trapped)process.exit(1);}}).catch(()=>process.exit(2));",
        w_wasm.display().to_string()
    );
    let node = std::process::Command::new("node").args(["-e", &js]).output().expect("node double dl");
    let _ = std::fs::remove_dir_all(&w_dir);
    assert!(node.status.success(), "wasm double deadline must trap in Node: {}", String::from_utf8_lossy(&node.stderr));
}

#[test]
fn deadline_and_race_reject_invalid_forms() {
    for (src, code) in [
        ("pub fn f() { tasks(deadline: \"no\") { spawn {} } }", "E0424"),
        ("pub fn f() { race { 1i32 } }", "E0424"),
        ("pub fn f() { race {} }", "E0424"),
        ("pub fn f() -> i32 { race { spawn { 1i32 }\n spawn { true } } }", "E0308"),
        ("pub fn f() { race(deadline: true) { spawn {} } }", "E0424"),
    ] {
        let codes = support::diag_codes(&support::check_diags(src, Edition::V05, None, false));
        assert!(codes.iter().any(|c| c == code), "expected {code} for `{src}`, got {codes:?}");
    }
}
