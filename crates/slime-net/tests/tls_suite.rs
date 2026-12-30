//! Tests for safe-Rust TLS 1.3 config validation, RFC 8446 record framing, ALPN negotiation,
//! HTTPS/1.1-over-record helpers, and HTTP/2 closed-stream buffer pruning (`#97`).

use slime_net::http2::MAX_RETAINED_CLOSED_STREAMS;
use slime_net::{
    decode_https_records, decode_https_request, decode_https_response, decode_tls_record,
    encode_https_request, encode_https_response, encode_tls_record, negotiate_alpn, AlpnState,
    H2Connection, H2ErrorCode, H2Frame, H2StreamState, Http1Config, Http1Response, TlsConfig,
    TlsContentType, TlsError, TlsSession, CLIENT_PREFACE, TLS_LEGACY_VERSION_1_0,
    TLS_LEGACY_VERSION_1_2, TLS_MAX_RECORD_LEN, TLS_REC_ALERT, TLS_REC_APPDATA, TLS_REC_HANDSHAKE,
    TLS_VERSION_1_2, TLS_VERSION_1_3,
};

#[test]
fn tls_config_validation() {
    let valid_13 = TlsConfig {
        server_name: "api.example.com".to_string(),
        alpn_protocols: vec!["h2".to_string(), "http/1.1".to_string()],
        verify_peer: true,
        min_version: TLS_VERSION_1_3,
    };
    assert_eq!(valid_13.validate(), Ok(()));

    let valid_12 = TlsConfig {
        min_version: TLS_VERSION_1_2,
        ..valid_13.clone()
    };
    assert_eq!(valid_12.validate(), Ok(()));

    for bad_ver in [0x0300, 0x0301, 0x0302, 0x0305] {
        let cfg = TlsConfig {
            min_version: bad_ver,
            ..valid_13.clone()
        };
        assert_eq!(cfg.validate(), Err(TlsError::UnsupportedVersion(bad_ver)));
    }

    let missing_sni = TlsConfig {
        server_name: "   ".to_string(),
        ..valid_13.clone()
    };
    assert!(matches!(
        missing_sni.validate(),
        Err(TlsError::InvalidServerName(_))
    ));

    let no_verify_no_sni = TlsConfig {
        server_name: String::new(),
        verify_peer: false,
        ..valid_13.clone()
    };
    assert_eq!(no_verify_no_sni.validate(), Ok(()));

    let long_sni = TlsConfig {
        server_name: "a".repeat(256),
        ..valid_13.clone()
    };
    assert!(matches!(
        long_sni.validate(),
        Err(TlsError::InvalidServerName(_))
    ));

    let empty_alpn = TlsConfig {
        alpn_protocols: vec![String::new()],
        ..valid_13.clone()
    };
    assert!(matches!(
        empty_alpn.validate(),
        Err(TlsError::InvalidAlpn(_))
    ));

    let long_alpn = TlsConfig {
        alpn_protocols: vec!["x".repeat(32)],
        ..valid_13
    };
    assert!(matches!(long_alpn.validate(), Err(TlsError::InvalidAlpn(_))));
}

#[test]
fn rfc8446_record_framing_matches_c_abi() {
    for (ct, wire_ct) in [
        (TlsContentType::Alert, TLS_REC_ALERT),
        (TlsContentType::Handshake, TLS_REC_HANDSHAKE),
        (TlsContentType::ApplicationData, TLS_REC_APPDATA),
    ] {
        let payload = b"hello-tls13";
        let wire = encode_tls_record(ct, payload).expect("encode record");
        assert_eq!(wire[0], wire_ct);
        assert_eq!(&wire[1..3], &TLS_LEGACY_VERSION_1_2.to_be_bytes());
        assert_eq!(wire.len(), 5 + payload.len());
        let (rec, used) = decode_tls_record(&wire).expect("decode record");
        assert_eq!(used, wire.len());
        assert_eq!(rec.content_type, ct);
        assert_eq!(rec.legacy_version, TLS_LEGACY_VERSION_1_2);
        assert_eq!(rec.payload, payload);
    }

    // Legacy 0x0301 initial record header is accepted.
    let mut compat = vec![TLS_REC_HANDSHAKE];
    compat.extend_from_slice(&TLS_LEGACY_VERSION_1_0.to_be_bytes());
    compat.extend_from_slice(&2u16.to_be_bytes());
    compat.extend_from_slice(b"hi");
    let (rec, used) = decode_tls_record(&compat).expect("legacy 0x0301 allowed");
    assert_eq!(used, 7);
    assert_eq!(rec.legacy_version, TLS_LEGACY_VERSION_1_0);

    // Reject oversized encode, oversized decode, bad content type, bad version, truncation.
    assert_eq!(
        encode_tls_record(TlsContentType::ApplicationData, &vec![0u8; TLS_MAX_RECORD_LEN + 1]),
        Err(TlsError::RecordTooLarge(TLS_MAX_RECORD_LEN + 1))
    );
    assert_eq!(
        decode_tls_record(&[TLS_REC_APPDATA, 0x03, 0x03, 0x41, 0x00]),
        Err(TlsError::RecordTooLarge(0x4100))
    );
    assert!(matches!(
        decode_tls_record(&[20, 0x03, 0x03, 0x00, 0x00]),
        Err(TlsError::BadRecord(_))
    ));
    assert!(matches!(
        decode_tls_record(&[TLS_REC_APPDATA, 0x03, 0x04, 0x00, 0x00]),
        Err(TlsError::BadRecord(_))
    ));
    assert!(matches!(
        decode_tls_record(&[TLS_REC_APPDATA, 0x03, 0x03, 0x00]),
        Err(TlsError::BadRecord(_))
    ));
    assert!(matches!(
        decode_tls_record(&[TLS_REC_APPDATA, 0x03, 0x03, 0x00, 0x04, 1, 2]),
        Err(TlsError::BadRecord(_))
    ));
}

#[test]
fn alpn_and_session_handshake_state_machine() {
    assert_eq!(
        negotiate_alpn(&["http/1.1", "h2"], &["h2", "http/1.1"]),
        Ok("h2".to_string())
    );
    assert_eq!(negotiate_alpn(&[], &[]), Ok(String::new()));
    assert_eq!(
        negotiate_alpn(&["h2"], &["http/1.1"]),
        Err(TlsError::AlpnMismatch)
    );
    assert_eq!(negotiate_alpn(&["h2"], &[]), Err(TlsError::AlpnMismatch));

    let mut client = TlsSession::new(TlsConfig {
        server_name: "localhost".to_string(),
        alpn_protocols: vec!["http/1.1".to_string(), "h2".to_string()],
        verify_peer: true,
        min_version: TLS_VERSION_1_3,
    })
    .expect("valid client");
    let mut server = TlsSession::new(TlsConfig {
        server_name: "localhost".to_string(),
        alpn_protocols: vec!["h2".to_string(), "http/1.1".to_string()],
        verify_peer: false,
        min_version: TLS_VERSION_1_3,
    })
    .expect("valid server");

    assert_eq!(client.alpn_state(), &AlpnState::Pending);
    assert_eq!(client.encode_app_data(b"x"), Err(TlsError::HandshakeRequired));
    assert_eq!(client.decode_app_data(&[]), Err(TlsError::HandshakeRequired));

    let negotiated = client.handshake(&mut server).expect("handshake");
    assert_eq!(negotiated, "h2");
    assert!(client.is_handshake_done() && server.is_handshake_done());
    assert_eq!(client.negotiated_version(), Some(TLS_VERSION_1_3));
    assert_eq!(server.negotiated_alpn(), Some("h2"));

    let wire = client.encode_app_data(b"ping").expect("app data");
    let (plain, used) = server.decode_app_data(&wire).expect("decode app data");
    assert_eq!(used, wire.len());
    assert_eq!(plain, b"ping");

    // Client demanding TLS 1.3 must reject a TLS 1.2-minimum peer.
    let mut strict_cli = TlsSession::new(TlsConfig {
        server_name: "localhost".to_string(),
        ..TlsConfig::default()
    })
    .expect("strict client");
    let mut tls12_srv = TlsSession::new(TlsConfig {
        server_name: "localhost".to_string(),
        min_version: TLS_VERSION_1_2,
        verify_peer: false,
        ..TlsConfig::default()
    })
    .expect("tls12 server");
    assert_eq!(
        strict_cli.handshake(&mut tls12_srv),
        Err(TlsError::UnsupportedVersion(TLS_VERSION_1_2))
    );
}

#[test]
fn https_over_records_round_trip_and_chunking() {
    let cfg = Http1Config::default();

    let req_wire = encode_https_request("GET", "/health", "localhost", b"").expect("encode req");
    let (req_plain, req_used) = decode_https_records(&req_wire).expect("decode req records");
    assert_eq!(req_used, req_wire.len());
    let req = decode_https_request(&req_plain, &cfg).expect("parse req");
    assert_eq!(req.method, "GET");
    assert_eq!(req.target, "/health");
    assert_eq!(req.header("host"), Some("localhost"));
    assert!(!req.keep_alive);

    // Payload > TLS_MAX_RECORD_LEN spans multiple RFC 8446 records.
    let big_body = vec![b'z'; TLS_MAX_RECORD_LEN * 2 + 123];
    let resp = Http1Response::new(200, "OK", big_body.clone());
    let resp_wire = encode_https_response(&resp);
    assert!(resp_wire.len() > big_body.len() + 15);
    let (resp_plain, resp_used) = decode_https_records(&resp_wire).expect("decode resp records");
    assert_eq!(resp_used, resp_wire.len());
    let (parsed, parsed_used) = decode_https_response(&resp_plain, &cfg).expect("parse resp");
    assert_eq!(parsed_used, resp_plain.len());
    assert_eq!(parsed.status, 200);
    assert_eq!(parsed.body, big_body);

    // Reject CRLF/space injection and non-application-data records.
    assert!(matches!(
        encode_https_request("GET\r\nX: 1", "/", "localhost", b""),
        Err(TlsError::InvalidHttpField("method"))
    ));
    assert!(matches!(
        encode_https_request("GET", "/a b", "localhost", b""),
        Err(TlsError::InvalidHttpField("target"))
    ));
    assert!(matches!(
        encode_https_request("GET", "/", "evil\r\nHost: b", b""),
        Err(TlsError::InvalidHttpField("host"))
    ));
    assert!(matches!(
        encode_https_request("GET", "/", "bad host", b""),
        Err(TlsError::InvalidHttpField("host"))
    ));
    assert!(matches!(
        encode_https_request("G\tT", "/", "localhost", b""),
        Err(TlsError::InvalidHttpField("method"))
    ));
    assert!(matches!(
        encode_https_request("GET", "/a\x0bb", "localhost", b""),
        Err(TlsError::InvalidHttpField("target"))
    ));
    assert!(matches!(
        encode_https_request("GET", "/", "local\x7fhost", b""),
        Err(TlsError::InvalidHttpField("host"))
    ));
    let alert_wire = encode_tls_record(TlsContentType::Alert, &[2, 42]).expect("alert");
    assert!(matches!(
        decode_https_records(&alert_wire),
        Err(TlsError::BadRecord(_))
    ));
}

#[test]
fn h2_closed_streams_clear_data_and_prune_bounded() {
    let mut srv = H2Connection::new(true);
    srv.consume_preface(CLIENT_PREFACE).expect("preface");

    let total = MAX_RETAINED_CLOSED_STREAMS + 100;
    for i in 0..total {
        let sid = u32::try_from(i * 2 + 1).expect("stream id");
        let hdr = srv.encoder.encode(&[(":method", "POST"), (":scheme", "https"), (":path", "/")], false);
        srv.receive_frame(H2Frame::headers(sid, hdr, false, true))
            .expect("headers");
        srv.receive_frame(H2Frame::data(sid, vec![b'A'; 1024], true))
            .expect("data end_stream");
        srv.replenish_recv_window(0, 1024).expect("replenish conn");
        assert_eq!(srv.streams[&sid].data.len(), 1024);

        srv.send_headers(sid, &[(":status", "200")], true, true)
            .expect("close stream");
        let closed = &srv.streams[&sid];
        assert_eq!(closed.state, H2StreamState::Closed);
        assert!(closed.data.is_empty());
        assert_eq!(closed.data.capacity(), 0);
        assert!(closed.headers.is_empty());
    }

    assert_eq!(srv.streams.len(), MAX_RETAINED_CLOSED_STREAMS);
    assert!(!srv.streams.contains_key(&1));

    // Pruned old stream ID must still be rejected as non-monotonic.
    let err = srv
        .receive_frame(H2Frame::headers(1, vec![0x82], true, true))
        .expect_err("reopen pruned stream");
    assert_eq!(err.code, H2ErrorCode::ProtocolError);

    // RST_STREAM clears buffered data too, and duplicate RST_STREAM stays bounded.
    let extra = u32::try_from(total * 2 + 1).expect("extra sid");
    let hdr = srv.encoder.encode(&[(":method", "POST"), (":scheme", "https"), (":path", "/")], false);
    srv.receive_frame(H2Frame::headers(extra, hdr, false, true))
        .expect("extra headers");
    srv.receive_frame(H2Frame::data(extra, vec![b'B'; 512], false))
        .expect("extra data");
    srv.receive_frame(H2Frame::rst_stream(extra, H2ErrorCode::Cancel))
        .expect("rst");
    assert!(srv.streams[&extra].data.is_empty());
    assert_eq!(srv.streams[&extra].data.capacity(), 0);
    assert_eq!(srv.streams.len(), MAX_RETAINED_CLOSED_STREAMS);
    srv.receive_frame(H2Frame::rst_stream(extra, H2ErrorCode::Cancel))
        .expect("dup rst");
    assert_eq!(srv.streams.len(), MAX_RETAINED_CLOSED_STREAMS);
}
