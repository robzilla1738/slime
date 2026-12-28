//! 1,000,000 random and broken HTTP/1.1 request/response fuzz & CRLF injection tests.

use std::time::Duration;

use slime_net::{Http1Config, Http1Request, Http1Response};

#[test]
fn one_million_random_and_broken_http_requests_and_replies_never_crash_or_hang() {
    let cfg = Http1Config {
        max_headers: 32,
        max_header_bytes: 2048,
        max_body_bytes: 2048,
        deadline: Duration::from_secs(5),
        max_pool_idle: 0,
    };
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let next_u64 = |s: &mut u64| -> u64 {
        let mut x = *s;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *s = x;
        x
    };
    let alphabet: &[u8] = b"GETPOSTHTTP/1.1\r\n: 0123456789abcdefABCDEF;chunkedContent-LengthTransfer-EncodingConnectionclose\x00\x0b\x0c\x7f\xff[]()<>@\"\\/";
    let mut buf = Vec::with_capacity(256);
    let mut ok_req = 0u64;
    let mut ok_resp = 0u64;

    for i in 0..500_000u32 {
        buf.clear();
        match next_u64(&mut seed) % 6 {
            0 => {
                let len = (next_u64(&mut seed) % 96) as usize;
                for _ in 0..len {
                    buf.push(alphabet[(next_u64(&mut seed) as usize) % alphabet.len()]);
                }
            }
            1 => {
                buf.extend_from_slice(b"GET /a HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\n\r\nabc");
                let flips = (next_u64(&mut seed) % 5) as usize;
                for _ in 0..flips {
                    let p = (next_u64(&mut seed) as usize) % buf.len();
                    buf[p] = alphabet[(next_u64(&mut seed) as usize) % alphabet.len()];
                }
            }
            2 => {
                buf.extend_from_slice(b"POST /c HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n");
                let cut = (next_u64(&mut seed) as usize) % buf.len();
                buf.truncate(cut);
            }
            3 => {
                buf.extend_from_slice(match i % 4 {
                    0 => b"GET / HTTP/1.1\nHost: x\r\n\r\n".as_slice(),
                    1 => b"GET / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n12".as_slice(),
                    2 => b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\nContent-Length: 1\r\n\r\n0\r\n\r\n".as_slice(),
                    _ => b"GET / HTTP/1.1\r\nBad Header: 1\r\n\r\n".as_slice(),
                });
            }
            4 => {
                buf.extend_from_slice(b"POST / HTTP/1.1\r\nContent-Length: 99999999\r\n\r\n");
            }
            _ => {
                let partial = b"GET /partial HTTP/1.1\r\nHost: a\r\n";
                let cut = (next_u64(&mut seed) as usize) % partial.len();
                buf.extend_from_slice(&partial[..cut]);
            }
        }
        if Http1Request::parse_with_elapsed_ns(&buf, &cfg, 0).is_ok() {
            ok_req += 1;
        }

        buf.clear();
        match next_u64(&mut seed) % 5 {
            0 => {
                let len = (next_u64(&mut seed) % 96) as usize;
                for _ in 0..len {
                    buf.push(alphabet[(next_u64(&mut seed) as usize) % alphabet.len()]);
                }
            }
            1 => {
                buf.extend_from_slice(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ntest");
                let p = (next_u64(&mut seed) as usize) % buf.len();
                buf[p] = alphabet[(next_u64(&mut seed) as usize) % alphabet.len()];
            }
            2 => {
                buf.extend_from_slice(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n0\r\n\r\n");
                let cut = (next_u64(&mut seed) as usize) % buf.len();
                buf.truncate(cut);
            }
            3 => {
                buf.extend_from_slice(match i % 3 {
                    0 => b"HTTP/1.1 +200 OK\r\n\r\n".as_slice(),
                    1 => b"HTTP/1.1 999 Bad\r\n\r\n".as_slice(),
                    _ => b"HTTP/1.1 200 OK\r\nContent-Length: 99999\r\n\r\n".as_slice(),
                });
            }
            _ => {
                buf.extend_from_slice(b"HTTP/1.1 204 No Content\r\nX-Test: 1\r\n\r\n");
            }
        }
        if Http1Response::parse(&buf, &cfg).is_ok() {
            ok_resp += 1;
        }
    }
    assert!(ok_req > 0 && ok_resp > 0, "expected valid cases mixed into fuzz sweep");

    let mut bad = Http1Response::new(200, "OK", Vec::new());
    bad.headers.push(("X-Test".into(), "ok\r\nInjected: 1".into()));
    assert!(bad.encode_checked().is_err());
    let mut bad_name = Http1Response::new(200, "OK", Vec::new());
    bad_name.headers.push(("Bad:Name".into(), "v".into()));
    assert!(bad_name.encode_checked().is_err());
}
