//! Independent adversarial review tests for `helium-w03-complete` (`558e8bd5`):
//! 1. Read-only non-view `Vec`/`String`/`columns` captures (local + param, empty, padded struct, mut reject).
//! 2. Padded struct `std430 == Abi` Metal GPU parity across VM, Cranelift JIT, and native LLVM.
//! 3. Subnormal `f32` silent divergence at `len == 1024` (`SLIME_FORKS_GPU=auto`).
//! 4. Integer `DivideByZero` and checked `i32` overflow traps inside GPU-eligible `forks(...)`.
//! 5. Broken `SLIME_GPU_METAL` (`/usr/bin/true` exiting immediately, `/tmp` directory) `SIGPIPE` check in native LLVM.
//! 6. 28-capture `forks(...)` exceeding Metal's 30-buffer binding limit.

#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

use std::fs;
use std::path::PathBuf;
use std::process::Command;
#[cfg(target_os = "macos")]
use std::sync::Mutex;

use slime_check::{Edition, PointerWidth};
#[cfg(target_os = "macos")]
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target};
#[cfg(target_os = "macos")]
use slime_vm::{Value, Vm};

#[cfg(target_os = "macos")]
static ENV_LOCK: Mutex<()> = Mutex::new(());

#[cfg(target_os = "macos")]
fn metal_bin() -> PathBuf {
    if let Ok(p) = std::env::var("SLIME_GPU_METAL") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return pb;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.slime-local/targets/rev-w03-complete/slime_gpu_metal")
}

#[cfg(target_os = "macos")]
struct EnvGuard(Vec<(String, Option<std::ffi::OsString>)>);
#[cfg(target_os = "macos")]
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
#[cfg(target_os = "macos")]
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

fn build_native_harness(label: &str, src: &str, entry: &str) -> (PathBuf, PathBuf) {
    let mir = support::compile_mir_opts(label, src, PointerWidth::W64, Edition::V05, None, false);
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O0, ..Default::default() };
    let ir = emit_module(&mir, &opts).unwrap_or_else(|e| panic!("{label} emit_module: {e}"));
    let dir = std::env::temp_dir().join(format!("slime_rev_w03c_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let ll = dir.join("mod.ll");
    let mc = dir.join("main.c");
    let bin = dir.join("bin");
    let harness = format!(
        "{}\n#include <stdint.h>\n#include <stdio.h>\nextern int32_t {entry}(void);\nint main(void) {{\n    printf(\"%d\\n\", {entry}());\n    return 0;\n}}\n",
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
    assert!(build.status.success(), "{label} clang build failed:\n{}", String::from_utf8_lossy(&build.stderr));
    (dir, bin)
}

#[cfg(target_os = "macos")]
fn run_vm_fn(label: &str, src: &str, entry: &str) -> Result<Value, String> {
    let mir = support::compile_mir_opts(label, src, PointerWidth::W64, Edition::V05, None, false);
    let mut vm = Vm::new(&mir);
    vm.call_by_name(entry, vec![]).map_err(|e| format!("{e:?}"))
}

#[cfg(target_os = "macos")]
fn run_jit_fn(label: &str, src: &str, entry: &str) -> Result<Value, String> {
    let mir = support::compile_mir_opts(label, src, PointerWidth::W64, Edition::V05, None, false);
    let mut sess = LiveSession::new(
        mir,
        JitOptions { verify_mode: VerifyMode::Structural, verify_memory: true, ..Default::default() },
    )
    .map_err(|e| format!("{e:?}"))?;
    sess.call_by_name(entry, vec![]).map_err(|e| format!("{e:?}"))
}

#[test]
fn ro_nonview_captures_local_param_empty_padded_and_mut_reject() {
    let src = r#"
@copy
struct Seed { base: u64 }
@copy
struct PaddedRow { a: u32, b: u64, c: i32 }

fn with_params(xs: Vec<u64>, label: String, rows: columns<PaddedRow>) -> i32 {
    let s = Seed { base: 10u64 }
    let empty_v: Vec<u64> = Vec.new()
    let empty_s: String = String.new()
    let out = forks(s, 4u64) |mut w, i| {
        let mut acc = w.base + i
        if !xs.is_empty() {
            acc += xs[(i % xs.len().to_u64()).to_usize()] + xs.len().to_u64()
        }
        if !empty_v.is_empty() { acc += 999u64 }
        acc += label.len().to_u64() + empty_s.len().to_u64()
        if !rows.is_empty() {
            let idx = (i % rows.len().to_u64()).to_usize()
            let r = rows[idx]
            acc += rows[idx].b + r.a.to_u64()
        }
        acc
    }
    let mut sum = 0u64
    for v in out { sum += v }
    sum.to_i32()
}

pub fn run_all() -> i32 {
    let mut xs: Vec<u64> = Vec.new()
    xs.push(3u64)
    xs.push(7u64)
    let mut rows = columns.<PaddedRow>.new()
    rows.push(PaddedRow { a: 1u32, b: 100u64, c: -5i32 })
    rows.push(PaddedRow { a: 2u32, b: 200u64, c: -9i32 })
    let mut label = String.new()
    label.push_str("abcd")
    let s = Seed { base: 1u64 }
    let local_out = forks(s, 3u64) |mut w, i| {
        let xi = (i % xs.len().to_u64()).to_usize()
        let ri = (i % rows.len().to_u64()).to_usize()
        w.base + xs[xi] + label.len().to_u64() + rows[ri].b
    }
    let mut lsum = 0u64
    for v in local_out { lsum += v }
    // local: (1+3+4+100) + (1+7+4+200) + (1+3+4+100) = 108 + 212 + 108 = 428
    // param: (10+0+5+4+101) + (10+1+9+4+202) + (10+2+5+4+101) + (10+3+9+4+202) = 120+226+122+228 = 696
    // total: 428 + 696 = 1124
    lsum.to_i32() + with_params(xs, label, rows)
}
"#;
    let mir = support::compile_mir_opts("w03c_ro_caps", src, PointerWidth::W64, Edition::V05, None, false);
    assert!(
        mir.fork_gpu_kernels.is_empty(),
        "forks with ro_view_caps must not attach GPU kernel metadata"
    );
    support::run_4_backends_i32("w03c_ro_caps", src, &[("run_all", 1124)], true);

    // Mutating captured Vec/String/columns must still be rejected with E0421.
    for (name, bad) in [
        (
            "vec_mut",
            "pub fn bad() { let mut xs: Vec<u64> = Vec.new(); xs.push(1u64); let _out = forks(0u64, 2u64) |mut w, i| { xs.push(i); w } }",
        ),
        (
            "str_mut",
            "pub fn bad() { let mut s: String = String.new(); s.push_str(\"hi\"); let _out = forks(0u64, 2u64) |mut w, i| { s.push_str(\"x\"); w + i } }",
        ),
        (
            "cols_mut",
            "@copy struct R { a: u32 }\npub fn bad() { let mut c = columns.<R>.new(); let _out = forks(0u64, 2u64) |mut w, i| { c.push(R { a: i.to_u32() }); w } }",
        ),
    ] {
        let diags = support::diag_codes(&support::check_diags(bad, Edition::V05, None, false));
        assert!(diags.iter().any(|c| c == "E0421"), "{name} expected E0421, got {diags:?}");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn fork_gpu_padded_struct_exact_parity_across_vm_jit_native() {
    let rt = metal_bin();
    assert!(rt.is_file(), "slime_gpu_metal missing at {}", rt.display());
    let rt_s = rt.to_str().expect("utf8 path");

    let src = r#"
@copy
struct Padded { a: u32, b: u64, c: i32 }
pub fn run_pad() -> i32 {
    let w = Padded { a: 7u32, b: 1000u64, c: -3i32 }
    let cap = Padded { a: 5u32, b: 200u64, c: 11i32 }
    let out = forks(w, 1024u64) |mut s, i| {
        let k = i.to_u32()
        Padded {
            a: s.a ^ k ^ cap.a,
            b: s.b + i * 3u64 + cap.b,
            c: s.c + cap.c - (k % 17u32).to_i32(),
        }
    }
    let mut h = 0u64
    for j in 0usize..out.len() {
        h = h ^ out[j].a.to_u64()
        h = h + out[j].b
        h = h ^ (out[j].c + 100i32).to_u64()
    }
    (h & 0x7fff_ffffu64).to_i32()
}
"#;
    let _lk = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mir_pad = support::compile_mir_opts("w03c_pad_meta", src, PointerWidth::W64, Edition::V05, None, false);
    eprintln!("padded_struct: fork_gpu_kernels={}", mir_pad.fork_gpu_kernels.len());
    let cpu_i = {
        let _g = EnvGuard::set(&[("SLIME_FORKS_GPU", Some("0")), ("SLIME_GPU_METAL", Some(rt_s))]);
        support::as_i32(run_vm_fn("w03c_pad_vm_cpu", src, "run_pad").expect("vm cpu"))
    };
    let vm_b = slime_vm::fork_gpu::dispatch_count();
    let gpu_vm = {
        let _g = EnvGuard::set(&[("SLIME_FORKS_GPU", Some("1")), ("SLIME_GPU_METAL", Some(rt_s))]);
        support::as_i32(run_vm_fn("w03c_pad_vm_gpu", src, "run_pad").expect("vm gpu"))
    };
    let vm_a = slime_vm::fork_gpu::dispatch_count();
    let gpu_jit = {
        let _g = EnvGuard::set(&[("SLIME_FORKS_GPU", Some("1")), ("SLIME_GPU_METAL", Some(rt_s))]);
        support::as_i32(run_jit_fn("w03c_pad_jit_gpu", src, "run_pad").expect("jit gpu"))
    };
    let jit_a = slime_vm::fork_gpu::dispatch_count();
    eprintln!("padded_struct: vm_dispatched={} jit_dispatched={}", vm_a - vm_b, jit_a - vm_a);
    assert_eq!(gpu_vm, cpu_i, "VM GPU mismatch vs CPU");
    assert_eq!(gpu_jit, cpu_i, "JIT GPU mismatch vs CPU");

    let (dir, exe) = build_native_harness("w03c_pad_nat", src, "run_pad");
    let nat_cpu = Command::new(&exe)
        .env("SLIME_FORKS_GPU", "0")
        .env("SLIME_GPU_METAL", rt_s)
        .env("ASAN_OPTIONS", "halt_on_error=1:detect_leaks=0")
        .output()
        .expect("run nat cpu");
    let nat_gpu = Command::new(&exe)
        .env("SLIME_FORKS_GPU", "1")
        .env("SLIME_FORKS_GPU_TRACE", "1")
        .env("SLIME_GPU_METAL", rt_s)
        .env("ASAN_OPTIONS", "halt_on_error=1:detect_leaks=0")
        .output()
        .expect("run nat gpu");
    let _ = fs::remove_dir_all(&dir);
    assert!(nat_cpu.status.success(), "nat cpu failed: {nat_cpu:?}");
    assert!(nat_gpu.status.success(), "nat gpu failed: {nat_gpu:?}");
    assert_eq!(String::from_utf8_lossy(&nat_cpu.stdout).trim(), cpu_i.to_string(), "nat cpu mismatch");
    assert_eq!(String::from_utf8_lossy(&nat_gpu.stdout).trim(), cpu_i.to_string(), "nat gpu mismatch");
    assert_eq!(
        String::from_utf8_lossy(&nat_gpu.stderr).matches("[slime-forks-gpu] backend=metal").count(),
        mir_pad.fork_gpu_kernels.len(),
        "native Metal dispatch trace mismatch (kernel_count={}), stderr={}",
        mir_pad.fork_gpu_kernels.len(),
        String::from_utf8_lossy(&nat_gpu.stderr)
    );
}

#[cfg(target_os = "macos")]
#[test]
fn fork_gpu_subnormal_f32_auto_must_match_cpu() {
    let rt = metal_bin();
    assert!(rt.is_file(), "slime_gpu_metal missing at {}", rt.display());
    let rt_s = rt.to_str().expect("utf8 path");
    let sub_src = r#"
@copy
struct FSeed { x: f32, y: f32 }
pub fn run_sub() -> i32 {
    let w = FSeed { x: f32.from_bits(1u32), y: f32.from_bits(0x0040_0002u32) }
    let out = forks(w, 1024u64) |mut s, i| {
        let _ = i
        let a = (s.x * 2.0f32).to_bits()
        let b = (s.y * 0.5f32).to_bits()
        a ^ (b << 4u32)
    }
    out[0usize].to_i32()
}
"#;
    let _lk = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let sub_cpu = {
        let _g = EnvGuard::set(&[("SLIME_FORKS_GPU", Some("0")), ("SLIME_GPU_METAL", Some(rt_s))]);
        support::as_i32(run_vm_fn("w03c_sub_cpu", sub_src, "run_sub").expect("sub cpu"))
    };
    let before = slime_vm::fork_gpu::dispatch_count();
    let sub_auto = {
        let _g = EnvGuard::set(&[("SLIME_FORKS_GPU", Some("auto")), ("SLIME_GPU_METAL", Some(rt_s))]);
        support::as_i32(run_vm_fn("w03c_sub_auto", sub_src, "run_sub").expect("sub auto"))
    };
    let after = slime_vm::fork_gpu::dispatch_count();
    assert_eq!(sub_cpu, 2 ^ (0x0020_0001u32 << 4) as i32, "control: CPU subnormal exact bits");
    assert_eq!(
        sub_auto, sub_cpu,
        "SILENT DIVERGENCE at len=1024 auto GPU dispatch (dispatched={}): subnormal f32 got {sub_auto:#x} vs CPU {sub_cpu:#x}",
        after - before
    );
    eprintln!("subnormal_f32_auto: dispatched={} cpu={sub_cpu:#x} auto={sub_auto:#x}", after - before);
}

#[cfg(target_os = "macos")]
#[test]
fn fork_gpu_div0_trap_must_match_cpu() {
    let rt = metal_bin();
    assert!(rt.is_file(), "slime_gpu_metal missing at {}", rt.display());
    let rt_s = rt.to_str().expect("utf8 path");
    let div0_src = r#"
@copy
struct Seed { n: u32 }
pub fn run_div0() -> i32 {
    let w = Seed { n: 100u32 }
    let out = forks(w, 1024u64) |mut s, i| {
        let d = i.to_u32() % 512u32
        s.n / d
    }
    out[1usize].to_i32()
}
"#;
    let _lk = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let div0_cpu = {
        let _g = EnvGuard::set(&[("SLIME_FORKS_GPU", Some("0")), ("SLIME_GPU_METAL", Some(rt_s))]);
        run_vm_fn("w03c_div0_cpu", div0_src, "run_div0")
    };
    let div0_gpu = {
        let _g = EnvGuard::set(&[("SLIME_FORKS_GPU", Some("1")), ("SLIME_GPU_METAL", Some(rt_s))]);
        run_vm_fn("w03c_div0_gpu", div0_src, "run_div0")
    };
    assert!(div0_cpu.is_err(), "control: CPU div0 must trap");
    assert!(
        div0_gpu.is_err(),
        "GPU auto-dispatch SWALLOWED DivideByZero trap and returned {div0_gpu:?}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn fork_gpu_i32_overflow_trap_must_match_cpu() {
    let rt = metal_bin();
    assert!(rt.is_file(), "slime_gpu_metal missing at {}", rt.display());
    let rt_s = rt.to_str().expect("utf8 path");
    let ovf_src = r#"
@copy
struct Seed { n: i32 }
pub fn run_ovf() -> i32 {
    let w = Seed { n: 2147483640i32 }
    let out = forks(w, 1024u64) |mut s, i| {
        s.n + i.to_i32()
    }
    out[10usize]
}
"#;
    let _lk = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ovf_cpu = {
        let _g = EnvGuard::set(&[("SLIME_FORKS_GPU", Some("0")), ("SLIME_GPU_METAL", Some(rt_s))]);
        run_vm_fn("w03c_ovf_cpu", ovf_src, "run_ovf")
    };
    let ovf_gpu = {
        let _g = EnvGuard::set(&[("SLIME_FORKS_GPU", Some("1")), ("SLIME_GPU_METAL", Some(rt_s))]);
        run_vm_fn("w03c_ovf_gpu", ovf_src, "run_ovf")
    };
    assert!(ovf_cpu.is_err(), "control: CPU i32 overflow must trap");
    assert!(
        ovf_gpu.is_err(),
        "GPU auto-dispatch SWALLOWED IntegerOverflow trap and returned {ovf_gpu:?}"
    );
}

#[test]
fn fork_gpu_native_broken_metal_exec_must_not_sigpipe() {
    let src = r#"
@copy
struct Seed { n: u32 }
pub fn run_sig() -> i32 {
    let w = Seed { n: 3u32 }
    let out = forks(w, 1024u64) |mut s, i| {
        s.n.wrapping_add(i.to_u32())
    }
    (out[1023usize] % 100u32).to_i32()
}
"#;
    let (dir, exe) = build_native_harness("w03c_sigpipe", src, "run_sig");
    let true_bin = if PathBuf::from("/usr/bin/true").is_file() { "/usr/bin/true" } else { "/bin/true" };
    let auto_true = Command::new(&exe)
        .env("SLIME_FORKS_GPU", "auto")
        .env("SLIME_GPU_METAL", true_bin)
        .env("ASAN_OPTIONS", "halt_on_error=1:detect_leaks=0")
        .output()
        .expect("run auto /usr/bin/true");
    let auto_dir = Command::new(&exe)
        .env("SLIME_FORKS_GPU", "auto")
        .env("SLIME_GPU_METAL", "/tmp")
        .env("ASAN_OPTIONS", "halt_on_error=1:detect_leaks=0")
        .output()
        .expect("run auto /tmp");
    let force_true = Command::new(&exe)
        .env("SLIME_FORKS_GPU", "1")
        .env("SLIME_GPU_METAL", true_bin)
        .env("ASAN_OPTIONS", "halt_on_error=1:detect_leaks=0")
        .output()
        .expect("run force /usr/bin/true");
    let _ = fs::remove_dir_all(&dir);

    let ok_auto_true = auto_true.status.success() && String::from_utf8_lossy(&auto_true.stdout).trim() == "26";
    let ok_auto_dir = auto_dir.status.success() && String::from_utf8_lossy(&auto_dir.stdout).trim() == "26";
    let ok_force_true = force_true.status.code().is_some() && force_true.status.code() != Some(0);
    assert!(
        ok_auto_true && ok_auto_dir && ok_force_true,
        "broken SLIME_GPU_METAL handling failed:\n  auto /usr/bin/true: {auto_true:?}\n  auto /tmp: {auto_dir:?}\n  force /usr/bin/true: {force_true:?}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn fork_gpu_28_captures_auto_must_match_cpu() {
    let rt = metal_bin();
    assert!(rt.is_file(), "slime_gpu_metal missing at {}", rt.display());
    let rt_s = rt.to_str().expect("utf8 path");

    let mut decls = String::new();
    let mut sum_expr = String::from("s.n + i.to_u32()");
    for k in 0..28 {
        decls.push_str(&format!("    let c{k}: u32 = {}u32\n", k + 1));
        sum_expr.push_str(&format!(" + c{k}"));
    }
    let src = format!(
        "@copy\nstruct Seed {{ n: u32 }}\npub fn run_28() -> i32 {{\n{decls}    let w = Seed {{ n: 0u32 }}\n    let out = forks(w, 1024u64) |mut s, i| {{\n        {sum_expr}\n    }}\n    out[10usize].to_i32()\n}}\n"
    );
    // sum(1..=28) = 406, + 10 = 416
    let _lk = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let cpu = {
        let _g = EnvGuard::set(&[("SLIME_FORKS_GPU", Some("0")), ("SLIME_GPU_METAL", Some(rt_s))]);
        support::as_i32(run_vm_fn("w03c_28_cpu", &src, "run_28").expect("28 cpu"))
    };
    let before = slime_vm::fork_gpu::dispatch_count();
    let auto = {
        let _g = EnvGuard::set(&[("SLIME_FORKS_GPU", Some("auto")), ("SLIME_GPU_METAL", Some(rt_s))]);
        run_vm_fn("w03c_28_auto", &src, "run_28")
    };
    let after = slime_vm::fork_gpu::dispatch_count();
    let mir28 = support::compile_mir_opts("w03c_28_meta", &src, PointerWidth::W64, Edition::V05, None, false);
    eprintln!(
        "28_captures: kernel_count={} dispatched={} auto={auto:?}",
        mir28.fork_gpu_kernels.len(),
        after - before
    );
    let force = {
        let _g = EnvGuard::set(&[("SLIME_FORKS_GPU", Some("1")), ("SLIME_GPU_METAL", Some(rt_s))]);
        run_vm_fn("w03c_28_force", &src, "run_28")
    };
    eprintln!("28_captures force={force:?}");
    assert_eq!(cpu, 416);
    assert_eq!(
        auto.as_ref().map(|v| support::as_i32(v.clone())).ok(),
        Some(416),
        "28-capture fork in auto mode failed instead of falling back to CPU or succeeding: {auto:?}"
    );
}
