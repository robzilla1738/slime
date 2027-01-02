//! Independent blind adversarial tests for `slime_gpu::mps_gemm`.

use slime_gpu::error::GpuErrorKind;
use slime_gpu::{
    gemm_f32_cpu_oracle, gemm_f32_provider, GemmF32Request, GemmProvider, GemmProviderUsed,
};

fn fill_pattern(len: usize, seed: f32) -> Vec<f32> {
    (0..len)
        .map(|i| (((i * 37 + 13) % 97) as f32 - 48.0) * 0.03125 + seed)
        .collect()
}

fn fill_padded_c(m: usize, n: usize, ldc: usize, sentinel: f32) -> Vec<f32> {
    let mut c = vec![sentinel; m * ldc];
    for i in 0..m {
        for j in 0..n {
            c[i * ldc + j] = ((i * 7 + j * 11) % 29) as f32 * 0.25 - 2.0;
        }
    }
    c
}

#[allow(clippy::too_many_arguments)]
fn check_c_and_padding(
    name: &str,
    got: &[f32],
    want: &[f32],
    m: usize,
    n: usize,
    ldc: usize,
    sentinel: f32,
    tol: f32,
) {
    for i in 0..m {
        for j in 0..n {
            let idx = i * ldc + j;
            let g = got[idx];
            let w = want[idx];
            if w.is_nan() {
                assert!(g.is_nan(), "{name} [{i},{j}]: expected NaN, got {g}");
            } else {
                let diff = (g - w).abs();
                let allowed = tol.max(w.abs() * 1e-4);
                assert!(
                    diff <= allowed,
                    "{name} [{i},{j}]: got={g} want={w} diff={diff} allowed={allowed}"
                );
            }
        }
        for j in n..ldc {
            let idx = i * ldc + j;
            let g = got[idx];
            if sentinel.is_nan() {
                assert!(g.is_nan(), "{name} pad [{i},{j}] modified: {g}");
            } else {
                assert_eq!(
                    g.to_bits(),
                    sentinel.to_bits(),
                    "{name} pad [{i},{j}] modified: got={g}"
                );
            }
        }
    }
}

#[test]
fn mps_rectangular_non_tile_all_transposes_and_padded_strides() {
    let (m, n, k) = (17usize, 19usize, 23usize);
    let sentinel = -999.25f32;
    for (trans_a, trans_b, label) in [
        (false, false, "nn"),
        (true, false, "tn"),
        (false, true, "nt"),
        (true, true, "tt"),
    ] {
        let (rows_a, cols_a) = if trans_a { (k, m) } else { (m, k) };
        let (rows_b, cols_b) = if trans_b { (n, k) } else { (k, n) };
        let lda = cols_a + 5;
        let ldb = cols_b + 3;
        let ldc = n + 4;
        // Exact minimum valid length (final row has NO trailing padding bytes).
        let need_a = (rows_a - 1) * lda + cols_a;
        let need_b = (rows_b - 1) * ldb + cols_b;
        let a = fill_pattern(need_a, 0.125);
        let b = fill_pattern(need_b, -0.25);
        let mut c_cpu = fill_padded_c(m, n, ldc, sentinel);
        let mut c_mps = c_cpu.clone();

        {
            let mut req_cpu = GemmF32Request {
                m,
                n,
                k,
                lda,
                ldb,
                ldc,
                trans_a,
                trans_b,
                alpha: 1.5,
                beta: -0.75,
                a: &a,
                b: &b,
                c: &mut c_cpu,
            };
            gemm_f32_cpu_oracle(&mut req_cpu).expect("cpu oracle");
        }
        {
            let mut req_mps = GemmF32Request {
                m,
                n,
                k,
                lda,
                ldb,
                ldc,
                trans_a,
                trans_b,
                alpha: 1.5,
                beta: -0.75,
                a: &a,
                b: &b,
                c: &mut c_mps,
            };
            let res = gemm_f32_provider(&mut req_mps, GemmProvider::Mps);
            if cfg!(target_os = "macos") {
                let out = res.expect("MPS must succeed on macOS");
                assert_eq!(out.used_provider, GemmProviderUsed::Mps);
                assert!(!out.device_name.is_empty());
                assert!(out.fallback_reason.is_none());
                check_c_and_padding(label, &c_mps, &c_cpu, m, n, ldc, sentinel, 2e-4);
            } else {
                assert_eq!(res.expect_err("non-macOS Mps").kind, GpuErrorKind::Unsupported);
            }
        }
    }
}

#[test]
fn mps_alpha_beta_nan_zero_dims_and_validation() {
    let (m, n, k) = (5usize, 7usize, 3usize);
    let (lda, ldb, ldc) = (k + 2, n + 1, n + 3);
    let a = fill_pattern(m * lda, 0.5);
    let b = fill_pattern(k * ldb, -0.5);

    // beta == 0.0 with NaN in active AND padding slots of C: active becomes 0.0, padding stays NaN.
    let mut c_zero_cpu = vec![f32::NAN; m * ldc];
    let mut c_zero_auto = c_zero_cpu.clone();
    {
        let mut r = GemmF32Request {
            m,
            n,
            k,
            lda,
            ldb,
            ldc,
            trans_a: false,
            trans_b: false,
            alpha: 0.0,
            beta: 0.0,
            a: &a,
            b: &b,
            c: &mut c_zero_cpu,
        };
        let out = gemm_f32_provider(&mut r, GemmProvider::Cpu).expect("cpu alpha=0 beta=0");
        assert_eq!(out.used_provider, GemmProviderUsed::Cpu);
    }
    {
        let mut r = GemmF32Request {
            m,
            n,
            k,
            lda,
            ldb,
            ldc,
            trans_a: false,
            trans_b: false,
            alpha: 0.0,
            beta: 0.0,
            a: &a,
            b: &b,
            c: &mut c_zero_auto,
        };
        let out = gemm_f32_provider(&mut r, GemmProvider::Auto).expect("auto alpha=0 beta=0");
        if cfg!(target_os = "macos") {
            assert_eq!(out.used_provider, GemmProviderUsed::Mps);
        } else {
            assert_eq!(out.used_provider, GemmProviderUsed::CpuFallback);
            assert!(out.fallback_reason.is_some());
        }
    }
    check_c_and_padding("alpha0_beta0_nan_c", &c_zero_auto, &c_zero_cpu, m, n, ldc, f32::NAN, 0.0);

    // alpha == 0.0, beta == 2.5 scales C exactly while preserving padding.
    let sentinel = 777.5f32;
    let mut c_scale_cpu = fill_padded_c(m, n, ldc, sentinel);
    let mut c_scale_mps = c_scale_cpu.clone();
    {
        let mut r = GemmF32Request {
            m,
            n,
            k,
            lda,
            ldb,
            ldc,
            trans_a: false,
            trans_b: false,
            alpha: 0.0,
            beta: 2.5,
            a: &a,
            b: &b,
            c: &mut c_scale_cpu,
        };
        gemm_f32_cpu_oracle(&mut r).expect("cpu scale");
    }
    {
        let mut r = GemmF32Request {
            m,
            n,
            k,
            lda,
            ldb,
            ldc,
            trans_a: false,
            trans_b: false,
            alpha: 0.0,
            beta: 2.5,
            a: &a,
            b: &b,
            c: &mut c_scale_mps,
        };
        let res = gemm_f32_provider(&mut r, GemmProvider::Mps);
        if cfg!(target_os = "macos") {
            res.expect("mps scale");
            check_c_and_padding("alpha0_beta2.5", &c_scale_mps, &c_scale_cpu, m, n, ldc, sentinel, 0.0);
        } else {
            assert_eq!(res.expect_err("non-macos").kind, GpuErrorKind::Unsupported);
        }
    }

    // alpha == NaN propagates NaN into active C without touching padding.
    let mut c_nan_cpu = fill_padded_c(m, n, ldc, sentinel);
    let mut c_nan_mps = c_nan_cpu.clone();
    {
        let mut r = GemmF32Request {
            m,
            n,
            k,
            lda,
            ldb,
            ldc,
            trans_a: false,
            trans_b: false,
            alpha: f32::NAN,
            beta: 0.0,
            a: &a,
            b: &b,
            c: &mut c_nan_cpu,
        };
        gemm_f32_cpu_oracle(&mut r).expect("cpu nan");
    }
    {
        let mut r = GemmF32Request {
            m,
            n,
            k,
            lda,
            ldb,
            ldc,
            trans_a: false,
            trans_b: false,
            alpha: f32::NAN,
            beta: 0.0,
            a: &a,
            b: &b,
            c: &mut c_nan_mps,
        };
        let res = gemm_f32_provider(&mut r, GemmProvider::Mps);
        if cfg!(target_os = "macos") {
            res.expect("mps nan");
            check_c_and_padding("alpha_nan", &c_nan_mps, &c_nan_cpu, m, n, ldc, sentinel, 0.0);
        } else {
            assert_eq!(res.expect_err("non-macos").kind, GpuErrorKind::Unsupported);
        }
    }

    // Zero dimensions: m=0 (with valid B), n=0 (with valid A), and k=0 with beta=2.0.
    let mut empty_c: Vec<f32> = Vec::new();
    let pad_a = vec![0.0f32; 16];
    let pad_b = vec![0.0f32; 16];
    for (zm, zn, zk) in [(0, 3, 4), (3, 0, 4)] {
        let mut r = GemmF32Request {
            m: zm,
            n: zn,
            k: zk,
            lda: 4,
            ldb: 4,
            ldc: 4,
            trans_a: false,
            trans_b: false,
            alpha: 1.0,
            beta: 1.0,
            a: if zm == 0 { &[] } else { &pad_a },
            b: if zn == 0 { &[] } else { &pad_b },
            c: &mut empty_c,
        };
        let out_auto = gemm_f32_provider(&mut r, GemmProvider::Auto).expect("auto empty");
        assert_eq!(out_auto.used_provider, GemmProviderUsed::CpuFallback);
        let res_mps = gemm_f32_provider(&mut r, GemmProvider::Mps);
        if cfg!(target_os = "macos") {
            assert_eq!(res_mps.expect("mps empty").used_provider, GemmProviderUsed::Mps);
        } else {
            assert_eq!(res_mps.expect_err("non-macos").kind, GpuErrorKind::Unsupported);
        }
    }

    let mut c_k0 = vec![1.0f32, 2.0, 99.0, 3.0, 4.0, 99.0];
    let mut r_k0 = GemmF32Request {
        m: 2,
        n: 2,
        k: 0,
        lda: 0,
        ldb: 0,
        ldc: 3,
        trans_a: false,
        trans_b: false,
        alpha: 9.0,
        beta: 2.0,
        a: &[],
        b: &[],
        c: &mut c_k0,
    };
    gemm_f32_provider(&mut r_k0, GemmProvider::Cpu).expect("k0 cpu");
    assert_eq!(c_k0, vec![2.0, 4.0, 99.0, 6.0, 8.0, 99.0]);

    // Validation errors: bad lda/ldb/ldc, short buffers, stride overflow.
    let mut one = [0.0f32; 4];
    for (name, bad_lda, bad_ldb, bad_ldc, short_a, short_b, short_c) in [
        ("lda<k", 1, 2, 2, false, false, false),
        ("ldb<n", 2, 1, 2, false, false, false),
        ("ldc<n", 2, 2, 1, false, false, false),
        ("short_a", 2, 2, 2, true, false, false),
        ("short_b", 2, 2, 2, false, true, false),
        ("short_c", 2, 2, 2, false, false, true),
        ("overflow_lda", usize::MAX, 2, 2, false, false, false),
    ] {
        let aa = if short_a { &[0.0f32; 1][..] } else { &[0.0f32; 4][..] };
        let bb = if short_b { &[0.0f32; 1][..] } else { &[0.0f32; 4][..] };
        let cc = if short_c { &mut one[..1] } else { &mut one[..] };
        let mut r = GemmF32Request {
            m: 2,
            n: 2,
            k: 2,
            lda: bad_lda,
            ldb: bad_ldb,
            ldc: bad_ldc,
            trans_a: false,
            trans_b: false,
            alpha: 1.0,
            beta: 0.0,
            a: aa,
            b: bb,
            c: cc,
        };
        assert_eq!(
            gemm_f32_provider(&mut r, GemmProvider::Auto)
                .expect_err(name)
                .kind,
            GpuErrorKind::Validation,
            "{name}"
        );
    }
}
