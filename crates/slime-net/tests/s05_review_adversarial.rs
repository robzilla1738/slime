//! Independent blind adversarial tests for S05 (`slime-net`).

use slime_net::hpack::HpackEncoder;
use slime_net::http1::{
    decode_chunked, decode_chunked_with_limits, Http1Config, Http1ConnReader, Http1Error,
    Http1Request, Http1Response,
};
use slime_net::http2::{H2Connection, H2ErrorCode, H2Event, H2Frame, H2FrameHeader, H2FrameType};
use slime_net::ws::{
    ws_accept_key_bytes, ws_parse_server_handshake_borrowed, ws_verify_client_handshake_response,
    WsError, WsFrame, WsOpcode, WsReassembler,
};
use std::time::{Duration, Instant};

fn default_cfg() -> Http1Config {
    Http1Config {
        max_headers: 64,
        max_header_bytes: 8192,
        max_body_bytes: 1024 * 1024,
        deadline: Duration::from_secs(5),
        max_pool_idle: 8,
    }
}

#[test]
fn adv_http1_conn_reader_http10_must_not_expect_continue() {
    let mut reader = Http1ConnReader::new(default_cfg());
    let raw = b"POST /upload HTTP/1.0\r\nHost: example.com\r\nExpect: 100-continue\r\nContent-Length: 2\r\n\r\nhi";
    reader.feed(raw, 0).expect("feed");
    let req = reader
        .next_request(0)
        .expect("parse")
        .expect("complete request");
    let borrowed = Http1Request::parse(raw, &default_cfg(), None).expect("borrowed parse");
    assert!(!borrowed.expects_continue(), "Http1Request::expects_continue must be false for HTTP/1.0");
    assert!(
        !req.expects_continue,
        "Http1ConnReader::next_request must match Http1Request::expects_continue() and be false for HTTP/1.0"
    );
}

#[test]
fn adv_http1_smuggling_nbsp_host_cl_te_and_chunks() {
    let cfg = default_cfg();

    // NBSP-only Host header must NOT count as a valid non-empty Host value.
    let nbsp_host = b"GET / HTTP/1.1\r\nHost: \xc2\xa0\r\n\r\n";
    if let Ok(req) = Http1Request::parse(nbsp_host, &cfg, None) {
        assert_eq!(req.header("host"), Some("\u{00a0}"));
        println!("NOTE: Http1Request accepts NBSP-only Host (has_host={})", req.has_host());
    }

    // Duplicate Host with differing case.
    let dup_host = b"GET / HTTP/1.1\r\nHost: a.test\r\nhost: b.test\r\n\r\n";
    assert!(matches!(Http1Request::parse(dup_host, &cfg, None), Err(Http1Error::Malformed(_))));

    // Duplicate Content-Length (identical and conflicting).
    let dup_cl_same = b"POST / HTTP/1.1\r\nHost: a.test\r\nContent-Length: 2\r\ncontent-length: 2\r\n\r\nhi";
    assert!(matches!(Http1Request::parse(dup_cl_same, &cfg, None), Err(Http1Error::Malformed(_))));
    let dup_cl_diff = b"POST / HTTP/1.1\r\nHost: a.test\r\nContent-Length: 2\r\nContent-Length: 3\r\n\r\nhi!";
    assert!(matches!(Http1Request::parse(dup_cl_diff, &cfg, None), Err(Http1Error::Malformed(_))));

    // CL + TE: identity (RFC 9112 §6.3 smuggling vector).
    let cl_te_id = b"POST / HTTP/1.1\r\nHost: a.test\r\nTransfer-Encoding: identity\r\nContent-Length: 2\r\n\r\nhi";
    println!("NOTE: CL + TE:identity => {:?}", Http1Request::parse(cl_te_id, &cfg, None).err());

    // Two Transfer-Encoding headers: chunked + chunked, chunked + identity, identity + chunked.
    let te_dup = b"POST / HTTP/1.1\r\nHost: a.test\r\nTransfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
    assert!(matches!(Http1Request::parse(te_dup, &cfg, None), Err(Http1Error::Malformed(_))));
    let te_after = b"POST / HTTP/1.1\r\nHost: a.test\r\nTransfer-Encoding: chunked\r\nTransfer-Encoding: identity\r\n\r\n0\r\n\r\n";
    assert!(matches!(Http1Request::parse(te_after, &cfg, None), Err(Http1Error::Malformed(_))));
    let te_id_chunked = b"POST / HTTP/1.1\r\nHost: a.test\r\nTransfer-Encoding: identity\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n0\r\n\r\n";
    assert_eq!(Http1Request::parse(te_id_chunked, &cfg, None).expect("identity then chunked").body, b"hi");

    // Chunked with NBSP around size, extensions, CTL in extension, and trailers.
    assert!(decode_chunked(b"\xc2\xa02\r\nhi\r\n0\r\n\r\n", 1024).is_err());
    assert!(decode_chunked(b"2\xc2\xa0;ext=1\r\nhi\r\n0\r\n\r\n", 1024).is_err());
    assert!(decode_chunked(b"2;ext=\x01\r\nhi\r\n0\r\n\r\n", 1024).is_err());
    assert!(decode_chunked(b"2;ext=\x7f\r\nhi\r\n0\r\n\r\n", 1024).is_err());
    let with_trailer = b"2\r\nhi\r\n0;fin=1\r\nX-Check: ok\r\n\r\n";
    assert_eq!(decode_chunked_with_limits(with_trailer, 1024, 8, 512).expect("trailer"), (b"hi".to_vec(), with_trailer.len()));

    // Content-Length with NBSP, +, comma, or trailing garbage.
    for bad in [
        &b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: +2\r\n\r\nhi"[..],
        &b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 2, 2\r\n\r\nhi"[..],
        &b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: \xc2\xa02\r\n\r\nhi"[..],
        &b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 2\xc2\xa0\r\n\r\nhi"[..],
    ] {
        assert!(Http1Request::parse(bad, &cfg, None).is_err(), "must reject {:?}", String::from_utf8_lossy(bad));
    }

    // Response encode_checked rejects caller-supplied framing headers.
    let mut resp = Http1Response::new(200, "OK", b"hi".to_vec());
    resp.headers.push(("Content-Length".into(), "999".into()));
    assert!(resp.encode_checked().is_err());
    resp.headers = vec![("transfer-encoding".into(), "chunked".into())];
    assert!(resp.encode_checked().is_err());

    // Response HEAD with Content-Length > max_body_bytes succeeds with empty body.
    let small_cfg = Http1Config {
        max_body_bytes: 16,
        ..cfg
    };
    let head_resp = b"HTTP/1.1 200 OK\r\nContent-Length: 50000000\r\n\r\n";
    let (parsed, used) = Http1Response::parse_for_request(head_resp, &small_cfg, true, false).expect("HEAD");
    assert_eq!(used, head_resp.len());
    assert!(parsed.body.is_empty());
    assert!(parsed.headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("content-length") && v == "50000000"));
    assert!(matches!(Http1Response::parse_for_request(head_resp, &small_cfg, false, false), Err(Http1Error::BodyLimit)));
}

#[test]
fn adv_ws_handshake_and_reassembler_attacks() {
    let key = "dGhlIHNhbXBsZSBub25jZQ==";
    let accept = core::str::from_utf8(&ws_accept_key_bytes(key)).expect("utf8").to_owned();
    let spoof = format!("HTTP/1.1 1010 Evil\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n");
    assert!(ws_verify_client_handshake_response(spoof.as_bytes(), key, 4096).is_err());
    let nbsp_status = format!("HTTP/1.1 101\u{00a0}Switching\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n");
    assert!(ws_verify_client_handshake_response(nbsp_status.as_bytes(), key, 4096).is_err());
    let dup_accept = format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Accept: {accept}\r\n\r\n");
    assert!(ws_verify_client_handshake_response(dup_accept.as_bytes(), key, 4096).is_err());

    let with_nbsp = format!("\u{00a0}{key}\u{00a0}");
    assert_ne!(ws_accept_key_bytes(&with_nbsp), ws_accept_key_bytes(key));

    let mut r = WsReassembler::new(65536);
    assert!(r
        .push_frame(WsFrame {
            fin: false,
            opcode: WsOpcode::Ping,
            payload: b"hi".to_vec(),
        })
        .is_err());

    assert!(matches!(
        r.push_frame(WsFrame {
            fin: false,
            opcode: WsOpcode::Text,
            payload: vec![0xff],
        }),
        Err(WsError::InvalidUtf8)
    ));
    let ok_msg = r
        .push_frame(WsFrame {
            fin: true,
            opcode: WsOpcode::Text,
            payload: b"ok".to_vec(),
        })
        .expect("follow-up");
    assert!(ok_msg.is_some());

    let emoji = "\u{1f600}".as_bytes();
    for (idx, &b) in emoji.iter().enumerate() {
        let res = r
            .push_frame(WsFrame {
                fin: idx == 3,
                opcode: if idx == 0 {
                    WsOpcode::Text
                } else {
                    WsOpcode::Continuation
                },
                payload: vec![b],
            })
            .expect("emoji fragment");
        if idx < 3 {
            assert!(res.is_none());
        } else {
            assert!(res.is_some());
        }
    }

    let bad_ver = b"GET /ws HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\xc2\xa0\r\n\r\n";
    assert!(ws_parse_server_handshake_borrowed(bad_ver, 4096).is_err());

    // Check quadratic UTF-8 re-validation DoS on 32 KiB sent as 1-byte fragments.
    let n = 32 * 1024;
    let mut r_dos = WsReassembler::new(n + 1024);
    let t0 = Instant::now();
    for i in 0..n {
        let out = r_dos
            .push_frame(WsFrame {
                fin: i + 1 == n,
                opcode: if i == 0 {
                    WsOpcode::Text
                } else {
                    WsOpcode::Continuation
                },
                payload: vec![b'a'],
            })
            .expect("valid ascii frag");
        if i + 1 == n {
            assert!(out.is_some());
        }
    }
    let elapsed = t0.elapsed();
    println!("WS_32K_1BYTE_FRAG_MS={}", elapsed.as_secs_f64() * 1000.0);
    assert!(
        elapsed < Duration::from_millis(500),
        "quadratic UTF-8 revalidation DoS: 32 KiB of 1-byte Text fragments took {elapsed:?}"
    );
}

fn h2_headers_frame(stream_id: u32, block: Vec<u8>, end_stream: bool) -> H2Frame {
    let mut flags = 0x4u8;
    if end_stream {
        flags |= 0x1u8;
    }
    H2Frame {
        header: H2FrameHeader {
            length: block.len(),
            frame_type: H2FrameType::Headers as u8,
            flags,
            stream_id,
        },
        payload: block,
    }
}

#[test]
fn adv_h2_ctl_value_ows_and_invalid_name_must_be_rejected() {
    let cases = [
        ("ctl_0x01", vec![(":method", "GET"), (":scheme", "https"), (":path", "/"), ("x-a", "b\x01c")]),
        ("ctl_esc", vec![(":method", "GET"), (":scheme", "https"), (":path", "/"), ("x-a", "\x1b[31m")]),
        ("leading_sp", vec![(":method", "GET"), (":scheme", "https"), (":path", "/"), ("x-a", " val")]),
        ("trailing_tab", vec![(":method", "GET"), (":scheme", "https"), (":path", "/"), ("x-a", "val\t")]),
        ("colon_in_name", vec![(":method", "GET"), (":scheme", "https"), (":path", "/"), ("foo:bar", "1")]),
        ("high_byte_name", vec![(":method", "GET"), (":scheme", "https"), (":path", "/"), ("foo\u{00a0}", "1")]),
    ];
    let mut failures = Vec::new();
    for (label, hdrs) in cases {
        let mut enc = HpackEncoder::new(4096);
        let mut srv = H2Connection::new(true);
        let block = enc.encode(&hdrs, false);
        let res = srv.receive_frame(h2_headers_frame(1, block, true));
        if res.is_ok() {
            failures.push(label);
        }
    }
    assert!(
        failures.is_empty(),
        "RFC 9113 §8.2.1 / RFC 9110 §5.5: HTTP/2 server accepted invalid headers: {failures:?}"
    );
}

#[test]
fn adv_h2_client_100_continue_then_200_with_body_must_succeed() {
    let mut cli = H2Connection::new(false);
    cli.send_headers(
        1,
        &[(":method", "POST"), (":scheme", "https"), (":path", "/up")],
        false,
        false,
    )
    .expect("send req headers");

    let mut enc = HpackEncoder::new(4096);
    let h100 = enc.encode(&[(":status", "100")], false);
    let ev1 = cli.receive_frame(h2_headers_frame(1, h100, false)).expect("100 Continue");
    assert!(matches!(ev1, Some(H2Event::Headers { stream_id: 1, end_stream: false, .. })));

    let h200 = enc.encode(&[(":status", "200")], false);
    let ev2 = cli
        .receive_frame(h2_headers_frame(1, h200, false))
        .expect("RFC 9113 §8.1: final 200 HEADERS after 100 Continue must succeed");
    assert!(matches!(ev2, Some(H2Event::Headers { stream_id: 1, end_stream: false, .. })));
}

#[test]
fn adv_h2_server_rst_stream_on_idle_even_stream_must_fail() {
    let mut srv = H2Connection::new(true);
    let mut enc = HpackEncoder::new(4096);
    let req = enc.encode(&[(":method", "GET"), (":scheme", "https"), (":path", "/")], false);
    srv.receive_frame(h2_headers_frame(5, req, true)).expect("stream 5");
    let rst_even = H2Frame {
        header: H2FrameHeader {
            length: 4,
            frame_type: H2FrameType::RstStream as u8,
            flags: 0,
            stream_id: 2,
        },
        payload: 0x8u32.to_be_bytes().to_vec(),
    };
    let err = srv
        .receive_frame(rst_even)
        .expect_err("RFC 9113 §6.4: RST_STREAM on idle even stream 2 must be PROTOCOL_ERROR");
    assert_eq!(err.code, H2ErrorCode::ProtocolError);
}

#[test]
fn adv_h2_send_headers_stream0_and_closed_and_table_clamp() {
    let mut cli = H2Connection::new(false);
    assert!(cli.send_headers(0, &[], true, false).is_err());
    cli.send_headers(1, &[(":method", "GET"), (":scheme", "https"), (":path", "/")], true, false)
        .expect("stream 1");
    assert!(cli.send_headers(1, &[(":method", "GET")], true, false).is_err());
    let mut payload = Vec::new();
    payload.extend_from_slice(&1u16.to_be_bytes());
    payload.extend_from_slice(&100_000_000u32.to_be_bytes());
    let settings = H2Frame {
        header: H2FrameHeader {
            length: 6,
            frame_type: H2FrameType::Settings as u8,
            flags: 0,
            stream_id: 0,
        },
        payload,
    };
    assert!(cli.receive_frame(settings).is_ok());
}
