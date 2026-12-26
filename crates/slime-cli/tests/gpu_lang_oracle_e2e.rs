#![allow(clippy::unwrap_used)]

//! End-to-end tests for Ticket 08 Part 2:
//! - Real `.slime` `@workgroup_var var tile: [T; N]` + `Gpu.workgroup_barrier()` lowering
//!   to WGSL, SPIR-V, MSL, and HLSL SM 6.0
//! - Compile-time `E_GPU_DIVERGENT_BARRIER` rejection from `.slime` source
//! - `gpu_buf<T>` and `gpu_columns<T>` binding exclusivity (`E_GPU_BINDING_ALIAS`),
//!   disjoint column projections, and RAW/WAR/WAW barrier + dirty-column planning
//! - `slime test --gpu-oracle` CLI execution
//! - Cross-check of `slime-vm::gpu_oracle` against physical macOS Metal 3 `tiled_reduce`,
//!   `tiled_prefix_sum`, `tiled_matmul`, and `particles_draw` readbacks (when Metal device present)

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions, GpuHazardKind};
use slime_lower::{compile_source, compile_to_gpu};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_tmp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{nanos}_{seq}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn run_slime(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_slime"))
        .args(args)
        .output()
        .expect("run slime binary")
}

#[test]
fn workgroup_var_and_barrier_lower_to_all_four_shader_backends() {
    let src = r#"
@gpu(compute)
@workgroup_size(64)
fn tiled_scale(
    @builtin(local_invocation_id) lid: vec3u,
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) input: gpu_buf<f32>,
    @storage(read_write) output: gpu_columns<f32>,
) {
    @workgroup_var var tile: [f32; 64]
    let li = lid.x
    let gi = gid.x
    tile[li] = input[gi]
    Gpu.workgroup_barrier()
    output[gi] = tile[li] * 2.0f32
}
"#;
    let gpu = compile_to_gpu("tiled_scale", src).expect("lower to gpu");
    let bundle = compile_gpu_module(
        &gpu,
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .expect("compile all 4 backends");
    assert!(bundle.shaders.wgsl.contains("var<workgroup>"), "{}", bundle.shaders.wgsl);
    assert!(bundle.shaders.wgsl.contains("workgroupBarrier()"), "{}", bundle.shaders.wgsl);
    assert!(!bundle.shaders.spirv_words.is_empty());
    assert!(bundle.shaders.msl.contains("threadgroup"), "{}", bundle.shaders.msl);
    assert!(bundle.shaders.hlsl.contains("groupshared"), "{}", bundle.shaders.hlsl);

    // Also prove `slime test --gpu-oracle` executes it cleanly!
    let dir = unique_tmp_dir("slime_gpu_oracle_cli");
    let file = dir.join("tiled_scale.slime");
    fs::write(&file, src).unwrap();
    let out = run_slime(&["test", file.to_str().unwrap(), "--gpu-oracle", "--json"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stdout={stdout}\nstderr={stderr}");
    assert!(stdout.contains("\"gpu_oracle\":true"), "{stdout}");
    assert!(stdout.contains("gpu_oracle::tiled_scale"), "{stdout}");

    // A package may infer its library entry from src/lib.slime. Running the
    // oracle must retain that entry's linked imports and edition.
    fs::create_dir_all(dir.join("src")).expect("package source root");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"tiles\"\nedition = \"0.5\"\n",
    ).expect("package manifest");
    let package_src = format!("{src}\n{}", r#"
test "interpolation" {
    let n = 7i32
    assert "{n}" == "7"
}
"#);
    fs::write(dir.join("src/lib.slime"), package_src).expect("implicit library entry");
    let out = run_slime(&["test", dir.to_str().expect("package path"), "--gpu-oracle", "--json"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}\n{}", String::from_utf8_lossy(&out.stderr));
    assert!(stdout.contains("gpu_oracle::tiled_scale"), "{stdout}");
    assert!(stdout.contains("\"passed\":2"), "{stdout}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn divergent_workgroup_barrier_rejected_at_compile_time() {
    let src = r#"
@gpu(compute)
@workgroup_size(64)
fn bad_barrier(
    @builtin(local_invocation_id) lid: vec3u,
    @storage(read_write) out: gpu_buf<f32>,
) {
    @workgroup_var var tile: [f32; 64]
    let li = lid.x
    if li < 32u32 {
        tile[li] = 1.0f32
        Gpu.workgroup_barrier()
    }
    out[li] = tile[li]
}
"#;
    let diags = compile_to_gpu("bad_barrier", src).expect_err("must reject divergent barrier");
    assert!(
        diags.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E_GPU_DIVERGENT_BARRIER")),
        "expected E_GPU_DIVERGENT_BARRIER, got {diags:?}"
    );
}

#[test]
fn gpu_storage_exclusivity_rejects_alias_allows_disjoint_and_plans_barriers() {
    // 1. Aliased whole buffer (`buf` passed to both `@storage(read)` and `@storage(read_write)`).
    let alias_src = r#"
@gpu(compute)
@workgroup_size(64)
fn copy_buf(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) src: gpu_buf<f32>,
    @storage(read_write) dst: gpu_buf<f32>,
) {
    let i = gid.x
    dst[i] = src[i]
}

fn run_bad(buf: gpu_buf<f32>) uses { Gpu } {
    Gpu.dispatch(copy_buf, [1u32, 1u32, 1u32], buf, buf)
}
"#;
    let diags = compile_source(alias_src).expect_err("must reject aliased buffer");
    assert!(
        diags.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E_GPU_BINDING_ALIAS")),
        "expected E_GPU_BINDING_ALIAS, got {diags:?}"
    );

    // 2. Disjoint column projections allowed + overlapping column rejected!
    let overlap_col_src = r#"
@copy
struct Particle {
    pos: vec2,
    vel: vec2,
}

@gpu(compute)
@workgroup_size(64)
fn step_cols(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) vel: gpu_columns<vec2>,
    @storage(read_write) pos: gpu_columns<vec2>,
) {
    let i = gid.x
    pos[i] = pos[i] + vel[i]
}

fn run_overlap(cols: columns<Particle>) uses { Gpu } {
    Gpu.dispatch(step_cols, [1u32, 1u32, 1u32], cols.project(pos), cols.project(pos))
}
"#;
    let diags = compile_source(overlap_col_src).expect_err("must reject overlapping columns");
    assert!(
        diags.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E_GPU_BINDING_ALIAS")),
        "expected E_GPU_BINDING_ALIAS, got {diags:?}"
    );

    // 3. Disjoint columns allowed + consecutive dispatches emit RAW/WAR/WAW barriers & dirty masks!
    let good_src = r#"
@copy
struct Particle {
    pos: vec2,
    vel: vec2,
}

@gpu(compute)
@workgroup_size(64)
fn step_cols(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) vel: gpu_columns<vec2>,
    @storage(read_write) pos: gpu_columns<vec2>,
) {
    let i = gid.x
    pos[i] = pos[i] + vel[i]
}

fn run_good(cols: columns<Particle>) uses { Gpu } {
    Gpu.dispatch(step_cols, [1u32, 1u32, 1u32], cols.project(vel), cols.project(pos))
    Gpu.dispatch(step_cols, [1u32, 1u32, 1u32], cols.project(pos), cols.project(vel))
}
"#;
    let (_, check) = compile_source(good_src).expect("disjoint columns must compile");
    assert_eq!(check.gpu_dispatches.len(), 1);
    let sched = &check.gpu_dispatches[0];
    assert_eq!(sched.plans.len(), 2);
    assert!(sched.plans[0].hazards.is_empty());
    assert!(
        sched.plans[1].hazards.iter().any(|h| h.kind == GpuHazardKind::ReadAfterWrite),
        "expected RAW barrier on pos: {:?}",
        sched.plans[1].hazards
    );
    assert!(
        sched.plans[1].hazards.iter().any(|h| h.kind == GpuHazardKind::WriteAfterRead),
        "expected WAR barrier on vel: {:?}",
        sched.plans[1].hazards
    );
    assert_eq!(sched.gpu_dirty_masks.len(), 1);
    assert_eq!(sched.gpu_dirty_masks[0].1.columns, 0b11, "both pos(0) and vel(1) dirty");
}

#[test]
#[cfg(target_os = "macos")]
fn oracle_matches_physical_metal3_fixtures_when_available() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fixtures_dir = unique_tmp_dir("slime_metal_oracle_parity");
    let emit = Command::new("cargo")
        .args([
            "--offline",
            "run",
            "-p",
            "slime-gpu",
            "--example",
            "emit_fixtures",
            "--",
            fixtures_dir.to_str().unwrap(),
        ])
        .current_dir(&root)
        .output()
        .expect("emit_fixtures");
    assert!(emit.status.success(), "{emit:?}");

    let bin = fixtures_dir.join("metal_120hz");
    let cc = Command::new("xcrun")
        .args([
            "clang",
            "-fobjc-arc",
            "-O2",
            root.join("tools/gpu/metal_120hz.m").to_str().unwrap(),
            "-framework",
            "Foundation",
            "-framework",
            "Metal",
            "-framework",
            "QuartzCore",
            "-framework",
            "AppKit",
            "-o",
            bin.to_str().unwrap(),
        ])
        .output();
    let Ok(cc_out) = cc else {
        let _ = fs::remove_dir_all(&fixtures_dir);
        return;
    };
    if !cc_out.status.success() {
        let _ = fs::remove_dir_all(&fixtures_dir);
        return;
    }
    let m_out = Command::new(&bin)
        .args([
            "--fixtures",
            fixtures_dir.to_str().unwrap(),
            "--duration",
            "1",
            "--mode",
            "headless",
        ])
        .output()
        .expect("run metal_120hz");
    let stdout = String::from_utf8_lossy(&m_out.stdout);
    let stderr = String::from_utf8_lossy(&m_out.stderr);
    assert!(
        m_out.status.success() && stdout.contains("READBACK PASS:"),
        "metal_120hz failed:\nstdout={stdout}\nstderr={stderr}"
    );
    assert!(stdout.contains("tiled_prefix_sum=exact"), "{stdout}");
    let _ = fs::remove_dir_all(&fixtures_dir);
}

#[test]
fn slime_source_tiled_reduce_prefix_sum_matmul_and_particles_match_metal3_formulas() {
    use slime_vm::gpu_oracle::{
        assert_close_ulp, buf_f32, buf_u32, extract_f32_buf, extract_u32_buf, run_compute,
        run_fragment, run_vertex, OracleValue,
    };
    use std::collections::BTreeMap;

    // 1. 64-thread tiled_reduce (exact formula from tools/gpu/metal_120hz.m:621)
    let reduce_src = r#"
@gpu(compute)
@workgroup_size(64)
fn tiled_reduce(
    @builtin(local_invocation_id) lid: vec3u,
    @builtin(global_invocation_id) gid: vec3u,
    @builtin(workgroup_id) wg: vec3u,
    @storage(read) input: gpu_buf<f32>,
    @storage(read_write) output: gpu_buf<f32>,
) {
    @workgroup_var var tile: [f32; 64]
    let li = lid.x
    let gi = gid.x
    tile[li] = input[gi]
    Gpu.workgroup_barrier()
    let mut stride: u32 = 32u32
    while stride > 0u32 {
        let mut acc: f32 = tile[li]
        if li < stride {
            acc = acc + tile[li + stride]
        }
        Gpu.workgroup_barrier()
        if li < stride {
            tile[li] = acc
        }
        Gpu.workgroup_barrier()
        stride = stride / 2u32
    }
    if li == 0u32 {
        output[wg.x] = tile[0u32]
    }
}
"#;
    let rmod = compile_to_gpu("tiled_reduce", reduce_src).expect("tiled_reduce");
    let groups = 2u32;
    let rin: Vec<f32> = (0..(groups * 64))
        .map(|i| ((i % 17) as i32 - 8) as f32 * 0.25)
        .collect();
    let mut rglobals = BTreeMap::from([(0, buf_f32(&rin)), (1, buf_f32(&vec![0.0; groups as usize]))]);
    run_compute(&rmod, "tiled_reduce", [groups, 1, 1], &mut rglobals).expect("run reduce");
    let rout = extract_f32_buf(&rglobals[&1]).unwrap();
    let rref: Vec<f32> = (0..groups as usize)
        .map(|g| rin[g * 64..(g + 1) * 64].iter().sum::<f32>())
        .collect();
    assert_close_ulp(&rout, &rref, 2).expect("reduce ulp");

    // 2. 64-thread Hillis-Steele tiled_prefix_sum (exact u32 equality, metal_120hz.m:633)
    let prefix_src = r#"
@gpu(compute)
@workgroup_size(64)
fn tiled_prefix_sum(
    @builtin(local_invocation_id) lid: vec3u,
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) input: gpu_buf<u32>,
    @storage(read_write) output: gpu_buf<u32>,
) {
    @workgroup_var var buf_a: [u32; 64]
    @workgroup_var var buf_b: [u32; 64]
    let li = lid.x
    let gi = gid.x
    buf_a[li] = input[gi]
    Gpu.workgroup_barrier()
    let mut off: u32 = 1u32
    while off < 64u32 {
        let mut s: u32 = buf_a[li]
        if li >= off {
            s = s + buf_a[li - off]
        }
        buf_b[li] = s
        Gpu.workgroup_barrier()
        buf_a[li] = buf_b[li]
        Gpu.workgroup_barrier()
        off = off * 2u32
    }
    output[gi] = buf_a[li]
}
"#;
    let pmod = compile_to_gpu("tiled_prefix_sum", prefix_src).expect("tiled_prefix_sum");
    let pin: Vec<u32> = (0..64).map(|i| (i % 13) + 1).collect();
    let mut pglobals = BTreeMap::from([(0, buf_u32(&pin)), (1, buf_u32(&[0; 64]))]);
    run_compute(&pmod, "tiled_prefix_sum", [1, 1, 1], &mut pglobals).expect("run prefix");
    let pout = extract_u32_buf(&pglobals[&1]).unwrap();
    let mut acc = 0u32;
    let pref: Vec<u32> = pin.iter().map(|&v| { acc += v; acc }).collect();
    assert_eq!(pout, pref);

    // 3. 8x8 tiled_matmul (exact formula from metal_120hz.m:650-651)
    let matmul_src = r#"
@gpu(compute)
@workgroup_size(8, 8, 1)
fn tiled_matmul(
    @builtin(local_invocation_id) lid: vec3u,
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) mat_a: gpu_buf<f32>,
    @storage(read) mat_b: gpu_buf<f32>,
    @storage(read_write) mat_c: gpu_buf<f32>,
) {
    @workgroup_var var tile_a: [f32; 64]
    @workgroup_var var tile_b: [f32; 64]
    let lx = lid.x
    let ly = lid.y
    let row = gid.y
    let col = gid.x
    let slot = ly * 8u32 + lx
    tile_a[slot] = mat_a[row * 8u32 + lx]
    tile_b[slot] = mat_b[ly * 8u32 + col]
    Gpu.workgroup_barrier()
    let mut sum: f32 = 0.0f32
    let mut k: u32 = 0u32
    while k < 8u32 {
        sum = sum + tile_a[ly * 8u32 + k] * tile_b[k * 8u32 + lx]
        k = k + 1u32
    }
    mat_c[row * 8u32 + col] = sum
}
"#;
    let mmod = compile_to_gpu("tiled_matmul", matmul_src).expect("tiled_matmul");
    let n = 8usize;
    let ma: Vec<f32> = (0..(n * n))
        .map(|i| ((i % 11) as i32 - 5) as f32 * 0.125)
        .collect();
    let mb: Vec<f32> = (0..(n * n))
        .map(|i| (((i * 7) % 13) as i32 - 6) as f32 * 0.125)
        .collect();
    let mut mglobals = BTreeMap::from([
        (0, buf_f32(&ma)),
        (1, buf_f32(&mb)),
        (2, buf_f32(&vec![0.0; n * n])),
    ]);
    run_compute(&mmod, "tiled_matmul", [1, 1, 1], &mut mglobals).expect("run matmul");
    let mc = extract_f32_buf(&mglobals[&2]).unwrap();
    let mut mref = vec![0.0f32; n * n];
    for r in 0..n {
        for c in 0..n {
            let mut s = 0.0f32;
            for k in 0..n {
                s += ma[r * n + k] * mb[k * n + c];
            }
            mref[r * n + c] = s;
        }
    }
    assert_close_ulp(&mc, &mref, 2).expect("matmul ulp");

    // 4. particles_draw vertex + fragment (column-pruned Particle struct)
    let draw_src = r#"
@copy
struct Particle {
    pos: vec2,
    vel: vec2,
    color: vec4,
}

@gpu(vertex)
fn particles_vs(p: Particle) -> @builtin(position) vec4 {
    vec4(p.pos.x, p.pos.y, 0.0f32, 1.0f32)
}

@gpu(fragment)
fn particles_fs(@location(0) color: vec4) -> @location(0) vec4 {
    color
}
"#;
    let dmod = compile_to_gpu("particles_draw", draw_src).expect("particles_draw");
    assert!(
        dmod.soa_vertex_columns.iter().any(|c| c.column_name == "vel" && !c.referenced),
        "expected pruned vel column: {:?}",
        dmod.soa_vertex_columns
    );
    let vp = run_vertex(
        &dmod,
        "particles_vs",
        vec![OracleValue::vec_f32(&[0.5, -0.25])],
        &BTreeMap::new(),
    )
    .expect("particles_vs");
    assert_eq!(vp, OracleValue::vec_f32(&[0.5, -0.25, 0.0, 1.0]));
    let fp = run_fragment(
        &dmod,
        "particles_fs",
        vec![OracleValue::vec_f32(&[0.2, 0.6, 1.0, 1.0])],
        &BTreeMap::new(),
    )
    .expect("particles_fs");
    assert_eq!(fp, Some(OracleValue::vec_f32(&[0.2, 0.6, 1.0, 1.0])));
}

#[test]
fn pointwise_tests_report_real_coverage_for_files_and_packages() {
    let dir = unique_tmp_dir("slime_pointwise");
    fs::create_dir_all(dir.join("src")).expect("source dir");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"probe\"\nedition = \"0.5\"\n",
    )
    .expect("package");
    let file = dir.join("src/lib.slime");
    fs::write(
        &file,
        r#"
@cpu_gpu @workgroup_size(8)
fn negative(p: vec4) -> vec4 { fract(p - 0.25) }
@cpu_gpu @workgroup_size(1)
fn copy_value(v: f32) -> f32 { v }
"#,
    )
    .expect("write map");
    for path in [&file, &dir] {
        let out = run_slime(&["test", path.to_str().unwrap(), "--gpu-oracle", "--json"]);
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{text} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            text.contains("\"verified_records\":9,\"untouched_tail\":7"),
            "{text}"
        );
        assert!(
            text.contains("\"verified_records\":2,\"untouched_tail\":0"),
            "{text}"
        );
        assert!(text.contains("\"executed\":2"), "{text}");
    }
}
