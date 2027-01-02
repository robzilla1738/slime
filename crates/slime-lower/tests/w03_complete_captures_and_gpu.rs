//! TDD suite for W03 complete in-tree gaps:
//! 1. Read-only non-view `Vec<T>`, `String`, and `columns<T>` captures in parallel `forks(...)`
//!    workers (both local owners and implicit-ref params) across VM, verified Cranelift JIT,
//!    LLVM native (ASan/UBSan), and Wasm32.
//! 2. Automatic runtime GPU dispatch inside VM, Cranelift JIT, and native LLVM when a
//!    `forks(...)` body qualifies for GPU execution, with deterministic CPU fallback when
//!    ineligible or unset and fail-closed error when `SLIME_FORKS_GPU=1`.

#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

use slime_check::{Edition, PointerWidth};
use slime_mir::MirIntrinsic;

fn par_write_maps(mir: &slime_mir::Module) -> usize {
    mir.functions
        .iter()
        .filter(|f| {
            matches!(
                &f.intrinsic,
                Some(MirIntrinsic::ParForReduce { disjoint_writes: Some(w), .. })
                    if w.write_fields.len() == 1
            )
        })
        .count()
}

#[test]
fn passing_control_view_captures_stay_parallel() {
    let src = r#"
pub fn ctrl() -> i32 {
    let arr = [3u64, 5u64, 7u64]
    let v = arr[..]
    let out = forks(1u64, 6u64) |mut w, i| {
        w += v[(i % 3u64).to_usize()]
    }
    (out[0usize] + out[5usize]).to_i32()
}
"#;
    let mir = support::compile_mir_opts("w03c_ctrl", src, PointerWidth::W64, Edition::V05, None, false);
    assert_eq!(par_write_maps(&mir), 1);
    support::run_4_backends_i32("w03c_ctrl", src, &[("ctrl", 12)], true);
}

#[test]
fn non_view_vec_capture_dispatches_parallel_across_4_backends() {
    let src = r#"
fn helper(xs: Vec<u64>) -> i32 {
    let out = forks(10u64, 8u64) |mut w, i| {
        let idx = (i % xs.len().to_u64()).to_usize()
        let v = xs[idx]
        w += v + xs.len().to_u64()
    }
    let mut sum = 0u64
    for v in out { sum += v }
    sum.to_i32()
}
pub fn run_vec_local() -> i32 {
    let mut xs: Vec<u64> = Vec.new()
    xs.push(2u64)
    xs.push(4u64)
    xs.push(6u64)
    let out = forks(1u64, 6u64) |mut w, i| {
        let s = xs[..]
        if !xs.is_empty() {
            w += s[(i % xs.len().to_u64()).to_usize()] + xs[(i % 3u64).to_usize()]
        }
    }
    let mut sum = 0u64
    for v in out { sum += v }
    sum.to_i32()
}
pub fn run_vec_param() -> i32 {
    let mut xs: Vec<u64> = Vec.new()
    xs.push(1u64)
    xs.push(3u64)
    helper(xs)
}
"#;
    let mir = support::compile_mir_opts("w03c_vec", src, PointerWidth::W64, Edition::V05, None, false);
    assert_eq!(
        par_write_maps(&mir),
        2,
        "expected both local Vec and param Vec forks() to parallelize via read-only view borrowing"
    );
    // run_vec_local: i=0..6, 1 + 2*xs[i%3] -> (5 + 9 + 13) * 2 = 54.
    // run_vec_param: i=0..8, 10 + 2 + xs[i%2] -> 4*(13 + 15) = 112.
    support::run_4_backends_i32(
        "w03c_vec",
        src,
        &[("run_vec_local", 54), ("run_vec_param", 112)],
        true,
    );
}

#[test]
fn non_view_string_capture_dispatches_parallel_across_4_backends() {
    let src = r#"
fn str_helper(tag: String) -> i32 {
    let out = forks(0u64, 4u64) |mut w, i| {
        let bonus = if tag.starts_with("sl") { 10u64 } else { 0u64 }
        w = tag.len().to_u64() + bonus + i
    }
    let mut sum = 0u64
    for v in out { sum += v }
    sum.to_i32()
}
pub fn run_str_local() -> i32 {
    let mut s: String = String.new()
    s.push_str("abcde")
    let out = forks(1u64, 4u64) |mut w, i| {
        let b = s.as_str().bytes()
        w += s.len().to_u64() + b[(i % 5u64).to_usize()].to_u64()
    }
    let mut sum = 0u64
    for v in out { sum += v }
    sum.to_i32()
}
pub fn run_str_param() -> i32 {
    let mut s: String = String.new()
    s.push_str("slime")
    str_helper(s)
}
"#;
    let mir = support::compile_mir_opts("w03c_str", src, PointerWidth::W64, Edition::V05, None, false);
    assert_eq!(
        par_write_maps(&mir),
        2,
        "expected both local String and param String forks() to parallelize via read-only view borrowing"
    );
    // run_str_local: b = [97,98,99,100,101], i=0..4 -> 4*(1 + 5) + (97+98+99+100) = 24 + 394 = 418.
    // run_str_param: i=0..4 -> (5+10)*4 + (0+1+2+3) = 66.
    support::run_4_backends_i32(
        "w03c_str",
        src,
        &[("run_str_local", 418), ("run_str_param", 66)],
        true,
    );
}

#[test]
fn non_view_columns_capture_dispatches_parallel_across_4_backends() {
    let src = r#"
@copy
struct Row { a: u32, b: u32 }
fn cols_helper(cols: columns<Row>) -> i32 {
    let out = forks(0u32, 6u64) |mut w, i| {
        let idx = (i % cols.len().to_u64()).to_usize()
        let r = cols[idx]
        w = r.a + r.b
    }
    let mut sum = 0u32
    for v in out { sum += v }
    sum.to_i32()
}
pub fn run_cols_local() -> i32 {
    let mut cols = columns.<Row>.new()
    cols.push(Row { a: 2u32, b: 10u32 })
    cols.push(Row { a: 5u32, b: 20u32 })
    let out = forks(1u32, 4u64) |mut w, i| {
        let idx = (i % cols.len().to_u64()).to_usize()
        if !cols.is_empty() {
            w += cols[idx].a + cols[idx].b
        }
    }
    let mut sum = 0u32
    for v in out { sum += v }
    sum.to_i32()
}
pub fn run_cols_param() -> i32 {
    let mut cols = columns.<Row>.new()
    cols.push(Row { a: 3u32, b: 4u32 })
    cols.push(Row { a: 6u32, b: 8u32 })
    cols_helper(cols)
}
"#;
    let mir = support::compile_mir_opts("w03c_cols", src, PointerWidth::W64, Edition::V05, None, false);
    assert_eq!(
        par_write_maps(&mir),
        2,
        "expected both local columns<T> and param columns<T> forks() to parallelize via read-only view borrowing"
    );
    // run_cols_local: (1+12 + 1+25) * 2 = 78.
    // run_cols_param: (7 + 14) * 3 = 63.
    support::run_4_backends_i32(
        "w03c_cols",
        src,
        &[("run_cols_local", 78), ("run_cols_param", 63)],
        true,
    );
}

#[test]
fn non_view_capture_mutation_stays_rejected() {
    let bad_vec = r#"
pub fn bad() {
    let mut xs: Vec<u64> = Vec.new()
    xs.push(1u64)
    let _out = forks(0u64, 2u64) |mut w, i| {
        xs.push(i)
        w += i
    }
}
"#;
    let diags = support::check_diags(bad_vec, Edition::V05, None, false);
    let codes = support::diag_codes(&diags);
    assert!(
        codes.iter().any(|c| c == "E0421"),
        "expected E0421 on mutating Vec inside forks, got {codes:?}: {diags:?}"
    );
}

#[test]
fn auto_runtime_gpu_dispatch_vm_jit_native_and_controls() {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
    use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target};
    use slime_vm::{Value, Vm};

    struct EnvGuard {
        saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }
    impl EnvGuard {
        fn new(keys: &[&'static str]) -> Self {
            Self {
                saved: keys.iter().map(|&k| (k, std::env::var_os(k))).collect(),
            }
        }
        fn set(&self, k: &str, v: &str) {
            std::env::set_var(k, v);
        }
        fn remove(&self, k: &str) {
            std::env::remove_var(k);
        }
    }
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (k, v) in self.saved.drain(..) {
                match v {
                    Some(val) => std::env::set_var(k, val),
                    None => std::env::remove_var(k),
                }
            }
        }
    }

    let src = r#"
@copy
struct Ball { px: f32, vx: f32 }

fn integrate(mut b: Ball, steps: u32, bias: f32) -> f32 {
    let dt: f32 = 0.015625f32
    let mut k: u32 = 0u32
    while k < steps {
        b.px = b.px + b.vx * dt
        b.vx = b.vx - bias * dt
        k = k + 1u32
    }
    b.px
}

pub fn run_gpu_fork() -> u32 {
    let w = Ball { px: 1.0f32, vx: 0.0f32 }
    let bias: f32 = 0.25f32
    let out = forks(w, 2048u64) |mut s, i| {
        s.vx = bias + 0.001f32 * i.to_u32().to_f32()
        integrate(mut s, 16u32, bias)
    }
    if out.len() != 2048usize { return 0u32 }
    let mut h: u32 = 0x811c9dc5u32
    for j in 0usize..out.len() {
        h = (h ^ out[j].to_bits()).wrapping_mul(0x01000193u32)
    }
    h
}

pub fn eval_one(i: u32) -> u32 {
    let mut w = Ball { px: 1.0f32, vx: 0.25f32 + 0.001f32 * i.to_f32() }
    integrate(mut w, 16u32, 0.25f32).to_bits()
}

pub fn run_ineligible_vec() -> i32 {
    let out = forks(0u32, 2048u64) |mut w, i| {
        let mut tmp: Vec<u32> = Vec.with_capacity(1usize)
        tmp.push(i.to_u32())
        w = tmp[0usize]
    }
    out[2047usize].to_i32()
}
"#;
    let mir = support::compile_mir_opts("w03c_gpu_rt", src, PointerWidth::W64, Edition::V05, None, false);
    assert_eq!(
        mir.fork_gpu_kernels.len(),
        1,
        "expected exactly 1 ForkGpuKernel metadata entry (ineligible Vec fork must stay CPU-only)"
    );
    assert!(mir.fork_gpu_kernels[0].msl_source.starts_with("#pragma clang fp contract(off)\n"));

    let mut ref_vm = Vm::new(&mir);
    let mut ref_hash: u32 = 0x811c9dc5u32;
    for i in 0u32..2048 {
        let Value::U32(b) = ref_vm.call_by_name("eval_one", vec![Value::U32(i)]).expect("eval_one") else {
            panic!("expected u32");
        };
        ref_hash = (ref_hash ^ b).wrapping_mul(0x01000193u32);
    }
    let expected = ref_hash;

    let env = EnvGuard::new(&[
        "SLIME_FORKS_GPU",
        "SLIME_FORKS_GPU_MIN",
        "SLIME_FORKS_GPU_TRACE",
        "SLIME_GPU_METAL",
    ]);
    let metal_rt = std::env::var_os("SLIME_GPU_METAL")
        .map(PathBuf::from)
        .filter(|p| p.is_file());

    // 1. Explicit CPU control: SLIME_FORKS_GPU=0 must never dispatch GPU.
    env.set("SLIME_FORKS_GPU", "0");
    env.remove("SLIME_FORKS_GPU_MIN");
    let c0 = slime_vm::fork_gpu::dispatch_count();
    let mut vm_cpu = Vm::new(&mir);
    assert_eq!(vm_cpu.call_by_name("run_gpu_fork", vec![]).expect("vm cpu"), Value::U32(expected));
    assert_eq!(vm_cpu.call_by_name("run_ineligible_vec", vec![]).expect("vm vec"), Value::I32(2047));
    assert_eq!(vm_cpu.alloc_count, vm_cpu.free_count);
    assert_eq!(slime_vm::fork_gpu::dispatch_count(), c0, "SLIME_FORKS_GPU=0 must not dispatch GPU");

    // 2. Auto-threshold fallback control: len=2048 < MIN=4096 must stay on CPU.
    env.set("SLIME_FORKS_GPU", "auto");
    env.set("SLIME_FORKS_GPU_MIN", "4096");
    let c_auto = slime_vm::fork_gpu::dispatch_count();
    let mut vm_auto = Vm::new(&mir);
    assert_eq!(vm_auto.call_by_name("run_gpu_fork", vec![]).expect("vm auto"), Value::U32(expected));
    assert_eq!(slime_vm::fork_gpu::dispatch_count(), c_auto, "len < SLIME_FORKS_GPU_MIN must fall back to CPU");

    // 3. Fail-closed control: SLIME_FORKS_GPU=1 with missing runtime must error (no silent fallback).
    env.set("SLIME_FORKS_GPU", "1");
    env.set("SLIME_GPU_METAL", "/nonexistent/slime_gpu_metal");
    let mut vm_fail = Vm::new(&mir);
    assert!(
        vm_fail.call_by_name("run_gpu_fork", vec![]).is_err(),
        "VM must fail closed when SLIME_FORKS_GPU=1 and SLIME_GPU_METAL is missing"
    );
    let mut jit_fail = LiveSession::new(
        mir.clone(),
        JitOptions { verify_mode: VerifyMode::Structural, verify_memory: true, ..Default::default() },
    )
    .expect("jit fail compile");
    assert!(
        jit_fail.call_by_name("run_gpu_fork", vec![]).is_err(),
        "Cranelift JIT must fail closed when SLIME_FORKS_GPU=1 and SLIME_GPU_METAL is missing"
    );

    // Build native LLVM binary once (ASan+UBSan on non-Windows).
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O0, ..Default::default() };
    let ir = emit_module(&mir, &opts).expect("emit native IR");
    let dir = std::env::temp_dir().join(format!("slime_w03c_gpu_native_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let ll = dir.join("mod.ll");
    let mc = dir.join("main.c");
    let bin = dir.join("bin");
    let harness = format!(
        "{}\n#include <stdint.h>\n#include <stdio.h>\nextern uint32_t run_gpu_fork(void);\nextern int32_t run_ineligible_vec(void);\nint main(void) {{\n    uint32_t g = run_gpu_fork();\n    int32_t v = run_ineligible_vec();\n    printf(\"%u %d\\n\", g, v);\n    return (g == {expected}u && v == 2047) ? 0 : 1;\n}}\n",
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
    assert!(build.status.success(), "native GPU build failed:\n{}", String::from_utf8_lossy(&build.stderr));

    // Native CPU control
    let n_cpu = Command::new(&bin)
        .env("SLIME_FORKS_GPU", "0")
        .env("ASAN_OPTIONS", "halt_on_error=1:detect_leaks=0")
        .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
        .output()
        .expect("run native cpu");
    assert!(n_cpu.status.success(), "native CPU failed: {}", String::from_utf8_lossy(&n_cpu.stderr));

    // Native fail-closed control
    #[cfg(not(target_os = "windows"))]
    {
        let n_fail = Command::new(&bin)
            .env("SLIME_FORKS_GPU", "1")
            .env("SLIME_GPU_METAL", "/nonexistent/slime_gpu_metal")
            .env("ASAN_OPTIONS", "halt_on_error=1:detect_leaks=0")
            .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
            .output()
            .expect("run native fail-closed");
        let n_err = String::from_utf8_lossy(&n_fail.stderr);
        assert!(
            !n_fail.status.success() && n_err.contains("[slime-forks-gpu] error:"),
            "native LLVM must fail closed when SLIME_FORKS_GPU=1 and SLIME_GPU_METAL is missing, status={:?} stderr={n_err}",
            n_fail.status
        );
        // S_ISREG + SO_NOSIGPIPE / MSG_NOSIGNAL controls on a genuinely GPU-eligible kernel.
        let true_bin = if PathBuf::from("/usr/bin/true").is_file() { "/usr/bin/true" } else { "/bin/true" };
        let auto_true = Command::new(&bin)
            .env("SLIME_FORKS_GPU", "auto")
            .env("SLIME_GPU_METAL", true_bin)
            .env("ASAN_OPTIONS", "halt_on_error=1:detect_leaks=0")
            .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
            .output()
            .expect("run native auto /usr/bin/true");
        assert!(
            auto_true.status.success() && String::from_utf8_lossy(&auto_true.stdout).trim() == format!("{expected} 2047"),
            "native auto /usr/bin/true must fall back cleanly to CPU without SIGPIPE: {auto_true:?}"
        );
        let auto_dir = Command::new(&bin)
            .env("SLIME_FORKS_GPU", "auto")
            .env("SLIME_GPU_METAL", "/tmp")
            .env("ASAN_OPTIONS", "halt_on_error=1:detect_leaks=0")
            .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
            .output()
            .expect("run native auto /tmp");
        assert!(
            auto_dir.status.success() && String::from_utf8_lossy(&auto_dir.stdout).trim() == format!("{expected} 2047"),
            "native auto /tmp must reject directory via S_ISREG and fall back to CPU: {auto_dir:?}"
        );
        let force_true = Command::new(&bin)
            .env("SLIME_FORKS_GPU", "1")
            .env("SLIME_GPU_METAL", true_bin)
            .env("ASAN_OPTIONS", "halt_on_error=1:detect_leaks=0")
            .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
            .output()
            .expect("run native force /usr/bin/true");
        let f_err = String::from_utf8_lossy(&force_true.stderr);
        assert!(
            force_true.status.code().is_some()
                && force_true.status.code() != Some(0)
                && f_err.contains("[slime-forks-gpu] error:"),
            "native force /usr/bin/true must exit cleanly non-zero without SIGPIPE: {force_true:?}"
        );
    }

    // 4. Live Metal GPU parity across VM, Cranelift JIT, and native LLVM.
    if let Some(rt_path) = metal_rt {
        env.set("SLIME_GPU_METAL", rt_path.to_str().expect("utf8 rt path"));
        env.set("SLIME_FORKS_GPU", "1");
        env.set("SLIME_FORKS_GPU_TRACE", "1");

        let before_vm = slime_vm::fork_gpu::dispatch_count();
        let mut vm_gpu = Vm::new(&mir);
        assert_eq!(vm_gpu.call_by_name("run_gpu_fork", vec![]).expect("vm gpu"), Value::U32(expected));
        assert_eq!(vm_gpu.call_by_name("run_ineligible_vec", vec![]).expect("vm gpu vec"), Value::I32(2047));
        assert_eq!(vm_gpu.alloc_count, vm_gpu.free_count);
        assert_eq!(
            slime_vm::fork_gpu::dispatch_count(),
            before_vm + 1,
            "VM must auto-dispatch exactly 1 GPU kernel (ineligible Vec fork must stay CPU)"
        );

        let before_jit = slime_vm::fork_gpu::dispatch_count();
        let mut jit_gpu = LiveSession::new(
            mir.clone(),
            JitOptions { verify_mode: VerifyMode::Structural, verify_memory: true, ..Default::default() },
        )
        .expect("jit gpu compile");
        assert_eq!(jit_gpu.call_by_name("run_gpu_fork", vec![]).expect("jit gpu"), Value::U32(expected));
        assert_eq!(jit_gpu.call_by_name("run_ineligible_vec", vec![]).expect("jit gpu vec"), Value::I32(2047));
        assert_eq!(
            slime_vm::fork_gpu::dispatch_count(),
            before_jit + 1,
            "Cranelift JIT must auto-dispatch exactly 1 GPU kernel"
        );

        #[cfg(not(target_os = "windows"))]
        {
            let n_gpu = Command::new(&bin)
                .env("SLIME_FORKS_GPU", "1")
                .env("SLIME_FORKS_GPU_TRACE", "1")
                .env("SLIME_GPU_METAL", &rt_path)
                .env("ASAN_OPTIONS", "halt_on_error=1:detect_leaks=0")
                .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
                .output()
                .expect("run native gpu");
            let n_out = String::from_utf8_lossy(&n_gpu.stdout);
            let n_err = String::from_utf8_lossy(&n_gpu.stderr);
            assert!(
                n_gpu.status.success(),
                "native Metal GPU run failed: status={:?} stdout={n_out} stderr={n_err}",
                n_gpu.status
            );
            assert_eq!(
                n_err.matches("[slime-forks-gpu] backend=metal").count(),
                1,
                "expected exactly 1 native Metal GPU trace line, got stderr={n_err}"
            );
            assert_eq!(n_out.trim(), format!("{expected} 2047"));
        }
    } else {
        eprintln!("SKIP live Metal auto-dispatch parity: SLIME_GPU_METAL not set");
    }
    let _ = fs::remove_dir_all(&dir);
}
