//! Unified facade tests and trap-free malformed-frame coverage across
//! HTTP/1.1, HTTP/2, HTTP/3, QPACK, QUIC, and WebSocket parsers.

use slime_net::{
    decode_http1_request, decode_http1_response, decode_packet, encode_http1_request,
    h2_encode_frame, h2_feed_bytes, h3_decode_request, h3_encode_request, negotiate_protocol,
    quic_decode_varint, quic_encode_varint, ws_decode_frame, ws_encode_frame, H2Connection,
    H2Frame, H2FrameHeader, H3Connection, H3Settings, ProtocolVersion, QpackDecoder, WsConfig,
    WsOpcode,
};

#[test]
fn unified_protocol_negotiation_and_roundtrips() {
    assert_eq!(negotiate_protocol(&["http/1.1", "h2", "h3"]).expect("h3"), ProtocolVersion::Http3);
    assert_eq!(negotiate_protocol(&["http/1.1", "h2"]).expect("h2"), ProtocolVersion::Http2);
    assert_eq!(negotiate_protocol(&["http/1.1"]).expect("h1"), ProtocolVersion::Http1);
    assert!(negotiate_protocol(&["spdy/3"]).is_err());

    let req_bytes = encode_http1_request("GET", "/health", "localhost", b"").expect("encode h1");
    let req = decode_http1_request(&req_bytes).expect("decode h1");
    assert_eq!(req.method, "GET");
    assert_eq!(req.target, "/health");
    assert!(encode_http1_request("GET", "/", "a\r\nX-Injected: yes", b"").is_err());
    assert!(encode_http1_request("GET\r\n", "/", "localhost", b"").is_err());
    assert!(encode_http1_request("GET", "/\0x", "localhost", b"").is_err());

    let mut h2 = H2Connection::new(true);
    let h2_settings = h2_encode_frame(&H2Frame::settings(&[], false));
    let h2_events = h2_feed_bytes(&mut h2, &h2_settings).expect("h2 feed");
    assert!(!h2_events.is_empty());

    let (ctrl, stream) = h3_encode_request(&[(":method", "GET"), (":path", "/ok")], b"hi").expect("h3 encode");
    let mut h3 = H3Connection::new(true, H3Settings::default());
    let events = h3_decode_request(&mut h3, 0, &ctrl, &stream).expect("h3 decode");
    assert!(events.len() >= 3, "expected SETTINGS+HEADERS+DATA, got {events:?}");

    let vbuf = quic_encode_varint(1_000_000).expect("quic encode varint");
    let (v, n) = quic_decode_varint(&vbuf).expect("quic decode varint");
    assert_eq!(v, 1_000_000);
    assert_eq!(n, vbuf.len());

    let frame = ws_encode_frame(WsOpcode::Text, b"hello", true, Some([1, 2, 3, 4]));
    let (decoded, consumed) = ws_decode_frame(&frame, &WsConfig::server(65_536)).expect("ws decode");
    assert_eq!(consumed, frame.len());
    assert_eq!(decoded.payload, b"hello");
}

#[test]
fn malformed_frames_never_panic_across_all_six_parsers() {
    let mut state = 0x5eed_cafe_1234_5678u64;
    let mut next_byte = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state & 0xff) as u8
    };
    let ws_cfg = WsConfig::server(65_536);
    let qpack = QpackDecoder::new(64, 4);
    for len in [0usize, 1, 2, 3, 5, 9, 16, 33, 64] {
        for _ in 0..8 {
            let buf: Vec<u8> = (0..len).map(|_| next_byte()).collect();
            let _ = decode_http1_request(&buf);
            let _ = decode_http1_response(&buf);
            let _ = H2FrameHeader::decode(&buf, 16_384);
            let mut h2 = H2Connection::new(true);
            let _ = h2_feed_bytes(&mut h2, &buf);
            let mut h3 = H3Connection::new(true, H3Settings::default());
            let _ = h3.on_stream_data(2, &buf, false);
            let _ = qpack.decode_field_section(&buf);
            let _ = quic_decode_varint(&buf);
            let _ = decode_packet(&buf, 4);
            let _ = ws_decode_frame(&buf, &ws_cfg);
        }
    }
    // Truncated & oversized boundary probes
    assert!(decode_http1_request(b"GET / HTTP/1.1\r\n").is_err());
    assert!(ws_decode_frame(&[0x81, 0x7f, 0xff], &ws_cfg).is_err());
    assert!(quic_decode_varint(&[0xc0, 0x01]).is_err());
    let mut h3 = H3Connection::new(true, H3Settings::default());
    assert!(matches!(
        h3_decode_request(&mut h3, 0, &[], &[0x01, 0x05, 0xaa]),
        Err(slime_net::UnifiedError::Http3(_))
    ));
}
