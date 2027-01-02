//! Round 2 independent adversarial tests for `helium-w03-complete` (`f1994210`):
//! 1. Soundness check on `fork_gpu_fn_is_trap_free`: passing a loop counter `k`
//!    by `&mut` (`Rvalue::Borrow { mutable: true }`) before `k = k + 1u32` must
//!    invalidate the `k < limit` must-dataflow fact so GPU auto-dispatch never
//!    swallows `IntegerOverflow`.
//! 2. Trap-free `wrapping_add` native LLVM `SLIME_GPU_METAL` RPC test exercising
//!    the live `socketpair`/`stat`/`SO_NOSIGPIPE` path on `/usr/bin/true` and `/tmp`.

#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;

use slime_check::{Edition, PointerWidth};
use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target};
use slime_vm::{Value, Vm};

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn metal_bin() -> PathBuf {
    if let Ok(p) = std::env::var("SLIME_GPU_METAL") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return pb;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.slime-local/targets/rev-w03-r2/slime_gpu_metal")
}

struct EnvGuard(Vec<(String, Option<std::ffi::OsString>)>);
impl EnvGuard {
    fn set(pairs: &[(&str, Option<&str>)]) -> Self {
        let prev = pairs
            .iter()
            .map(|(k, _)| ((*k).to_owned(), std::env::var_os(k)))
            .collect();
        for (k, v) in pairs {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
        Self(prev)
    }
}
impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, v) in self.0.drain(..).rev() {
            match v {
                Some(val) => std::env::set_var(&k, val),
                None => std::env::remove_var(&k),
            }
        }
    }
}

fn run_vm_fn(label: &str, src: &str, entry: &str) -> Result<Value, String> {
    let mir = support::compile_mir_opts(label, src, PointerWidth::W64, Edition::V05, None, false);
    let mut vm = Vm::new(&mir);
    vm.call_by_name(entry, vec![]).map_err(|e| format!("{e:?}"))
}

#[test]
fn fork_gpu_mut_borrow_clobber_must_not_swallow_overflow() {
    let rt = metal_bin();
    assert!(rt.is_file(), "slime_gpu_metal missing at {}", rt.display());
    let rt_s = rt.to_str().expect("utf8 path");

    let src = r#"
fn clobber(mut x: u32) {
    x = 4294967295u32
}

pub fn run_clobber() -> i32 {
    let out = forks(0u32, 1024u64) |mut s, i| {
        let _ = i
        let mut k: u32 = 0u32
        let mut once: u32 = 0u32
        while k < 10u32 {
            if once == 0u32 {
                once = 1u32
                clobber(mut k)
                k = k + 1u32
                break
            }
            k = k + 1u32
        }
        s = k
    }
    out[0usize].to_i32()
}
"#;
    let mir = support::compile_mir_opts("w03r2_clobber_meta", src, PointerWidth::W64, Edition::V05, None, false);
    eprintln!("clobber: fork_gpu_kernels={}", mir.fork_gpu_kernels.len());

    let _lk = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let cpu = {
        let _g = EnvGuard::set(&[("SLIME_FORKS_GPU", Some("0")), ("SLIME_GPU_METAL", Some(rt_s))]);
        run_vm_fn("w03r2_clobber_cpu", src, "run_clobber")
    };
    let auto = {
        let _g = EnvGuard::set(&[("SLIME_FORKS_GPU", Some("auto")), ("SLIME_GPU_METAL", Some(rt_s))]);
        run_vm_fn("w03r2_clobber_auto", src, "run_clobber")
    };
    assert!(cpu.is_err(), "control: CPU must trap IntegerOverflow, got {cpu:?}");
    assert!(
        auto.is_err(),
        "SOUNDNESS BYPASS: fork_gpu_fn_is_trap_free allowed &mut clobber of loop counter and GPU swallowed IntegerOverflow: {auto:?}"
    );
}

#[test]
fn fork_gpu_wrapping_add_broken_metal_exec_must_not_sigpipe() {
    let src = r#"
@copy
struct Seed { n: u32 }
pub fn run_sig_wrap() -> i32 {
    let w = Seed { n: 3u32 }
    let out = forks(w, 1024u64) |mut s, i| {
        s.n.wrapping_add(i.to_u32())
    }
    (out[1023usize] % 100u32).to_i32()
}
"#;
    let mir = support::compile_mir_opts("w03r2_wrap_sig", src, PointerWidth::W64, Edition::V05, None, false);
    assert_eq!(mir.fork_gpu_kernels.len(), 1, "wrapping_add fork must stay GPU-eligible");
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O0, ..Default::default() };
    let ir = emit_module(&mir, &opts).expect("emit_module");
    let dir = std::env::temp_dir().join(format!("slime_rev_w03r2_sig_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let ll = dir.join("mod.ll");
    let mc = dir.join("main.c");
    let bin = dir.join("bin");
    let harness = format!(
        "{}\n#include <stdint.h>\n#include <stdio.h>\nextern int32_t run_sig_wrap(void);\nint main(void) {{\n    printf(\"%d\\n\", run_sig_wrap());\n    return 0;\n}}\n",
        include_str!("sanitizer_trap.h")
    );
    fs::write(&ll, &ir.llvm_ir).expect("write ll");
    fs::write(&mc, &harness).expect("write c");
    let rt = support::rt_tasks_dir();
    let mut cmd = Command::new("clang");
    cmd.args(["-O1", "-g", "-Wno-override-module"])
        .arg(&ll)
        .arg(&mc)
        .arg("-std=c11")
        .arg("-I")
        .arg(&rt)
        .arg(rt.join("slime_tasks.c"));
    #[cfg(not(target_os = "windows"))]
    cmd.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer", "-lpthread", "-lm"]);
    cmd.arg("-o").arg(&bin);
    let build = cmd.output().expect("clang build");
    assert!(build.status.success(), "clang build failed:\n{}", String::from_utf8_lossy(&build.stderr));

    let true_bin = if PathBuf::from("/usr/bin/true").is_file() { "/usr/bin/true" } else { "/bin/true" };
    let auto_true = Command::new(&bin)
        .env("SLIME_FORKS_GPU", "auto")
        .env("SLIME_GPU_METAL", true_bin)
        .env("ASAN_OPTIONS", "halt_on_error=1:detect_leaks=0")
        .output()
        .expect("run auto true");
    let auto_dir = Command::new(&bin)
        .env("SLIME_FORKS_GPU", "auto")
        .env("SLIME_GPU_METAL", "/tmp")
        .env("ASAN_OPTIONS", "halt_on_error=1:detect_leaks=0")
        .output()
        .expect("run auto dir");
    let force_true = Command::new(&bin)
        .env("SLIME_FORKS_GPU", "1")
        .env("SLIME_GPU_METAL", true_bin)
        .env("ASAN_OPTIONS", "halt_on_error=1:detect_leaks=0")
        .output()
        .expect("run force true");
    let _ = fs::remove_dir_all(&dir);

    assert!(
        auto_true.status.success() && String::from_utf8_lossy(&auto_true.stdout).trim() == "26",
        "auto /usr/bin/true failed: {auto_true:?}"
    );
    assert!(
        auto_dir.status.success() && String::from_utf8_lossy(&auto_dir.stdout).trim() == "26",
        "auto /tmp failed: {auto_dir:?}"
    );
    assert!(
        force_true.status.code().is_some()
            && force_true.status.code() != Some(0)
            && String::from_utf8_lossy(&force_true.stderr).contains("[slime-forks-gpu] error:"),
        "force /usr/bin/true failed: {force_true:?}"
    );
}
