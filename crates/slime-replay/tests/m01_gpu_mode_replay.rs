#![allow(clippy::unwrap_used)]

//! Verifies `.slimerun` archives record GPU numeric precision mode provenance
//! losslessly in both binary (`SLMRUN01` + optional `GPUM` trailer) and JSON exports,
//! while remaining strictly backwards compatible with legacy archives.

use slime_replay::{
    decode_slimerun_bin, encode_slimerun_bin, encode_slimerun_json, GpuMathModeRecord,
    SlimerunArchive, SlimerunHeader,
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
}
