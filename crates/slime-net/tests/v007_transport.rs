//! v0.0.7 HTTP/1.1 framing (fragmentation, pipelining, Expect/Connection, slowloris),
//! RFC 6455 WebSocket transport (handshake, ping/pong, flow control, clean close, reconnect),
//! and strict TLS configuration/hostname matching tests.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use slime_net::{
    verify_hostname, ws_build_client_handshake, ws_build_server_handshake_response,
    ws_parse_server_handshake, ws_verify_client_handshake_response, Http1Config, Http1ConnReader,
    Http1Error, Http1Response, TlsRotationEpoch, TlsTrustConfig, TlsVerifyError, WsCloseCode,
    WsConfig, WsError, WsFrame, WsMessage, WsOpcode, WsSession, WsSessionState, TLS_VERSION_1_2,
    TLS_VERSION_1_3,
};

#[test]
fn http1_fragmented_pipelined_expect_connection_and_slowloris() {
    let cfg = Http1Config {
        max_headers: 16,
        max_header_bytes: 512,
        max_body_bytes: 256,
        deadline: Duration::from_millis(50),
        max_pool_idle: 4,
    };
    let mut reader = Http1ConnReader::new(cfg);

    let r1 = b"POST /a HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nConnection: keep-alive, x-foo\r\nTransfer-Encoding: chunked\r\n\r\n4\r\ntest\r\n0\r\n\r\n";
    let r2 = b"GET /b HTTP/1.1\r\nHost: localhost\r\nConnection: close, x-bar\r\n\r\n";
    let mut combined = r1.to_vec();
    combined.extend_from_slice(r2);

    // Feed 1 byte at a time: neither request errors prematurely, and both pipeline cleanly!
    let mut seen = Vec::new();
    for (i, byte) in combined.chunks(1).enumerate() {
        reader.feed(byte, (i as u64) * 100_000).expect("feed byte");
        while let Some(req) = reader.next_request((i as u64) * 100_000).expect("parse") {
            seen.push(req);
        }
    }
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].target, "/a");
    assert!(seen[0].keep_alive);
    assert!(seen[0].expects_continue);
    assert_eq!(seen[0].body, b"test");
    assert_eq!(seen[1].target, "/b");
    assert!(!seen[1].keep_alive);
    assert_eq!(Http1Response::continue_100(), b"HTTP/1.1 100 Continue\r\n\r\n");

    // Slowloris deadline enforcement using deterministic monotonic clock.
    reader.reset();
    reader.feed(b"GET /slow ", 1_000).expect("start slow");
    assert_eq!(reader.next_request(2_000).expect("still incomplete"), None);
    let err = reader.feed(b"HTTP/1.1\r\n", 100_000_000).expect_err("slowloris timeout");
    assert_eq!(err, Http1Error::DeadlineExceeded);

    // Reset after framing error clears poisoned state.
    reader.reset();
    reader.feed(b"BAD REQUEST\r\n\r\n", 0).expect("feed bad");
    assert!(matches!(reader.next_request(0), Err(Http1Error::Malformed(_))));
    assert_eq!(reader.buffered_len(), 0);
    reader.feed(r2, 0).expect("feed good after reset");
    assert_eq!(reader.next_request(0).expect("parse good").expect("req").target, "/b");
}

#[test]
fn ws_tcp_loopback_handshake_fragment_ping_pong_backpressure_close_and_reconnect() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ws");
    let addr = listener.local_addr().expect("addr");

    let server_thread = thread::spawn(move || {
        // Two connections: initial session + reconnect after clean close.
        for conn_idx in 0..2u32 {
            let (mut sock, _) = listener.accept().expect("accept");
            sock.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
            let mut buf = [0u8; 1024];
            let n = sock.read(&mut buf).expect("read upgrade");
            let (key, used) = ws_parse_server_handshake(&buf[..n], 1024).expect("parse upgrade");
            assert_eq!(used, n);
            let resp = ws_build_server_handshake_response(&key);
            sock.write_all(&resp).expect("write 101");

            let cfg = WsConfig::server(1024);
            let mut sess = WsSession::new(1024, 128);
            let mut rx = Vec::new();
            let mut got_text = String::new();
            let mut saw_ping = false;
            while sess.state != WsSessionState::Closed {
                let r = sock.read(&mut buf).expect("read frame");
                if r == 0 {
                    break;
                }
                rx.extend_from_slice(&buf[..r]);
                while let Ok((frame, used)) = WsFrame::decode(&rx, &cfg) {
                    rx.drain(..used);
                    let (msg, auto_reply) = sess.on_frame(frame).expect("session frame");
                    if let Some(reply) = auto_reply {
                        sock.write_all(&reply.encode(None)).expect("write auto reply");
                    }
                    match msg {
                        Some(WsMessage::Text(t)) => got_text = t,
                        Some(WsMessage::Ping(_)) => saw_ping = true,
                        _ => {}
                    }
                }
            }
            assert!(saw_ping, "conn {conn_idx}: expected ping");
            assert_eq!(got_text, format!("hello-{conn_idx}"));
        }
    });

    let mut cli_sess = WsSession::new(1024, 100);
    // Outbound flow control / backpressure check.
    assert!(cli_sess.flow.try_reserve(80));
    assert!(!cli_sess.flow.try_reserve(30));
    assert!(cli_sess.flow.try_reserve(20));
    assert!(cli_sess.flow.is_full());
    cli_sess.flow.release(100);
    assert_eq!(cli_sess.flow.queued(), 0);

    for conn_idx in 0..2u32 {
        if conn_idx > 0 {
            cli_sess.reset_for_reconnect(1024);
            assert_eq!(cli_sess.generation, 2);
            assert_eq!(cli_sess.state, WsSessionState::Open);
        }
        let mut sock = TcpStream::connect(addr).expect("connect ws");
        sock.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let hs = ws_build_client_handshake("127.0.0.1", "/relay", key).expect("build hs");
        sock.write_all(&hs).expect("send hs");
        let mut buf = [0u8; 512];
        let n = sock.read(&mut buf).expect("read 101");
        let used = ws_verify_client_handshake_response(&buf[..n], key, 1024).expect("verify 101");
        assert_eq!(used, n);

        // Send fragmented text with interleaved ping.
        let text = format!("hello-{conn_idx}");
        let tb = text.as_bytes();
        let f1 = WsFrame { fin: false, opcode: WsOpcode::Text, payload: tb[..3].to_vec() };
        let ping = WsFrame { fin: true, opcode: WsOpcode::Ping, payload: b"p".to_vec() };
        let f2 = WsFrame { fin: true, opcode: WsOpcode::Continuation, payload: tb[3..].to_vec() };
        let mask = Some([1, 2, 3, 4]);
        sock.write_all(&f1.encode(mask)).expect("send f1");
        sock.write_all(&ping.encode(mask)).expect("send ping");
        sock.write_all(&f2.encode(mask)).expect("send f2");

        // Receive Pong reply.
        let mut rx = Vec::new();
        let cfg = WsConfig::client(1024);
        let pong = loop {
            let r = sock.read(&mut buf).expect("read pong");
            rx.extend_from_slice(&buf[..r]);
            if let Ok((f, u)) = WsFrame::decode(&rx, &cfg) {
                rx.drain(..u);
                break f;
            }
        };
        assert_eq!(pong.opcode, WsOpcode::Pong);
        assert_eq!(pong.payload, b"p");

        // Clean Close handshake: client sends Close, waits for echoed Close.
        let close = cli_sess.initiate_close(WsCloseCode::NORMAL, "bye").expect("close frame");
        assert_eq!(cli_sess.state, WsSessionState::ClosingSent);
        sock.write_all(&close.encode(mask)).expect("send close");
        let echo = loop {
            let r = sock.read(&mut buf).expect("read close echo");
            rx.extend_from_slice(&buf[..r]);
            if let Ok((f, u)) = WsFrame::decode(&rx, &cfg) {
                rx.drain(..u);
                break f;
            }
        };
        let (msg, reply) = cli_sess.on_frame(echo).expect("handle close echo");
        assert!(matches!(msg, Some(WsMessage::Close(Some(WsCloseCode::NORMAL), _))));
        assert!(reply.is_none());
        assert_eq!(cli_sess.state, WsSessionState::Closed);
    }

    // Tampered Sec-WebSocket-Accept must be rejected.
    let bad_101 = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: WRONG=\r\n\r\n";
    assert!(matches!(
        ws_verify_client_handshake_response(bad_101, "dGhlIHNhbXBsZSBub25jZQ==", 1024),
        Err(WsError::Protocol(_))
    ));
    server_thread.join().expect("server thread");
}

#[test]
fn tls_trust_config_hostname_matching_and_rotation_epoch() {
    assert_eq!(
        TlsTrustConfig {
            ca_pem_path: None,
            use_system_roots: false,
            server_name: "localhost".to_owned(),
            min_version: TLS_VERSION_1_3,
        }
        .validate(),
        Err(TlsVerifyError::NoTrustRoots)
    );
    assert_eq!(
        TlsTrustConfig {
            ca_pem_path: Some("/tmp/ca.pem".to_owned()),
            use_system_roots: false,
            server_name: "localhost".to_owned(),
            min_version: 0x0301,
        }
        .validate(),
        Err(TlsVerifyError::UntrustedCa)
    );
    assert!(TlsTrustConfig {
        ca_pem_path: Some("/tmp/ca.pem".to_owned()),
        use_system_roots: false,
        server_name: "localhost".to_owned(),
        min_version: TLS_VERSION_1_2,
    }
    .validate()
    .is_ok());

    assert!(verify_hostname("localhost", "LOCALHOST"));
    assert!(verify_hostname("127.0.0.1", "127.0.0.1"));
    assert!(!verify_hostname("localhost", "wrong.example.com"));
    assert!(verify_hostname("*.example.com", "api.example.com"));
    assert!(!verify_hostname("*.example.com", "a.b.example.com"));
    assert!(!verify_hostname("a*.example.com", "api.example.com"));
    assert!(!verify_hostname("*.*.example.com", "a.b.example.com"));
    assert!(!verify_hostname("*.com", "example.com"));

    let mut epoch = TlsRotationEpoch::new("01");
    assert_eq!(epoch.epoch(), 1);
    assert_eq!(epoch.active_serial_hex(), "01");
    assert_eq!(epoch.rotate("02"), 2);
    assert_eq!(epoch.active_serial_hex(), "02");
}
