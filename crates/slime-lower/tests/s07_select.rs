//! S07 PR-3 parity and negative tests for contextual `select { ... }` and `MirIntrinsic::ChanSelectWait`.

#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

use std::time::{Duration, Instant};

use slime_check::{Edition, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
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
        return Err(format!("exit {:?}: {}", run.status, String::from_utf8_lossy(&run.stderr)));
    }
    String::from_utf8_lossy(&run.stdout)
        .trim()
        .parse::<i32>()
        .map_err(|e| format!("parse: {e}"))
}

// Match the VM and JIT by compiling one module for each source. Run each
// entry point in a separate process so no clock or worker state can leak.
fn run_native_i32_clock<const N: usize>(
    label: &str,
    src: &str,
    names: [&str; N],
) -> Result<[i32; N], String> {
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
    let mut harness = String::from(
        "#include <stdint.h>\n#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\n\
         void __slime_trap(int32_t code) { exit(code ? code : 1); }\n\
         int main(int argc, char **argv) {\n  if (argc != 2) return 2;\n"
    );
    for name in names {
        harness.push_str(&format!(
            "  if (strcmp(argv[1], \"{name}\") == 0) {{\n\
             extern int32_t {name}(void);\n\
             printf(\"%d\\n\", {name}());\n  return 0;\n  }}\n"
        ));
    }
    harness.push_str("  return 3;\n}\n");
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
    let mut values = [0; N];
    let result = names.iter().zip(&mut values).try_for_each(|(name, value)| {
        let run = std::process::Command::new(&bin)
            .arg(name)
            .output()
            .map_err(|e| format!("run {name}: {e}"))?;
        if !run.status.success() {
            return Err(format!("{name} exited {}: {}", run.status, String::from_utf8_lossy(&run.stderr)));
        }
        *value = String::from_utf8_lossy(&run.stdout)
            .trim()
            .parse::<i32>()
            .map_err(|e| format!("parse {name}: {e}"))?;
        Ok(())
    });
    let _ = std::fs::remove_dir_all(&dir);
    result.map(|()| values)
}

#[test]
fn select_ready_default_and_heterogeneous_match_across_all_4_backends() {
    let src = r#"
pub fn select_ready() -> i32 {
    let a: Chan<i32> = Chan.bounded(1usize)
    let b: Chan<String> = Chan.bounded(1usize)
    let _ = b.send(String.from("ok"))
    select {
        a.recv() => |v| v,
        b.recv() => |s| if s == "ok" { 42i32 } else { 0i32 },
        default => -1i32,
    }
}

pub fn select_default() -> i32 {
    let a: Chan<i32> = Chan.bounded(1usize)
    let b: Chan<i32> = Chan.bounded(1usize)
    select {
        a.recv() => |v| v,
        b.recv() => |v| v,
        default => 17i32,
    }
}
"#;
    support::run_4_backends_i32(
        "s07_sel_4",
        src,
        &[("select_ready", 42), ("select_default", 17)],
        true,
    );
}

#[test]
fn select_blocks_until_ready_handles_closed_skip_and_all_closed_trap() {
    let src = r#"
pub fn select_wake_and_close_skip() -> i32 {
    let a: Chan<i32> = Chan.bounded(1usize)
    let b: Chan<String> = Chan.bounded(1usize)
    a.close()
    let got = AtomicU64.new(0u64)
    tasks {
        spawn {
            let _ = b.send(String.from("hello"))
        }
        spawn {
            let r = select {
                a.recv() => |v| v,
                b.recv() => |s| if s == "hello" { 77i32 } else { 0i32 },
            }
            got.store(r.to_u64())
        }
    }
    got.load().to_i32()
}

pub fn select_rendezvous_wake() -> i32 {
    let a: Chan<i32> = Chan.rendezvous()
    let b: Chan<i32> = Chan.rendezvous()
    let got = AtomicU64.new(0u64)
    tasks {
        spawn {
            let _ = b.send_wait(88i32, 18446744073709551615u64)
        }
        spawn {
            let r = select {
                a.recv() => |v| v,
                b.recv() => |v| v,
            }
            got.store(r.to_u64())
        }
    }
    got.load().to_i32()
}

pub fn select_all_closed() -> i32 {
    let a: Chan<i32> = Chan.bounded(1usize)
    let b: Chan<i32> = Chan.bounded(1usize)
    a.close()
    b.close()
    select {
        a.recv() => |v| v,
        b.recv() => |v| v,
    }
}
"#;
    let mir = support::compile_mir_opts("s07_sel_blk", src, PointerWidth::W64, Edition::V05, None, false);
    let mut vm = Vm::new(&mir);
    assert_eq!(support::as_i32(vm.call_by_name("select_wake_and_close_skip", vec![]).expect("vm skip")), 77);
    assert_eq!(support::as_i32(vm.call_by_name("select_rendezvous_wake", vec![]).expect("vm rdv")), 88);
    assert!(vm.call_by_name("select_all_closed", vec![]).is_err(), "VM all-closed must trap");

    let mut jit = LiveSession::new(mir, JitOptions::default()).expect("jit sel");
    assert_eq!(support::as_i32(jit.call_by_name("select_wake_and_close_skip", vec![]).expect("jit skip")), 77);
    assert_eq!(support::as_i32(jit.call_by_name("select_rendezvous_wake", vec![]).expect("jit rdv")), 88);
    assert!(jit.call_by_name("select_all_closed", vec![]).is_err(), "JIT all-closed must trap");

    assert_eq!(run_native_i32("s07_sel_skip_nat", src, "select_wake_and_close_skip").expect("nat skip"), 77);
    assert_eq!(run_native_i32("s07_sel_rdv_nat", src, "select_rendezvous_wake").expect("nat rdv"), 88);
    assert!(run_native_i32("s07_sel_closed_nat", src, "select_all_closed").is_err(), "native all-closed must fail");
}

#[test]
fn select_timeout_fires_and_far_timeout_wakes_promptly() {
    let src = r#"
pub fn select_timeout_short() -> i32 uses { Clock } {
    let a: Chan<i32> = Chan.bounded(1usize)
    let dl = Clock.deadline_after_ns(20000000u64)
    select {
        a.recv() => |v| v,
        timeout(dl) => 99i32,
    }
}

pub fn select_timeout_short_in_task() -> i32 uses { Clock } {
    let a: Chan<i32> = Chan.bounded(1usize)
    let dl = Clock.deadline_after_ns(20000000u64)
    let got = AtomicU64.new(0u64)
    tasks {
        spawn {
            let r = select {
                a.recv() => |v| v,
                timeout(dl) => 55i32,
            }
            got.store(r.to_u64())
        }
    }
    got.load().to_i32()
}

pub fn select_far_timeout_wakes() -> i32 uses { Clock } {
    let a: Chan<i32> = Chan.bounded(1usize)
    let dl = Clock.deadline_after_ns(60000000000u64)
    let got = AtomicU64.new(0u64)
    tasks {
        spawn {
            let _ = a.send(33i32)
        }
        spawn {
            let r = select {
                a.recv() => |v| v,
                timeout(dl) => 0i32,
            }
            got.store(r.to_u64())
        }
    }
    got.load().to_i32()
}
"#;
    let mir = support::compile_mir_opts("s07_sel_to", src, PointerWidth::W64, Edition::V05, None, false);

    let t0 = Instant::now();
    let mut vm = Vm::new(&mir);
    let mut vc = VirtualClock { now: 0 };
    assert_eq!(support::as_i32(vm.call_by_name_with_caps("select_timeout_short", vec![], &mut vc, None).expect("vm to")), 99);
    assert_eq!(support::as_i32(vm.call_by_name_with_caps("select_timeout_short_in_task", vec![], &mut vc, None).expect("vm to task")), 55);
    assert_eq!(support::as_i32(vm.call_by_name_with_caps("select_far_timeout_wakes", vec![], &mut vc, None).expect("vm far")), 33);
    assert!(t0.elapsed() < Duration::from_secs(5), "VM hung: {:?}", t0.elapsed());

    let t1 = Instant::now();
    let mut jit = LiveSession::new(mir, JitOptions::default()).expect("jit sel to");
    let mut rc = RealClock;
    assert_eq!(support::as_i32(jit.call_by_name_with_caps("select_timeout_short", vec![], &mut rc).expect("jit to")), 99);
    assert_eq!(support::as_i32(jit.call_by_name_with_caps("select_timeout_short_in_task", vec![], &mut rc).expect("jit to task")), 55);
    assert_eq!(support::as_i32(jit.call_by_name_with_caps("select_far_timeout_wakes", vec![], &mut rc).expect("jit far")), 33);
    assert!(t1.elapsed() < Duration::from_secs(5), "JIT hung: {:?}", t1.elapsed());

    let t2 = Instant::now();
    let [short, in_task, far] = run_native_i32_clock(
        "s07_sel_to_nat",
        src,
        ["select_timeout_short", "select_timeout_short_in_task", "select_far_timeout_wakes"],
    ).expect("native clock probes");
    assert_eq!(short, 99);
    assert_eq!(in_task, 55);
    assert_eq!(far, 33);
    assert!(t2.elapsed() < Duration::from_secs(5), "native hung: {:?}", t2.elapsed());
}

#[test]
fn select_and_deadline_tasks_coexist_across_vm_jit_native() {
    let src = r#"
pub fn select_in_deadline_scope() -> i32 uses { Clock } {
    let a: Chan<i32> = Chan.bounded(1usize)
    let dl = Clock.deadline_after_ns(5000000000u64)
    let got = AtomicU64.new(0u64)
    tasks(deadline: dl) {
        spawn {
            let _ = a.send(64i32)
        }
        spawn {
            let r = select {
                a.recv() => |v| v,
                timeout(dl) => 0i32,
            }
            got.store(r.to_u64())
        }
    }
    got.load().to_i32()
}
"#;
    let mir = support::compile_mir_opts("s07_sel_dl", src, PointerWidth::W64, Edition::V05, None, false);
    let mut vm = Vm::new(&mir);
    let mut vc = VirtualClock { now: 0 };
    assert_eq!(support::as_i32(vm.call_by_name_with_caps("select_in_deadline_scope", vec![], &mut vc, None).expect("vm")), 64);

    let mut jit = LiveSession::new(mir, JitOptions::default()).expect("jit");
    let mut rc = RealClock;
    assert_eq!(support::as_i32(jit.call_by_name_with_caps("select_in_deadline_scope", vec![], &mut rc).expect("jit")), 64);

    assert_eq!(run_native_i32_clock("s07_sel_dl_nat", src, ["select_in_deadline_scope"]).expect("native"), [64]);
}

#[test]
fn select_wasm32_timeout_and_all_closed_trap() {
    let src = r#"
pub fn select_wasm_timeout() -> i32 {
    let a: Chan<i32> = Chan.bounded(1usize)
    select {
        a.recv() => |v| v,
        timeout(0u64) => 91i32,
    }
}

pub fn select_wasm_all_closed() -> i32 {
    let a: Chan<i32> = Chan.bounded(1usize)
    let b: Chan<i32> = Chan.bounded(1usize)
    a.close()
    b.close()
    select {
        a.recv() => |v| v,
        b.recv() => |v| v,
    }
}
"#;
    let mir32 = support::compile_mir_opts("s07_sel_w", src, PointerWidth::W32, Edition::V05, None, false);
    let w_opts = CodegenOptions { target: Target::Wasm32, opt_level: OptLevel::O3, ..Default::default() };
    let w_ir = emit_module(&mir32, &w_opts).expect("emit wasm");
    let w_dir = std::env::temp_dir().join(format!("s07_sel_wasm_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&w_dir);
    std::fs::create_dir_all(&w_dir).expect("mkdir wasm");
    let wasm = compile_wasm(&w_ir.llvm_ir, &w_dir.join("mod.wasm"), &w_opts).expect("compile wasm");
    let js = format!(
        "const fs = require('fs');\n\
         const bytes = fs.readFileSync({:?});\n\
         WebAssembly.instantiate(bytes, {{}}).then(({{instance}}) => {{\n\
           const ex = instance.exports;\n\
           if (ex.select_wasm_timeout() !== 91) process.exit(1);\n\
           let trapped = false;\n\
           try {{ ex.select_wasm_all_closed(); }} catch (_) {{ trapped = true; }}\n\
           if (!trapped) process.exit(2);\n\
         }});\n",
        wasm.path.to_string_lossy()
    );
    let node = std::process::Command::new("node").args(["-e", &js]).output().expect("run node");
    let _ = std::fs::remove_dir_all(&w_dir);
    assert!(node.status.success(), "wasm32 failed: {:?} {}", node.status, String::from_utf8_lossy(&node.stderr));
}

#[test]
fn select_windows_msvc_ir_uses_wsapoll_not_poll() {
    let src = r#"
pub fn select_win() -> i32 {
    let a: Chan<i32> = Chan.bounded(1usize)
    select {
        a.recv() => |v| v,
        timeout(0u64) => 5i32,
    }
}
"#;
    let mir = support::compile_mir_opts("s07_sel_win", src, PointerWidth::W64, Edition::V05, None, false);
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        native_triple: "x86_64-pc-windows-msvc".to_owned(),
        ..Default::default()
    };
    let ir = emit_module(&mir, &opts).expect("emit win ir").llvm_ir;
    assert!(ir.contains("declare i32 @WSAPoll(ptr, i32, i32)"), "missing WSAPoll decl");
    assert!(ir.contains("call i32 @WSAPoll(ptr %pfds, i32 %nk32, i32 %tmo)"), "missing WSAPoll call");
    assert!(ir.contains("i16 768"), "missing Windows POLLIN (0x0300)");
    assert!(!ir.contains("@poll("), "unexpected POSIX @poll in Windows IR");
}

#[test]
fn select_rejects_invalid_forms() {
    for (src, code) in [
        ("pub fn f() { select {} }", "E0424"),
        ("pub fn f() -> i32 { select { default => 1i32 } }", "E0424"),
        ("pub fn f() -> i32 { let c: Chan<i32> = Chan.bounded(1usize)\n select { c.recv() => |v| v, timeout(0u64) => 1i32, default => 2i32 } }", "E0424"),
        ("pub fn f() -> i32 { let c: Chan<i32> = Chan.bounded(1usize)\n select { c.recv() => |v| v, default => true } }", "E0308"),
        ("pub fn f() -> i32 { let x = 1i32\n select { x.recv() => |v| v, default => 0i32 } }", "E0424"),
        ("pub fn f() -> i32 { let c: Chan<i32> = Chan.bounded(1usize)\n select { c.recv() => |v| v, timeout(true) => 0i32 } }", "E0424"),
    ] {
        let codes = support::diag_codes(&support::check_diags(src, Edition::V05, None, false));
        assert!(codes.iter().any(|c| c == code), "expected {code} for `{src}`, got {codes:?}");
    }
}
