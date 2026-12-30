//! Shared cross-ecosystem conformance vectors for P07.
//!
//! Defines deterministic expected answers for the shared buffer processor,
//! streaming decoder, 1,000,000-element zero-copy array kernel, and lifecycle
//! state transitions (callback, cancellation, memory growth, finalization),
//! rendered identically for C, C++, Rust, Swift, Node/TS, Python, Kotlin/JVM,
//! C#, Go, and Wasm hosts.

use std::fmt::Write as _;

/// Number of elements used in the zero-copy large-array conformance check.
pub const MILLION_ELEM_LEN: usize = 1_000_000;

/// Single deterministic conformance vector entry.
#[derive(Debug, Clone, PartialEq)]
pub struct ConformanceVector {
    /// Stable vector identifier.
    pub id: &'static str,
    /// Brief description of the invariant.
    pub description: &'static str,
    /// Expected checksum or scalar result.
    pub expected_u64: u64,
    /// Expected element count or length.
    pub expected_len: usize,
}

/// Returns the canonical P07 conformance vectors shared across all hosts.
pub fn shared_conformance_vectors() -> Vec<ConformanceVector> {
    // Expected FNV-1a 64-bit checksum of streaming chunks ["slime-", "p07-", "ok"].
    let stream_hash = fnv1a64(b"slime-p07-ok");
    // Expected sum of `i % 7` for i in 0..1_000_000:
    // 142_857 full cycles of (0+1+2+3+4+5+6=21) + remainder 0 (1_000_000 = 142_857 * 7 + 1 -> +0)
    let million_sum = million_array_expected_sum();
    vec![
        ConformanceVector {
            id: "buffer_scale_sum",
            description: "In-place float32 buffer scale by 2.0 on [1, 2, 3, 4] -> sum = 20",
            expected_u64: 20,
            expected_len: 4,
        },
        ConformanceVector {
            id: "stream_decode_fnv1a",
            description: "Streaming decoder over chunks ['slime-', 'p07-', 'ok'] matches FNV-1a 64",
            expected_u64: stream_hash,
            expected_len: 12,
        },
        ConformanceVector {
            id: "million_zero_copy",
            description: "1,000,000-element int32 array kernel with zero-copy pointer identity",
            expected_u64: million_sum,
            expected_len: MILLION_ELEM_LEN,
        },
        ConformanceVector {
            id: "cancel_during_callback",
            description: "Cancellation triggered during callback stops subsequent chunks with code 13",
            expected_u64: 13,
            expected_len: 1,
        },
        ConformanceVector {
            id: "finalizer_once",
            description: "Managed handle finalization / explicit dispose runs destructor at most once",
            expected_u64: 1,
            expected_len: 1,
        },
        ConformanceVector {
            id: "memory_growth_epoch",
            description: "Host memory growth advances epoch and rejects stale retained view reads",
            expected_u64: 1,
            expected_len: 1,
        },
    ]
}

/// Computes the exact FNV-1a 64-bit hash used by the streaming decoder vector.
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Computes the expected sum of `((i as u64) % 7) + 1`? No: `i % 7` for `0..1_000_000`.
pub fn million_array_expected_sum() -> u64 {
    let full = (MILLION_ELEM_LEN as u64) / 7;
    let rem = (MILLION_ELEM_LEN as u64) % 7;
    full * 21 + (0..rem).sum::<u64>()
}

/// Serializes shared conformance vectors as deterministic JSON.
pub fn emit_conformance_json() -> String {
    let vectors = shared_conformance_vectors();
    let mut out = String::from("{\n  \"schema_version\": 1,\n  \"vectors\": [\n");
    for (i, v) in vectors.iter().enumerate() {
        let comma = if i + 1 == vectors.len() { "" } else { "," };
        let _ = writeln!(
            out,
            "    {{\"id\": \"{}\", \"expected_u64\": {}, \"expected_len\": {}, \"description\": \"{}\"}}{comma}",
            v.id, v.expected_u64, v.expected_len, v.description
        );
    }
    out.push_str("  ]\n}\n");
    out
}

/// Serializes shared conformance vectors as C11 compile-time constants.
pub fn emit_conformance_c_header() -> String {
    let stream_hash = fnv1a64(b"slime-p07-ok");
    let million_sum = million_array_expected_sum();
    format!(
        "#ifndef SLIME_P07_CONFORMANCE_H\n\
         #define SLIME_P07_CONFORMANCE_H\n\
         #include <stdint.h>\n\
         #define SLIME_CONF_MILLION_LEN {MILLION_ELEM_LEN}u\n\
         #define SLIME_CONF_STREAM_FNV1A 0x{stream_hash:016x}ULL\n\
         #define SLIME_CONF_MILLION_SUM {million_sum}ULL\n\
         #define SLIME_CONF_BUFFER_SCALE_SUM 20ULL\n\
         #define SLIME_CONF_CANCEL_CODE 13u\n\
         #endif /* SLIME_P07_CONFORMANCE_H */\n"
    )
}
