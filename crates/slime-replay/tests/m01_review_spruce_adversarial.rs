//! Independent blind adversarial tests for M01 `GPUM` recording & replay checks (`slime-replay`).

use slime_replay::{
    check_gpu_math_mode_replay, decode_slimerun_bin, encode_slimerun_bin, encode_slimerun_json,
    GpuMathModeRecord, SlimerunArchive, SlimerunHeader,
};

fn base_rec(mode: &str, max_ulps: u32, proof: Option<&str>) -> GpuMathModeRecord {
    GpuMathModeRecord {
        kernel_name: "m01_startup_probe".into(),
        backend: "metal".into(),
        mode: mode.into(),
        max_ulps,
        device_fingerprint: "apple-m5-max".into(),
        shader_sha256: "a".repeat(64),
        proof_sha256: proof.map(str::to_owned),
    }
}

#[test]
fn m01_record_gpu_math_mode_validates_eagerly() {
    let mut arch = SlimerunArchive::new(SlimerunHeader::default());

    let mut empty_k = base_rec("exact", 0, None);
    empty_k.kernel_name.clear();
    assert!(arch.record_gpu_math_mode(empty_k).is_err());

    let mut empty_b = base_rec("exact", 0, None);
    empty_b.backend.clear();
    assert!(arch.record_gpu_math_mode(empty_b).is_err());

    let mut empty_fp = base_rec("exact", 0, None);
    empty_fp.device_fingerprint.clear();
    assert!(arch.record_gpu_math_mode(empty_fp).is_err());

    let mut empty_sha = base_rec("exact", 0, None);
    empty_sha.shader_sha256.clear();
    assert!(arch.record_gpu_math_mode(empty_sha).is_err());

    assert!(arch.record_gpu_math_mode(base_rec("exact", 1, None)).is_err());
    assert!(arch.record_gpu_math_mode(base_rec("exact_portable", 2, None)).is_err());
    assert!(arch.record_gpu_math_mode(base_rec("exact_chip_native", 0, None)).is_err());
    assert!(arch.record_gpu_math_mode(base_rec("exact_chip_native", 0, Some(""))).is_err());
    assert!(arch.record_gpu_math_mode(base_rec("exact_chip_native_guarded", 1, Some(&"b".repeat(64)))).is_err());
    assert!(arch.record_gpu_math_mode(base_rec("within_4_ulps", 2, None)).is_err());
    assert!(arch.record_gpu_math_mode(base_rec("within_0_ulps", 0, None)).is_err());
    assert!(arch.record_gpu_math_mode(base_rec("within_04_ulps", 4, None)).is_err());
    assert!(arch.record_gpu_math_mode(base_rec("within_abc_ulps", 4, None)).is_err());
    assert!(arch.record_gpu_math_mode(base_rec("fast_math", 0, None)).is_err());

    // Portable archive must reject relaxed mode.
    let port_hdr = SlimerunHeader {
        portable: true,
        ..Default::default()
    };
    let mut port_arch = SlimerunArchive::new(port_hdr);
    assert!(port_arch.record_gpu_math_mode(base_rec("within_2_ulps", 2, None)).is_err());
    // Valid exact record round-trips through bin & json, and 1-byte tamper fails decode.
    let ok = base_rec("exact_portable", 0, None);
    port_arch.record_gpu_math_mode(ok.clone()).expect("valid exact_portable");
    let bin = encode_slimerun_bin(&port_arch).expect("encode bin");
    let decoded = decode_slimerun_bin(&bin).expect("decode bin");
    assert_eq!(decoded.gpu_math_modes, vec![ok]);
    let json = encode_slimerun_json(&port_arch);
    assert!(json.contains("gpu_math_modes") && json.contains("exact_portable"));

    let mut tampered = bin;
    let idx = tampered.len() - 10;
    tampered[idx] ^= 1;
    assert!(decode_slimerun_bin(&tampered).is_err());
}

#[test]
fn m01_check_gpu_math_mode_replay_enforces_mode_digest_and_cross_chip_rules() {
    let rec_exact = base_rec("exact_portable", 0, None);
    let mut act_other_chip = rec_exact.clone();
    act_other_chip.backend = "vulkan".into();
    act_other_chip.device_fingerprint = "nvidia-rtx".into();
    act_other_chip.proof_sha256 = Some("c".repeat(64));
    assert!(check_gpu_math_mode_replay(
        std::slice::from_ref(&rec_exact),
        std::slice::from_ref(&act_other_chip)
    )
    .is_ok());

    let mut bad_shader = act_other_chip;
    bad_shader.shader_sha256 = "f".repeat(64);
    assert!(check_gpu_math_mode_replay(std::slice::from_ref(&rec_exact), &[bad_shader]).is_err());

    // Count mismatch & ordering mismatch
    assert!(check_gpu_math_mode_replay(std::slice::from_ref(&rec_exact), &[]).is_err());
    let mut k2 = rec_exact.clone();
    k2.kernel_name = "second".into();
    assert!(check_gpu_math_mode_replay(&[rec_exact.clone(), k2.clone()], &[k2, rec_exact]).is_err());

    // Relaxed mode mismatch: within_2_ulps vs within_4_ulps, and cross-chip mismatch
    let w2 = base_rec("within_2_ulps", 2, None);
    let w4 = base_rec("within_4_ulps", 4, None);
    assert!(check_gpu_math_mode_replay(std::slice::from_ref(&w2), &[w4]).is_err());
    let mut w2_other = w2.clone();
    w2_other.device_fingerprint = "amd-rdna".into();
    assert!(check_gpu_math_mode_replay(std::slice::from_ref(&w2), &[w2_other]).is_err());
    let mut w2_backend = w2.clone();
    w2_backend.backend = "vulkan".into();
    assert!(check_gpu_math_mode_replay(&[w2], &[w2_backend]).is_err());

    // Chip-native exact requires matching backend, fingerprint, and proof_sha256
    let cn = base_rec("exact_chip_native_guarded", 0, Some(&"1".repeat(64)));
    assert!(check_gpu_math_mode_replay(std::slice::from_ref(&cn), std::slice::from_ref(&cn)).is_ok());
    let mut cn_bad_proof = cn.clone();
    cn_bad_proof.proof_sha256 = Some("2".repeat(64));
    assert!(check_gpu_math_mode_replay(std::slice::from_ref(&cn), &[cn_bad_proof]).is_err());
    let mut cn_bad_fp = cn.clone();
    cn_bad_fp.device_fingerprint = "other-chip".into();
    assert!(check_gpu_math_mode_replay(&[cn], &[cn_bad_fp]).is_err());
}
