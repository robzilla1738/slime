#![allow(clippy::unwrap_used)]

//! Verifies `.slimerun` archives record GPU numeric precision mode provenance
//! losslessly in both binary (`SLMRUN01` + optional `GPUM` trailer) and JSON exports,
//! while remaining strictly backwards compatible with legacy archives.

use slime_replay::{
    check_gpu_math_mode_replay, decode_slimerun_bin, encode_slimerun_bin, encode_slimerun_json,
    GpuMathModeRecord, SlimerunArchive, SlimerunHeader,
};

#[test]
fn slimerun_records_gpu_math_modes_losslessly_and_rejects_bad_trailer() {
    let mut archive = SlimerunArchive::new(SlimerunHeader::default());
    // Empty list keeps legacy SLMRUN01 encoding byte-compatible with zero trailer.
    let legacy_bin = encode_slimerun_bin(&archive).unwrap();
    let legacy_decoded = decode_slimerun_bin(&legacy_bin).unwrap();
    assert!(legacy_decoded.gpu_math_modes.is_empty());

    archive.gpu_math_modes.push(GpuMathModeRecord {
        kernel_name: "k04_div".into(),
        backend: "metal".into(),
        mode: "exact_chip_native_guarded".into(),
        max_ulps: 0,
        device_fingerprint: "a".repeat(64),
        shader_sha256: "b".repeat(64),
        proof_sha256: Some("c".repeat(64)),
    });
    archive.gpu_math_modes.push(GpuMathModeRecord {
        kernel_name: "k25_sin".into(),
        backend: "webgpu".into(),
        mode: "within_4_ulps".into(),
        max_ulps: 4,
        device_fingerprint: "d".repeat(64),
        shader_sha256: "e".repeat(64),
        proof_sha256: None,
    });

    let bin = encode_slimerun_bin(&archive).unwrap();
    let decoded = decode_slimerun_bin(&bin).unwrap();
    assert_eq!(decoded.gpu_math_modes, archive.gpu_math_modes);

    let json = encode_slimerun_json(&decoded);
    assert!(json.contains("\"gpu_math_modes\""), "{json}");
    assert!(json.contains("\"exact_chip_native_guarded\""), "{json}");
    assert!(json.contains("\"within_4_ulps\""), "{json}");
    assert!(json.contains("\"max_ulps\": 4"), "{json}");
    assert!(json.contains("\"proof_sha256\": null"), "{json}");

    // Flipping the `GPUM` tag and recomputing checksum must be rejected cleanly.
    let mut bad = bin.clone();
    let tag_pos = bad.windows(4).position(|w| w == b"GPUM").expect("GPUM tag");
    bad[tag_pos] = b'X';
    // Recompute trailing FNV-1a checksum so the test exercises trailer validation itself.
    let body = &bad[8..bad.len() - 8];
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in body {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    let tail = bad.len() - 8;
    bad[tail..].copy_from_slice(&h.to_le_bytes());
    assert!(decode_slimerun_bin(&bad).is_err());

    // Round 2: mode/max_ulps/proof/portable invariant checks on encode & decode.
    let mk_bad = |mode: &str, max_ulps: u32, proof: Option<&str>, portable: bool| {
        let h = SlimerunHeader {
            portable,
            ..SlimerunHeader::default()
        };
        let mut a = SlimerunArchive::new(h);
        a.gpu_math_modes.push(GpuMathModeRecord {
            kernel_name: "k".into(),
            backend: "metal".into(),
            mode: mode.into(),
            max_ulps,
            device_fingerprint: "a".repeat(64),
            shader_sha256: "b".repeat(64),
            proof_sha256: proof.map(str::to_owned),
        });
        a
    };
    for bad_arch in [
        mk_bad("exact", 42, None, false),
        mk_bad("within_4_ulps", 0, None, false),
        mk_bad("within_04_ulps", 4, None, false),
        mk_bad("banana", 0, None, false),
        mk_bad("exact_chip_native", 0, None, false),
        mk_bad("exact_chip_native_guarded", 0, Some(""), false),
        mk_bad("within_4_ulps", 4, None, true),
    ] {
        assert!(encode_slimerun_bin(&bad_arch).is_err(), "encode must reject {:?}", bad_arch.gpu_math_modes);
    }
    // Tampering mode inside a valid binary (with recomputed checksum) must fail decode too.
    let mut bad_decode = bin.clone();
    let mode_pos = bad_decode
        .windows(b"within_4_ulps".len())
        .position(|w| w == b"within_4_ulps")
        .expect("within_4_ulps in binary");
    bad_decode[mode_pos..mode_pos + 13].copy_from_slice(b"within_9_ulps");
    let body = &bad_decode[8..bad_decode.len() - 8];
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in body {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    let tail = bad_decode.len() - 8;
    bad_decode[tail..].copy_from_slice(&h.to_le_bytes());
    assert!(decode_slimerun_bin(&bad_decode).is_err(), "decode must reject mismatched max_ulps");
}

#[test]
fn record_gpu_math_mode_and_replay_mismatch_detection() {
    let exact = GpuMathModeRecord {
        kernel_name: "m01_startup_probe".into(),
        backend: "metal".into(),
        mode: "exact".into(),
        max_ulps: 0,
        device_fingerprint: "1".repeat(64),
        shader_sha256: "2".repeat(64),
        proof_sha256: None,
    };
    let mut exact_other_chip = exact.clone();
    exact_other_chip.backend = "vulkan".into();
    exact_other_chip.device_fingerprint = "9".repeat(64);
    assert!(check_gpu_math_mode_replay(std::slice::from_ref(&exact), &[exact_other_chip]).is_ok());

    let mut archive = SlimerunArchive::new(SlimerunHeader::default());
    archive.record_gpu_math_mode(exact.clone()).unwrap();
    let encoded = encode_slimerun_bin(&archive).unwrap();
    let decoded = decode_slimerun_bin(&encoded).unwrap();
    assert!(check_gpu_math_mode_replay(&decoded.gpu_math_modes, std::slice::from_ref(&exact)).is_ok());

    // Eager validation rejects invalid mode/ulps and portable inexact records before encode.
    let mut bad = exact.clone();
    bad.max_ulps = 2;
    assert!(archive.record_gpu_math_mode(bad).is_err());
    let mut portable_archive = SlimerunArchive::new(SlimerunHeader {
        portable: true,
        ..SlimerunHeader::default()
    });
    let within4 = GpuMathModeRecord {
        mode: "within_4_ulps".into(),
        max_ulps: 4,
        ..exact.clone()
    };
    assert!(portable_archive.record_gpu_math_mode(within4.clone()).is_err());

    // Mode, shader digest, and empty-vs-nonempty mismatches fail replay verification.
    let err = check_gpu_math_mode_replay(std::slice::from_ref(&exact), std::slice::from_ref(&within4)).unwrap_err();
    assert!(format!("{err}").contains("mode"), "{err}");
    let mut bad_shader = exact.clone();
    bad_shader.shader_sha256 = "f".repeat(64);
    let err = check_gpu_math_mode_replay(std::slice::from_ref(&exact), &[bad_shader]).unwrap_err();
    assert!(format!("{err}").contains("shader_sha256"), "{err}");
    assert!(check_gpu_math_mode_replay(&[exact], &[]).is_err());

    // Chip-native and within(k) modes require matching device fingerprint and proof digest.
    let native = GpuMathModeRecord {
        kernel_name: "k04_div".into(),
        backend: "metal".into(),
        mode: "exact_chip_native_guarded".into(),
        max_ulps: 0,
        device_fingerprint: "a".repeat(64),
        shader_sha256: "b".repeat(64),
        proof_sha256: Some("c".repeat(64)),
    };
    let mut diff_dev = native.clone();
    diff_dev.device_fingerprint = "d".repeat(64);
    assert!(check_gpu_math_mode_replay(std::slice::from_ref(&native), &[diff_dev]).is_err());
    let mut diff_proof = native.clone();
    diff_proof.proof_sha256 = Some("e".repeat(64));
    assert!(check_gpu_math_mode_replay(&[native], &[diff_proof]).is_err());
    let mut diff_within_dev = within4.clone();
    diff_within_dev.device_fingerprint = "8".repeat(64);
    assert!(check_gpu_math_mode_replay(&[within4], &[diff_within_dev]).is_err());
}
