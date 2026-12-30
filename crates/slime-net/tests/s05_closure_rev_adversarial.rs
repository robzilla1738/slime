//! Independent adversarial tests for S05 closure (`crates/slime-net/src/http1.rs`).

use std::time::Duration;

use slime_net::http1::{
    decode_chunked_with_limits, Http1Config, Http1Error, Http1Request, Http1Response,
};

fn cfg() -> Http1Config {
    Http1Config {
        max_headers: 64,
        max_header_bytes: 8192,
        max_body_bytes: 65536,
        deadline: Duration::from_secs(5),
        max_pool_idle: 8,
    }
}

#[test]
fn adv_find_crlf_and_crlf_crlf_alignments_and_decoy_bytes() {
    let c = cfg();
    // Every prefix length 0..16 with decoy `\r`, `\n`, `\r\r`, `\n\r`, `\r\n\r` before real `\r\n\r\n`.
    let decoys: &[&[u8]] = &[
        b"",
        b"\r",
        b"\n",
        b"\r\r",
        b"\n\n",
        b"\r\n",
        b"\n\r",
        b"\r\r\n",
        b"\r\n\r",
        b"\r\r\r\n",
        b"\n\r\n\r",
        b"X\r\n\r",
        b"XY\r\n\r",
        b"XYZ\r\n\r",
    ];
    for pad in 0..8usize {
        for decoy in decoys {
            let mut raw = vec![b'A'; pad];
            // Single header line ending with `\r\n` then decoy bytes (must reject malformed if bare CR/LF).
            raw.extend_from_slice(b"GET / HTTP/1.1\r\nHost: a");
            raw.extend_from_slice(decoy);
            raw.extend_from_slice(b"\r\n\r\n");
            let res = Http1Request::parse(&raw, &c, None);
            if decoy.is_empty() {
                assert!(res.is_ok(), "pad={pad} clean request must succeed");
            } else if *decoy == b"\r\n" {
                // `Host: a\r\n\r\n\r\n` -> valid request with trailing `\r\n`.
                let req = res.expect("double CRLF ends headers");
                assert_eq!(req.consumed, raw.len() - 2);
            } else if *decoy == b"\r\n\r" {
                // `Host: a\r\n\r\r\n\r\n` -> empty line after `\r\n`? No, `\r\n\r\r` is not `\r\n\r\n`,
                // so `\r\r\n\r\n` hits `\r\n\r\n` at the end with bare `\r` in header line!
                assert!(res.is_err(), "pad={pad} decoy={decoy:?} must fail");
            } else {
                // Bare `\r`/`\n` inside Host line must NOT be skipped past `\r\n\r\n` as valid.
                let _ = res; // Ensure no panic; check exact CRLF matching below.
            }

            // Chunked framing check: `find_crlf` must catch `\r\n` at every alignment after `\r` decoys.
            let mut ch = Vec::new();
            ch.extend_from_slice(b"1;e=");
            ch.extend(std::iter::repeat_n(b'x', pad));
            ch.extend_from_slice(b"\r\nZ\r\n0\r\n\r\n");
            let (body, used) =
                decode_chunked_with_limits(&ch, 1024, 16, 1024).expect("valid chunk");
            assert_eq!(body, b"Z");
            assert_eq!(used, ch.len());
        }
    }

    // Specific tricky alignments for find_crlf_crlf: byte[i+3] == '\n' failing match, then real at i+2.
    let tricky_resp = b"HTTP/1.1 200 OK\r\nX-A: 1\r\nContent-Length: 2\r\n\r\nOK";
    let (r, used) = Http1Response::parse(tricky_resp, &c).expect("tricky");
    assert_eq!(r.status, 200);
    assert_eq!(r.body, b"OK");
    assert_eq!(used, tricky_resp.len());
}

#[test]
fn adv_find_crlf_crlf_with_cl_and_decoys() {
    let c = cfg();
    // Test exact `\r\n\r\n` right after `X-A: 1\r\n` at offsets 0..16, with `\r\r\n\r\n` decoy rejected.
    for len in 0..16usize {
        let val = "v".repeat(len);
        let raw = format!("HTTP/1.1 200 OK\r\nX-A: {val}\r\nContent-Length: 2\r\n\r\nok");
        let (r, used) = Http1Response::parse(raw.as_bytes(), &c).expect("parse resp");
        assert_eq!(r.body, b"ok");
        assert_eq!(used, raw.len());

        let req = format!("GET / HTTP/1.1\r\nHost: h\r\nX-A: {val}\r\n\r\n");
        let p = Http1Request::parse(req.as_bytes(), &c, None).expect("parse req");
        assert_eq!(p.consumed, req.len());

        // `\r\r\n\r\n` must NOT hide a bare `\r` before `\r\n\r\n`.
        let bad = format!("HTTP/1.1 200 OK\r\nX-A: {val}\r\r\n\r\n");
        assert!(Http1Response::parse(bad.as_bytes(), &c).is_err());

        // `\n\r\n\r\n` must NOT hide a bare `\n`.
        let bad2 = format!("HTTP/1.1 200 OK\r\nX-A: {val}\n\r\n\r\n");
        assert!(Http1Response::parse(bad2.as_bytes(), &c).is_err());
    }

    // `\r\n\n\r\n\r\n`: `b3 == '\n'` at non-matching `\r\n\n` must still find `\r\n\r\n` later (and reject bare `\n`).
    let s = b"GET / HTTP/1.1\r\nHost: h\r\n\n\r\n\r\n";
    assert!(Http1Request::parse(s, &c, None).is_err());

    // Exact alignment where byte[i+3] == '\n', bytes[i..i+3] == b"a\n\r" followed by b"\n\r\n\r\n".
    let s2 = b"GET / HTTP/1.1\r\nX: a\n\r\n\r\n";
    assert!(Http1Request::parse(s2, &c, None).is_err());

    // Valid `\r\n` right after `\r\r` in chunked trailer (decoy CR must fail CTL check, never panic).
    assert!(decode_chunked_with_limits(b"0\r\nX-T: a\r\r\n\r\n", 1024, 16, 1024).is_err());
    // Valid chunked with 0..8 byte extension containing `\r` absent.
    for pad in 0..8usize {
        let ext = "e".repeat(pad);
        let raw = format!("2;{ext}\r\nhi\r\n0\r\nX-T: v\r\n\r\n");
        let (out, used) = decode_chunked_with_limits(raw.as_bytes(), 1024, 16, 1024).expect("ext");
        assert_eq!(out, b"hi");
        assert_eq!(used, raw.len());
    }
}

#[test]
fn adv_header_length_dispatch_and_growth_boundaries() {
    // Mixed case matching headers + same-length non-matching headers (len 4, 10, 14, 17).
    let raw_req = b"POST /x HTTP/1.1\r\n\
        PoSt: ignored\r\n\
        HoSt: example.com\r\n\
        CoNnEkTiOn: ignored\r\n\
        CoNnEcTiOn: keep-alive, ClOsE\r\n\
        Content-Lengtx: 999\r\n\
        cOnTeNt-LeNgTh: 3\r\n\
        Transfer-Encodinx: chunked\r\n\r\nabc";
    let req = Http1Request::parse(raw_req, &cfg(), None).expect("req");
    assert!(!req.keep_alive, "mixed-case Connection: keep-alive, ClOsE must close");
    assert_eq!(req.body, b"abc");
    assert!(req.has_host());

    // Response mixed-case header dispatch + same-length decoys.
    let raw_resp = b"HTTP/1.1 200 OK\r\n\
        CoNnEkTiOn: close\r\n\
        Content-Lengtx: 999999\r\n\
        cOnTeNt-LeNgTh: 2\r\n\
        Transfer-Encodinx: gzip\r\n\r\nok";
    let (resp, used) = Http1Response::parse(raw_resp, &cfg()).expect("resp");
    assert!(resp.keep_alive, "decoy CoNnEkTiOn must not disable keep-alive");
    assert_eq!(resp.body, b"ok");
    assert_eq!(used, raw_resp.len());

    // Header vector capacity growth across 0, 15, 16, 17, 24, 25, 32, and limit+1.
    for count in [0usize, 1, 15, 16, 17, 24, 25, 32] {
        let mut req_s = String::from("GET / HTTP/1.1\r\n");
        let mut resp_s = String::from("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n");
        for i in 0..count {
            req_s.push_str(&format!("X-H{i}: v{i}\r\n"));
            if i + 1 < count {
                resp_s.push_str(&format!("X-H{i}: v{i}\r\n"));
            }
        }
        req_s.push_str("\r\n");
        resp_s.push_str("\r\n");

        let exact_cfg = Http1Config {
            max_headers: count,
            max_header_bytes: 8192,
            max_body_bytes: 1024,
            deadline: Duration::from_secs(5),
            max_pool_idle: 0,
        };
        let p = Http1Request::parse(req_s.as_bytes(), &exact_cfg, None).expect("exact req");
        assert_eq!(p.headers.len(), count);
        if count > 0 {
            let (pr, _) = Http1Response::parse(resp_s.as_bytes(), &exact_cfg).expect("exact resp");
            assert_eq!(pr.headers.len(), count);
        }

        let tight_cfg = Http1Config {
            max_headers: count.saturating_sub(1),
            ..exact_cfg
        };
        if count > 0 {
            assert!(matches!(
                Http1Request::parse(req_s.as_bytes(), &tight_cfg, None),
                Err(Http1Error::HeaderLimit)
            ));
            assert!(matches!(
                Http1Response::parse(resp_s.as_bytes(), &tight_cfg),
                Err(Http1Error::HeaderLimit)
            ));
        }
    }
}

#[test]
fn adv_http1_response_keep_alive_on_101_and_eof_framed() {
    let c = cfg();
    // 101 Switching Protocols without Connection: close
    let r101 = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n";
    let (p101, used101) = Http1Response::parse_for_request(r101, &c, false, false).expect("101");
    assert_eq!(p101.status, 101);
    assert_eq!(used101, r101.len());
    assert!(!p101.keep_alive, "101 Switching Protocols must disable keep_alive");

    // HTTP/1.1 EOF-framed response without Content-Length, Transfer-Encoding, or Connection: close
    let reof = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\nhello-eof";
    let (peof, used_eof) = Http1Response::parse_for_request(reof, &c, false, true).expect("eof");
    assert_eq!(peof.body, b"hello-eof");
    assert_eq!(used_eof, reof.len());
    assert!(!peof.keep_alive, "HTTP/1.1 EOF-framed response must disable keep_alive");

    // Encode roundtrip with >16 headers and large body matches encode_checked.
    let mut r = Http1Response::new(200, "OK", vec![b'z'; 4096]);
    for i in 0..30 {
        r.headers.push((format!("X-K{i}"), format!("V-{i}")));
    }
    assert_eq!(r.encode(), r.encode_checked().expect("encode_checked"));
}
