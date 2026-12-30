#![allow(clippy::unwrap_used)]

//! Cross-checks Slime's GPU exact transcendental helpers against `slime-math`
//! (0-ULP MPFR-verified reference) and verifies `slime-vm`'s GPU oracle matches
//! CPU `slime-math` bit-for-bit.

use std::fs;
use std::path::PathBuf;

use slime_gpu::exact::oracle::{eq_exact_ignoring_nan_payload, ulp_diff_f32_bits};
use slime_gpu::{
    GpuAddressSpace, GpuBuiltin, GpuExpr, GpuFunction, GpuGlobalVar, GpuIoBinding, GpuMathFn,
    GpuModule, GpuParam, GpuPlace, GpuReturn, GpuStage, GpuStmt, GpuType,
};
use slime_vm::gpu_oracle::{buf_f32, extract_f32_buf, run_compute};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn read_u32_bin(path: &std::path::Path) -> Vec<u32> {
    let raw = fs::read(path).expect("read bin");
    raw.as_chunks::<4>()
        .0
        .iter()
        .map(|&c| u32::from_le_bytes(c))
        .collect()
}

fn run_vm_gpu_math(func: GpuMathFn, a: &[u32], b: Option<&[u32]>) -> Vec<u32> {
    let mut m = GpuModule::new("vm_math_parity");
    let ga = m.add_global(GpuGlobalVar {
        name: "a".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let gb = b.map(|_| {
        m.add_global(GpuGlobalVar {
            name: "b".into(),
            group: 0,
            binding: 1,
            space: GpuAddressSpace::StorageRead,
            ty: GpuType::runtime_array(GpuType::f32()),
            source_table: None,
            source_column: None,
        })
    });
    let gout = m.add_global(GpuGlobalVar {
        name: "out".into(),
        group: 0,
        binding: if gb.is_some() { 2 } else { 1 },
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let i = GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    };
    let mut args = vec![GpuExpr::Index {
        base: Box::new(GpuExpr::Global(ga)),
        index: Box::new(i.clone()),
    }];
    if let Some(bg) = gb {
        args.push(GpuExpr::Index {
            base: Box::new(GpuExpr::Global(bg)),
            index: Box::new(i.clone()),
        });
    }
    m.add_function(GpuFunction {
        name: "main".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::vec3u(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([a.len() as u32, 1, 1]),
        body: vec![GpuStmt::Assign {
            target: GpuPlace::global(gout).index(i),
            value: GpuExpr::Math { func, args },
        }],
    });
    let mut buffers = std::collections::BTreeMap::new();
    buffers.insert(ga.0, buf_f32(&a.iter().map(|&u| f32::from_bits(u)).collect::<Vec<_>>()));
    if let (Some(bg), Some(bs)) = (gb, b) {
        buffers.insert(bg.0, buf_f32(&bs.iter().map(|&u| f32::from_bits(u)).collect::<Vec<_>>()));
    }
    buffers.insert(gout.0, buf_f32(&vec![0.0; a.len()]));
    let _ = run_compute(&m, "main", [1, 1, 1], &mut buffers).expect("vm oracle ok");
    extract_f32_buf(&buffers[&gout.0])
        .expect("extract f32 buf")
        .into_iter()
        .map(f32::to_bits)
        .collect()
}

#[test]
fn vm_gpu_oracle_matches_slime_math_bit_for_bit() {
    let sample_a: Vec<u32> = vec![
        0x0000_0000, 0x8000_0000, 0x0000_0001, 0x007f_ffff, 0x0080_0000, 0x3e00_0001,
        0x3f00_0000, 0x3f49_0fdb, 0x3f7f_ffff, 0x3f80_0000, 0x3f80_0001, 0x4020_0000,
        0x4049_0fdb, 0x42b1_7217, 0x42b1_7218, 0x49c9_0fdb, 0x7e80_0000, 0x7f7f_ffff,
        0xbf00_0000, 0xbf80_0000, 0xc2cf_f1b4, 0xc2cf_f1b5, 0x7f80_0000, 0xff80_0000,
        0x7fc0_0000, 0x7fc0_1234,
    ];
    let sample_b: Vec<u32> = sample_a.iter().rev().copied().collect();

    for (func, expect_fn) in [
        (GpuMathFn::Sin, slime_math::sinf as fn(f32) -> f32),
        (GpuMathFn::Cos, slime_math::cosf as fn(f32) -> f32),
        (GpuMathFn::Tan, slime_math::tanf as fn(f32) -> f32),
        (GpuMathFn::Exp, slime_math::expf as fn(f32) -> f32),
        (GpuMathFn::Log, slime_math::logf as fn(f32) -> f32),
        (GpuMathFn::Log2, slime_math::log2f as fn(f32) -> f32),
        (GpuMathFn::Asin, slime_math::asinf as fn(f32) -> f32),
        (GpuMathFn::Acos, slime_math::acosf as fn(f32) -> f32),
        (GpuMathFn::Atan, slime_math::atanf as fn(f32) -> f32),
        (GpuMathFn::Sqrt, slime_math::sqrtf as fn(f32) -> f32),
    ] {
        let got = run_vm_gpu_math(func, &sample_a, None);
        for (&inp, &g) in sample_a.iter().zip(&got) {
            let want = expect_fn(f32::from_bits(inp)).to_bits();
            assert!(
                eq_exact_ignoring_nan_payload(g, want),
                "{func:?}({inp:#010x}): got {g:#010x}, want {want:#010x}"
            );
        }
    }
    for (func, expect_fn) in [
        (GpuMathFn::Pow, slime_math::powf as fn(f32, f32) -> f32),
        (GpuMathFn::Atan2, slime_math::atan2f as fn(f32, f32) -> f32),
    ] {
        let got = run_vm_gpu_math(func, &sample_a, Some(&sample_b));
        for ((&ia, &ib), &g) in sample_a.iter().zip(&sample_b).zip(&got) {
            let want = expect_fn(f32::from_bits(ia), f32::from_bits(ib)).to_bits();
            assert!(
                eq_exact_ignoring_nan_payload(g, want),
                "{func:?}({ia:#010x}, {ib:#010x}): got {g:#010x}, want {want:#010x}"
            );
        }
    }
}

#[test]
fn verify_metal_transcendental_dumps_if_present() {
    let dump_dir = repo_root().join("target/m01-dumps");
    if !dump_dir.join("inputs_a.bin").exists() {
        eprintln!("SKIP: target/m01-dumps not generated (run m01_exhaustive_metal first)");
        return;
    }
    let a = read_u32_bin(&dump_dir.join("inputs_a.bin"));
    let b = read_u32_bin(&dump_dir.join("inputs_b.bin"));
    type RefCase = (&'static str, bool, fn(f32, f32) -> f32);
    fn ref_inv_sqrt(x: f32, _: f32) -> f32 {
        slime_math::canon_f32((1.0f64 / (x as f64).sqrt()) as f32)
    }
    fn ref_hypot(x: f32, y: f32) -> f32 {
        if x.is_infinite() || y.is_infinite() {
            f32::INFINITY
        } else {
            slime_math::canon_f32((((x as f64) * (x as f64)) + ((y as f64) * (y as f64))).sqrt() as f32)
        }
    }
    fn ref_exp(x: f32, _: f32) -> f32 { slime_math::expf(x) }
    fn ref_exp2(x: f32, _: f32) -> f32 { slime_math::powf(2.0, x) }
    fn ref_log(x: f32, _: f32) -> f32 { slime_math::logf(x) }
    fn ref_log2(x: f32, _: f32) -> f32 { slime_math::log2f(x) }
    fn ref_sin(x: f32, _: f32) -> f32 { slime_math::sinf(x) }
    fn ref_cos(x: f32, _: f32) -> f32 { slime_math::cosf(x) }
    fn ref_tan(x: f32, _: f32) -> f32 { slime_math::tanf(x) }
    fn ref_atan(x: f32, _: f32) -> f32 { slime_math::atanf(x) }
    fn ref_asin(x: f32, _: f32) -> f32 { slime_math::asinf(x) }
    fn ref_acos(x: f32, _: f32) -> f32 { slime_math::acosf(x) }
    let cases: &[RefCase] = &[
        ("k19_inv_sqrt", false, ref_inv_sqrt),
        ("k20_hypot", true, ref_hypot),
        ("k21_exp", false, ref_exp),
        ("k22_exp2", false, ref_exp2),
        ("k23_log", false, ref_log),
        ("k24_log2", false, ref_log2),
        ("k25_sin", false, ref_sin),
        ("k26_cos", false, ref_cos),
        ("k27_tan", false, ref_tan),
        ("k28_atan", false, ref_atan),
        ("k29_atan2", true, slime_math::atan2f),
        ("k30_pow", true, slime_math::powf),
        ("ex_asin", false, ref_asin),
        ("ex_acos", false, ref_acos),
    ];
    let mut failures = Vec::new();
    for (name, binary, ref_fn) in cases {
        for mode in ["fast", "exact"] {
            let got = read_u32_bin(&dump_dir.join(format!("{name}__{mode}.bin")));
            let mut diffs = 0u64;
            let mut max_ulp = 0u32;
            let mut sample = None;
            for i in 0..a.len() {
                let fa = f32::from_bits(a[i]);
                let fb = if *binary { f32::from_bits(b[i]) } else { 0.0 };
                let want = ref_fn(fa, fb).to_bits();
                let g = got[i];
                if !eq_exact_ignoring_nan_payload(g, want) {
                    diffs += 1;
                    let u = ulp_diff_f32_bits(g, want);
                    if u > max_ulp {
                        max_ulp = u;
                    }
                    if sample.is_none() {
                        sample = Some((a[i], b[i], g, want, u));
                    }
                }
            }
            println!(
                "  {name:<14} {mode:<6} tested={} diffs={diffs} max_ulp={max_ulp} sample={sample:?}",
                a.len()
            );
            if mode == "exact" && diffs > 0 {
                failures.push(format!("{name}: {diffs} exact diffs (max_ulp={max_ulp}, sample={sample:?})"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "exact transcendental mismatches:\n{}",
        failures.join("\n")
    );
}
