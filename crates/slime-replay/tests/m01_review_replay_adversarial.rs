//! Blind independent adversarial tests for M01 `.slimerun` `GPUM` replay trailer (Round 2).

use slime_replay::{
    decode_slimerun_bin, encode_slimerun_bin, GpuMathModeRecord, ReplayFidelity, SlimerunArchive,
    SlimerunHeader, SLMRUN_VERSION,
};

fn base_archive() -> SlimerunArchive {
    let mut a = SlimerunArchive::new(SlimerunHeader {
        version: SLMRUN_VERSION,
        build_sha256: [1u8; 32],
        iface_sha256: [2u8; 32],
        target_triple: "aarch64-apple-darwin".into(),
        seed: 7,
        fidelity: ReplayFidelity::Exact,
        ring_tasks: 1,
        ring_bytes_per_task: 1024,
        portable: false,
    });
    a.gpu_math_modes.push(GpuMathModeRecord {
        kernel_name: "k04_div".into(),
        backend: "metal".into(),
        mode: "exact".into(),
        max_ulps: 0,
        device_fingerprint: "deadbeef".into(),
        shader_sha256: "cafebabe".into(),
        proof_sha256: None,
    });
    a
}

fn recompute_csum(bin: &mut [u8]) {
    let body = &bin[8..bin.len() - 8];
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in body {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    let tail = bin.len() - 8;
    bin[tail..].copy_from_slice(&h.to_le_bytes());
}

#[test]
fn review_slimerun_rejects_contradictory_exact_with_nonzero_ulps() {
    let mut a = base_archive();
    a.gpu_math_modes[0].mode = "exact".into();
    a.gpu_math_modes[0].max_ulps = 42;
    assert!(
        encode_slimerun_bin(&a).is_err(),
        "encode must reject mode=\"exact\" with max_ulps=42"
    );
    // Also tamper a valid archive binary directly and verify decode rejects it.
    let mut bin = encode_slimerun_bin(&base_archive()).expect("encode valid");
    let pos = bin
        .windows(b"exact".len())
        .position(|w| w == b"exact")
        .expect("exact in bin");
    let ulp_pos = pos + 5;
    bin[ulp_pos..ulp_pos + 4].copy_from_slice(&42u32.to_le_bytes());
    recompute_csum(&mut bin);
    assert!(
        decode_slimerun_bin(&bin).is_err(),
        "decode must reject tampered mode=\"exact\" with max_ulps=42"
    );
}

#[test]
fn review_slimerun_rejects_within_ulps_with_zero_ulps_or_unknown_mode() {
    let mut a = base_archive();
    a.gpu_math_modes[0].mode = "within_4_ulps".into();
    a.gpu_math_modes[0].max_ulps = 0;
    assert!(encode_slimerun_bin(&a).is_err());

    let mut b = base_archive();
    b.gpu_math_modes[0].mode = "banana".into();
    assert!(encode_slimerun_bin(&b).is_err());

    // Tamper valid archive mode to unknown "exacX".
    let mut bin = encode_slimerun_bin(&base_archive()).expect("encode valid");
    let pos = bin
        .windows(b"exact".len())
        .position(|w| w == b"exact")
        .expect("exact in bin");
    bin[pos..pos + 5].copy_from_slice(b"exacX");
    recompute_csum(&mut bin);
    assert!(
        decode_slimerun_bin(&bin).is_err(),
        "decode must reject tampered unknown mode"
    );
}

#[test]
fn review_slimerun_rejects_chip_native_without_proof_digest() {
    let mut a = base_archive();
    a.gpu_math_modes[0].mode = "exact_chip_native".into();
    a.gpu_math_modes[0].proof_sha256 = None;
    assert!(encode_slimerun_bin(&a).is_err());

    let mut ok = base_archive();
    ok.gpu_math_modes[0].mode = "exact_chip_native".into();
    ok.gpu_math_modes[0].proof_sha256 = Some("a".repeat(64));
    let mut bin = encode_slimerun_bin(&ok).expect("encode valid native");
    let back = decode_slimerun_bin(&bin).expect("decode valid native");
    assert_eq!(back.gpu_math_modes[0].proof_sha256.as_deref(), Some("a".repeat(64).as_str()));

    // Strip proof_sha256 presence flag? Flip proof bytes to empty len=0 while keeping flag=1.
    let a64 = "a".repeat(64);
    let pos = bin
        .windows(a64.len())
        .position(|w| w == a64.as_bytes())
        .expect("proof digest in bin");
    bin[pos - 4..pos].copy_from_slice(&0u32.to_le_bytes());
    bin.drain(pos..pos + a64.len());
    recompute_csum(&mut bin);
    assert!(
        decode_slimerun_bin(&bin).is_err(),
        "decode must reject exact_chip_native with empty proof_sha256"
    );
}

#[test]
fn review_slimerun_portable_cannot_carry_inexact_gpu_mode() {
    let mut a = base_archive();
    a.header.portable = true;
    a.gpu_math_modes[0].mode = "within_4_ulps".into();
    a.gpu_math_modes[0].max_ulps = 4;
    assert!(encode_slimerun_bin(&a).is_err());

    let mut ok = base_archive();
    ok.header.portable = false;
    ok.gpu_math_modes[0].mode = "within_4_ulps".into();
    ok.gpu_math_modes[0].max_ulps = 4;
    let bin = encode_slimerun_bin(&ok).expect("encode valid non-portable");
    assert!(decode_slimerun_bin(&bin).is_ok());
}
