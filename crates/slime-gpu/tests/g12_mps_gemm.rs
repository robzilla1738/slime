//! G12 MPS `gemm_f32` provider bridge parity and fallback contract tests.

use slime_gpu::{
    gemm_f32_cpu_oracle, gemm_f32_provider, GemmF32Request, GemmProvider, GemmProviderUsed,
    GpuErrorKind, MPS_GEMM_PROVIDER_ID,
};

fn det_matrix(len: usize, seed: u32) -> Vec<f32> {
    let mut s = seed.wrapping_add(0x9e37_79b9);
    (0..len)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            ((s % 2001) as f32 - 1000.0) / 500.0
        })
        .collect()
}

struct GemmCase {
    label: &'static str,
    m: usize,
    n: usize,
    k: usize,
    lda: usize,
    ldb: usize,
    ldc: usize,
    trans_a: bool,
    trans_b: bool,
    alpha: f32,
    beta: f32,
}

fn check_case(c: GemmCase) {
    let GemmCase { label, m, n, k, lda, ldb, ldc, trans_a, trans_b, alpha, beta } = c;
    let rows_a = if trans_a { k } else { m };
    let rows_b = if trans_b { n } else { k };
    let a = det_matrix(rows_a * lda, 11 + m as u32 + lda as u32);
    let b = det_matrix(rows_b * ldb, 29 + n as u32 + ldb as u32);
    let c_init = det_matrix(m * ldc, 47 + k as u32 + ldc as u32);

    let mut c_ref = c_init.clone();
    gemm_f32_cpu_oracle(&mut GemmF32Request {
        m,
        n,
        k,
        lda,
        ldb,
        ldc,
        trans_a,
        trans_b,
        alpha,
        beta,
        a: &a,
        b: &b,
        c: &mut c_ref,
    })
    .expect("cpu oracle");

    let mut c_got = c_init.clone();
    let out = gemm_f32_provider(
        &mut GemmF32Request {
            m,
            n,
            k,
            lda,
            ldb,
            ldc,
            trans_a,
            trans_b,
            alpha,
            beta,
            a: &a,
            b: &b,
            c: &mut c_got,
        },
        GemmProvider::Auto,
    )
    .expect("auto provider");

    #[cfg(target_os = "macos")]
    {
        if m > 0 && n > 0 && k > 0 {
            assert_eq!(out.used_provider, GemmProviderUsed::Mps, "{label}: expected live MPS");
            assert!(!out.device_name.is_empty(), "{label}: missing Metal device name");
            assert!(out.fallback_reason.is_none(), "{label}: unexpected fallback");
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        assert_eq!(out.used_provider, GemmProviderUsed::CpuFallback, "{label}: expected CPU fallback");
        assert!(out.fallback_reason.is_some(), "{label}: expected fallback reason");
    }

    let mut max_abs = 0.0f64;
    let mut num = 0.0f64;
    let mut den = 0.0f64;
    for r in 0..m {
        for c in 0..n {
            let idx = r * ldc + c;
            let got = f64::from(c_got[idx]);
            let want = f64::from(c_ref[idx]);
            assert!(got.is_finite(), "{label}: non-finite output at ({r},{c})");
            let diff = (got - want).abs();
            max_abs = max_abs.max(diff);
            num += diff * diff;
            den += want * want;
        }
        // Padding columns outside [0..n) must remain untouched.
        for c in n..ldc {
            let idx = r * ldc + c;
            assert_eq!(
                c_got[idx].to_bits(),
                c_init[idx].to_bits(),
                "{label}: padding mutated at ({r},{c})"
            );
        }
    }
    let l2_rel = if den > 0.0 { (num / den).sqrt() } else { num.sqrt() };
    assert!(
        max_abs <= 1e-4 && l2_rel <= 1e-5,
        "{label}: parity drift max_abs={max_abs:e} l2_rel={l2_rel:e}"
    );
}

#[test]
fn g12_gemm_f32_provider_parity_and_contracts() {
    assert_eq!(MPS_GEMM_PROVIDER_ID, "apple.mps.matrix_multiplication.f32");

    // Contiguous, odd primes, strided/sliced, transposed, alpha/beta, and empty k=0.
    let cases = [
        GemmCase { label: "tiny_1x1x1", m: 1, n: 1, k: 1, lda: 1, ldb: 1, ldc: 1, trans_a: false, trans_b: false, alpha: 1.0, beta: 0.0 },
        GemmCase { label: "odd_sliced_nn", m: 17, n: 31, k: 29, lda: 32, ldb: 36, ldc: 35, trans_a: false, trans_b: false, alpha: 1.25, beta: -0.5 },
        GemmCase { label: "trans_tn", m: 13, n: 19, k: 23, lda: 17, ldb: 25, ldc: 21, trans_a: true, trans_b: false, alpha: 0.75, beta: 0.25 },
        GemmCase { label: "trans_nt", m: 11, n: 17, k: 19, lda: 21, ldb: 23, ldc: 19, trans_a: false, trans_b: true, alpha: -1.0, beta: 1.5 },
        GemmCase { label: "trans_tt", m: 9, n: 15, k: 13, lda: 11, ldb: 15, ldc: 18, trans_a: true, trans_b: true, alpha: 0.5, beta: -0.25 },
        GemmCase { label: "square_256", m: 256, n: 256, k: 256, lda: 256, ldb: 256, ldc: 256, trans_a: false, trans_b: false, alpha: 1.0, beta: 0.0 },
        GemmCase { label: "empty_k", m: 4, n: 5, k: 0, lda: 0, ldb: 0, ldc: 6, trans_a: false, trans_b: false, alpha: 2.0, beta: 0.5 },
    ];
    for case in cases {
        check_case(case);
    }

    // Invalid stride must fail validation.
    let mut bad_c = [0.0f32; 4];
    let err = gemm_f32_provider(
        &mut GemmF32Request {
            m: 2,
            n: 2,
            k: 2,
            lda: 1,
            ldb: 2,
            ldc: 2,
            trans_a: false,
            trans_b: false,
            alpha: 1.0,
            beta: 0.0,
            a: &[1.0; 4],
            b: &[1.0; 4],
            c: &mut bad_c,
        },
        GemmProvider::Cpu,
    )
    .expect_err("bad lda");
    assert_eq!(err.kind, GpuErrorKind::Validation);

    // Explicit Cpu route must always report Cpu.
    let mut c = [10.0f32; 4];
    let cpu = gemm_f32_provider(
        &mut GemmF32Request {
            m: 2,
            n: 2,
            k: 2,
            lda: 2,
            ldb: 2,
            ldc: 2,
            trans_a: false,
            trans_b: false,
            alpha: 1.0,
            beta: 1.0,
            a: &[1.0, 2.0, 3.0, 4.0],
            b: &[5.0, 6.0, 7.0, 8.0],
            c: &mut c,
        },
        GemmProvider::Cpu,
    )
    .expect("cpu route");
    assert_eq!(cpu.used_provider, GemmProviderUsed::Cpu);
    assert_eq!(c, [29.0, 32.0, 53.0, 60.0]);

    #[cfg(not(target_os = "macos"))]
    {
        let mut c2 = [0.0f32; 4];
        let mps_err = gemm_f32_provider(
            &mut GemmF32Request {
                m: 2,
                n: 2,
                k: 2,
                lda: 2,
                ldb: 2,
                ldc: 2,
                trans_a: false,
                trans_b: false,
                alpha: 1.0,
                beta: 0.0,
                a: &[1.0; 4],
                b: &[1.0; 4],
                c: &mut c2,
            },
            GemmProvider::Mps,
        )
        .expect_err("mps must fail closed off macOS");
        assert_eq!(mps_err.kind, GpuErrorKind::Unsupported);
    }
}
