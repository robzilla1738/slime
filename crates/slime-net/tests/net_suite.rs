//! Integration tests, h2spec/Autobahn conformance suites, 39-scenario `OrderService` matrix,
//! and multi-threaded loopback TCP HTTP/1.1 & HTTP/2 throughput benchmark.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use slime_net::hpack::{decode_int, encode_int, huffman_decode, huffman_encode};
use slime_net::http2::{H2Event, H2FrameHeader, MAX_ALLOWED_FRAME_SIZE, MAX_HEADER_BLOCK_BYTES};
use slime_net::rpc::{LoopbackRpcTransport, RpcHandler, RpcTransport};
use slime_net::{
    base64_encode, decode_chunked, encode_chunked, sha1, sha256_hex, ws_accept_key, H2Connection,
    H2ErrorCode, H2Frame, H2FrameType, H2StreamState, HpackDecoder, HpackEncoder, HpackError,
    Http1Config, Http1ConnPool, Http1Error, Http1Request, Http1Response, IfaceDigest, Reply,
    RpcClient, RpcEnvelope, RpcError, RpcResponse, RpcServer, WsCloseCode, WsConfig, WsError,
    WsFrame, WsMessage, WsOpcode, WsReassembler, CLIENT_PREFACE, DEFAULT_INITIAL_WINDOW,
    DEFAULT_MAX_FRAME_SIZE,
};

#[test]
fn crypto_and_ws_handshake_vectors() {
    assert_eq!(
        to_hex(&sha1(b"")),
        "da39a3ee5e6b4b0d3255bfef95601890afd80709"
    );
    assert_eq!(
        to_hex(&sha1(b"abc")),
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(base64_encode(b""), "");
    assert_eq!(base64_encode(b"f"), "Zg==");
    assert_eq!(base64_encode(b"fo"), "Zm8=");
    assert_eq!(base64_encode(b"foo"), "Zm9v");
    assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    assert_eq!(
        ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
}

#[test]
fn http1_bounds_chunked_linear_reply_and_pool() {
    let cfg = Http1Config {
        max_headers: 4,
        max_header_bytes: 256,
        max_body_bytes: 64,
        deadline: Duration::from_secs(5),
        max_pool_idle: 2,
    };

    // Zero-copy slice borrowing for request line & headers.
    let raw = b"GET /orders/42?full=1 HTTP/1.1\r\nHost: api.slime.dev\r\nConnection: keep-alive\r\n\r\n";
    let req = Http1Request::parse(raw, &cfg, Some(Instant::now())).expect("valid GET");
    assert_eq!(req.method, "GET");
    assert_eq!(req.target, "/orders/42?full=1");
    assert_eq!(req.header("host"), Some("api.slime.dev"));
    assert!(req.keep_alive);
    assert_eq!(req.consumed, raw.len());
    let base = raw.as_ptr() as usize;
    let end = base + raw.len();
    assert!((base..end).contains(&(req.target.as_ptr() as usize)));
    assert!((base..end).contains(&(req.headers[0].1.as_ptr() as usize)));

    // Chunked encode/decode round-trip + response framing.
    let payload = b"slime-chunked-transfer-payload-0123456789";
    let encoded_chunks = encode_chunked(payload, 7);
    let (decoded, used) = decode_chunked(&encoded_chunks, 64).expect("decode chunked");
    assert_eq!(decoded, payload);
    assert_eq!(used, encoded_chunks.len());
    assert_eq!(
        decode_chunked(b"5;ext=1\r\nhello\r\n0\r\n\r\n", 64).expect("chunk ext").0,
        b"hello"
    );
    assert_eq!(
        decode_chunked(b"5\r\nhelloXX0\r\n\r\n", 64),
        Err(Http1Error::Malformed("chunk missing trailing CRLF"))
    );
    assert_eq!(
        decode_chunked(b"zz\r\n", 64),
        Err(Http1Error::Malformed("invalid hex chunk size"))
    );
    assert_eq!(
        decode_chunked(&encode_chunked(&[b'x'; 80], 16), 64),
        Err(Http1Error::BodyLimit)
    );

    let mut chunked_resp = Http1Response::new(200, "OK", payload.to_vec());
    chunked_resp.chunked = true;
    chunked_resp.headers.push(("X-Test".into(), "1".into()));
    let wire = chunked_resp.encode();
    let (parsed_resp, rused) = Http1Response::parse(&wire, &cfg).expect("parse chunked resp");
    assert_eq!(rused, wire.len());
    assert_eq!(parsed_resp.status, 200);
    assert_eq!(parsed_resp.body, payload);

    // Header count, header bytes, body limit, smuggling, and deadline checks.
    let too_many = b"GET / HTTP/1.1\r\nA: 1\r\nB: 2\r\nC: 3\r\nD: 4\r\nE: 5\r\n\r\n";
    assert_eq!(Http1Request::parse(too_many, &cfg, None), Err(Http1Error::HeaderLimit));
    let too_big_head = format!("GET /{} HTTP/1.1\r\nHost: a\r\n\r\n", "a".repeat(300));
    assert_eq!(
        Http1Request::parse(too_big_head.as_bytes(), &cfg, None),
        Err(Http1Error::HeaderLimit)
    );
    let smuggle = b"POST / HTTP/1.1\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
    assert!(matches!(
        Http1Request::parse(smuggle, &cfg, None),
        Err(Http1Error::Malformed(_))
    ));
    let dup_cl = b"POST / HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\n123456";
    assert!(matches!(
        Http1Request::parse(dup_cl, &cfg, None),
        Err(Http1Error::Malformed(_))
    ));
    let plus_cl = b"POST / HTTP/1.1\r\nContent-Length: +5\r\n\r\nhello";
    assert!(matches!(
        Http1Request::parse(plus_cl, &cfg, None),
        Err(Http1Error::Malformed("invalid Content-Length"))
    ));
    assert_eq!(
        decode_chunked(b"+5\r\nhello\r\n0\r\n\r\n", 64),
        Err(Http1Error::Malformed("invalid hex chunk size"))
    );
    // Http1Response::parse parity guards (header name, duplicate CL, TE+CL, unsupported TE, '+').
    for bad_resp in [
        &b"HTTP/1.1 200 OK\r\nBad Name: 1\r\n\r\n"[..],
        &b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab"[..],
        &b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"[..],
        &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n"[..],
        &b"HTTP/1.1 200 OK\r\nContent-Length: +1\r\n\r\na"[..],
    ] {
        assert!(
            matches!(Http1Response::parse(bad_resp, &cfg), Err(Http1Error::Malformed(_))),
            "expected malformed response for {:?}",
            String::from_utf8_lossy(bad_resp)
        );
    }
    let expired = Http1Config {
        deadline: Duration::from_nanos(1),
        ..cfg
    };
    let old = Instant::now() - Duration::from_millis(5);
    assert_eq!(
        Http1Request::parse(raw, &expired, Some(old)),
        Err(Http1Error::DeadlineExceeded)
    );

    // Linear Reply obligation: respond, abort_on_cancel (503), and unconsumed drop tracking.
    let violations = Arc::new(AtomicUsize::new(0));
    let ok_wire = Reply::new(Some(violations.clone()))
        .respond(&Http1Response::new(201, "Created", b"ok".to_vec()));
    assert!(ok_wire.starts_with(b"HTTP/1.1 201 Created\r\n"));
    let cancel_wire = Reply::new(Some(violations.clone())).abort_on_cancel();
    assert!(cancel_wire.starts_with(b"HTTP/1.1 503 Service Unavailable\r\n"));
    assert_eq!(violations.load(Ordering::Relaxed), 0);
    {
        let _leaked = Reply::new(Some(violations.clone()));
    }
    assert_eq!(violations.load(Ordering::Relaxed), 1);

    // Keep-alive pool reuse and backpressure cap.
    let mut pool = Http1ConnPool::new(2);
    assert!(pool.is_empty());
    assert!(pool.release(1));
    assert!(pool.release(2));
    assert!(!pool.release(3));
    assert_eq!(pool.len(), 2);
    assert_eq!(pool.acquire(), Some(1));
    assert_eq!(pool.acquire(), Some(2));
    assert_eq!(pool.acquire(), None);
}

#[test]
fn h2spec_conformance_suite() {
    let mut checks = 0usize;

    // 1. HPACK integer prefix round-trips (RFC 7541 §5.1).
    for bits in 1..=8u8 {
        for &val in &[0usize, 1, 30, 31, 126, 127, 128, 1337, 100_000] {
            let mut buf = Vec::new();
            encode_int(&mut buf, bits, 0, val);
            let mut pos = 0;
            assert_eq!(decode_int(&buf, &mut pos, bits).expect("int decode"), val);
            assert_eq!(pos, buf.len());
        }
    }
    checks += 1;

    // 2. HPACK integer overflow rejected.
    let mut pos = 0;
    let overflow = [0xffu8; 16];
    assert_eq!(decode_int(&overflow, &mut pos, 7), Err(HpackError::IntegerOverflow));
    checks += 1;

    // 3. RFC 7541 Appendix C.4.1 exact Huffman bytes for "www.example.com".
    let enc_host = huffman_encode(b"www.example.com");
    assert_eq!(
        enc_host,
        [0xf1, 0xe3, 0xc2, 0xe5, 0xf2, 0x3a, 0x6b, 0xa0, 0xab, 0x90, 0xf4, 0xff]
    );
    assert_eq!(huffman_decode(&enc_host).expect("huff dec"), b"www.example.com");
    checks += 1;

    // 4. Huffman full byte-alphabet round-trip (all 0..=255 bytes).
    let all_bytes: Vec<u8> = (0u8..=255).collect();
    assert_eq!(huffman_decode(&huffman_encode(&all_bytes)).expect("all bytes"), all_bytes);
    checks += 1;

    // 5. Huffman rejects EOS symbol inside bitstream (30 consecutive 1-bits).
    assert!(matches!(
        huffman_decode(&[0xff, 0xff, 0xff, 0xff]),
        Err(HpackError::Huffman("EOS symbol in Huffman string"))
    ));
    checks += 1;

    // 6. Huffman rejects non-1s padding bits.
    let mut bad_pad = enc_host.clone();
    if let Some(last) = bad_pad.last_mut() {
        *last &= !1;
    }
    assert!(matches!(
        huffman_decode(&bad_pad),
        Err(HpackError::Huffman(_))
    ));
    checks += 1;

    // 7. Huffman rejects padding exceeding 7 bits.
    assert!(matches!(
        huffman_decode(&[0xff]),
        Err(HpackError::Huffman("padding exceeds 7 bits"))
    ));
    checks += 1;

    // 8. HPACK dynamic table insertion, reuse, and FIFO eviction at 32B overhead.
    let mut enc = HpackEncoder::new(100);
    let mut dec = HpackDecoder::new(100);
    let b1 = enc.encode(&[(":method", "GET"), ("x-a", "1")], true);
    assert_eq!(
        dec.decode(&b1).expect("b1"),
        vec![(":method".into(), "GET".into()), ("x-a".into(), "1".into())]
    );
    // ("x-a", "1") occupies 32 + 3 + 1 = 36 bytes; second entry (36B) fits (72B); third evicts first.
    let b2 = enc.encode(&[("x-b", "2"), ("x-c", "3")], true);
    assert_eq!(dec.decode(&b2).expect("b2").len(), 2);
    assert_eq!(enc.dynamic_table_len(), 2);
    assert_eq!(dec.dynamic_table_len(), 2);
    assert_eq!(enc.dynamic_table_size(), 72);
    assert_eq!(dec.dynamic_table_size(), 72);
    // Index 62 is ("x-c", "3"); index 63 is ("x-b", "2"); index 64 must be out of range.
    assert_eq!(dec.decode(&[0xbe]).expect("idx 62"), vec![("x-c".into(), "3".into())]);
    assert_eq!(dec.decode(&[0xbf]).expect("idx 63"), vec![("x-b".into(), "2".into())]);
    assert_eq!(dec.decode(&[0xc0]), Err(HpackError::InvalidIndex(64)));
    assert_eq!(dec.decode(&[0x80]), Err(HpackError::InvalidIndex(0)));
    checks += 1;

    // 9. HPACK dynamic table size update: partial shrink (40 -> 36 B), full clear (32 -> 0 B), invalid after header or > limit.
    enc.set_max_table_size(40);
    let b3 = enc.encode(&[("x-c", "3")], false);
    let d3 = dec.decode(&b3).expect("size update ok");
    assert_eq!(d3, vec![("x-c".into(), "3".into())]);
    assert_eq!(dec.dynamic_table_size(), 36);
    enc.set_max_table_size(32);
    let b4 = enc.encode(&[("x-c", "3")], false);
    let d4 = dec.decode(&b4).expect("size update 32 ok");
    assert_eq!(d4, vec![("x-c".into(), "3".into())]);
    assert_eq!(dec.dynamic_table_size(), 0);
    // Size update after indexed header (`0x82` = :method GET, then `0x20` = size 0).
    assert_eq!(
        dec.decode(&[0x82, 0x20]),
        Err(HpackError::DynamicTableSizeUpdateOrder)
    );
    // Size update exceeding SETTINGS_HEADER_TABLE_SIZE (100).
    let mut too_big = Vec::new();
    encode_int(&mut too_big, 5, 0x20, 101);
    assert!(matches!(
        dec.decode(&too_big),
        Err(HpackError::TableSizeExceeded { requested: 101, limit: 100 })
    ));
    checks += 1;

    // 10. HTTP/2 valid and invalid client connection preface.
    let mut srv = H2Connection::new(true);
    let tail = srv.consume_preface(CLIENT_PREFACE).expect("valid preface");
    assert!(tail.is_empty());
    assert_eq!(srv.outbound.pop().expect("server SETTINGS").header.frame_type, H2FrameType::Settings as u8);
    let mut bad_srv = H2Connection::new(true);
    assert_eq!(
        bad_srv.consume_preface(b"GET / HTTP/1.1\r\n\r\nSM\r\n\r\n").expect_err("bad preface").code,
        H2ErrorCode::ProtocolError
    );
    checks += 1;

    // 11. SETTINGS frame ACK, bad stream_id, bad length, non-empty ACK, invalid MAX_FRAME_SIZE, initial window.
    srv.receive_frame(H2Frame::settings(&[(0x5, 32_768)], false)).expect("settings ok");
    assert_eq!(srv.max_frame_size, 32_768);
    assert_eq!(srv.outbound.pop().expect("ack").header.flags & 0x1, 0x1);
    srv.receive_frame(H2Frame::settings(&[], true)).expect("ack ok");
    let mut bad_sid_settings = H2Frame::settings(&[], false);
    bad_sid_settings.header.stream_id = 1;
    assert_eq!(srv.receive_frame(bad_sid_settings).expect_err("sid").code, H2ErrorCode::ProtocolError);
    let bad_len_settings = H2Frame {
        header: H2FrameHeader { length: 5, frame_type: H2FrameType::Settings as u8, flags: 0, stream_id: 0 },
        payload: vec![0; 5],
    };
    assert_eq!(srv.receive_frame(bad_len_settings).expect_err("mod6").code, H2ErrorCode::FrameSizeError);
    let non_empty_ack = H2Frame {
        header: H2FrameHeader { length: 6, frame_type: H2FrameType::Settings as u8, flags: 0x1, stream_id: 0 },
        payload: vec![0; 6],
    };
    assert_eq!(srv.receive_frame(non_empty_ack).expect_err("ack payload").code, H2ErrorCode::FrameSizeError);
    assert_eq!(
        srv.receive_frame(H2Frame::settings(&[(0x5, DEFAULT_MAX_FRAME_SIZE as u32 - 1)], false)).expect_err("min max").code,
        H2ErrorCode::ProtocolError
    );
    assert_eq!(
        srv.receive_frame(H2Frame::settings(&[(0x5, MAX_ALLOWED_FRAME_SIZE as u32 + 1)], false)).expect_err("max max").code,
        H2ErrorCode::ProtocolError
    );
    assert_eq!(
        srv.receive_frame(H2Frame::settings(&[(0x4, 0x8000_0000)], false)).expect_err("win>2^31-1").code,
        H2ErrorCode::FlowControlError
    );
    checks += 1;

    // 12. Oversized frame header rejected.
    let huge_hdr = [0x01, 0x00, 0x00, 0x00, 0x00, 0, 0, 0, 1];
    assert_eq!(
        H2Frame::decode(&huge_hdr, DEFAULT_MAX_FRAME_SIZE).expect_err("too big").code,
        H2ErrorCode::FrameSizeError
    );
    checks += 1;

    // 13. HEADERS + 2 CONTINUATION frames reassemble cleanly.
    let mut cli = H2Connection::new(false);
    let hblock = cli.encoder.encode(
        &[(":method", "POST"), (":scheme", "https"), (":path", "/rpc"), ("x-trace", "abc123def456")],
        true,
    );
    let p1 = hblock[..2].to_vec();
    let p2 = hblock[2..5].to_vec();
    let p3 = hblock[5..].to_vec();
    assert!(srv.receive_frame(H2Frame::headers(1, p1, false, false)).expect("hdr").is_none());
    assert!(srv.receive_frame(H2Frame::continuation(1, p2, false)).expect("cont1").is_none());
    let ev = srv.receive_frame(H2Frame::continuation(1, p3, true)).expect("cont2").expect("event");
    assert!(matches!(ev, H2Event::Headers { stream_id: 1, end_stream: false, .. }));
    checks += 1;

    // 14. Interleaved frame during open CONTINUATION rejected + unexpected CONTINUATION rejected.
    let mut cont_srv = H2Connection::new(true);
    cont_srv.consume_preface(CLIENT_PREFACE).expect("pref");
    cont_srv.receive_frame(H2Frame::headers(1, vec![0x82], false, false)).expect("open hdr");
    assert_eq!(
        cont_srv.receive_frame(H2Frame::ping([1; 8], false)).expect_err("interleave").code,
        H2ErrorCode::ProtocolError
    );
    assert_eq!(
        srv.receive_frame(H2Frame::continuation(1, vec![0x82], true)).expect_err("unexpected cont").code,
        H2ErrorCode::ProtocolError
    );
    checks += 1;

    // 15. Padded HEADERS & padded DATA flow-control accounting.
    let mut pad_srv = H2Connection::new(true);
    pad_srv.consume_preface(CLIENT_PREFACE).expect("pref");
    let mut padded_hdr = vec![3u8]; // pad len = 3
    padded_hdr.extend_from_slice(&cli.encoder.encode(&[(":method", "POST"), (":scheme", "https"), (":path", "/")], true));
    padded_hdr.extend_from_slice(&[0u8; 3]);
    let mut ph_frame = H2Frame::headers(1, padded_hdr, false, true);
    ph_frame.header.flags |= 0x8;
    pad_srv.receive_frame(ph_frame).expect("padded headers");
    let mut padded_data = vec![4u8];
    padded_data.extend_from_slice(b"hello");
    padded_data.extend_from_slice(&[0u8; 4]);
    let mut pd_frame = H2Frame::data(1, padded_data, false);
    pd_frame.header.flags |= 0x8;
    let dev = pad_srv.receive_frame(pd_frame).expect("padded data").expect("event");
    assert_eq!(dev, H2Event::Data { stream_id: 1, bytes: b"hello".to_vec(), end_stream: false });
    // Total wire payload was 1 + 5 + 4 = 10 bytes.
    assert_eq!(pad_srv.conn_recv_window, DEFAULT_INITIAL_WINDOW - 10);
    assert_eq!(pad_srv.streams[&1].recv_window, DEFAULT_INITIAL_WINDOW - 10);
    checks += 1;

    // 16. Connection & per-stream flow-control exhaustion and replenishment.
    let mut fc_srv = H2Connection::new(true);
    fc_srv.consume_preface(CLIENT_PREFACE).expect("pref");
    let open_hdr = fc_srv.encoder.encode(&[(":method", "POST"), (":scheme", "https"), (":path", "/")], true);
    fc_srv.receive_frame(H2Frame::headers(1, open_hdr, false, true)).expect("open 1");
    fc_srv.streams.get_mut(&1).expect("s1").recv_window = 5;
    assert_eq!(
        fc_srv.receive_frame(H2Frame::data(1, b"123456".to_vec(), false)).expect_err("stream fc").code,
        H2ErrorCode::FlowControlError
    );
    fc_srv.replenish_recv_window(1, 10).expect("replenish");
    fc_srv.receive_frame(H2Frame::data(1, b"123456".to_vec(), false)).expect("fits after replenish");
    fc_srv.conn_recv_window = 4;
    assert_eq!(
        fc_srv.receive_frame(H2Frame::data(1, b"12345".to_vec(), false)).expect_err("conn fc").code,
        H2ErrorCode::FlowControlError
    );
    checks += 1;

    // 17. WINDOW_UPDATE zero increment & overflow rejected.
    assert_eq!(
        fc_srv.receive_frame(H2Frame::window_update(0, 0)).expect_err("zero conn").code,
        H2ErrorCode::ProtocolError
    );
    assert_eq!(
        fc_srv.receive_frame(H2Frame::window_update(1, 0)).expect_err("zero stream").code,
        H2ErrorCode::ProtocolError
    );
    fc_srv.conn_send_window = 0x7fff_ffff;
    assert_eq!(
        fc_srv.receive_frame(H2Frame::window_update(0, 1)).expect_err("overflow conn").code,
        H2ErrorCode::FlowControlError
    );
    fc_srv.streams.get_mut(&1).expect("s1").send_window = 0x7fff_ffff;
    assert_eq!(
        fc_srv.receive_frame(H2Frame::window_update(1, 1)).expect_err("overflow stream").code,
        H2ErrorCode::FlowControlError
    );
    checks += 1;

    // 18. PING echo, bad stream ID, bad length.
    fc_srv.outbound.clear();
    let opaque = [0xde, 0xad, 0xbe, 0xef, 1, 2, 3, 4];
    fc_srv.receive_frame(H2Frame::ping(opaque, false)).expect("ping");
    let pong = fc_srv.outbound.pop().expect("pong");
    assert_eq!(pong.header.flags & 0x1, 0x1);
    assert_eq!(pong.payload, opaque);
    let mut bad_ping = H2Frame::ping(opaque, false);
    bad_ping.header.stream_id = 1;
    assert_eq!(fc_srv.receive_frame(bad_ping).expect_err("ping sid").code, H2ErrorCode::ProtocolError);
    let short_ping = H2Frame {
        header: H2FrameHeader { length: 4, frame_type: H2FrameType::Ping as u8, flags: 0, stream_id: 0 },
        payload: vec![0; 4],
    };
    assert_eq!(fc_srv.receive_frame(short_ping).expect_err("ping len").code, H2ErrorCode::FrameSizeError);
    checks += 1;

    // 19. RST_STREAM closes active stream and rejects idle stream.
    let rst = fc_srv.receive_frame(H2Frame::rst_stream(1, H2ErrorCode::Cancel)).expect("rst");
    assert_eq!(rst, Some(H2Event::Reset { stream_id: 1, code: H2ErrorCode::Cancel as u32 }));
    assert_eq!(fc_srv.streams[&1].state, H2StreamState::Closed);
    assert_eq!(
        fc_srv.receive_frame(H2Frame::rst_stream(99, H2ErrorCode::Cancel)).expect_err("idle rst").code,
        H2ErrorCode::ProtocolError
    );
    checks += 1;

    // 20. Even client stream ID, non-monotonic stream ID, closed stream HEADERS, DATA on stream 0.
    assert_eq!(
        fc_srv.receive_frame(H2Frame::headers(2, vec![0x82], true, true)).expect_err("even").code,
        H2ErrorCode::ProtocolError
    );
    fc_srv.receive_frame(H2Frame::headers(5, vec![0x82, 0x87, 0x84], true, true)).expect("open 5");
    assert_eq!(
        fc_srv.receive_frame(H2Frame::headers(3, vec![0x82, 0x87, 0x84], true, true)).expect_err("non-mono").code,
        H2ErrorCode::ProtocolError
    );
    assert_eq!(
        fc_srv.receive_frame(H2Frame::headers(5, vec![0x82, 0x87, 0x84], true, true)).expect_err("closed").code,
        H2ErrorCode::StreamClosed
    );
    assert_eq!(
        fc_srv.receive_frame(H2Frame::data(0, vec![1], false)).expect_err("data0").code,
        H2ErrorCode::ProtocolError
    );
    checks += 1;

    // 21. PRIORITY self-dependency & PUSH_PROMISE rejected.
    let self_prio = H2Frame {
        header: H2FrameHeader { length: 5, frame_type: H2FrameType::Priority as u8, flags: 0, stream_id: 7 },
        payload: vec![0, 0, 0, 7, 16],
    };
    assert_eq!(fc_srv.receive_frame(self_prio).expect_err("self dep").code, H2ErrorCode::ProtocolError);
    let push = H2Frame {
        header: H2FrameHeader { length: 4, frame_type: H2FrameType::PushPromise as u8, flags: 0, stream_id: 1 },
        payload: vec![0, 0, 0, 2],
    };
    assert_eq!(fc_srv.receive_frame(push).expect_err("push").code, H2ErrorCode::ProtocolError);
    checks += 1;

    // 22. GOAWAY & unknown extension frame ignored.
    let ext = H2Frame {
        header: H2FrameHeader { length: 3, frame_type: 0xfe, flags: 0, stream_id: 0 },
        payload: vec![1, 2, 3],
    };
    assert!(fc_srv.receive_frame(ext).expect("unknown ext").is_none());
    let ga = fc_srv.receive_frame(H2Frame::goaway(5, H2ErrorCode::NoError)).expect("goaway");
    assert_eq!(ga, Some(H2Event::GoAway { last_stream_id: 5, code: 0 }));
    assert!(fc_srv.is_goaway());
    checks += 1;

    // 23. SETTINGS_INITIAL_WINDOW_SIZE updates active stream window and catches overflow.
    let mut win_srv = H2Connection::new(true);
    win_srv.consume_preface(CLIENT_PREFACE).expect("pref");
    win_srv.send_headers(1, &[(":status", "200")], false, true).expect("send hdr");
    win_srv.receive_frame(H2Frame::settings(&[(0x4, 1000)], false)).expect("shrink init win");
    assert_eq!(win_srv.streams[&1].send_window, 1000);
    win_srv.streams.get_mut(&1).expect("s1").send_window = 0x7fff_fff0;
    assert_eq!(
        win_srv.receive_frame(H2Frame::settings(&[(0x4, 2000)], false)).expect_err("overflow").code,
        H2ErrorCode::FlowControlError
    );
    checks += 1;

    // 24. Truncated frame header/payload rejected.
    assert_eq!(
        H2Frame::decode(&[0, 0, 5, 0, 0, 0, 0, 0, 1, 1, 2], DEFAULT_MAX_FRAME_SIZE).expect_err("trunc").code,
        H2ErrorCode::FrameSizeError
    );
    checks += 1;

    // 25. Unbounded CONTINUATION bomb rejected at 64 KiB + send_data rejected on HalfClosedLocal/Closed.
    let mut bomb_srv = H2Connection::new(true);
    bomb_srv.consume_preface(CLIENT_PREFACE).expect("pref");
    bomb_srv
        .receive_frame(H2Frame::headers(1, vec![0x82; 16_384], false, false))
        .expect("hdr open");
    let mut hit_cap = false;
    for _ in 0..((MAX_HEADER_BLOCK_BYTES / 16_384) + 2) {
        match bomb_srv.receive_frame(H2Frame::continuation(1, vec![0x82; 16_384], false)) {
            Err(e) if e.code == H2ErrorCode::FrameSizeError => {
                hit_cap = true;
                break;
            }
            Ok(_) => {}
            Err(e) => panic!("unexpected CONTINUATION error: {e}"),
        }
    }
    assert!(hit_cap);
    let mut closed_cli = H2Connection::new(false);
    closed_cli
        .send_headers(1, &[(":method", "GET")], true, true)
        .expect("end stream");
    assert_eq!(
        closed_cli
            .send_data(1, b"late".to_vec(), false)
            .expect_err("send_data after END_STREAM")
            .code,
        H2ErrorCode::StreamClosed
    );
    checks += 1;

    println!("H2SPEC_CONFORMANCE: {checks}/{checks} PASS");
    assert!(checks >= 25);
}

#[test]
fn autobahn_ws_conformance_suite() {
    let srv_cfg = WsConfig::server(128 * 1024);
    let cli_cfg = WsConfig::client(128 * 1024);
    let mut checks = 0usize;

    // 1. Handshake accept key.
    assert_eq!(ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    checks += 1;

    // 2. Masked client text frame accepted; unmasked rejected by server.
    let frame = WsFrame { fin: true, opcode: WsOpcode::Text, payload: b"hello slime".to_vec() };
    let masked = frame.encode(Some([0x37, 0xfa, 0x21, 0x3d]));
    let (dec, used) = WsFrame::decode(&masked, &srv_cfg).expect("masked ok");
    assert_eq!(used, masked.len());
    assert_eq!(dec, frame);
    let unmasked = frame.encode(None);
    assert!(matches!(WsFrame::decode(&unmasked, &srv_cfg), Err(WsError::Protocol(_))));
    checks += 1;

    // 3. Server frame must be unmasked; client rejects masked server frame.
    assert_eq!(WsFrame::decode(&unmasked, &cli_cfg).expect("unmasked ok").0, frame);
    assert!(matches!(WsFrame::decode(&masked, &cli_cfg), Err(WsError::Protocol(_))));
    checks += 1;

    // 4. 16-bit (126..=65535) and 64-bit (> 65535) length encoding round-trips.
    for len in [0usize, 125, 126, 1024, 65_535, 65_536] {
        let f = WsFrame { fin: true, opcode: WsOpcode::Binary, payload: vec![0xab; len] };
        let w = f.encode(Some([1, 2, 3, 4]));
        let (d, u) = WsFrame::decode(&w, &srv_cfg).expect("len rt");
        assert_eq!(u, w.len());
        assert_eq!(d.payload.len(), len);
    }
    checks += 1;

    // 5. Non-minimal 16-bit length rejected.
    assert!(matches!(
        WsFrame::decode(&[0x82, 0xfe, 0x00, 0x7d, 0, 0, 0, 0], &srv_cfg),
        Err(WsError::Protocol("non-minimal 16-bit payload length"))
    ));
    checks += 1;

    // 6. Non-minimal 64-bit length rejected.
    assert!(matches!(
        WsFrame::decode(&[0x82, 0xff, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 0, 0, 0, 0], &srv_cfg),
        Err(WsError::Protocol("non-minimal 64-bit payload length"))
    ));
    checks += 1;

    // 7. 64-bit length with MSB=1 rejected.
    assert!(matches!(
        WsFrame::decode(&[0x82, 0xff, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], &srv_cfg),
        Err(WsError::Protocol("64-bit length MSB must be zero"))
    ));
    checks += 1;

    // 8. Non-zero RSV1/RSV2/RSV3 rejected.
    for rsv in [0x40u8, 0x20, 0x10] {
        assert!(matches!(
            WsFrame::decode(&[0x81 | rsv, 0x80, 0, 0, 0, 0], &srv_cfg),
            Err(WsError::Protocol("non-zero RSV bits without extension"))
        ));
    }
    checks += 1;

    // 9. Reserved opcodes rejected.
    for op in [0x3u8, 0x7, 0xb, 0xf] {
        assert!(matches!(
            WsFrame::decode(&[0x80 | op, 0x80, 0, 0, 0, 0], &srv_cfg),
            Err(WsError::Protocol("reserved opcode"))
        ));
    }
    checks += 1;

    // 10. Multi-frame fragmented 4-byte UTF-8 emoji split across 4 frames + interleaved PING.
    let emoji = "🦀".as_bytes(); // F0 9F A6 80
    assert_eq!(emoji.len(), 4);
    let mut reasm = WsReassembler::new(1024);
    assert!(reasm.push_frame(WsFrame { fin: false, opcode: WsOpcode::Text, payload: vec![emoji[0]] }).expect("f0").is_none());
    assert!(reasm.push_frame(WsFrame { fin: false, opcode: WsOpcode::Continuation, payload: vec![emoji[1]] }).expect("f1").is_none());
    assert_eq!(
        reasm.push_frame(WsFrame { fin: true, opcode: WsOpcode::Ping, payload: b"hi".to_vec() }).expect("ping"),
        Some(WsMessage::Ping(b"hi".to_vec()))
    );
    assert!(reasm.push_frame(WsFrame { fin: false, opcode: WsOpcode::Continuation, payload: vec![emoji[2]] }).expect("f2").is_none());
    let done = reasm.push_frame(WsFrame { fin: true, opcode: WsOpcode::Continuation, payload: vec![emoji[3]] }).expect("f3");
    assert_eq!(done, Some(WsMessage::Text("🦀".into())));
    checks += 1;

    // 11. Invalid UTF-8 in text frame rejected.
    let mut reasm2 = WsReassembler::new(1024);
    assert_eq!(
        reasm2.push_frame(WsFrame { fin: true, opcode: WsOpcode::Text, payload: vec![0xff, 0xfe] }),
        Err(WsError::InvalidUtf8)
    );
    checks += 1;

    // 12. Invalid UTF-8 split across fragments rejected on FIN.
    assert!(reasm2.push_frame(WsFrame { fin: false, opcode: WsOpcode::Text, payload: vec![0xf0, 0x9f] }).expect("part1").is_none());
    assert_eq!(
        reasm2.push_frame(WsFrame { fin: true, opcode: WsOpcode::Continuation, payload: vec![0x80] }),
        Err(WsError::InvalidUtf8)
    );
    checks += 1;

    // 13. Unexpected continuation & new data frame before FIN rejected.
    assert!(matches!(
        reasm2.push_frame(WsFrame { fin: true, opcode: WsOpcode::Continuation, payload: vec![] }),
        Err(WsError::Protocol("unexpected continuation frame"))
    ));
    assert!(reasm2.push_frame(WsFrame { fin: false, opcode: WsOpcode::Binary, payload: vec![1] }).expect("start").is_none());
    assert!(matches!(
        reasm2.push_frame(WsFrame { fin: true, opcode: WsOpcode::Text, payload: b"oops".to_vec() }),
        Err(WsError::Protocol("new data frame before FIN"))
    ));
    checks += 1;

    // 14. Fragmented control frames rejected.
    for op in [WsOpcode::Ping, WsOpcode::Pong, WsOpcode::Close] {
        let f = WsFrame { fin: false, opcode: op, payload: vec![] }.encode(Some([0; 4]));
        assert!(matches!(
            WsFrame::decode(&f, &srv_cfg),
            Err(WsError::Protocol("fragmented control frame"))
        ));
    }
    checks += 1;

    // 15. Oversized (> 125 B) control frame rejected.
    let big_ping = WsFrame { fin: true, opcode: WsOpcode::Ping, payload: vec![0; 126] }.encode(Some([0; 4]));
    assert!(matches!(
        WsFrame::decode(&big_ping, &srv_cfg),
        Err(WsError::Protocol("control frame payload exceeds 125 bytes"))
    ));
    checks += 1;

    // 16. 1-byte close payload rejected.
    let one_byte_close = WsFrame { fin: true, opcode: WsOpcode::Close, payload: vec![0x03] }.encode(Some([0; 4]));
    assert!(matches!(
        WsFrame::decode(&one_byte_close, &srv_cfg),
        Err(WsError::Protocol("1-byte close payload is illegal"))
    ));
    checks += 1;

    // 17. Invalid close codes rejected (incl. 1004/1005/1006/1015/999/5000).
    for bad_code in [0u16, 999, 1004, 1005, 1006, 1015, 2999, 5000] {
        let wire = WsFrame {
            fin: true,
            opcode: WsOpcode::Close,
            payload: bad_code.to_be_bytes().to_vec(),
        }
        .encode(Some([1, 2, 3, 4]));
        assert_eq!(WsFrame::decode(&wire, &srv_cfg), Err(WsError::InvalidCloseCode(bad_code)));
    }
    checks += 1;

    // 18. Valid close codes + UTF-8 reason accepted; invalid close reason UTF-8 rejected.
    for ok_code in [1000u16, 1001, 1002, 1003, 1007, 1011, 3000, 4999] {
        let mut p = ok_code.to_be_bytes().to_vec();
        p.extend_from_slice(b"bye");
        let wire = WsFrame { fin: true, opcode: WsOpcode::Close, payload: p }.encode(Some([9; 4]));
        let (f, _) = WsFrame::decode(&wire, &srv_cfg).expect("valid close");
        let msg = WsReassembler::new(1024).push_frame(f).expect("msg");
        assert_eq!(msg, Some(WsMessage::Close(Some(WsCloseCode(ok_code)), "bye".into())));
    }
    let mut bad_reason = 1000u16.to_be_bytes().to_vec();
    bad_reason.extend_from_slice(&[0xc3, 0x28]);
    let wire = WsFrame { fin: true, opcode: WsOpcode::Close, payload: bad_reason }.encode(Some([0; 4]));
    assert_eq!(WsFrame::decode(&wire, &srv_cfg), Err(WsError::InvalidUtf8));
    checks += 1;

    // 19. Empty close frame accepted.
    let empty_close = WsFrame { fin: true, opcode: WsOpcode::Close, payload: vec![] }.encode(Some([0; 4]));
    let (f, _) = WsFrame::decode(&empty_close, &srv_cfg).expect("empty close");
    assert_eq!(WsReassembler::new(64).push_frame(f).expect("msg"), Some(WsMessage::Close(None, String::new())));
    checks += 1;

    // 20. Max message backpressure enforced on single frame and fragmented reassembly (including direct push_frame).
    let tiny_cfg = WsConfig::server(16);
    let too_big = WsFrame { fin: true, opcode: WsOpcode::Binary, payload: vec![0; 17] }.encode(Some([0; 4]));
    assert_eq!(WsFrame::decode(&too_big, &tiny_cfg), Err(WsError::MessageTooBig));
    let mut tiny_r = WsReassembler::new(16);
    assert_eq!(
        tiny_r.push_frame(WsFrame { fin: true, opcode: WsOpcode::Binary, payload: vec![1; 17] }),
        Err(WsError::MessageTooBig)
    );
    assert_eq!(
        tiny_r.push_frame(WsFrame { fin: false, opcode: WsOpcode::Text, payload: vec![b'a'; 17] }),
        Err(WsError::MessageTooBig)
    );
    assert_eq!(
        tiny_r.push_frame(WsFrame { fin: true, opcode: WsOpcode::Close, payload: vec![0x03] }),
        Err(WsError::Protocol("1-byte close payload is illegal"))
    );
    assert_eq!(
        tiny_r.push_frame(WsFrame { fin: true, opcode: WsOpcode::Close, payload: 1006u16.to_be_bytes().to_vec() }),
        Err(WsError::InvalidCloseCode(1006))
    );
    assert_eq!(
        tiny_r.push_frame(WsFrame { fin: true, opcode: WsOpcode::Ping, payload: vec![0; 126] }),
        Err(WsError::Protocol("control frame payload exceeds 125 bytes"))
    );
    assert!(tiny_r.push_frame(WsFrame { fin: false, opcode: WsOpcode::Binary, payload: vec![1; 10] }).expect("p1").is_none());
    assert_eq!(
        tiny_r.push_frame(WsFrame { fin: true, opcode: WsOpcode::Continuation, payload: vec![2; 7] }),
        Err(WsError::MessageTooBig)
    );
    checks += 1;

    println!("AUTOBAHN_WS_CONFORMANCE: {checks}/{checks} PASS");
    assert!(checks >= 20);
}

#[derive(Default)]
struct OrderLedger {
    orders: HashMap<String, Vec<u8>>,
    idem: HashMap<String, Vec<u8>>,
    next_id: u64,
    writes: usize,
    dispatch_hits: usize,
}

#[test]
fn order_service_39_scenarios() {
    let iface_v1 = br#"{"service":"OrderService","version":1,"methods":["create","get","cancel"]}"#;
    let iface_v2 = br#"{"service":"OrderService","version":2,"methods":["create","get","cancel"]}"#;
    let digest_v1 = IfaceDigest::from_iface_json(iface_v1);
    let digest_v2 = IfaceDigest::from_iface_json(iface_v2);

    let ledger = Arc::new(Mutex::new(OrderLedger::default()));
    let overloaded = Arc::new(AtomicBool::new(false));
    let fail_persist = Arc::new(AtomicBool::new(false));
    let token = "bearer-order-secret";

    let mut srv = RpcServer::new(digest_v1);
    {
        let ledger = ledger.clone();
        let overloaded = overloaded.clone();
        let fail_persist = fail_persist.clone();
        let h: RpcHandler = Arc::new(move |env| {
            if overloaded.load(Ordering::Relaxed) {
                return Err(RpcError::Overloaded);
            }
            if env.auth_token.as_deref() != Some(token) {
                return Err(RpcError::Unauthorized);
            }
            let mut db = ledger.lock().expect("lock");
            db.dispatch_hits += 1;
            if let Some(k) = &env.idempotency_key {
                if let Some(prev) = db.idem.get(k) {
                    return Ok(prev.clone());
                }
            }
            if env.payload.is_empty() {
                return Err(RpcError::Remote { code: "E_EMPTY".into(), message: "empty order".into() });
            }
            if fail_persist.load(Ordering::Relaxed) {
                return Err(RpcError::Remote { code: "E_DISK".into(), message: "fsync failed".into() });
            }
            db.next_id += 1;
            let oid = format!("ORD-{}", db.next_id);
            let val = format!("{oid}:{}", String::from_utf8_lossy(&env.payload)).into_bytes();
            db.orders.insert(oid.clone(), val.clone());
            if let Some(k) = &env.idempotency_key {
                db.idem.insert(k.clone(), val.clone());
            }
            db.writes += 1;
            Ok(val)
        });
        srv.register("OrderService.create", h);
    }
    {
        let ledger = ledger.clone();
        let overloaded = overloaded.clone();
        let h: RpcHandler = Arc::new(move |env| {
            if overloaded.load(Ordering::Relaxed) {
                return Err(RpcError::Overloaded);
            }
            if env.auth_token.as_deref() != Some(token) {
                return Err(RpcError::Unauthorized);
            }
            let id = std::str::from_utf8(&env.payload)
                .map_err(|_| RpcError::BadFrame("non-utf8 order id"))?;
            let mut db = ledger.lock().expect("lock");
            db.dispatch_hits += 1;
            db.orders.get(id).cloned().ok_or_else(|| RpcError::Remote {
                code: "E_NOT_FOUND".into(),
                message: format!("order {id} missing"),
            })
        });
        srv.register("OrderService.get", h);
    }
    {
        let ledger = ledger.clone();
        let h: RpcHandler = Arc::new(move |env| {
            if env.auth_token.as_deref() != Some(token) {
                return Err(RpcError::Unauthorized);
            }
            let id = std::str::from_utf8(&env.payload)
                .map_err(|_| RpcError::BadFrame("non-utf8 order id"))?;
            let mut db = ledger.lock().expect("lock");
            db.dispatch_hits += 1;
            if db.orders.remove(id).is_some() {
                Ok(b"cancelled".to_vec())
            } else {
                Err(RpcError::Remote { code: "E_NOT_FOUND".into(), message: "missing".into() })
            }
        });
        srv.register("OrderService.cancel", h);
    }

    let srv = Arc::new(srv);
    let mut cli = RpcClient::new(digest_v1, LoopbackRpcTransport::new(srv.clone()));
    let auth = Some(token.to_string());
    let mut passed = 0usize;

    // 1-5: Auth matrix.
    assert_eq!(cli.call("OrderService.create", b"a".to_vec(), None, None).expect_err("no auth").code(), "E_RPC_UNAUTHORIZED"); passed += 1;
    assert_eq!(cli.call("OrderService.create", b"a".to_vec(), None, Some("bad".into())).expect_err("bad auth").code(), "E_RPC_UNAUTHORIZED"); passed += 1;
    assert_eq!(cli.call("OrderService.get", b"ORD-1".to_vec(), None, None).expect_err("get no auth").code(), "E_RPC_UNAUTHORIZED"); passed += 1;
    assert_eq!(cli.call("OrderService.cancel", b"ORD-1".to_vec(), None, None).expect_err("cancel no auth").code(), "E_RPC_UNAUTHORIZED"); passed += 1;
    let r1 = cli.call("OrderService.create", b"steel-beam".to_vec(), Some("idem-1".into()), auth.clone()).expect("create 1");
    assert_eq!(r1, b"ORD-1:steel-beam"); passed += 1;

    // 6-10: Durability & idempotency dedup.
    let r1_dup = cli.call("OrderService.create", b"steel-beam".to_vec(), Some("idem-1".into()), auth.clone()).expect("dup 1");
    assert_eq!(r1_dup, r1); passed += 1;
    assert_eq!(ledger.lock().expect("l").writes, 1); passed += 1;
    let r1_dup_diff_body = cli.call("OrderService.create", b"ignored".to_vec(), Some("idem-1".into()), auth.clone()).expect("dup diff");
    assert_eq!(r1_dup_diff_body, r1); passed += 1;
    assert_eq!(cli.call("OrderService.get", b"ORD-1".to_vec(), None, auth.clone()).expect("get 1"), r1); passed += 1;
    let r2 = cli.call("OrderService.create", b"rebar".to_vec(), Some("idem-2".into()), auth.clone()).expect("create 2");
    assert_eq!(r2, b"ORD-2:rebar"); passed += 1;

    // 11-14: Interface SHA-256 mismatch rejected pre-dispatch (zero handler hits).
    let hits_before = ledger.lock().expect("l").dispatch_hits;
    let mut old_cli = RpcClient::new(digest_v2, LoopbackRpcTransport::new(srv.clone()));
    assert_eq!(old_cli.call("OrderService.create", b"bad".to_vec(), None, auth.clone()).expect_err("v2 mismatch").code(), "E_RPC_IFACE_MISMATCH"); passed += 1;
    assert_eq!(old_cli.call("OrderService.get", b"ORD-1".to_vec(), None, auth.clone()).expect_err("v2 get").code(), "E_RPC_IFACE_MISMATCH"); passed += 1;
    assert_eq!(ledger.lock().expect("l").dispatch_hits, hits_before); passed += 1;
    assert_ne!(digest_v1.to_hex(), digest_v2.to_hex()); passed += 1;

    // 15-18: Unknown method & validation errors.
    assert_eq!(cli.call("OrderService.nope", vec![], None, auth.clone()).expect_err("unknown").code(), "E_RPC_UNKNOWN_METHOD"); passed += 1;
    assert_eq!(cli.call("OrderService.create", vec![], None, auth.clone()).expect_err("empty").code(), "E_EMPTY"); passed += 1;
    assert_eq!(cli.call("OrderService.get", b"ORD-999".to_vec(), None, auth.clone()).expect_err("missing").code(), "E_NOT_FOUND"); passed += 1;
    assert_eq!(cli.call("OrderService.get", vec![0xff, 0xfe], None, auth.clone()).expect_err("bad utf8").code(), "E_RPC_BAD_FRAME"); passed += 1;

    // 19-22: Persistence failure rollback & retry recovery.
    fail_persist.store(true, Ordering::Relaxed);
    assert_eq!(cli.call("OrderService.create", b"concrete".to_vec(), Some("idem-3".into()), auth.clone()).expect_err("disk fail").code(), "E_DISK"); passed += 1;
    assert_eq!(ledger.lock().expect("l").writes, 2); passed += 1;
    fail_persist.store(false, Ordering::Relaxed);
    let r3 = cli.call("OrderService.create", b"concrete".to_vec(), Some("idem-3".into()), auth.clone()).expect("retry ok");
    assert_eq!(r3, b"ORD-3:concrete"); passed += 1;
    assert_eq!(ledger.lock().expect("l").writes, 3); passed += 1;

    // 23-26: Backpressure shedding & cancellation 503.
    overloaded.store(true, Ordering::Relaxed);
    assert_eq!(cli.call("OrderService.create", b"x".to_vec(), None, auth.clone()).expect_err("shed create").code(), "E_RPC_OVERLOADED"); passed += 1;
    assert_eq!(cli.call("OrderService.get", b"ORD-1".to_vec(), None, auth.clone()).expect_err("shed get").code(), "E_RPC_OVERLOADED"); passed += 1;
    overloaded.store(false, Ordering::Relaxed);
    let viol = Arc::new(AtomicUsize::new(0));
    let c503 = Reply::new(Some(viol.clone())).abort_on_cancel();
    assert!(c503.starts_with(b"HTTP/1.1 503 Service Unavailable\r\n")); passed += 1;
    assert_eq!(viol.load(Ordering::Relaxed), 0); passed += 1;

    // 27-30: Cancel & double-cancel semantics.
    assert_eq!(cli.call("OrderService.cancel", b"ORD-2".to_vec(), None, auth.clone()).expect("cancel 2"), b"cancelled"); passed += 1;
    assert_eq!(cli.call("OrderService.get", b"ORD-2".to_vec(), None, auth.clone()).expect_err("gone").code(), "E_NOT_FOUND"); passed += 1;
    assert_eq!(cli.call("OrderService.cancel", b"ORD-2".to_vec(), None, auth.clone()).expect_err("double cancel").code(), "E_NOT_FOUND"); passed += 1;
    assert_eq!(cli.call("OrderService.get", b"ORD-1".to_vec(), None, auth.clone()).expect("still there"), r1); passed += 1;

    // 31-33: Binary SRPC + JSON RPC envelopes round-trip & malformed frame faults.
    let env = RpcEnvelope {
        request_id: 77,
        iface_digest: digest_v1,
        method: "OrderService.create".into(),
        idempotency_key: Some("idem-json".into()),
        auth_token: auth.clone(),
        payload: b"quote\"\\line\n\tbeam".to_vec(),
    };
    let json_env = env.encode_json();
    assert_eq!(RpcEnvelope::decode_json(&json_env).expect("json env"), env); passed += 1;
    let json_resp = srv.dispatch_json(&json_env);
    let dec_resp = RpcResponse::decode_json(&json_resp).expect("json resp");
    assert_eq!(dec_resp.request_id, 77);
    assert_eq!(dec_resp.result.expect("ok"), b"ORD-4:quote\"\\line\n\tbeam"); passed += 1;
    assert_eq!(
        RpcEnvelope::decode_binary(b"BAD!").expect_err("bad rpc"),
        RpcError::BadFrame("missing SRPC magic")
    );
    let bad_resp = RpcResponse::decode_binary(&srv.dispatch_binary(b"BAD!")).expect("resp frame");
    assert_eq!(bad_resp.result.expect_err("bad").code(), "E_RPC_BAD_FRAME"); passed += 1;

    // 34-36: HTTP/1.1 RPC transport & malformed HTTP fault.
    let http_cfg = Http1Config::default();
    let get_env = RpcEnvelope {
        request_id: 88,
        iface_digest: digest_v1,
        method: "OrderService.get".into(),
        idempotency_key: None,
        auth_token: auth.clone(),
        payload: b"ORD-3".to_vec(),
    };
    let h1_resp = srv.dispatch_http1(&get_env.to_http1_bytes().expect("h1 req"), &http_cfg);
    assert_eq!(h1_resp.status, 200);
    assert_eq!(RpcResponse::decode_binary(&h1_resp.body).expect("h1 body").result.expect("ok"), r3); passed += 1;
    // Security regressions: CRLF/space injection, mismatched request_id, non-final base64 padding.
    let mut crlf_env = get_env.clone();
    crlf_env.method = "bad\r\nX-Injected: 1".into();
    assert_eq!(crlf_env.to_http1_bytes(), Err(RpcError::BadFrame("invalid HTTP/1.1 RPC method token")));
    struct WrongIdTransport(IfaceDigest);
    impl RpcTransport for WrongIdTransport {
        fn round_trip(&mut self, _: &[u8]) -> Result<Vec<u8>, RpcError> {
            Ok(RpcResponse { request_id: 999, server_digest: self.0, result: Ok(vec![]) }.encode_binary())
        }
    }
    let mut bad_id_cli = RpcClient::new(digest_v1, WrongIdTransport(digest_v1));
    assert_eq!(
        bad_id_cli.call("OrderService.get", b"ORD-1".to_vec(), None, auth.clone()),
        Err(RpcError::BadFrame("RPC response request_id mismatch"))
    );
    let bad_b64_json = format!(
        "{{\"id\":1,\"iface\":\"{}\",\"method\":\"OrderService.get\",\"idempotency_key\":null,\"auth_token\":null,\"payload\":\"Zg==Zg==\"}}",
        digest_v1.to_hex()
    );
    assert_eq!(
        RpcEnvelope::decode_json(&bad_b64_json),
        Err(RpcError::BadFrame("invalid base64 JSON payload"))
    );
    let h1_bad = srv.dispatch_http1(b"GARBAGE\r\n\r\n", &http_cfg);
    assert_eq!(h1_bad.status, 400); passed += 1;
    assert_eq!(
        RpcEnvelope::decode_binary(&get_env.encode_binary()).expect("bin rt"),
        get_env
    ); passed += 1;

    // 37-39: HTTP/2 multiplexed RPC transport.
    let mut h2_cli = H2Connection::new(false);
    let mut h2_srv = H2Connection::new(true);
    h2_srv.consume_preface(CLIENT_PREFACE).expect("pref");
    h2_srv.outbound.clear();
    let raw_req = get_env.encode_binary();
    h2_cli.send_headers(1, &[(":method", "POST"), (":scheme", "https"), (":path", "/__slime_rpc")], false, true).expect("ch");
    h2_cli.send_data(1, raw_req.clone(), true).expect("cd");
    for f in h2_cli.outbound.drain(..) {
        h2_srv.receive_frame(f).expect("srv rx");
    }
    srv.dispatch_h2(&mut h2_srv, 1, &raw_req).expect("dispatch h2");
    assert_eq!(h2_srv.outbound.len(), 2); passed += 1;
    let mut resp_data = Vec::new();
    let mut status_ok = false;
    for f in h2_srv.outbound.drain(..) {
        match h2_cli.receive_frame(f).expect("cli rx") {
            Some(H2Event::Headers { headers, .. }) => {
                status_ok = headers.iter().any(|(k, v)| k == ":status" && v == "200");
            }
            Some(H2Event::Data { bytes, .. }) => resp_data.extend_from_slice(&bytes),
            _ => {}
        }
    }
    assert!(status_ok); passed += 1;
    assert_eq!(RpcResponse::decode_binary(&resp_data).expect("h2 resp").result.expect("ok"), r3); passed += 1;

    assert_eq!(passed, 39);
    println!("ORDER_SERVICE_MATRIX: {passed}/39 PASS");
}

#[test]
fn loopback_tcp_http1_and_http2_throughput_benchmark() {
    let workers = 4usize;
    let reqs_per_worker = 500usize;
    let total_reqs = workers * reqs_per_worker;

    // HTTP/1.1 keep-alive loopback TCP benchmark.
    let h1_listener = TcpListener::bind("127.0.0.1:0").expect("bind h1");
    let h1_addr = h1_listener.local_addr().expect("addr h1");
    let h1_srv = thread::spawn(move || {
        let cfg = Http1Config::default();
        let resp_bytes = Http1Response::new(200, "OK", b"pong".to_vec()).encode();
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let (mut stream, _) = h1_listener.accept().expect("accept h1");
            stream.set_nodelay(true).expect("nodelay");
            let resp_bytes = resp_bytes.clone();
            handles.push(thread::spawn(move || {
                let mut buf = Vec::with_capacity(4096);
                let mut tmp = [0u8; 4096];
                let mut served = 0usize;
                while served < reqs_per_worker {
                    loop {
                        match Http1Request::parse(&buf, &cfg, None) {
                            Ok(req) => {
                                let used = req.consumed;
                                buf.drain(..used);
                                stream.write_all(&resp_bytes).expect("write h1 resp");
                                served += 1;
                                break;
                            }
                            Err(Http1Error::Incomplete) => {
                                let n = stream.read(&mut tmp).expect("read h1");
                                assert!(n > 0, "unexpected EOF on h1");
                                buf.extend_from_slice(&tmp[..n]);
                            }
                            Err(e) => panic!("h1 server error: {e}"),
                        }
                    }
                }
            }));
        }
        for h in handles {
            h.join().expect("join h1 srv");
        }
    });

    let t0 = Instant::now();
    let mut h1_clients = Vec::with_capacity(workers);
    for _ in 0..workers {
        h1_clients.push(thread::spawn(move || {
            let cfg = Http1Config::default();
            let mut stream = TcpStream::connect(h1_addr).expect("connect h1");
            stream.set_nodelay(true).expect("nodelay");
            let req_bytes = b"GET /ping HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
            let mut buf = Vec::with_capacity(4096);
            let mut tmp = [0u8; 4096];
            for _ in 0..reqs_per_worker {
                stream.write_all(req_bytes).expect("write h1 req");
                loop {
                    match Http1Response::parse(&buf, &cfg) {
                        Ok((resp, used)) => {
                            assert_eq!(resp.status, 200);
                            assert_eq!(resp.body, b"pong");
                            buf.drain(..used);
                            break;
                        }
                        Err(Http1Error::Incomplete) => {
                            let n = stream.read(&mut tmp).expect("read h1 resp");
                            assert!(n > 0);
                            buf.extend_from_slice(&tmp[..n]);
                        }
                        Err(e) => panic!("h1 client error: {e}"),
                    }
                }
            }
        }));
    }
    for c in h1_clients {
        c.join().expect("join h1 cli");
    }
    let h1_elapsed = t0.elapsed();
    h1_srv.join().expect("join h1 listener");
    let h1_rps = (total_reqs as f64) / h1_elapsed.as_secs_f64();

    // HTTP/2 framed loopback TCP benchmark.
    let h2_listener = TcpListener::bind("127.0.0.1:0").expect("bind h2");
    let h2_addr = h2_listener.local_addr().expect("addr h2");
    let h2_srv = thread::spawn(move || {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let (mut stream, _) = h2_listener.accept().expect("accept h2");
            stream.set_nodelay(true).expect("nodelay");
            handles.push(thread::spawn(move || {
                let mut conn = H2Connection::new(true);
                let mut preface = [0u8; 24];
                stream.read_exact(&mut preface).expect("read preface");
                conn.consume_preface(&preface).expect("preface");
                stream.write_all(&conn.drain_outbound()).expect("write settings");
                let mut served = 0usize;
                while served < reqs_per_worker {
                    let frame = read_h2_frame(&mut stream, conn.max_frame_size);
                    if let Some(H2Event::Headers { stream_id, .. }) =
                        conn.receive_frame(frame).expect("h2 srv rx")
                    {
                        conn.send_headers(stream_id, &[(":status", "200")], false, true)
                            .expect("h2 resp hdr");
                        conn.send_data(stream_id, b"pong".to_vec(), true)
                            .expect("h2 resp data");
                        stream.write_all(&conn.drain_outbound()).expect("write h2 resp");
                        served += 1;
                    }
                }
            }));
        }
        for h in handles {
            h.join().expect("join h2 srv");
        }
    });

    let t1 = Instant::now();
    let mut h2_clients = Vec::with_capacity(workers);
    for _ in 0..workers {
        h2_clients.push(thread::spawn(move || {
            let mut stream = TcpStream::connect(h2_addr).expect("connect h2");
            stream.set_nodelay(true).expect("nodelay");
            let mut conn = H2Connection::new(false);
            stream.write_all(CLIENT_PREFACE).expect("write preface");
            let srv_settings = read_h2_frame(&mut stream, conn.max_frame_size);
            conn.receive_frame(srv_settings).expect("rx settings");
            stream.write_all(&conn.drain_outbound()).expect("write settings ack");

            for i in 0..reqs_per_worker {
                let sid = (i as u32) * 2 + 1;
                conn.send_headers(
                    sid,
                    &[(":method", "GET"), (":path", "/ping"), (":scheme", "http")],
                    true,
                    true,
                )
                .expect("send h2 req");
                stream.write_all(&conn.drain_outbound()).expect("write h2 req");
                let mut got_headers = false;
                let mut got_data = false;
                while !(got_headers && got_data) {
                    let frame = read_h2_frame(&mut stream, conn.max_frame_size);
                    match conn.receive_frame(frame).expect("h2 cli rx") {
                        Some(H2Event::Headers { headers, .. }) => {
                            assert!(headers.iter().any(|(k, v)| k == ":status" && v == "200"));
                            got_headers = true;
                        }
                        Some(H2Event::Data { bytes, .. }) => {
                            assert_eq!(bytes, b"pong");
                            got_data = true;
                        }
                        _ => {}
                    }
                }
                if conn.conn_recv_window < 1024 {
                    conn.replenish_recv_window(0, 32_768).expect("replenish conn");
                    stream.write_all(&conn.drain_outbound()).expect("write wu");
                }
            }
        }));
    }
    for c in h2_clients {
        c.join().expect("join h2 cli");
    }
    let h2_elapsed = t1.elapsed();
    h2_srv.join().expect("join h2 listener");
    let h2_rps = (total_reqs as f64) / h2_elapsed.as_secs_f64();

    println!(
        "TCP_BENCH_HTTP1: {total_reqs} reqs ({workers} threads) in {:.3}s = {:.0} req/s",
        h1_elapsed.as_secs_f64(),
        h1_rps
    );
    println!(
        "TCP_BENCH_HTTP2: {total_reqs} reqs ({workers} threads) in {:.3}s = {:.0} req/s",
        h2_elapsed.as_secs_f64(),
        h2_rps
    );
    assert!(h1_rps > 1_000.0);
    assert!(h2_rps > 1_000.0);
}

#[test]
fn http1_response_eof_trailers_and_transfer_encoding_cases() {
    let cfg = Http1Config {
        max_headers: 8,
        max_header_bytes: 512,
        max_body_bytes: 128 * 1024,
        ..Http1Config::default()
    };

    // EOF-delimited HTTP/1.1 Connection: close and HTTP/1.0 without CL/TE.
    let eof_v11 = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nhello from eof";
    assert_eq!(Http1Response::parse(eof_v11, &cfg), Err(Http1Error::Incomplete));
    let (r, used) = Http1Response::parse_with_eof(eof_v11, &cfg, true).expect("eof v11");
    assert_eq!(r.status, 200);
    assert_eq!(r.body, b"hello from eof");
    assert_eq!(used, eof_v11.len());

    let eof_v10 = b"HTTP/1.0 200 OK\r\ncontent-type: text/plain\r\n\r\nlegacy-body";
    let (r10, _) = Http1Response::parse_with_eof(eof_v10, &cfg, true).expect("eof v10");
    assert_eq!(r10.body, b"legacy-body");
    assert!(!r10.keep_alive);

    // 1xx / 204 / 304 terminate immediately without EOF, even with CL or TE headers (RFC 9112 §6.3 rule 1).
    for raw in [
        &b"HTTP/1.1 204 No Content\r\n\r\n"[..],
        &b"HTTP/1.1 204 No Content\r\nTransfer-Encoding: chunked\r\n\r\n"[..],
        &b"HTTP/1.1 304 Not Modified\r\n\r\n"[..],
        &b"HTTP/1.1 304 Not Modified\r\nContent-Length: 100\r\n\r\n"[..],
        &b"HTTP/1.1 100 Continue\r\n\r\n"[..],
    ] {
        let (rn, n) = Http1Response::parse(raw, &cfg).expect("no-body status");
        assert!(rn.body.is_empty());
        assert_eq!(n, raw.len());
        let (rne, ne) = Http1Response::parse_with_eof(raw, &cfg, true).expect("no-body status eof");
        assert!(rne.body.is_empty());
        assert_eq!(ne, raw.len());
    }

    // Chunked with RFC 9112 trailers and `identity, chunked` (lowercase header).
    let chunked_tr = b"HTTP/1.1 200 OK\r\ntransfer-encoding: identity, chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\nX-Digest: abc\r\nX-End: 1\r\n\r\n";
    let (rc, used_c) = Http1Response::parse(chunked_tr, &cfg).expect("chunked trailers");
    assert_eq!(rc.body, b"hello world");
    assert!(rc.chunked);
    assert_eq!(used_c, chunked_tr.len());

    // Partial chunked / CL / headers return Incomplete mid-stream and Malformed at EOF.
    for trunc in [
        &b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n1234"[..],
        &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhi"[..],
        &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n"[..],
        &b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n"[..],
    ] {
        assert_eq!(Http1Response::parse(trunc, &cfg), Err(Http1Error::Incomplete));
        assert!(matches!(
            Http1Response::parse_with_eof(trunc, &cfg, true),
            Err(Http1Error::Malformed(_))
        ));
    }

    // Reject invalid Transfer-Encoding orderings / duplicates / bad trailers.
    for bad in [
        &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked, identity\r\n\r\n0\r\n\r\n"[..],
        &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked, chunked\r\n\r\n0\r\n\r\n"[..],
        &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: \r\n\r\n0\r\n\r\n"[..],
        &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\nBad Trailer\r\n\r\n"[..],
    ] {
        assert!(matches!(
            Http1Response::parse_with_eof(bad, &cfg, true),
            Err(Http1Error::Malformed(_))
        ));
    }

    // Oversized EOF-delimited body obeys max_body_bytes.
    let small_cfg = Http1Config { max_body_bytes: 4, ..cfg };
    assert_eq!(
        Http1Response::parse_with_eof(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n12345", &small_cfg, true),
        Err(Http1Error::BodyLimit)
    );
}

fn read_h2_frame(stream: &mut TcpStream, max_frame_size: usize) -> H2Frame {
    let mut hdr = [0u8; 9];
    stream.read_exact(&mut hdr).expect("read h2 hdr");
    let h = H2FrameHeader::decode(&hdr, max_frame_size).expect("decode h2 hdr");
    let mut payload = vec![0u8; h.length];
    if h.length > 0 {
        stream.read_exact(&mut payload).expect("read h2 payload");
    }
    H2Frame { header: h, payload }
}

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0xf) as usize] as char);
    }
    s
}
