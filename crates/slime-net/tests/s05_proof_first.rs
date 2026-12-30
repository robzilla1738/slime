//! Proof-first regression suite for S05 network library defects (plus passing controls).

use std::time::Duration;

use slime_net::http2::{H2Connection, H2ErrorCode, H2Frame, H2FrameHeader, H2FrameType, CLIENT_PREFACE};
use slime_net::{
    decode_chunked, ws_accept_key_bytes, ws_parse_server_handshake_borrowed,
    ws_verify_client_handshake_response, Http1Config, Http1Error, Http1Request, Http1Response,
    WsError, WsFrame, WsOpcode, WsReassembler,
};

#[test]
fn control_valid_rfc_http1_ws_and_h2() {
    let cfg = Http1Config::default();
    let req = Http1Request::parse(
        b"GET /ok HTTP/1.1\r\nHost: example.com\r\nX-Pad: \tval \t\r\n\r\n",
        &cfg,
        None,
    )
    .expect("valid GET control");
    assert_eq!(req.header("x-pad"), Some("val"));
    assert_eq!(req.header("host"), Some("example.com"));

    let resp = Http1Response::new(200, "OK", b"ok".to_vec());
    let wire = resp.encode_checked().expect("encode control");
    let (parsed, used) = Http1Response::parse(&wire, &cfg).expect("parse control");
    assert_eq!(used, wire.len());
    assert_eq!(parsed.body, b"ok");

    let ws_req = b"GET /ws HTTP/1.1\r\nHost: example.com\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n";
    let (key, consumed) = ws_parse_server_handshake_borrowed(ws_req, 1024).expect("ws req control");
    assert_eq!(key, "dGhlIHNhbXBsZSBub25jZQ==");
    assert_eq!(consumed, ws_req.len());
    assert_eq!(ws_accept_key_bytes(key), *b"s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");

    let mut srv = H2Connection::new(true);
    srv.consume_preface(CLIENT_PREFACE).expect("h2 preface control");
    let block = srv
        .encoder
        .encode(&[(":method", "GET"), (":path", "/"), (":scheme", "https")], false);
    assert!(srv
        .receive_frame(H2Frame::headers(1, block, true, true))
        .expect("h2 headers control")
        .is_some());
}

#[test]
fn defect_http1_ows_must_not_strip_unicode_whitespace() {
    let cfg = Http1Config::default();
    let nbsp = "\u{00a0}";
    let req_raw = format!(
        "GET / HTTP/1.1\r\nHost: example.com\r\nX-Nbsp: \t{nbsp}hi{nbsp} \t\r\nConnection: close{nbsp}\r\n\r\n"
    );
    let req = Http1Request::parse(req_raw.as_bytes(), &cfg, None).expect("parse req with nbsp");
    assert_eq!(req.header("x-nbsp"), Some("\u{00a0}hi\u{00a0}"));
    // `close\u{00a0}` is NOT the token `close` per RFC 9110 OWS.
    assert!(req.keep_alive, "Unicode NBSP must not be trimmed from Connection token");

    let resp_raw = format!(
        "HTTP/1.1 200 OK\r\nX-Nbsp: {nbsp}hi{nbsp}\r\nContent-Length: 2\r\n\r\nok"
    );
    let (resp, _) = Http1Response::parse(resp_raw.as_bytes(), &cfg).expect("parse resp with nbsp");
    let val = resp
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("x-nbsp"))
        .map(|(_, v)| v.as_str());
    assert_eq!(val, Some("\u{00a0}hi\u{00a0}"));

    // Leading space/NBSP before chunk size is illegal (RFC 9112 §7.1.1).
    assert!(matches!(
        decode_chunked(b" 3\r\nabc\r\n0\r\n\r\n", 64),
        Err(Http1Error::Malformed(_))
    ));
    assert!(matches!(
        decode_chunked("\u{00a0}3\r\nabc\r\n0\r\n\r\n".as_bytes(), 64),
        Err(Http1Error::Malformed(_))
    ));
    // CTL/NUL in chunk extension must be rejected.
    assert!(matches!(
        decode_chunked(b"3;ext=\x00bad\r\nabc\r\n0\r\n\r\n", 64),
        Err(Http1Error::Malformed(_))
    ));
}

#[test]
fn defect_http1_host_cl_te_expect_and_head_framing() {
    let cfg = Http1Config {
        deadline: Duration::from_secs(5),
        ..Http1Config::default()
    };

    // Duplicate Host must be rejected (RFC 9112 §3.2).
    assert!(matches!(
        Http1Request::parse(
            b"GET / HTTP/1.1\r\nHost: a.example\r\nHost: a.example\r\n\r\n",
            &cfg,
            None
        ),
        Err(Http1Error::Malformed(_))
    ));

    // Duplicate identical Content-Length header lines must be rejected.
    assert!(matches!(
        Http1Request::parse(
            b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\nContent-Length: 3\r\n\r\nabc",
            &cfg,
            None
        ),
        Err(Http1Error::Malformed(_))
    ));
    assert!(matches!(
        Http1Response::parse(
            b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nContent-Length: 3\r\n\r\nabc",
            &cfg
        ),
        Err(Http1Error::Malformed(_))
    ));

    // Multiple Transfer-Encoding headers or `identity, chunked` parity on requests.
    assert!(matches!(
        Http1Request::parse(
            b"POST / HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
            &cfg,
            None
        ),
        Err(Http1Error::Malformed(_))
    ));
    let id_chunked = Http1Request::parse(
        b"POST / HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: identity, chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n",
        &cfg,
        None,
    )
    .expect("identity, chunked request");
    assert_eq!(id_chunked.body, b"abc");

    // Expect: 100-continue MUST be ignored on HTTP/1.0 (RFC 9110 §10.1.1).
    let http10 = Http1Request::parse(
        b"POST / HTTP/1.0\r\nHost: x\r\nExpect: 100-continue\r\nContent-Length: 0\r\n\r\n",
        &cfg,
        None,
    )
    .expect("http1.0 expect");
    assert!(!http10.expects_continue());

    // Response encode_checked must reject caller-supplied framing headers.
    let mut bad_resp = Http1Response::new(200, "OK", b"hi".to_vec());
    bad_resp.headers.push(("Content-Length".into(), "999".into()));
    assert!(bad_resp.encode_checked().is_err());

    let mut bad_resp_te = Http1Response::new(200, "OK", b"hi".to_vec());
    bad_resp_te
        .headers
        .push(("Transfer-Encoding".into(), "chunked".into()));
    assert!(bad_resp_te.encode_checked().is_err());

    // HEAD response with non-zero Content-Length and empty body succeeds (RFC 9112 §6.3 rule 1).
    let head_raw = b"HTTP/1.1 200 OK\r\nContent-Length: 15728640\r\nContent-Type: application/octet-stream\r\n\r\n";
    let (head_resp, used) = Http1Response::parse_for_request(head_raw, &cfg, true, false)
        .expect("HEAD response with large Content-Length and empty body");
    assert_eq!(head_resp.status, 200);
    assert!(head_resp.body.is_empty());
    assert_eq!(used, head_raw.len());
}

#[test]
fn defect_ws_handshake_status_smuggling_and_reassembler() {
    // Status line "HTTP/1.1 1010 Evil" must NOT match "HTTP/1.1 101".
    let spoof = b"HTTP/1.1 1010 Evil\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n";
    assert!(matches!(
        ws_verify_client_handshake_response(spoof, "dGhlIHNhbXBsZSBub25jZQ==", 1024),
        Err(WsError::Protocol(_))
    ));

    // Duplicate Sec-WebSocket-Key must be rejected.
    let dup_key = b"GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n";
    assert!(matches!(
        ws_parse_server_handshake_borrowed(dup_key, 1024),
        Err(WsError::Protocol(_))
    ));

    // Control char in WS upgrade header must be rejected.
    let ctl_hdr = b"GET /ws HTTP/1.1\r\nHost: x\r\nX-Bad: a\x00b\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n";
    assert!(matches!(
        ws_parse_server_handshake_borrowed(ctl_hdr, 1024),
        Err(WsError::Protocol(_))
    ));

    // NBSP must not be trimmed from Sec-WebSocket-Accept.
    let nbsp_101 = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: \u{00a0}s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n";
    assert!(matches!(
        ws_verify_client_handshake_response(nbsp_101.as_bytes(), "dGhlIHNhbXBsZSBub25jZQ==", 1024),
        Err(WsError::Protocol(_))
    ));

    // Direct push_frame must reject fragmented control frame and fail-fast invalid UTF-8 fragment.
    let mut r = WsReassembler::new(1024);
    assert!(matches!(
        r.push_frame(WsFrame {
            fin: false,
            opcode: WsOpcode::Close,
            payload: vec![],
        }),
        Err(WsError::Protocol(_))
    ));
    assert_eq!(
        r.push_frame(WsFrame {
            fin: false,
            opcode: WsOpcode::Text,
            payload: vec![0xff],
        }),
        Err(WsError::InvalidUtf8)
    );
}

#[test]
fn defect_http2_rfc9113_security_checks() {
    // 1. Client must reject server-initiated HEADERS on an unknown stream.
    let mut cli = H2Connection::new(false);
    let block = cli.encoder.encode(&[(":status", "200")], false);
    assert_eq!(
        cli.receive_frame(H2Frame::headers(2, block, true, true))
            .expect_err("server-initiated stream on client")
            .code,
        H2ErrorCode::ProtocolError
    );

    // 2. Trailer HEADERS without END_STREAM must be rejected.
    let mut srv = H2Connection::new(true);
    srv.consume_preface(CLIENT_PREFACE).expect("preface");
    let req_hdr = srv.encoder.encode(&[(":method", "POST"), (":path", "/"), (":scheme", "https")], false);
    srv.receive_frame(H2Frame::headers(1, req_hdr, false, true)).expect("open stream");
    let tr_hdr = srv.encoder.encode(&[("x-trailer", "1")], false);
    assert_eq!(
        srv.receive_frame(H2Frame::headers(1, tr_hdr, false, true))
            .expect_err("trailer without END_STREAM")
            .code,
        H2ErrorCode::ProtocolError
    );

    // 3. Uppercase header name & connection-specific header & pseudo-header after regular rejected.
    let mut srv2 = H2Connection::new(true);
    srv2.consume_preface(CLIENT_PREFACE).expect("preface");
    for (label, hdrs) in [
        ("uppercase", vec![(":method", "GET"), ("X-Bad", "1")]),
        ("connection", vec![(":method", "GET"), ("connection", "keep-alive")]),
        ("pseudo-after-regular", vec![("host", "x"), (":method", "GET")]),
        ("te-bad", vec![(":method", "GET"), ("te", "gzip")]),
    ] {
        let sid = match label {
            "uppercase" => 1,
            "connection" => 3,
            "pseudo-after-regular" => 5,
            _ => 7,
        };
        let b = srv2.encoder.encode(&hdrs, false);
        assert_eq!(
            srv2.receive_frame(H2Frame::headers(sid, b, true, true))
                .expect_err(label)
                .code,
            H2ErrorCode::ProtocolError,
            "case {label}"
        );
    }

    // 4. SETTINGS_HEADER_TABLE_SIZE = u32::MAX must not blow up encoder cap.
    let mut srv3 = H2Connection::new(true);
    srv3.consume_preface(CLIENT_PREFACE).expect("preface");
    srv3.receive_frame(H2Frame::settings(&[(0x1, u32::MAX)], false))
        .expect("settings table size");
    // Ensure a follow-up encode doesn't allocate unbounded memory or fail.
    let mut h_out = Vec::new();
    for i in 0..2000 {
        let v = format!("val-{i:04}-{}", "x".repeat(40));
        h_out.push(("x-k", v));
    }
    let refs: Vec<(&str, &str)> = h_out.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let _ = srv3.encoder.encode(&refs, false);
    assert!(
        srv3.encoder.dynamic_table_size() <= 65_536,
        "encoder dynamic table grew unboundedly to {}",
        srv3.encoder.dynamic_table_size()
    );

    // 5. RST_STREAM on evicted previously-closed stream must be ignored, not ProtocolError.
    let mut srv4 = H2Connection::new(true);
    srv4.consume_preface(CLIENT_PREFACE).expect("preface");
    for i in 0..150u32 {
        let sid = i * 2 + 1;
        let b = srv4
            .encoder
            .encode(&[(":method", "GET"), (":scheme", "https"), (":path", "/")], false);
        srv4.receive_frame(H2Frame::headers(sid, b, true, true)).expect("open");
        srv4.send_headers(sid, &[(":status", "200")], true, true).expect("close");
    }
    let old_rst = H2Frame {
        header: H2FrameHeader {
            length: 4,
            frame_type: H2FrameType::RstStream as u8,
            flags: 0,
            stream_id: 1,
        },
        payload: (H2ErrorCode::Cancel as u32).to_be_bytes().to_vec(),
    };
    assert!(srv4.receive_frame(old_rst).is_ok(), "RST_STREAM on evicted closed stream must be ignored");
}

#[test]
fn s05_round2_regressions_http1_http2_and_ws() {
    use slime_net::{Http1ConnReader, WsFrame, WsMessage, WsOpcode, WsReassembler};

    // 1. Http1ConnReader::next_request must NOT report expects_continue for HTTP/1.0.
    let cfg = Http1Config {
        max_headers: 16,
        max_header_bytes: 1024,
        max_body_bytes: 1024,
        deadline: Duration::from_secs(5),
        max_pool_idle: 0,
    };
    let mut reader = Http1ConnReader::new(cfg);
    reader
        .feed(b"POST / HTTP/1.0\r\nHost: x\r\nExpect: 100-continue\r\n\r\n", 0)
        .expect("feed");
    let r10 = reader.next_request(0).expect("parse").expect("complete");
    assert!(!r10.expects_continue, "HTTP/1.0 must not expect 100-continue");

    // 2. Reject Content-Length + Transfer-Encoding: identity and NBSP-only Host.
    assert!(Http1Request::parse(
        b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\nTransfer-Encoding: identity\r\n\r\n",
        &cfg,
        None,
    )
    .is_err());
    assert!(Http1Response::parse(
        b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nTransfer-Encoding: identity\r\n\r\n",
        &cfg,
    )
    .is_err());
    let nbsp_host = Http1Request::parse("GET / HTTP/1.1\r\nHost: \u{00a0}\r\n\r\n".as_bytes(), &cfg, None)
        .expect("syntactic parse");
    assert!(!nbsp_host.has_host(), "NBSP-only Host must not satisfy has_host()");

    // 3. H2 validate_h2_headers rejects CTL, leading/trailing OWS, colon/high-byte names, missing pseudos.
    let bad_h2: &[(&str, &[(&str, &str)])] = &[
        ("ctl_0x01", &[(":method", "GET"), (":scheme", "https"), (":path", "/"), ("x-a", "a\x01b")]),
        ("ctl_esc", &[(":method", "GET"), (":scheme", "https"), (":path", "/"), ("x-a", "a\x1bb")]),
        ("leading_sp", &[(":method", "GET"), (":scheme", "https"), (":path", "/"), ("x-a", " a")]),
        ("trailing_tab", &[(":method", "GET"), (":scheme", "https"), (":path", "/"), ("x-a", "a\t")]),
        ("colon_in_name", &[(":method", "GET"), (":scheme", "https"), (":path", "/"), ("x:a", "v")]),
        ("high_byte_name", &[(":method", "GET"), (":scheme", "https"), (":path", "/"), ("x\u{00e9}", "v")]),
        ("missing_scheme", &[(":method", "GET"), (":path", "/")]),
    ];
    for (idx, (label, hdrs)) in bad_h2.iter().enumerate() {
        let mut s = H2Connection::new(true);
        s.consume_preface(CLIENT_PREFACE).expect("preface");
        let b = s.encoder.encode(hdrs, false);
        let sid = (idx as u32) * 2 + 1;
        assert_eq!(
            s.receive_frame(H2Frame::headers(sid, b, true, true)).expect_err(label).code,
            H2ErrorCode::ProtocolError,
            "bad h2 header {label}"
        );
    }

    // 4. Client receives :status: 100 then :status: 200 with END_STREAM=0 + DATA.
    let mut cli = H2Connection::new(false);
    cli.send_headers(1, &[(":method", "POST"), (":scheme", "https"), (":path", "/u")], false, false)
        .expect("send req");
    let h100 = cli.encoder.encode(&[(":status", "100")], false);
    assert!(cli.receive_frame(H2Frame::headers(1, h100, false, true)).is_ok());
    let h200 = cli.encoder.encode(&[(":status", "200")], false);
    assert!(cli.receive_frame(H2Frame::headers(1, h200, false, true)).is_ok());
    assert!(cli.receive_frame(H2Frame::data(1, b"ok".to_vec(), true)).is_ok());
    // Post-final HEADERS without END_STREAM must fail as trailer.
    let mut cli2 = H2Connection::new(false);
    cli2.send_headers(1, &[(":method", "GET"), (":scheme", "https"), (":path", "/")], true, false)
        .expect("send req2");
    let h200_2 = cli2.encoder.encode(&[(":status", "200")], false);
    assert!(cli2.receive_frame(H2Frame::headers(1, h200_2, false, true)).is_ok());
    let bad_tr = cli2.encoder.encode(&[("x-t", "1")], false);
    assert_eq!(
        cli2.receive_frame(H2Frame::headers(1, bad_tr, false, true)).expect_err("trailer").code,
        H2ErrorCode::ProtocolError
    );

    // 5. Server RST_STREAM on idle even stream 2 after stream 5 must fail with ProtocolError.
    let mut srv = H2Connection::new(true);
    srv.consume_preface(CLIENT_PREFACE).expect("preface");
    let b5 = srv.encoder.encode(&[(":method", "GET"), (":scheme", "https"), (":path", "/")], false);
    srv.receive_frame(H2Frame::headers(5, b5, true, true)).expect("open 5");
    let rst2 = H2Frame {
        header: H2FrameHeader {
            length: 4,
            frame_type: H2FrameType::RstStream as u8,
            flags: 0,
            stream_id: 2,
        },
        payload: (H2ErrorCode::Cancel as u32).to_be_bytes().to_vec(),
    };
    assert_eq!(srv.receive_frame(rst2).expect_err("idle even rst").code, H2ErrorCode::ProtocolError);

    // 6. WsReassembler handles split multi-byte UTF-8 incrementally in O(n) with valid_up_to cursor.
    let mut re = WsReassembler::new(65_536);
    let msg = "café-😀-ok".as_bytes();
    assert!(re.push_frame(WsFrame { fin: false, opcode: WsOpcode::Text, payload: msg[..1].to_vec() }).expect("f0").is_none());
    for i in 1..msg.len() - 1 {
        assert!(re.push_frame(WsFrame { fin: false, opcode: WsOpcode::Continuation, payload: msg[i..i + 1].to_vec() }).expect("fc").is_none());
    }
    let out = re
        .push_frame(WsFrame { fin: true, opcode: WsOpcode::Continuation, payload: msg[msg.len() - 1..].to_vec() })
        .expect("ff")
        .expect("msg");
    assert_eq!(out, WsMessage::Text("café-😀-ok".into()));
}

#[test]
fn s05_closure_round2_101_and_eof_disable_keep_alive() {
    let cfg = Http1Config::default();

    // 1. 101 Switching Protocols must never be eligible for HTTP/1.1 keep-alive pool reuse.
    let upgrade = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n";
    let (resp_101, used_101) =
        Http1Response::parse_for_request(upgrade, &cfg, false, false).expect("101 response");
    assert_eq!(used_101, upgrade.len());
    assert_eq!(resp_101.status, 101);
    assert!(!resp_101.keep_alive, "101 must disable keep_alive");

    // 2. EOF-delimited HTTP/1.1 response must never leave keep_alive enabled.
    let eof_raw = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\neof-body";
    let (resp_eof, used_eof) =
        Http1Response::parse_for_request(eof_raw, &cfg, false, true).expect("eof response");
    assert_eq!(used_eof, eof_raw.len());
    assert_eq!(resp_eof.body, b"eof-body");
    assert!(!resp_eof.keep_alive, "EOF-framed response must disable keep_alive");
}
