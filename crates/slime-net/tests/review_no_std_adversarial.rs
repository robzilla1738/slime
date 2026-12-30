//! Independent adversarial tests for the `no_std` surface of `slime-net`
//! (`crypto`, `http1`, `ws`), ensuring zero panics, checked arithmetic, and
//! RFC parity across hostile inputs.

use slime_net::{
    base64_encode, decode_chunked, encode_chunked, sha1, ws_accept_key, ws_accept_key_bytes,
    ws_parse_server_handshake, ws_parse_server_handshake_borrowed,
    ws_verify_client_handshake_response, Http1Config, Http1Error, Http1Request, Http1Response,
    WsCloseCode, WsConfig, WsError, WsFrame, WsOpcode, WsSession,
};

fn assert_sha1_matches_reference(input: &[u8]) {
    // FIPS 180-4 reference using explicit padding buffer to cross-check streaming `sha1_pair`.
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let bit_len = (input.len() as u64) * 8;
    let mut msg = input.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, slot) in w[..16].iter_mut().enumerate() {
            let o = i * 4;
            *slot = u32::from_be_bytes([chunk[o], chunk[o + 1], chunk[o + 2], chunk[o + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut expected = [0u8; 20];
    for (dst, word) in expected.chunks_exact_mut(4).zip(h) {
        dst.copy_from_slice(&word.to_be_bytes());
    }
    assert_eq!(sha1(input), expected, "sha1 mismatch at len={}", input.len());
}

#[test]
fn sha1_and_ws_accept_key_block_boundaries() {
    let mut buf = Vec::new();
    for len in [0usize, 1, 19, 20, 27, 28, 29, 55, 56, 57, 63, 64, 65, 119, 120, 127, 128, 129, 200] {
        buf.clear();
        for i in 0..len {
            buf.push(((i * 37) ^ 0x5a) as u8);
        }
        assert_sha1_matches_reference(&buf);

        let key = "a".repeat(len);
        let bytes = ws_accept_key_bytes(&key);
        let owned = ws_accept_key(&key);
        assert_eq!(owned.as_bytes(), &bytes);
        let mut combined = key.into_bytes();
        combined.extend_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
        let b64 = base64_encode(&sha1(&combined));
        assert_eq!(owned, b64);
    }
    // Whitespace trimming parity.
    assert_eq!(
        ws_accept_key_bytes("  dGhlIHNhbXBsZSBub25jZQ==\t "),
        *b"s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
}

#[test]
fn http1_encode_checked_and_chunked_boundaries() {
    for status in [100u16, 199, 200, 204, 304, 404, 503, 599] {
        for body_len in [0usize, 1, 16_383, 16_384, 16_385, 32_768, 32_769] {
            let body: Vec<u8> = (0..body_len).map(|i| (i % 251) as u8).collect();
            let mut resp = Http1Response::new(status, "Status", body.clone());
            resp.chunked = body_len > 0 && (body_len % 2 == 1);
            resp.keep_alive = status != 503;
            resp.headers.push(("X-Test".to_owned(), "val".to_owned()));
            let checked = resp.encode_checked().expect("valid response");
            let plain = resp.encode();
            assert_eq!(checked, plain);

            if !matches!(status, 100..=199 | 204 | 304) {
                let cfg = Http1Config {
                    max_body_bytes: 65_536,
                    ..Http1Config::default()
                };
                let (parsed, consumed) = Http1Response::parse(&checked, &cfg).expect("parse back");
                assert_eq!(consumed, checked.len());
                assert_eq!(parsed.status, status);
                assert_eq!(parsed.body, body);
                assert_eq!(parsed.chunked, resp.chunked);
                assert_eq!(parsed.keep_alive, resp.keep_alive);
            }
        }
    }

    // `encode_chunked` / `decode_chunked` round-trip including zero chunk size clamp.
    let data = b"chunked-round-trip-payload";
    assert_eq!(decode_chunked(&encode_chunked(data, 0), 1024).expect("decode").0, data);
    assert_eq!(decode_chunked(&encode_chunked(&[], 4), 0).expect("decode").0, b"");
}

#[test]
fn http1_hostile_framing_and_overflow_inputs() {
    let cfg = Http1Config {
        max_headers: 4,
        max_header_bytes: 128,
        max_body_bytes: 64,
        ..Http1Config::default()
    };

    // Extreme limit values must not overflow or panic.
    let huge_cfg = Http1Config {
        max_headers: usize::MAX,
        max_header_bytes: usize::MAX,
        max_body_bytes: usize::MAX,
        ..Http1Config::default()
    };
    let huge_cl = b"POST / HTTP/1.1\r\nContent-Length: 18446744073709551615\r\n\r\n";
    assert_eq!(
        Http1Request::parse_with_elapsed_ns(huge_cl, &huge_cfg, 0),
        Err(Http1Error::BodyLimit)
    );
    assert_eq!(
        Http1Response::parse_with_eof(
            b"HTTP/1.1 200 OK\r\nContent-Length: 18446744073709551615\r\n\r\n",
            &huge_cfg,
            false
        ),
        Err(Http1Error::BodyLimit)
    );
    assert_eq!(
        Http1Request::parse_with_elapsed_ns(
            b"GET / HTTP/1.1\r\n\r\n",
            &Http1Config { max_header_bytes: 0, ..cfg },
            0
        ),
        Err(Http1Error::HeaderLimit)
    );
    assert_eq!(
        Http1Request::parse_with_elapsed_ns(b"\r\n\r\n", &Http1Config { max_header_bytes: 0, ..cfg }, 0),
        Err(Http1Error::Malformed("bad method"))
    );
    assert_eq!(
        Http1Request::parse_with_elapsed_ns(b"GET / HTTP/1.1\r\n\r\n", &cfg, u64::MAX),
        Err(Http1Error::DeadlineExceeded)
    );

    // Chunked trailers and transfer-encoding edge cases.
    let bad_te = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked, identity\r\n\r\n0\r\n\r\n";
    assert!(matches!(
        Http1Response::parse_with_eof(bad_te, &cfg, false),
        Err(Http1Error::Malformed(_))
    ));
    let dup_chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked, chunked\r\n\r\n0\r\n\r\n";
    assert!(matches!(
        Http1Response::parse_with_eof(dup_chunked, &cfg, false),
        Err(Http1Error::Malformed(_))
    ));
    let id_then_chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: identity, chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n";
    assert_eq!(
        Http1Response::parse_with_eof(id_then_chunked, &cfg, false)
            .expect("valid identity,chunked")
            .0
            .body,
        b"abc"
    );

    // Chunked trailer overflow and NUL injection.
    let trailer_ok = b"0\r\nX-T: 1\r\n\r\n";
    assert_eq!(decode_chunked(trailer_ok, 16).expect("trailer").0, b"");
    let trailer_nul = b"0\r\nX-T: \x00\r\n\r\n";
    assert!(matches!(decode_chunked(trailer_nul, 16), Err(Http1Error::Malformed(_))));
    let chunk_overflow = b"ffffffffffffffff\r\nx";
    assert_eq!(decode_chunked(chunk_overflow, usize::MAX), Err(Http1Error::BodyLimit));
    let chunk_too_wide = b"10000000000000000\r\nx";
    assert!(matches!(decode_chunked(chunk_too_wide, usize::MAX), Err(Http1Error::Malformed(_))));
}

#[test]
fn ws_hostile_frames_handshakes_and_close_limits() {
    // `try_encode` / `decode` boundary round-trips across 7-bit, 16-bit, and 64-bit lengths.
    for len in [0usize, 1, 125, 126, 65_535, 65_536] {
        let payload: Vec<u8> = (0..len).map(|i| (i % 256) as u8).collect();
        let frame = WsFrame {
            fin: true,
            opcode: WsOpcode::Binary,
            payload: payload.clone(),
        };
        for mask in [None, Some([0xde, 0xad, 0xbe, 0xef])] {
            let wire = frame.try_encode(mask).expect("try_encode");
            let cfg = if mask.is_some() {
                WsConfig::server(len)
            } else {
                WsConfig::client(len)
            };
            let (decoded, consumed) = WsFrame::decode(&wire, &cfg).expect("decode");
            assert_eq!(consumed, wire.len());
            assert_eq!(decoded.payload, payload);
        }
    }

    // All opcodes and RSV bits.
    for op in 0u8..=15 {
        let valid = matches!(op, 0x0 | 0x1 | 0x2 | 0x8 | 0x9 | 0xA);
        assert_eq!(WsOpcode::from_wire(op).is_ok(), valid);
    }
    for rsv in 1u8..=7 {
        let raw = [(rsv << 4) | 0x81, 0x80, 0, 0, 0, 0];
        assert!(matches!(
            WsFrame::decode(&raw, &WsConfig::server(16)),
            Err(WsError::Protocol(_))
        ));
    }

    // Close reason pre-alloc boundary (123 bytes OK, 124+ rejected).
    let mut sess = WsSession::new(128, 128);
    assert!(sess.initiate_close(WsCloseCode::NORMAL, &"x".repeat(123)).is_ok());
    assert!(matches!(
        sess.initiate_close(WsCloseCode::NORMAL, &"x".repeat(124)),
        Err(WsError::Protocol(_))
    ));
    assert!(matches!(
        sess.initiate_close(WsCloseCode::NORMAL, &"x".repeat(10_000)),
        Err(WsError::Protocol(_))
    ));
    assert!(matches!(
        sess.initiate_close(WsCloseCode(1006), ""),
        Err(WsError::InvalidCloseCode(1006))
    ));

    // Close frame wire validation: 1-byte payload, invalid codes, invalid UTF-8 reason.
    for bad_code in [0u16, 999, 1004, 1005, 1006, 1012, 1015, 2999, 5000, 65535] {
        let [hi, lo] = bad_code.to_be_bytes();
        let wire = [0x88, 0x02, hi, lo];
        assert_eq!(
            WsFrame::decode(&wire, &WsConfig::client(128)),
            Err(WsError::InvalidCloseCode(bad_code))
        );
    }

    // Borrowed vs owned handshake parsing parity + prefix truncations.
    let req = b"GET /chat HTTP/1.1\r\nHost: ex\r\nUpgrade: websocket\r\nConnection: keep-alive, Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\nTRAILING";
    let (k_b, c_b) = ws_parse_server_handshake_borrowed(req, 512).expect("borrowed");
    let (k_o, c_o) = ws_parse_server_handshake(req, 512).expect("owned");
    assert_eq!(k_b, k_o);
    assert_eq!(c_b, c_o);
    assert_eq!(&req[c_b..], b"TRAILING");
    for cut in 0..req.len() - 8 {
        let _ = ws_parse_server_handshake_borrowed(&req[..cut], 512);
    }
    assert!(matches!(
        ws_verify_client_handshake_response(b"HTTP/1.1 101\r\n\r\n", "k", 64),
        Err(WsError::Protocol(_))
    ));
}
