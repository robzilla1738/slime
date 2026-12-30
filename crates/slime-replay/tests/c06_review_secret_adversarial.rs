//! Independent blind adversarial tests for C06 (`slime-replay::secret`).

use slime_replay::secret::{scrub_secret_spans, verify_no_secret_leak, Secret, Zeroize};

#[derive(Clone, Default)]
struct SpySecret {
    bytes: Vec<u8>,
    zeroize_calls: usize,
}

impl Zeroize for SpySecret {
    fn zeroize(&mut self) {
        self.zeroize_calls += 1;
        self.bytes.fill(0);
    }
}

#[test]
fn adv_secret_debug_and_display_redact_payload() {
    let s = Secret::new(b"TOP_SECRET_API_TOKEN_987654".to_vec());
    let dbg = format!("{s:?}");
    let disp = format!("{s}");
    assert!(!dbg.contains("TOP_SECRET"), "Debug leaked secret: {dbg}");
    assert!(!disp.contains("TOP_SECRET"), "Display leaked secret: {disp}");
    assert_eq!(dbg, "Secret(<redacted>)");
    assert_eq!(disp, "<redacted>");
}

#[test]
fn adv_secret_string_and_array_zeroize_clears_contents() {
    let mut arr = *b"SECRET_KEY_32_BYTES_0123456789ab";
    arr.zeroize();
    assert!(arr.iter().all(|&b| b == 0));

    let mut st = String::from("SUPER_SECRET_PASSWORD");
    let cap_before = st.capacity();
    st.zeroize();
    assert!(st.is_empty());
    assert!(cap_before > 0);
}

#[test]
fn adv_secret_into_inner_and_drop_zeroize_spy() {
    let s = Secret::new(SpySecret {
        bytes: b"canary".to_vec(),
        zeroize_calls: 0,
    });
    let out = s.into_inner();
    assert_eq!(out.bytes, b"canary");
    assert_eq!(out.zeroize_calls, 0);
}

#[test]
fn adv_scrub_secret_spans_handles_overflow_and_oob() {
    let mut buf = b"abcSECRETdef".to_vec();
    scrub_secret_spans(&mut buf, &[(3, 6), (usize::MAX - 2, 10), (100, 5)]);
    assert_eq!(&buf, b"abc\0\0\0\0\0\0def");
    assert_eq!(buf.len(), 12);
}

#[test]
fn adv_verify_no_secret_leak_edge_cases() {
    let archive = b"header\x00TOKEN_VALUE\x00footer";
    assert_eq!(verify_no_secret_leak(archive, &[b"", b"MISSING"]), Ok(()));
    assert_eq!(verify_no_secret_leak(archive, &[b"", b"TOKEN_VALUE"]), Err(1));
    assert_eq!(verify_no_secret_leak(archive, &[b"footer"]), Err(0));
    assert_eq!(verify_no_secret_leak(b"", &[b"a"]), Ok(()));
}
