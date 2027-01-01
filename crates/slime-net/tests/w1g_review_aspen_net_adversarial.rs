//! Blind adversarial tests for Wave 1G S05 (`slime_net::unified`).
//! Written by reviewer-aspen (helium-aspen) before reading w1g_unified_protocols.rs.

use slime_net::http2::H2Connection;
use slime_net::http3::{H3Connection, H3Settings};
use slime_net::ws::{WsConfig, WsOpcode};
use slime_net::{
    decode_http1_request, decode_http1_response, encode_http1_request, h2_feed_bytes,
    h3_decode_request, h3_encode_request, negotiate_protocol, quic_decode_varint,
    quic_encode_varint, ws_decode_frame, ws_encode_frame, ProtocolVersion, UnifiedError,
};

#[test]
fn alpn_negotiation_and_unknown_tokens_fail_closed() {
    assert_eq!(negotiate_protocol(&["http/1.1"]).expect("http/1.1"), ProtocolVersion::Http1);
    assert_eq!(negotiate_protocol(&["http/1.1", "h2"]).expect("h2"), ProtocolVersion::Http2);
    assert_eq!(negotiate_protocol(&["http/1.1", "h2", "h3"]).expect("h3"), ProtocolVersion::Http3);
    assert!(matches!(negotiate_protocol(&[]), Err(UnifiedError::UnsupportedAlpn(_))));
    assert!(matches!(
        negotiate_protocol(&["spdy/3", "H3", "h3 "]),
        Err(UnifiedError::UnsupportedAlpn(_))
    ));
    assert_eq!(ProtocolVersion::from_alpn("h2"), Some(ProtocolVersion::Http2));
    assert_eq!(ProtocolVersion::from_alpn("http/2"), None);
}

#[test]
fn quic_varint_and_ws_malformed_frames_fail_closed() {
    // Valid boundary round-trip
    for v in [0u64, 63, 64, 16_383, 16_384, 1_073_741_823, (1u64 << 62) - 1] {
        let enc = quic_encode_varint(v).expect("encode valid varint");
        let (dec, used) = quic_decode_varint(&enc).expect("decode valid varint");
        assert_eq!((dec, used), (v, enc.len()));
    }
    // Over-range varint must fail
    assert!(quic_encode_varint(1u64 << 62).is_err());
    // Truncated varints (empty, 2-byte/4-byte/8-byte prefix missing bytes)
    for bad in [&[][..], &[0x40][..], &[0x80, 0x01][..], &[0xC0, 0, 0, 0, 0, 0, 0][..]] {
        assert!(quic_decode_varint(bad).is_err(), "expected err for {bad:?}");
    }

    let cfg = WsConfig::server(65_536);
    // Valid masked text frame round-trip
    let good = ws_encode_frame(WsOpcode::Text, b"hi", true, Some([1, 2, 3, 4]));
    let (frame, n) = ws_decode_frame(&good, &cfg).expect("valid ws frame");
    assert_eq!(n, good.len());
    assert_eq!(frame.payload, b"hi");

    // Non-zero RSV1 bit
    assert!(ws_decode_frame(&[0xC1, 0x80, 1, 2, 3, 4], &cfg).is_err());
    // Fragmented Ping control frame (FIN=0, opcode=9)
    assert!(ws_decode_frame(&[0x09, 0x80, 1, 2, 3, 4], &cfg).is_err());
    // Oversized control frame payload length (126 on Ping)
    assert!(ws_decode_frame(&[0x89, 0xFE, 0, 126, 1, 2, 3, 4], &cfg).is_err());
    // Truncated extended length frame
    assert!(ws_decode_frame(&[0x82, 0xFF, 0x7F], &cfg).is_err());
    // Reserved opcode 3
    assert!(ws_decode_frame(&[0x83, 0x80, 1, 2, 3, 4], &cfg).is_err());
}

#[test]
fn http1_http2_http3_malformed_inputs_never_panic() {
    // Valid HTTP/1.1 request round-trip
    let req = encode_http1_request("POST", "/api", "example.com", b"abc").expect("valid h1 req enc");
    let parsed = decode_http1_request(&req).expect("valid h1 req");
    assert_eq!(parsed.body, b"abc");
    assert!(decode_http1_request(b"GET / HTTP/1.1\r\n").is_err());
    assert!(decode_http1_response(b"NOT_HTTP").is_err());

    // CRLF header-injection and control/empty inputs must fail closed
    assert!(encode_http1_request("GET", "/", "a\r\nX-Injected: yes", b"").is_err());
    assert!(encode_http1_request("GET\r\nX: 1", "/", "example.com", b"").is_err());
    assert!(encode_http1_request("GET", "/a b", "example.com", b"").is_err());
    assert!(encode_http1_request("", "/", "example.com", b"").is_err());

    // Truncated / oversized HTTP/2 frames
    let mut h2 = H2Connection::new(true);
    assert!(h2_feed_bytes(&mut h2, &[0x00, 0x00, 0x05]).is_err());
    assert!(h2_feed_bytes(&mut h2, &[0xFF, 0xFF, 0xFF, 0x00, 0x00, 0, 0, 0, 1]).is_err());

    // Valid HTTP/3 round-trip and truncated stream frames
    let (ctrl, stream) = h3_encode_request(
        &[(":method", "GET"), (":scheme", "https"), (":path", "/"), (":authority", "example.com")],
        b"ok",
    )
    .expect("encode h3");
    let mut h3 = H3Connection::new(true, H3Settings::default());
    let evs = h3_decode_request(&mut h3, 0, &ctrl, &stream).expect("decode h3");
    assert!(!evs.is_empty());

    let mut h3_bad = H3Connection::new(true, H3Settings::default());
    assert!(matches!(
        h3_decode_request(&mut h3_bad, 0, &[], &[0x01, 0x10, 0xAA]),
        Err(UnifiedError::Http3(_))
    ));
    let mut h3_bad_ctrl = H3Connection::new(true, H3Settings::default());
    // `on_stream_data(..., fin=false)` buffers partial uni-stream varint without panicking.
    assert!(h3_decode_request(&mut h3_bad_ctrl, 0, &[0xFF], &[]).is_ok());
}
