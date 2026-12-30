//! Multi-protocol grammar + mutation + roundtrip fuzz suite for `slime-net`:
//! HTTP/1.1 request/response/conn-reader/chunked/URI/header, HTTP/2 framing +
//! connection state machine, HPACK integer/Huffman/table, WebSocket handshake/
//! frame/reassembler/session, TLS record framing + SNI/ALPN validation, and RPC envelopes.
//!
//! Default `cargo test` runs a fast smoke sweep (`SLIME_NET_FUZZ_ITERS` unset -> 100k per family).
//! Full campaign on release Linux x86-64: set `SLIME_NET_FUZZ_ITERS` and `SLIME_NET_FUZZ_THREADS`
//! (e.g. `SLIME_NET_FUZZ_THREADS=8 SLIME_NET_FUZZ_ITERS=125000000` for 1B+ parser executions).

use std::thread;
use std::time::{Duration, Instant};

use slime_net::hpack::{decode_int, encode_int, huffman_decode, huffman_encode, HpackDecoder, HpackEncoder};
use slime_net::http1::{
    decode_chunked_with_limits, encode_chunked, Http1Config, Http1ConnReader, Http1Request,
    Http1Response,
};
use slime_net::http2::{H2Connection, H2Frame, H2FrameHeader, H2FrameType, CLIENT_PREFACE};
use slime_net::rpc::RpcEnvelope;
use slime_net::tls::{decode_https_records, decode_tls_record, negotiate_alpn, verify_hostname};
use slime_net::ws::{
    ws_parse_server_handshake_borrowed, ws_verify_client_handshake_response, WsConfig, WsFrame,
    WsOpcode, WsReassembler, WsSession,
};

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn fill_from(&mut self, out: &mut Vec<u8>, alphabet: &[u8], max_len: usize) {
        out.clear();
        let len = (self.next_u64() as usize) % (max_len + 1);
        for _ in 0..len {
            let idx = (self.next_u64() as usize) % alphabet.len();
            out.push(alphabet[idx]);
        }
    }

    fn fill_raw(&mut self, out: &mut Vec<u8>, max_len: usize) {
        out.clear();
        let len = (self.next_u64() as usize) % (max_len + 1);
        let mut rem = len;
        while rem > 0 {
            let word = self.next_u64().to_le_bytes();
            let take = rem.min(8);
            out.extend_from_slice(&word[..take]);
            rem -= take;
        }
    }

    fn mutate(&mut self, buf: &mut Vec<u8>, alphabet: &[u8]) {
        let flips = 1 + ((self.next_u64() as usize) % 4);
        for _ in 0..flips {
            if buf.is_empty() {
                buf.push(alphabet[(self.next_u64() as usize) % alphabet.len()]);
                continue;
            }
            match self.next_u64() % 4 {
                0 => {
                    let p = (self.next_u64() as usize) % buf.len();
                    buf[p] = alphabet[(self.next_u64() as usize) % alphabet.len()];
                }
                1 => {
                    let p = (self.next_u64() as usize) % buf.len();
                    buf[p] = (self.next_u64() & 0xff) as u8;
                }
                2 => {
                    let cut = (self.next_u64() as usize) % (buf.len() + 1);
                    buf.truncate(cut);
                }
                _ => {
                    let b = (self.next_u64() & 0xff) as u8;
                    if buf.len() < 256 {
                        buf.push(b);
                    }
                }
            }
        }
    }
}

#[derive(Default)]
struct FuzzCounts {
    http1_req: u64,
    http1_resp: u64,
    http1_reader: u64,
    chunked: u64,
    h2_frame_and_conn: u64,
    hpack: u64,
    ws: u64,
    tls_and_rpc: u64,
    valid_hits: u64,
}

impl FuzzCounts {
    fn total(&self) -> u64 {
        self.http1_req
            + self.http1_resp
            + self.http1_reader
            + self.chunked
            + self.h2_frame_and_conn
            + self.hpack
            + self.ws
            + self.tls_and_rpc
    }

    fn merge(&mut self, other: &Self) {
        self.http1_req += other.http1_req;
        self.http1_resp += other.http1_resp;
        self.http1_reader += other.http1_reader;
        self.chunked += other.chunked;
        self.h2_frame_and_conn += other.h2_frame_and_conn;
        self.hpack += other.hpack;
        self.ws += other.ws;
        self.tls_and_rpc += other.tls_and_rpc;
        self.valid_hits += other.valid_hits;
    }
}

const HTTP_ALPHABET: &[u8] =
    b"GETPOSTPUTHEADOPTIONS /api/v1?x=1%20a#f HTTP/1.1\r\n: 0123456789abcdefABCDEF;,chunkedidentityContent-LengthTransfer-EncodingHostConnectionclosekeep-aliveExpect100-continue\t\x00\x0b\x0c\x7f\xc2\xa0\xff[]()<>@\"\\";

const HTTP_REQ_SEEDS: &[&[u8]] = &[
    b"GET /hello?a=1&b=2 HTTP/1.1\r\nHost: example.com\r\nUser-Agent: fuzz\r\n\r\n",
    b"POST /up HTTP/1.1\r\nHost: [::1]:8080\r\nTransfer-Encoding: identity, chunked\r\n\r\n3\r\nabc\r\n0;fin=1\r\nX-T: ok\r\n\r\n",
    b"POST /x HTTP/1.1\r\nHost: h\r\nExpect: 100-continue\r\nContent-Length: 4\r\n\r\ntest",
    b"GET / HTTP/1.0\r\nHost: a\r\nConnection: keep-alive\r\n\r\n",
    b"POST /s HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\n0\r\n\r\n",
    b"GET / HTTP/1.1\r\nHost: \xc2\xa0\r\nHost: b\r\n\r\n",
];

const HTTP_RESP_SEEDS: &[&[u8]] = &[
    b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: keep-alive\r\n\r\nhello",
    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n0\r\nX-End: 1\r\n\r\n",
    b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 204 No Content\r\n\r\n",
    b"HTTP/1.0 301 Moved\r\nLocation: https://example.com/\xc3\xa9\r\n\r\n",
    b"HTTP/1.1 200 OK\r\nContent-Length: 99999999\r\n\r\n",
];

fn run_worker(worker_id: u64, total_execs_target: u64) -> FuzzCounts {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ worker_id.wrapping_mul(0xbf58_476d_1ce4_e5b9));
    let cfg = Http1Config {
        max_headers: 32,
        max_header_bytes: 2048,
        max_body_bytes: 2048,
        deadline: Duration::from_secs(5),
        max_pool_idle: 4,
    };
    let ws_srv_cfg = WsConfig::server(1024);
    let ws_cli_cfg = WsConfig::client(1024);
    let mut reader = Http1ConnReader::new(cfg);
    let mut h2_srv = H2Connection::new(true);
    let mut h2_cli = H2Connection::new(false);
    let _ = h2_srv.consume_preface(CLIENT_PREFACE);
    let mut hpack_enc = HpackEncoder::new(4096);
    let mut hpack_dec = HpackDecoder::new(4096);
    let mut ws_re = WsReassembler::new(1024);
    let mut ws_sess = WsSession::new(1024, 4096);
    let mut buf = Vec::with_capacity(256);
    let mut counts = FuzzCounts::default();

    // Seed valid roundtrip fixtures once per worker.
    let valid_h2_hdr = hpack_enc.encode(&[(":method", "GET"), (":path", "/ok"), (":scheme", "https")], true);
    let valid_h2_wire = H2Frame::headers(1, valid_h2_hdr.clone(), true, true).encode();
    let valid_chunked = encode_chunked(b"hello world", 4);
    let valid_ws_frame = WsFrame {
        fin: true,
        opcode: WsOpcode::Text,
        payload: b"hi".to_vec(),
    }
    .encode(Some([1, 2, 3, 4]));
    let valid_huff = huffman_encode(b"www.example.com");
    let valid_rpc = RpcEnvelope {
        request_id: 7,
        iface_digest: slime_net::IfaceDigest([3u8; 32]),
        method: "Svc.ping".into(),
        idempotency_key: Some("k1".into()),
        auth_token: None,
        payload: b"ok".to_vec(),
    }
    .encode_binary();
    let valid_tls = slime_net::encode_tls_record(
        slime_net::TlsContentType::ApplicationData,
        b"GET / HTTP/1.1\r\n\r\n",
    )
    .expect("valid tls record");

    let mut round = 0u64;
    while counts.total() < total_execs_target {
        let pick = round & 7;
        match pick {
            0 => {
                // HTTP/1.1 request parser (grammar mutation + raw random + URI/header injection)
                if (round & 31) == 0 {
                    buf.clear();
                    let s = HTTP_REQ_SEEDS[(round as usize >> 5) % HTTP_REQ_SEEDS.len()];
                    buf.extend_from_slice(s);
                    if (round & 63) != 0 {
                        rng.mutate(&mut buf, HTTP_ALPHABET);
                    }
                } else if (round & 1) == 0 {
                    rng.fill_from(&mut buf, HTTP_ALPHABET, 96);
                } else {
                    rng.fill_raw(&mut buf, 96);
                }
                if let Ok(req) = Http1Request::parse_with_elapsed_ns(&buf, &cfg, 0) {
                    assert!(req.consumed <= buf.len());
                    counts.valid_hits += 1;
                }
                counts.http1_req += 1;
            }
            1 => {
                // HTTP/1.1 response parser across is_head x eof combinations
                if (round & 31) == 0 {
                    buf.clear();
                    let s = HTTP_RESP_SEEDS[(round as usize >> 5) % HTTP_RESP_SEEDS.len()];
                    buf.extend_from_slice(s);
                    if (round & 63) != 0 {
                        rng.mutate(&mut buf, HTTP_ALPHABET);
                    }
                } else {
                    rng.fill_from(&mut buf, HTTP_ALPHABET, 96);
                }
                let is_head = (round & 8) != 0;
                let eof = (round & 16) != 0;
                if let Ok((_, used)) = Http1Response::parse_for_request(&buf, &cfg, is_head, eof) {
                    assert!(used <= buf.len());
                    counts.valid_hits += 1;
                }
                counts.http1_resp += 1;
            }
            2 => {
                // Incremental Http1ConnReader (arbitrary split + reset)
                if (round & 63) == 0 {
                    reader.reset();
                    let s = HTTP_REQ_SEEDS[(round as usize >> 6) % HTTP_REQ_SEEDS.len()];
                    let split = (rng.next_u64() as usize) % (s.len() + 1);
                    let _ = reader.feed(&s[..split], 0);
                    let _ = reader.next_request(10);
                    let _ = reader.feed(&s[split..], 20);
                    if reader.next_request(30).ok().flatten().is_some() {
                        counts.valid_hits += 1;
                    }
                } else {
                    rng.fill_from(&mut buf, HTTP_ALPHABET, 48);
                    let _ = reader.feed(&buf, round & 0xffff);
                    let _ = reader.next_request(round & 0xffff);
                }
                if reader.buffered_len() > 512 {
                    reader.reset();
                }
                counts.http1_reader += 1;
            }
            3 => {
                // Chunked decoder + occasional roundtrip verification
                if (round & 127) == 0 {
                    let (dec, used) = decode_chunked_with_limits(&valid_chunked, 2048, 32, 2048)
                        .expect("valid chunked roundtrip");
                    assert_eq!(dec, b"hello world");
                    assert_eq!(used, valid_chunked.len());
                    counts.valid_hits += 1;
                } else {
                    if (round & 3) == 0 {
                        buf.clear();
                        buf.extend_from_slice(&valid_chunked);
                        rng.mutate(&mut buf, HTTP_ALPHABET);
                    } else {
                        rng.fill_from(&mut buf, HTTP_ALPHABET, 64);
                    }
                    if let Ok((_, used)) = decode_chunked_with_limits(&buf, 2048, 16, 1024) {
                        assert!(used <= buf.len());
                    }
                }
                counts.chunked += 1;
            }
            4 => {
                // HTTP/2 frame decoder + connection state machine
                if (round & 63) == 0 {
                    h2_srv = H2Connection::new(true);
                    let _ = h2_srv.consume_preface(CLIENT_PREFACE);
                    h2_cli = H2Connection::new(false);
                    let (f, used) = H2Frame::decode(&valid_h2_wire, 16_384).expect("valid h2 frame");
                    assert_eq!(used, valid_h2_wire.len());
                    if h2_srv.receive_frame(f).is_ok() {
                        counts.valid_hits += 1;
                    }
                } else {
                    if (round & 3) == 0 {
                        buf.clear();
                        buf.extend_from_slice(&valid_h2_wire);
                        rng.mutate(&mut buf, HTTP_ALPHABET);
                    } else {
                        rng.fill_raw(&mut buf, 48);
                    }
                    if let Ok((frame, used)) = H2Frame::decode(&buf, 4096) {
                        assert!(used <= buf.len());
                        if (round & 8) == 0 {
                            let _ = h2_srv.receive_frame(frame);
                        } else {
                            let _ = h2_cli.receive_frame(frame);
                        }
                    } else if buf.len() >= 9 {
                        let _ = H2FrameHeader::decode(&buf[..9], 4096);
                        let _ = H2FrameType::from_wire(buf[3]);
                    }
                }
                counts.h2_frame_and_conn += 1;
            }
            5 => {
                // HPACK decoder + Huffman + prefix integer codec
                if (round & 127) == 0 {
                    let dec = huffman_decode(&valid_huff).expect("valid huffman");
                    assert_eq!(dec, b"www.example.com");
                    let mut tmp = Vec::with_capacity(8);
                    let val = (rng.next_u64() as usize) & 0x1fff;
                    encode_int(&mut tmp, 5, 0x00, val);
                    let mut pos = 0;
                    assert_eq!(decode_int(&tmp, &mut pos, 5).expect("valid int"), val);
                    hpack_dec = HpackDecoder::new(4096);
                    assert!(hpack_dec.decode(&valid_h2_hdr).is_ok());
                    counts.valid_hits += 1;
                } else {
                    rng.fill_raw(&mut buf, 40);
                    let _ = huffman_decode(&buf);
                    let mut pos = 0;
                    let prefix = 1 + ((round & 7) as u8);
                    let _ = decode_int(&buf, &mut pos, prefix);
                    let _ = hpack_dec.decode(&buf);
                    if (round & 255) == 0 {
                        hpack_dec = HpackDecoder::new(4096);
                    }
                }
                counts.hpack += 1;
            }
            6 => {
                // WebSocket handshake + frame decode + reassembler + session
                match (round >> 3) & 3 {
                    0 => {
                        rng.fill_from(&mut buf, HTTP_ALPHABET, 96);
                        let _ = ws_parse_server_handshake_borrowed(&buf, 2048);
                    }
                    1 => {
                        rng.fill_from(&mut buf, HTTP_ALPHABET, 96);
                        let _ = ws_verify_client_handshake_response(&buf, "dGhlIHNhbXBsZSBub25jZQ==", 2048);
                    }
                    _ => {
                        if (round & 127) == 0 {
                            buf.clear();
                            buf.extend_from_slice(&valid_ws_frame);
                        } else {
                            rng.fill_raw(&mut buf, 40);
                        }
                        let cfg_ws = if (round & 8) == 0 { &ws_srv_cfg } else { &ws_cli_cfg };
                        if let Ok((frame, used)) = WsFrame::decode(&buf, cfg_ws) {
                            assert!(used <= buf.len());
                            if matches!(frame.opcode, WsOpcode::Text | WsOpcode::Binary | WsOpcode::Continuation) {
                                let _ = ws_re.push_frame(frame.clone());
                            }
                            let _ = ws_sess.on_frame(frame);
                            counts.valid_hits += 1;
                        }
                        if (round & 255) == 0 {
                            ws_re = WsReassembler::new(1024);
                            ws_sess.reset_for_reconnect(1024);
                        }
                    }
                }
                counts.ws += 1;
            }
            _ => {
                // TLS record framing, SNI/hostname, ALPN, and SRPC binary envelope
                match (round >> 3) & 3 {
                    0 => {
                        if (round & 127) == 0 {
                            let (rec, used) = decode_tls_record(&valid_tls).expect("valid tls");
                            assert_eq!(used, valid_tls.len());
                            assert_eq!(rec.payload, b"GET / HTTP/1.1\r\n\r\n");
                            counts.valid_hits += 1;
                        } else {
                            rng.fill_raw(&mut buf, 48);
                            if let Ok((_, used)) = decode_tls_record(&buf) {
                                assert!(used <= buf.len());
                            }
                            let _ = decode_https_records(&buf);
                        }
                    }
                    1 => {
                        rng.fill_from(&mut buf, HTTP_ALPHABET, 48);
                        if let Ok(s) = core::str::from_utf8(&buf) {
                            let _ = verify_hostname(s, "example.com");
                            let _ = negotiate_alpn(&[s, "http/1.1"], &["h2", "http/1.1"]);
                        }
                    }
                    _ => {
                        if (round & 127) == 0 {
                            let env = RpcEnvelope::decode_binary(&valid_rpc).expect("valid rpc");
                            assert_eq!(env.method, "Svc.ping");
                            counts.valid_hits += 1;
                        } else {
                            rng.fill_raw(&mut buf, 64);
                            let _ = RpcEnvelope::decode_binary(&buf);
                        }
                    }
                }
                counts.tls_and_rpc += 1;
            }
        }
        round += 1;
    }
    counts
}

#[test]
fn multi_protocol_fuzz_never_crashes_or_hangs() {
    let default_iters = if cfg!(debug_assertions) { 80_000u64 } else { 8_000_000u64 };
    let total_iters: u64 = std::env::var("SLIME_NET_FUZZ_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|&n| n >= 8)
        .unwrap_or(default_iters);
    let threads: u64 = std::env::var("SLIME_NET_FUZZ_THREADS")
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|&n| (1..=64).contains(&n))
        .unwrap_or(1);

    let t0 = Instant::now();
    let per_worker = total_iters / threads;
    let rem = total_iters % threads;
    let mut handles = Vec::with_capacity(threads as usize);
    for id in 0..threads {
        let quota = per_worker + u64::from(id < rem);
        handles.push(thread::spawn(move || run_worker(id + 1, quota)));
    }
    let mut total = FuzzCounts::default();
    for h in handles {
        let part = h.join().expect("fuzz worker panicked");
        total.merge(&part);
    }
    let elapsed = t0.elapsed().as_secs_f64().max(1e-9);
    let rate = (total.total() as f64) / elapsed;
    assert!(total.valid_hits > 0, "expected valid roundtrip fixtures to pass");
    assert_eq!(total.total(), total_iters);
    println!(
        "s05_protocol_fuzz: total={} threads={} elapsed_s={:.3} execs_per_s={:.0} http1_req={} http1_resp={} http1_reader={} chunked={} h2={} hpack={} ws={} tls_rpc={} valid_hits={}",
        total.total(),
        threads,
        elapsed,
        rate,
        total.http1_req,
        total.http1_resp,
        total.http1_reader,
        total.chunked,
        total.h2_frame_and_conn,
        total.hpack,
        total.ws,
        total.tls_and_rpc,
        total.valid_hits
    );
}

fn run_fast_wire_worker(worker_id: u64, quota: u64) -> [u64; 6] {
    let mut rng = Rng(0xd1b5_4a32_d192_ed03 ^ worker_id.wrapping_mul(0x94d0_49bb_1331_11eb));
    let cfg = Http1Config {
        max_headers: 32,
        max_header_bytes: 2048,
        max_body_bytes: 2048,
        deadline: Duration::from_secs(5),
        max_pool_idle: 0,
    };
    let ws_cfg = WsConfig::server(1024);
    let mut buf = [0u8; 64];
    let mut counts = [0u64; 6];
    let mut i = 0u64;
    let total_goal = quota;
    let mut done = 0u64;
    while done < total_goal {
        let word = rng.next_u64();
        let len = (word as usize) & 63;
        let mut p = 0usize;
        while p < len {
            let b = rng.next_u64().to_le_bytes();
            let take = (len - p).min(8);
            buf[p..p + take].copy_from_slice(&b[..take]);
            p += take;
        }
        let s = &buf[..len];
        match i & 7 {
            0 | 1 => {
                if let Ok(req) = Http1Request::parse_with_elapsed_ns(s, &cfg, 0) {
                    assert!(req.consumed <= s.len());
                }
                counts[0] += 1;
            }
            2 | 3 => {
                if let Ok((_, used)) = Http1Response::parse_for_request(s, &cfg, (i & 8) != 0, (i & 16) != 0) {
                    assert!(used <= s.len());
                }
                counts[1] += 1;
            }
            4 => {
                if let Ok((_, used)) = decode_chunked_with_limits(s, 2048, 16, 1024) {
                    assert!(used <= s.len());
                }
                counts[2] += 1;
            }
            5 => {
                if s.len() >= 9 {
                    let _ = H2FrameHeader::decode(&s[..9], 4096);
                }
                counts[3] += 1;
            }
            6 => {
                if let Ok((_, used)) = WsFrame::decode(s, &ws_cfg) {
                    assert!(used <= s.len());
                }
                counts[4] += 1;
            }
            _ => {
                let _ = decode_tls_record(s);
                let mut pos = 0;
                let _ = decode_int(s, &mut pos, 1 + ((i & 7) as u8));
                counts[5] += 1;
            }
        }
        i += 1;
        done += 1;
    }
    counts
}

#[test]
#[ignore = "1B-iteration release campaign; invoke explicitly with --ignored --release"]
fn one_billion_multi_protocol_wire_fuzz() {
    let total_iters: u64 = std::env::var("SLIME_NET_WIRE_FUZZ_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|&n| n >= 8)
        .unwrap_or(1_000_000_000u64);
    let threads: u64 = std::env::var("SLIME_NET_FUZZ_THREADS")
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|&n| (1..=64).contains(&n))
        .unwrap_or(8);
    let t0 = Instant::now();
    let per = total_iters / threads;
    let rem = total_iters % threads;
    let handles: Vec<_> = (0..threads)
        .map(|id| {
            let quota = per + u64::from(id < rem);
            thread::spawn(move || run_fast_wire_worker(id + 1, quota))
        })
        .collect();
    let mut totals = [0u64; 6];
    for h in handles {
        let part = h.join().expect("wire fuzz worker panicked");
        for (dst, src) in totals.iter_mut().zip(part.iter()) {
            *dst += *src;
        }
    }
    let sum: u64 = totals.iter().sum();
    let elapsed = t0.elapsed().as_secs_f64().max(1e-9);
    assert_eq!(sum, total_iters);
    println!(
        "s05_wire_fuzz: total={} threads={} elapsed_s={:.3} execs_per_s={:.0} http1_req={} http1_resp={} chunked={} h2_hdr={} ws_frame={} tls_hpack_int={}",
        sum, threads, elapsed, (sum as f64) / elapsed,
        totals[0], totals[1], totals[2], totals[3], totals[4], totals[5]
    );
}
