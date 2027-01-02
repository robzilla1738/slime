//! TDD suite for W03 remaining software gaps in surface `forks(start, n) |mut w, i| { ... }`:
//! - Read-only `columns<T>.project(...)` (`ColumnsView`) captures in parallel forks
//! - Nested immutable input shapes (`view struct` holding slices, nested `view struct`, narrow `[u16]`)
//! - Owned local state and owned `Vec<u64>` / `String` results with balanced alloc/free/drop accounting
//! - Read-only non-`@copy` parameter (`implicit_ref`) captures
//! - Surface `forks(...)` closure-to-GPU MIR lowering (`__fork_gpu_*` -> `lower_mir_fn_to_gpu` ->
//!   `compile_gpu_module` -> live Apple Metal GPU with `MATH_MODE safe`) with honest fallback for
//!   CPU-only forks and bit-exact parity across VM, verified JIT, LLVM native, and Wasm32.

#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

use std::path::PathBuf;

use slime_check::{Edition, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession};
use slime_gpu::{
    compile_gpu_module, BackendLimits, BufferDesc, BufferUsage, CompileOptions, DispatchMode,
    GpuBackendDriver, MemoryKind, NativeGpuDriver, QueueId,
};
use slime_lower::lower_mir_fn_to_gpu;
use slime_mir::passes::gpu::GpuTargetProfile;
use slime_mir::MirIntrinsic;
use slime_vm::{Value, Vm};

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

fn gpu_fork_kernels(mir: &slime_mir::Module) -> Vec<&slime_mir::Function> {
    mir.functions
        .iter()
        .filter(|f| f.name.starts_with("__fork_gpu_"))
        .collect()
}

fn metal_runtime_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SLIME_GPU_METAL") {
        let path = PathBuf::from(p);
        if path.exists() {
            return Some(path);
        }
    }
    None
}

#[test]
fn passing_control_plain_slice_and_rejection_controls() {
    let ok_src = r#"
pub fn control(n: u64) -> i32 {
    let rates = [10u32, 20u32, 30u32]
    let view = rates[..]
    let out = forks(5u32, n) |mut w, i| {
        w += view[(i % 3u64).to_usize()]
    }
    if out.len() == 0usize { return 0i32 }
    (out[0usize] + out[out.len() - 1usize]).to_i32()
}
pub fn control_empty() -> i32 {
    control(0u64)
}
pub fn control_four() -> i32 {
    control(4u64)
}
"#;
    let mir = support::compile_mir_opts("ctrl_ok", ok_src, PointerWidth::W64, Edition::V05, None, false);
    assert_eq!(par_write_maps(&mir), 1);
    support::run_4_backends_i32("ctrl_ok", ok_src, &[("control_empty", 0), ("control_four", 30)], true);

    // Enclosing mutations of captured columns / views / nested view structs must stay rejected.
    let bad_cases = [
        r#"
@copy
struct Particle { pos: f32, vel: f32 }
pub fn bad() {
    let mut cols = columns.<Particle>.new()
    cols.push(Particle { pos: 1.0f32, vel: 2.0f32 })
    let out = forks(0.0f32, 2u64) |mut w, i| {
        cols.push(Particle { pos: 3.0f32, vel: 4.0f32 })
        w
    }
    let _ = out
}
"#,
        r#"
view struct Schedule { rates: [u32], scale: u32 }
pub fn bad() {
    let xs = [1u32, 2u32]
    let mut s = Schedule { rates: xs[..], scale: 3u32 }
    let out = forks(0u32, 2u64) |mut w, i| {
        s.scale += 1u32
        w + s.scale
    }
    let _ = out
}
"#,
        r#"
@copy
struct Particle { pos: f32, vel: f32 }
pub fn bad() {
    let mut cols = columns.<Particle>.new()
    cols.push(Particle { pos: 1.0f32, vel: 2.0f32 })
    let mut v = cols.project(pos)
    let out = forks(0.0f32, 2u64) |mut w, i| {
        v.pos[0usize] = 9.0f32
        w
    }
    let _ = out
}
"#,
    ];
    for src in bad_cases {
        let diags = support::check_diags(src, Edition::V05, None, false);
        let codes = support::diag_codes(&diags);
        assert!(
            codes.iter().any(|c| c == "E0421"),
            "expected E0421 rejecting enclosing mutation inside forks, got {codes:?}: {diags:?}"
        );
    }
}

#[test]
fn columns_view_capture_dispatches_parallel_and_matches_4_backends() {
    let src = r#"
@copy
struct Particle {
    pos: f32,
    vel: f32,
    tag: u16,
}

fn sweep_cols(view: columns<Particle, pos, vel, tag>, n: u64) -> i32 {
    let out = forks(0.0f32, n) |mut w, i| {
        let k = (i % view.len().to_u64()).to_usize()
        w = view.pos[k] + view.vel[k] * i.to_f32() + view.tag[k].to_f32()
    }
    let mut check = 0.0f32
    for j in 0usize..out.len() {
        let k = j % view.len()
        let exp = view.pos[k] + view.vel[k] * j.to_f32() + view.tag[k].to_f32()
        if out[j].to_bits() != exp.to_bits() {
            return -1i32
        }
        check = check + out[j]
    }
    if n == 0u64 { return 0i32 }
    check.round_i32()
}

pub fn run_cols() -> i32 {
    let mut cols = columns.<Particle>.with_capacity(4usize)
    cols.push(Particle { pos: 1.5f32, vel: 0.25f32, tag: 3u16 })
    cols.push(Particle { pos: -2.0f32, vel: 0.5f32, tag: 7u16 })
    cols.push(Particle { pos: 4.0f32, vel: -0.25f32, tag: 11u16 })
    let v = cols.project(pos, vel, tag)
    if sweep_cols(v, 0u64) != 0i32 { return -2i32 }
    sweep_cols(v, 1025u64)
}
"#;
    let mir = support::compile_mir_opts("fork_cols", src, PointerWidth::W64, Edition::V05, None, false);
    assert_eq!(
        par_write_maps(&mir),
        1,
        "columns<T>.project(...) read-only capture must dispatch via disjoint-write ParForReduce"
    );
    let mut vm = Vm::new(&mir);
    let expected = support::as_i32(vm.call_by_name("run_cols", vec![]).expect("vm run_cols"));
    assert!(expected > 0, "unexpected sentinel {expected}");
    support::run_4_backends_i32("fork_cols", src, &[("run_cols", expected)], true);
}

#[test]
fn nested_view_struct_capture_dispatches_parallel_and_matches_4_backends() {
    let src = r#"
view struct Schedule {
    rates: [u16],
    scale: u32,
}
view struct Envelope {
    sched: Schedule,
    bias: u32,
}

fn eval_nested(env: Envelope, n: u64) -> i32 {
    let out = forks(env.bias, n) |mut w, i| {
        let idx = (i % env.sched.rates.len().to_u64()).to_usize()
        w += env.sched.rates[idx].to_u32() * env.sched.scale + i.to_u32()
    }
    for j in 0usize..out.len() {
        let idx = j % env.sched.rates.len()
        let exp = env.bias + env.sched.rates[idx].to_u32() * env.sched.scale + j.to_u32()
        if out[j] != exp { return -1i32 }
    }
    if out.len() == 0usize { return 0i32 }
    (out[out.len() - 1usize] - out[0usize]).to_i32()
}

pub fn run_nested() -> i32 {
    let raw = [999u16, 11u16, 23u16, 37u16, 888u16]
    let env = Envelope {
        sched: Schedule { rates: raw[1usize..4usize], scale: 3u32 },
        bias: 17u32,
    }
    if eval_nested(env, 0u64) != 0i32 { return -2i32 }
    eval_nested(env, 1027u64)
}
"#;
    let mir = support::compile_mir_opts("fork_nested_view", src, PointerWidth::W64, Edition::V05, None, false);
    assert_eq!(
        par_write_maps(&mir),
        1,
        "nested view struct capture must dispatch via disjoint-write ParForReduce"
    );
    let mut vm = Vm::new(&mir);
    let expected = support::as_i32(vm.call_by_name("run_nested", vec![]).expect("vm run_nested"));
    assert_eq!(expected, 1026);
    support::run_4_backends_i32("fork_nested_view", src, &[("run_nested", expected)], true);
}

#[test]
fn local_and_returned_owned_state_preserves_isolation_and_accounting() {
    let local_owned_src = r#"
pub fn run_local_owned() -> i32 {
    let out = forks(0u64, 128u64) |mut w, i| {
        let mut buf: Vec<u64> = Vec.with_capacity(2usize)
        buf.push(i)
        buf.push(i * 3u64)
        w = buf[0usize] + buf[1usize]
    }
    let mut sum = 0u64
    for j in 0usize..out.len() {
        if out[j] != j.to_u64() * 4u64 { return -1i32 }
        sum += out[j]
    }
    sum.to_i32()
}
"#;
    let mir_local = support::compile_mir_opts(
        "fork_local_owned",
        local_owned_src,
        PointerWidth::W64,
        Edition::V05,
        None,
        false,
    );
    assert_eq!(par_write_maps(&mir_local), 1);
    let mut vm_local = Vm::new(&mir_local);
    assert_eq!(
        vm_local.call_by_name("run_local_owned", vec![]).expect("vm local owned"),
        Value::I32(32512)
    );
    assert_eq!(vm_local.alloc_count, vm_local.free_count, "VM local owned alloc/free mismatch");
    let mut jit_local = LiveSession::new(
        mir_local.clone(),
        JitOptions::default().with_verify(true),
    )
    .expect("jit local owned");
    assert_eq!(
        jit_local.call_by_name("run_local_owned", vec![]).expect("jit local owned"),
        Value::I32(32512)
    );
    assert_eq!(
        jit_local.alloc_count(),
        jit_local.free_count(),
        "JIT local owned alloc/free mismatch"
    );
    support::run_4_backends_i32("fork_local_owned", local_owned_src, &[("run_local_owned", 32512)], true);

    // Returned owned `Vec<u64>` results must stay isolated and free every allocation on all engines.
    let ret_owned_src = r#"
pub fn run_returned_owned() -> i32 {
    let mut out = forks(10u64, 64u64) |mut w, i| {
        let mut v: Vec<u64> = Vec.with_capacity(2usize)
        v.push(w + i)
        v.push(i * 2u64)
        v
    }
    let mut total = 0u64
    let mut j = 64usize
    while j > 0usize {
        j -= 1usize
        match out.pop() {
            Some(row) => {
                if row.len() != 2usize { return -1i32 }
                if row[0usize] != 10u64 + j.to_u64() || row[1usize] != j.to_u64() * 2u64 {
                    return -2i32
                }
                total += row[0usize] + row[1usize]
            }
            None => return -3i32,
        }
    }
    total.to_i32()
}
"#;
    let mir_ret = support::compile_mir_opts(
        "fork_ret_owned",
        ret_owned_src,
        PointerWidth::W64,
        Edition::V05,
        None,
        false,
    );
    assert_eq!(
        par_write_maps(&mir_ret),
        1,
        "owned Vec<u64> fork result should dispatch via disjoint-write ParForReduce with per-slot empty owner init"
    );
    let mut vm_ret = Vm::new(&mir_ret);
    let expected_total = 64 * 10 + 3 * (63 * 64 / 2);
    assert_eq!(
        vm_ret.call_by_name("run_returned_owned", vec![]).expect("vm ret owned"),
        Value::I32(expected_total)
    );
    assert_eq!(vm_ret.alloc_count, vm_ret.free_count, "VM ret owned alloc/free mismatch");
    let mut jit_ret = LiveSession::new(
        mir_ret.clone(),
        JitOptions::default().with_verify(true),
    )
    .expect("jit ret owned");
    assert_eq!(
        jit_ret.call_by_name("run_returned_owned", vec![]).expect("jit ret owned"),
        Value::I32(expected_total)
    );
    assert_eq!(
        jit_ret.alloc_count(),
        jit_ret.free_count(),
        "JIT ret owned alloc/free mismatch"
    );
    support::run_4_backends_i32("fork_ret_owned", ret_owned_src, &[("run_returned_owned", expected_total)], true);
}

#[test]
fn immutable_ref_param_capture_dispatches_parallel() {
    let src = r#"
struct Config {
    base: u64,
    step: u64,
}
fn sweep(cfg: Config, n: u64) -> i32 {
    let out = forks(cfg.base, n) |mut w, i| {
        w += i * cfg.step
    }
    for j in 0usize..out.len() {
        if out[j] != cfg.base + j.to_u64() * cfg.step { return -1i32 }
    }
    if out.len() == 0usize { return 0i32 }
    out[out.len() - 1usize].to_i32()
}
pub fn run_ref() -> i32 {
    let cfg = Config { base: 7u64, step: 3u64 }
    sweep(cfg, 1025u64)
}
"#;
    let mir = support::compile_mir_opts("fork_ref_cap", src, PointerWidth::W64, Edition::V05, None, false);
    assert_eq!(
        par_write_maps(&mir),
        1,
        "read-only non-@copy implicit-ref param capture should dispatch via disjoint-write ParForReduce"
    );
    support::run_4_backends_i32("fork_ref_cap", src, &[("run_ref", 7 + 1024 * 3)], true);
}

#[test]
fn gpu_eligible_fork_lowers_to_validated_kernel_and_matches_metal_gpu() {
    let src = r#"
@copy
struct Ball {
    px: f32,
    vx: f32,
}

fn integrate(mut b: Ball, ticks: u32) -> f32 {
    let mut t: u32 = 0u32
    while t < ticks {
        b.vx = b.vx * 0.995f32 + 0.01f32
        b.px = b.px + b.vx * (1.0f32 / 60.0f32)
        t = t + 1u32
    }
    b.px
}

pub fn run_gpu_fork() -> i32 {
    let bias: f32 = 0.25f32
    let start = Ball { px: 1.0f32, vx: 0.0f32 }
    let out = forks(start, 4096u64) |mut w, i| {
        w.vx = bias + 0.001f32 * i.to_f32()
        integrate(mut w, 16u32)
    }
    let mut ok: i32 = 1i32
    if out.len() != 4096usize { return -1i32 }
    let mut h: u32 = 0x811c9dc5u32
    for j in 0usize..out.len() {
        h = (h ^ out[j].to_bits()).wrapping_mul(0x01000193u32)
    }
    if ok == 1i32 { h.to_i32() } else { -2i32 }
}

pub fn eval_one(i: u32) -> u32 {
    let mut w = Ball { px: 1.0f32, vx: 0.25f32 + 0.001f32 * i.to_f32() }
    integrate(mut w, 16u32).to_bits()
}

pub fn run_cpu_only_fork() -> i32 {
    let out = forks(0u32, 8u64) |mut w, i| {
        let mut tmp: Vec<u32> = Vec.with_capacity(1usize)
        tmp.push(i.to_u32())
        w = tmp[0usize]
    }
    out[7usize].to_i32()
}
"#;
    let mir = support::compile_mir_opts("fork_gpu", src, PointerWidth::W64, Edition::V05, None, false);
    let kernels = gpu_fork_kernels(&mir);
    assert_eq!(
        kernels.len(),
        1,
        "expected exactly 1 GPU-eligible `__fork_gpu_*` kernel (CPU-only Vec fork must fall back cleanly), found {:?}",
        kernels.iter().map(|f| &f.name).collect::<Vec<_>>()
    );
    let kfn = kernels[0];
    let lowered = lower_mir_fn_to_gpu(
        "fork_gpu",
        &mir,
        kfn.id,
        Some(src),
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .expect("`__fork_gpu_*` must lower cleanly through lower_mir_fn_to_gpu");
    let bundle = compile_gpu_module(
        &lowered.gpu_module,
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .expect("compiled GPU bundle from surface forks()");
    assert!(!bundle.shaders.wgsl.is_empty());
    assert!(!bundle.shaders.msl.is_empty());
    assert!(!bundle.shaders.spirv_words.is_empty());

    // Reference check on VM for all 4,096 worlds (and 4-backend check on checksum).
    let mut vm = Vm::new(&mir);
    let mut ref_bits = Vec::with_capacity(4096);
    let mut hash: u32 = 0x811c9dc5u32;
    for i in 0u32..4096 {
        let Value::U32(b) = vm.call_by_name("eval_one", vec![Value::U32(i)]).expect("eval_one") else {
            panic!("expected u32");
        };
        ref_bits.push(b);
        hash = (hash ^ b).wrapping_mul(0x01000193u32);
    }
    let expected_i32 = hash as i32;
    support::run_4_backends_i32(
        "fork_gpu",
        src,
        &[("run_gpu_fork", expected_i32), ("run_cpu_only_fork", 7)],
        true,
    );

    if let Some(rt) = metal_runtime_path() {
        let mut drv = NativeGpuDriver::spawn(&rt).expect("spawn Metal");
        drv.set_math_mode("safe").expect("MTLMathModeSafe");
        let msl = format!("#pragma clang fp contract(off)\n{}", bundle.shaders.msl);
        let entry = &bundle.manifest.entry_points[0];
        drv.compile_pipeline(
            1,
            &entry.msl_name,
            [64, 1, 1],
            msl.as_bytes(),
        )
        .expect("compile lowered forks MSL on Metal");

        let count = 4096u32;
        // Input 0: Ball { px: 1.0, vx: 0.0 } replicated `count` times
        let mut world_bytes = Vec::with_capacity(count as usize * 8);
        for _ in 0..count {
            world_bytes.extend_from_slice(&1.0f32.to_le_bytes());
            world_bytes.extend_from_slice(&0.0f32.to_le_bytes());
        }
        // Input 1: ordinal u64 encoded as vec2<u32> (lo, hi)
        let mut ord_bytes = Vec::with_capacity(count as usize * 8);
        for i in 0..count {
            ord_bytes.extend_from_slice(&i.to_le_bytes());
            ord_bytes.extend_from_slice(&0u32.to_le_bytes());
        }
        // Input 2: captured bias f32 (if present in input_types)
        let mut inputs = vec![world_bytes, ord_bytes];
        if lowered.input_types.len() >= 3 {
            let mut bias_bytes = Vec::with_capacity(count as usize * 4);
            for _ in 0..count {
                bias_bytes.extend_from_slice(&0.25f32.to_le_bytes());
            }
            inputs.push(bias_bytes);
        }
        let usage = BufferUsage::STORAGE
            .union(BufferUsage::COPY_DST)
            .union(BufferUsage::COPY_SRC);
        let mut bindings = Vec::new();
        for (idx, bytes) in inputs.iter().enumerate() {
            let bid = (idx + 1) as u32;
            drv.alloc_buffer(
                bid,
                &BufferDesc {
                    label: format!("in_{idx}"),
                    byte_size: bytes.len() as u64,
                    usage,
                    memory: MemoryKind::DeviceLocal,
                },
            )
            .expect("alloc input");
            drv.write_buffer(bid, 0, bytes).expect("write input");
            bindings.push((bid, 0));
        }
        let out_id = (inputs.len() + 1) as u32;
        let out_len = count as u64 * 4;
        drv.alloc_buffer(
            out_id,
            &BufferDesc {
                label: "out".into(),
                byte_size: out_len,
                usage,
                memory: MemoryKind::DeviceLocal,
            },
        )
        .expect("alloc out");
        bindings.push((out_id, 0));
        let cnt_id = out_id + 1;
        drv.alloc_buffer(
            cnt_id,
            &BufferDesc {
                label: "count".into(),
                byte_size: 16,
                usage: BufferUsage::UNIFORM.union(BufferUsage::COPY_DST),
                memory: MemoryKind::DeviceLocal,
            },
        )
        .expect("alloc count");
        let mut cnt_bytes = [0u8; 16];
        cnt_bytes[0..4].copy_from_slice(&count.to_le_bytes());
        drv.write_buffer(cnt_id, 0, &cnt_bytes).expect("write count");
        bindings.push((cnt_id, 0));

        let (_fence, gpu_ns) = drv
            .submit_dispatch(
                QueueId(0),
                1,
                DispatchMode::Direct([count.div_ceil(64), 1, 1]),
                &bindings,
                &[],
                true,
                false,
            )
            .expect("Metal dispatch");
        let out_bytes = drv.read_buffer(out_id, 0, out_len).expect("readback");
        let mut mismatches = 0usize;
        for (i, chunk) in out_bytes.chunks_exact(4).enumerate() {
            let got = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            if got != ref_bits[i] {
                mismatches += 1;
            }
        }
        assert_eq!(
            mismatches, 0,
            "live Metal GPU mismatches vs VM/JIT/native/Wasm32 (gpu_ns={gpu_ns:?})"
        );
    } else {
        eprintln!("SKIP live Metal dispatch: SLIME_GPU_METAL not set");
    }
}

#[test]
fn nested_forks_and_owned_string_results_stay_clean() {
    let nested_src = r#"
pub fn run_nested_forks() -> i32 {
    let out = forks(1u64, 8u64) |mut w, i| {
        let inner = forks(w + i, 4u64) |mut iw, j| {
            iw += j
        }
        let mut s = 0u64
        for v in inner { s += v }
        w = s
    }
    let mut total = 0u64
    for v in out { total += v }
    total.to_i32()
}
"#;
    let mir_n = support::compile_mir_opts("fork_nested_forks", nested_src, PointerWidth::W64, Edition::V05, None, false);
    // Outer + inner = 2 parallel maps; outer GPU candidate must bail cleanly instead of duplicating inner par_leaf fns.
    assert_eq!(par_write_maps(&mir_n), 2);
    // Sum over i=0..8 of sum_{j=0..4}(1 + i + j) = sum_{i=0..8}(4 + 4i + 6) = sum_{i=0..8}(10 + 4i) = 80 + 4*28 = 192.
    support::run_4_backends_i32("fork_nested_forks", nested_src, &[("run_nested_forks", 192)], true);

    let str_src = r#"
pub fn run_string_results() -> i32 {
    let mut out = forks(0u64, 16u64) |mut w, i| {
        let mut s: String = String.new()
        s.push_str("ok")
        if (i % 2u64) == 0u64 { s.push_str("!") }
        s
    }
    let mut bytes = 0usize
    while out.len() > 0usize {
        match out.pop() {
            Some(s) => bytes += s.len(),
            None => return -1i32,
        }
    }
    bytes.to_i32()
}
"#;
    let mir_s = support::compile_mir_opts("fork_str_ret", str_src, PointerWidth::W64, Edition::V05, None, false);
    assert_eq!(par_write_maps(&mir_s), 1);
    let mut vm = Vm::new(&mir_s);
    assert_eq!(vm.call_by_name("run_string_results", vec![]).expect("vm"), Value::I32(40));
    assert_eq!(vm.alloc_count, vm.free_count, "VM string alloc/free mismatch");
    let mut jit = LiveSession::new(mir_s, JitOptions::default().with_verify(true)).expect("jit");
    assert_eq!(jit.call_by_name("run_string_results", vec![]).expect("jit"), Value::I32(40));
    assert_eq!(jit.alloc_count(), jit.free_count(), "JIT string alloc/free mismatch");
    support::run_4_backends_i32("fork_str_ret", str_src, &[("run_string_results", 40)], true);
}

