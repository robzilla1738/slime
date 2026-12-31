//! S05 tests for RFC 9204 QPACK, RFC 9114 HTTP/3, RFC 9000/9002 QUIC v1,
//! RFC 9001 Appendix A.1 Initial key derivation, and real loopback UDP loss/reorder recovery.

use std::collections::BTreeMap;
use std::net::UdpSocket;
use std::time::Duration;

use slime_net::http3::{
    H3Connection, H3ErrorCode, H3Event, H3Frame, H3Settings, H3_STREAM_CONTROL,
    H3_STREAM_QPACK_DECODER, H3_STREAM_QPACK_ENCODER,
};
use slime_net::qpack::{
    encode_insert_count_increment, encode_section_ack, encode_stream_cancel, DecoderInstruction,
    QpackDecoder, QpackEncoder, QpackError, QPACK_STATIC_TABLE,
};
use slime_net::quic::{
    decode_packet, decode_packet_number, decode_varint, derive_initial_secrets, encode_packet,
    encode_varint, QuicConfig, QuicConnection, QuicError, QuicEvent, QuicFrame, QuicHeader,
    MAX_VARINT, QUIC_VERSION_1,
};

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn hdrs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

#[test]
fn rfc9001_appendix_a1_initial_secrets_exact() {
    let dcid = [0x83, 0x94, 0xc8, 0xf0, 0x3e, 0x51, 0x57, 0x08];
    let secrets = derive_initial_secrets(&dcid);
    assert_eq!(
        hex(&secrets.client.secret),
        "c00cf151ca5be075ed0ebfb5c80323c42d6b7db67881289af4008f1f6c357aea"
    );
    assert_eq!(hex(&secrets.client.key), "1f369613dd76d5467730efcbe3b1a22d");
    assert_eq!(hex(&secrets.client.iv), "fa044b2f42a3fd3b46fb255c");
    assert_eq!(hex(&secrets.client.hp), "9f50449e04a0e810283a1e9933adedd2");
    assert_eq!(
        hex(&secrets.server.secret),
        "3c199828fd139efd216c155ad844cc81fb82fa8d7446fa7d78be803acdda951b"
    );
    assert_eq!(hex(&secrets.server.key), "cf3a5331653c364c88f0f379b6067e37");
    assert_eq!(hex(&secrets.server.iv), "0ac1493ca1905853b0bba03e");
    assert_eq!(hex(&secrets.server.hp), "c206b8d9b9f0f37644430b490eeaa314");
}

#[test]
fn qpack_static_dynamic_huffman_blocked_and_negative_controls() {
    assert_eq!(QPACK_STATIC_TABLE.len(), 99);
    assert_eq!(QPACK_STATIC_TABLE[0], (":authority", ""));
    assert_eq!(QPACK_STATIC_TABLE[17], (":method", "GET"));
    assert_eq!(QPACK_STATIC_TABLE[25], (":status", "200"));
    assert_eq!(QPACK_STATIC_TABLE[32], ("accept-range", "bytes"));
    assert_eq!(QPACK_STATIC_TABLE[98], ("x-frame-options", "sameorigin"));

    let mut enc = QpackEncoder::new(4096);
    let mut dec = QpackDecoder::new(4096, 8);
    let cap_bytes = enc.set_capacity(4096).expect("unexpected Err/None");
    assert_eq!(dec.apply_encoder_stream(&cap_bytes).expect("unexpected Err/None"), 0);

    let req1 = hdrs(&[
        (":method", "POST"),
        (":scheme", "https"),
        (":authority", "example.test"),
        (":path", "/api/v1/orders"),
        ("content-type", "application/json"),
        ("x-custom-token", "alpha-beta-gamma-delta-epsilon"),
        ("authorization", "Bearer do-not-index"),
    ]);
    let s1 = enc.encode_field_section(&req1);
    assert!(s1.required_insert_count > 0);
    // Out-of-order arrival: header block arrives before encoder stream -> Blocked.
    assert!(matches!(
        dec.decode_field_section(&s1.header_block),
        Err(QpackError::Blocked { .. })
    ));
    let inserted = dec.apply_encoder_stream(&s1.encoder_stream).expect("unexpected Err/None");
    assert!(inserted >= 2);
    let (got1, ric1) = dec.decode_field_section(&s1.header_block).expect("unexpected Err/None");
    assert_eq!(got1, req1);
    assert_eq!(ric1, s1.required_insert_count);

    // Duplicate + decoder instructions.
    let dup = enc.encode_duplicate(0).expect("unexpected Err/None");
    assert_eq!(dec.apply_encoder_stream(&dup).expect("unexpected Err/None"), 1);
    let mut dec_stream = encode_insert_count_increment(inserted + 1).expect("unexpected Err/None");
    dec_stream.extend_from_slice(&encode_section_ack(0));
    dec_stream.extend_from_slice(&encode_stream_cancel(4));
    let insts = enc.apply_decoder_stream(&dec_stream).expect("unexpected Err/None");
    assert_eq!(
        insts,
        vec![
            DecoderInstruction::InsertCountIncrement(inserted + 1),
            DecoderInstruction::SectionAck(0),
            DecoderInstruction::StreamCancel(4),
        ]
    );
    assert_eq!(enc.known_received_count(), inserted + 1);

    // Repeated headers hit dynamic table with zero new encoder stream bytes.
    let s2 = enc.encode_field_section(&req1);
    assert!(s2.encoder_stream.is_empty());
    let (got2, _) = dec.decode_field_section(&s2.header_block).expect("unexpected Err/None");
    assert_eq!(got2, req1);

    // Negative controls: zero increment, over-capacity, invalid static index, bad UTF-8, truncated.
    assert!(matches!(
        encode_insert_count_increment(0),
        Err(QpackError::DecoderStreamError(_))
    ));
    assert!(matches!(
        enc.apply_decoder_stream(&[0x00]),
        Err(QpackError::DecoderStreamError(_))
    ));
    assert!(matches!(
        dec.apply_encoder_stream(&[0x3f, 0x80, 0x80, 0x01]),
        Err(QpackError::CapacityExceeded { .. })
    ));
    // Static index 99 (0xc0 | 63, 36).
    assert!(matches!(
        dec.decode_field_section(&[0x00, 0x00, 0xff, 36]),
        Err(QpackError::InvalidIndex(99))
    ));
    // Literal with invalid UTF-8 byte 0xff in value.
    assert!(matches!(
        dec.decode_field_section(&[0x00, 0x00, 0x21, b'a', 0x01, 0xff]),
        Err(QpackError::InvalidUtf8)
    ));
    assert!(matches!(
        dec.decode_field_section(&[0x00]),
        Err(QpackError::Truncated)
    ));
}

#[test]
fn quic_varint_headers_frames_reassembly_and_negative_controls() {
    for &v in &[0u64, 1, 63, 64, 16_383, 16_384, 1_073_741_823, 1_073_741_824, MAX_VARINT] {
        let mut buf = Vec::new();
        encode_varint(&mut buf, v).expect("unexpected Err/None");
        let mut pos = 0;
        assert_eq!(decode_varint(&buf, &mut pos).expect("unexpected Err/None"), v);
        assert_eq!(pos, buf.len());
    }
    let mut tmp = Vec::new();
    assert_eq!(encode_varint(&mut tmp, MAX_VARINT + 1), Err(QuicError::VarintOverflow));
    let mut p = 0;
    assert_eq!(decode_varint(&[0x40], &mut p), Err(QuicError::Truncated));

    // RFC 9000 Appendix A.3 packet number reconstruction example.
    assert_eq!(decode_packet_number(Some(0xa82f_30ea), 0x9b32, 16), 0xa82f_9b32);

    // Long & Short packet roundtrip + CID > 20 rejection.
    let long = QuicHeader::Long {
        packet_type: 0,
        version: QUIC_VERSION_1,
        dcid: vec![1, 2, 3, 4],
        scid: vec![5, 6],
        token: vec![9, 9],
        pn: 42,
        pn_len: 2,
        payload_len: 3,
    };
    let wire = encode_packet(&long, &[1, 2, 3]).expect("unexpected Err/None");
    let (dh, dp) = decode_packet(&wire, 4).expect("unexpected Err/None");
    assert_eq!(dh, long);
    assert_eq!(dp, &[1, 2, 3]);
    assert!(matches!(
        encode_packet(
            &QuicHeader::Short {
                key_phase: false,
                spin: false,
                dcid: vec![0u8; 21],
                pn: 0,
                pn_len: 1,
            },
            &[]
        ),
        Err(QuicError::InvalidCidLen(21))
    ));
    // Missing fixed bit rejected.
    assert!(matches!(
        decode_packet(&[0x00, 0x01, 0x02], 0),
        Err(QuicError::InvalidPacket(_))
    ));

    // Frame codec roundtrip + malformed ACK rejected.
    let mut fbuf = Vec::new();
    let frames = vec![
        QuicFrame::Ping,
        QuicFrame::Stream { stream_id: 0, offset: 5, fin: true, data: b"world".to_vec() },
        QuicFrame::MaxData(1024),
        QuicFrame::MaxStreamData { stream_id: 0, max_data: 512 },
        QuicFrame::ConnectionClose { is_app: true, error_code: 0x0100, frame_type: 0, reason: "bye".into() },
    ];
    for f in &frames {
        f.encode(&mut fbuf).expect("unexpected Err/None");
    }
    assert_eq!(QuicFrame::decode_all(&fbuf).expect("unexpected Err/None"), frames);
    assert!(matches!(
        QuicFrame::decode_all(&[0x02, 0x01, 0x00, 0x00, 0x05]),
        Err(QuicError::InvalidFrame(_))
    ));

    // Out-of-order reassembly + duplicate + FINAL_SIZE_ERROR + flow control error.
    let mut srv = QuicConnection::new(true, QuicConfig::new(vec![0xaa], vec![0xbb]));
    let mk_pkt = |pn: u32, f: QuicFrame| {
        let mut pl = Vec::new();
        f.encode(&mut pl).expect("unexpected Err/None");
        encode_packet(
            &QuicHeader::Short { key_phase: false, spin: false, dcid: vec![0xaa], pn, pn_len: 1 },
            &pl,
        )
        .expect("unexpected Err/None")
    };
    let ev1 = srv.on_datagram(&mk_pkt(1, QuicFrame::Stream { stream_id: 0, offset: 5, fin: true, data: b"world".to_vec() }), 0).expect("unexpected Err/None");
    assert!(ev1.is_empty());
    let ev2 = srv.on_datagram(&mk_pkt(0, QuicFrame::Stream { stream_id: 0, offset: 0, fin: false, data: b"hello".to_vec() }), 1).expect("unexpected Err/None");
    assert_eq!(
        ev2,
        vec![QuicEvent::StreamData { stream_id: 0, data: b"helloworld".to_vec(), fin: true }]
    );
    // Duplicate packet ignored.
    assert!(srv.on_datagram(&mk_pkt(0, QuicFrame::Stream { stream_id: 0, offset: 0, fin: false, data: b"hello".to_vec() }), 2).expect("unexpected Err/None").is_empty());
    // Data past final size rejected.
    assert!(matches!(
        srv.on_datagram(&mk_pkt(2, QuicFrame::Stream { stream_id: 0, offset: 10, fin: false, data: b"!".to_vec() }), 3),
        Err(QuicError::FinalSizeError(_))
    ));
}

#[test]
fn http3_frames_settings_goaway_and_validation_controls() {
    // Unknown GREASE frame skipped; reserved HTTP/2 frame types rejected.
    let mut buf = Vec::new();
    H3Frame::Unknown { frame_type: 0x21, payload: b"grease".to_vec() }.encode(&mut buf).expect("unexpected Err/None");
    H3Frame::Data(b"ok".to_vec()).encode(&mut buf).expect("unexpected Err/None");
    let (f1, n1) = H3Frame::decode_one(&buf).expect("unexpected Err/None").expect("unexpected Err/None");
    assert!(matches!(f1, H3Frame::Unknown { frame_type: 0x21, .. }));
    let (f2, _) = H3Frame::decode_one(&buf[n1..]).expect("unexpected Err/None").expect("unexpected Err/None");
    assert_eq!(f2, H3Frame::Data(b"ok".to_vec()));
    assert_eq!(
        H3Frame::decode_one(&[0x02, 0x00]).expect_err("expected Err").code,
        H3ErrorCode::FrameUnexpected
    );
    // Reserved HTTP/2 setting 0x02 rejected.
    assert_eq!(
        H3Frame::decode_one(&[0x04, 0x02, 0x02, 0x00]).expect_err("expected Err").code,
        H3ErrorCode::SettingsError
    );
    // Duplicate setting 0x06 rejected.
    assert_eq!(
        H3Frame::decode_one(&[0x04, 0x04, 0x06, 0x10, 0x06, 0x20]).expect_err("expected Err").code,
        H3ErrorCode::SettingsError
    );

    // First control frame must be SETTINGS.
    let mut srv = H3Connection::new(true, H3Settings::default());
    let mut bad_ctrl = Vec::new();
    encode_varint(&mut bad_ctrl, H3_STREAM_CONTROL).expect("unexpected Err/None");
    H3Frame::Goaway(0).encode(&mut bad_ctrl).expect("unexpected Err/None");
    assert_eq!(
        srv.on_stream_data(2, &bad_ctrl, false).expect_err("expected Err").code,
        H3ErrorCode::MissingSettings
    );
    // Duplicate control stream rejected.
    let mut dup_ctrl = Vec::new();
    encode_varint(&mut dup_ctrl, H3_STREAM_CONTROL).expect("unexpected Err/None");
    assert_eq!(
        srv.on_stream_data(6, &dup_ctrl, false).expect_err("expected Err").code,
        H3ErrorCode::StreamCreationError
    );

    // Increasing GOAWAY ID rejected.
    let mut cli = H3Connection::new(false, H3Settings::default());
    let mut ctrl = Vec::new();
    encode_varint(&mut ctrl, H3_STREAM_CONTROL).expect("unexpected Err/None");
    H3Frame::Settings(H3Settings::default()).encode(&mut ctrl).expect("unexpected Err/None");
    H3Frame::Goaway(4).encode(&mut ctrl).expect("unexpected Err/None");
    H3Frame::Goaway(8).encode(&mut ctrl).expect("unexpected Err/None");
    assert_eq!(
        cli.on_stream_data(3, &ctrl, false).expect_err("expected Err").code,
        H3ErrorCode::IdError
    );

    // Forbidden connection header rejected on send.
    assert_eq!(
        cli.send_headers(
            0,
            &hdrs(&[(":method", "GET"), (":scheme", "https"), (":path", "/"), ("connection", "keep-alive")]),
            true
        )
        .expect_err("expected Err")
        .code,
        H3ErrorCode::MessageError
    );
    assert_eq!(H3_STREAM_QPACK_ENCODER, 0x02);
    assert_eq!(H3_STREAM_QPACK_DECODER, 0x03);
}

#[test]
fn http3_over_quic_over_loopback_udp_with_loss_reordering_and_flow_control() {
    let cli_sock = UdpSocket::bind("127.0.0.1:0").expect("unexpected Err/None");
    let srv_sock = UdpSocket::bind("127.0.0.1:0").expect("unexpected Err/None");
    cli_sock.set_nonblocking(true).expect("unexpected Err/None");
    srv_sock.set_nonblocking(true).expect("unexpected Err/None");
    let cli_addr = cli_sock.local_addr().expect("unexpected Err/None");
    let srv_addr = srv_sock.local_addr().expect("unexpected Err/None");

    // Small initial flow-control windows force real MAX_STREAM_DATA / MAX_DATA window updates.
    let mut cli_cfg = QuicConfig::new(vec![1, 2, 3, 4], vec![5, 6, 7, 8]);
    cli_cfg.initial_max_stream_data = 4096;
    cli_cfg.peer_initial_max_stream_data = 4096;
    cli_cfg.initial_max_data = 8192;
    cli_cfg.peer_initial_max_data = 8192;
    let mut srv_cfg = QuicConfig::new(vec![5, 6, 7, 8], vec![1, 2, 3, 4]);
    srv_cfg.initial_max_stream_data = 4096;
    srv_cfg.peer_initial_max_stream_data = 4096;
    srv_cfg.initial_max_data = 8192;
    srv_cfg.peer_initial_max_data = 8192;

    let mut q_cli = QuicConnection::new(false, cli_cfg);
    let mut q_srv = QuicConnection::new(true, srv_cfg);

    let mut h_cli = H3Connection::new(false, H3Settings::default());
    let mut h_srv = H3Connection::new(true, H3Settings::default());
    h_cli.start(q_cli.open_uni_stream(), q_cli.open_uni_stream(), q_cli.open_uni_stream()).expect("unexpected Err/None");
    h_srv.start(q_srv.open_uni_stream(), q_srv.open_uni_stream(), q_srv.open_uni_stream()).expect("unexpected Err/None");

    let req_sid = q_cli.open_bidi_stream();
    let req_headers = hdrs(&[
        (":method", "POST"),
        (":scheme", "https"),
        (":authority", "127.0.0.1"),
        (":path", "/upload"),
        ("x-test", "http3-loopback-udp"),
    ]);
    // 64 KiB body spans dozens of datagrams and 16x the initial per-stream window.
    let req_body: Vec<u8> = (0..65_536usize).map(|i| (i.wrapping_mul(31).wrapping_add(7) & 0xff) as u8).collect();
    let resp_headers = hdrs(&[(":status", "200"), ("content-type", "application/octet-stream")]);
    let resp_info = hdrs(&[(":status", "103")]);

    let mut srv_got_headers = Vec::new();
    let mut srv_got_body = Vec::new();
    let mut srv_got_fin = false;
    let mut srv_responded = false;
    let mut cli_got_info = false;
    let mut cli_got_resp_headers = Vec::new();
    let mut cli_got_body = Vec::new();
    let mut cli_got_fin = false;
    let mut cli_got_goaway = None;
    let mut cli_sent_req = false;

    let mut now_ms = 0u64;
    let mut tx_idx = 0usize;
    let mut reorder_buf: Option<(Vec<u8>, std::net::SocketAddr, bool)> = None;
    let mut dropped_packets = 0usize;
    let mut reordered_packets = 0usize;
    let mut duped_packets = 0usize;
    let mut rx = [0u8; 2048];
    let mut recv_by_stream_srv: BTreeMap<u64, usize> = BTreeMap::new();

    for _tick in 0..400 {
        // Wait until client receives server SETTINGS so dynamic QPACK runs end to end.
        if !cli_sent_req && h_cli.peer_settings().is_some() {
            h_cli.send_headers(req_sid, &req_headers, false).expect("unexpected Err/None");
            h_cli.send_data(req_sid, &req_body, true).expect("unexpected Err/None");
            cli_sent_req = true;
        }
        for (sid, bytes, fin) in h_cli.poll_out() {
            q_cli.send_stream(sid, &bytes, fin).expect("unexpected Err/None");
        }
        for (sid, bytes, fin) in h_srv.poll_out() {
            q_srv.send_stream(sid, &bytes, fin).expect("unexpected Err/None");
        }

        // Transmit with deterministic ~15% drop, reorder, and duplicate faults on first 200 ticks.
        let mut send_faulty = |sock: &UdpSocket, dst: std::net::SocketAddr, pkt: Vec<u8>, is_cli: bool| {
            tx_idx += 1;
            let active_fault = _tick < 200;
            if active_fault && tx_idx % 7 == 0 {
                dropped_packets += 1;
                return;
            }
            if active_fault && tx_idx % 11 == 0 && reorder_buf.is_none() {
                reorder_buf = Some((pkt, dst, is_cli));
                reordered_packets += 1;
                return;
            }
            let _ = sock.send_to(&pkt, dst);
            if active_fault && tx_idx % 13 == 0 {
                let _ = sock.send_to(&pkt, dst);
                duped_packets += 1;
            }
            if let Some((held, hdst, held_cli)) = reorder_buf.take() {
                let hsock = if held_cli { &cli_sock } else { &srv_sock };
                let _ = hsock.send_to(&held, hdst);
            }
        };

        for pkt in q_cli.poll_transmit(now_ms).expect("unexpected Err/None") {
            send_faulty(&cli_sock, srv_addr, pkt, true);
        }
        for pkt in q_srv.poll_transmit(now_ms).expect("unexpected Err/None") {
            send_faulty(&srv_sock, cli_addr, pkt, false);
        }
        if let Some((held, hdst, held_cli)) = reorder_buf.take() {
            let hsock = if held_cli { &cli_sock } else { &srv_sock };
            let _ = hsock.send_to(&held, hdst);
        }

        // Drain server socket.
        while let Ok((n, _)) = srv_sock.recv_from(&mut rx) {
            for ev in q_srv.on_datagram(&rx[..n], now_ms).expect("unexpected Err/None") {
                if let QuicEvent::StreamData { stream_id, data, fin } = ev {
                    *recv_by_stream_srv.entry(stream_id).or_default() += data.len();
                    for h3ev in h_srv.on_stream_data(stream_id, &data, fin).expect("unexpected Err/None") {
                        match h3ev {
                            H3Event::Headers { headers, .. } => srv_got_headers = headers,
                            H3Event::Data { data, end_stream, .. } => {
                                srv_got_body.extend_from_slice(&data);
                                if end_stream {
                                    srv_got_fin = true;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        if srv_got_fin && !srv_responded {
            h_srv.send_headers(req_sid, &resp_info, false).expect("unexpected Err/None");
            h_srv.send_headers(req_sid, &resp_headers, false).expect("unexpected Err/None");
            h_srv.send_data(req_sid, &srv_got_body, true).expect("unexpected Err/None");
            h_srv.send_goaway(req_sid + 4).expect("unexpected Err/None");
            srv_responded = true;
        }

        // Drain client socket.
        while let Ok((n, _)) = cli_sock.recv_from(&mut rx) {
            for ev in q_cli.on_datagram(&rx[..n], now_ms).expect("unexpected Err/None") {
                if let QuicEvent::StreamData { stream_id, data, fin } = ev {
                    for h3ev in h_cli.on_stream_data(stream_id, &data, fin).expect("unexpected Err/None") {
                        match h3ev {
                            H3Event::Headers { headers, .. } => {
                                if headers.iter().any(|(k, v)| k == ":status" && v == "103") {
                                    cli_got_info = true;
                                } else {
                                    cli_got_resp_headers = headers;
                                }
                            }
                            H3Event::Data { data, end_stream, .. } => {
                                cli_got_body.extend_from_slice(&data);
                                if end_stream {
                                    cli_got_fin = true;
                                }
                            }
                            H3Event::Goaway(id) => cli_got_goaway = Some(id),
                            H3Event::Settings(_) => {}
                        }
                    }
                }
            }
        }

        if cli_got_fin && cli_got_goaway.is_some() {
            break;
        }
        now_ms += 15;
        std::thread::sleep(Duration::from_millis(1));
    }

    assert_eq!(srv_got_headers, req_headers);
    assert_eq!(srv_got_body, req_body);
    assert!(srv_got_fin);
    assert!(cli_got_info, "expected 103 Early Hints before 200");
    assert_eq!(cli_got_resp_headers, resp_headers);
    assert_eq!(cli_got_body, req_body);
    assert!(cli_got_fin);
    assert_eq!(cli_got_goaway, Some(req_sid + 4));
    assert!(dropped_packets > 0 && reordered_packets > 0 && duped_packets > 0);
    assert!(q_cli.frames_retransmitted + q_srv.frames_retransmitted > 0);
}

#[test]
fn s05_round2_reset_final_size_blocked_streams_fc_deferral_and_qpack_stream_split() {
    use slime_net::qpack::{QpackDecoder, QpackEncoder};
    use slime_net::quic::{encode_packet, QuicError, QuicFrame, QuicHeader};

    // 1. RESET_STREAM must reject final_size < received data (contiguous & OOO) and > flow-control limit.
    let mut cfg = QuicConfig::new(vec![1, 2, 3, 4], vec![5, 6, 7, 8]);
    cfg.initial_max_stream_data = 16;
    cfg.initial_max_data = 32;
    let mut srv = QuicConnection::new(true, cfg);
    let send_pkt = |conn: &mut QuicConnection, pn: u64, frames: Vec<QuicFrame>| {
        let mut payload = Vec::new();
        for f in frames {
            f.encode(&mut payload).expect("encode frame");
        }
        let pkt = encode_packet(
            &QuicHeader::Short {
                spin: false,
                key_phase: false,
                dcid: vec![1, 2, 3, 4],
                pn: pn as u32,
                pn_len: 1,
            },
            &payload,
        )
        .expect("encode packet");
        conn.on_datagram(&pkt, pn)
    };
    send_pkt(
        &mut srv,
        0,
        vec![QuicFrame::Stream {
            stream_id: 0,
            offset: 0,
            fin: false,
            data: b"abcdef".to_vec(),
        }],
    )
    .expect("initial stream bytes accepted");
    assert!(matches!(
        send_pkt(
            &mut srv,
            1,
            vec![QuicFrame::ResetStream {
                stream_id: 0,
                error_code: 1,
                final_size: 3,
            }],
        ),
        Err(QuicError::FinalSizeError(_))
    ));
    // OOO chunk at offset=8..12 must also constrain RESET_STREAM final_size >= 12.
    send_pkt(
        &mut srv,
        2,
        vec![QuicFrame::Stream {
            stream_id: 0,
            offset: 8,
            fin: false,
            data: b"wxyz".to_vec(),
        }],
    )
    .expect("ooo stream bytes accepted");
    assert!(matches!(
        send_pkt(
            &mut srv,
            3,
            vec![QuicFrame::ResetStream {
                stream_id: 0,
                error_code: 1,
                final_size: 10,
            }],
        ),
        Err(QuicError::FinalSizeError(_))
    ));
    // Exceeding initial_max_stream_data=16 must fail with FlowControlError.
    assert!(matches!(
        send_pkt(
            &mut srv,
            4,
            vec![QuicFrame::ResetStream {
                stream_id: 0,
                error_code: 1,
                final_size: 20,
            }],
        ),
        Err(QuicError::FlowControlError(_))
    ));
    // Valid final_size == 12 succeeds.
    assert!(send_pkt(
        &mut srv,
        5,
        vec![QuicFrame::ResetStream {
            stream_id: 0,
            error_code: 1,
            final_size: 12,
        }],
    )
    .is_ok());

    // 2. Receive window must NOT grow until MAX_STREAM_DATA is actually emitted in poll_transmit.
    let mut fc_cfg = QuicConfig::new(vec![1, 2, 3, 4], vec![5, 6, 7, 8]);
    fc_cfg.initial_max_stream_data = 16;
    fc_cfg.initial_max_data = 64;
    let mut fc_srv = QuicConnection::new(true, fc_cfg);
    send_pkt(
        &mut fc_srv,
        0,
        vec![QuicFrame::Stream {
            stream_id: 0,
            offset: 0,
            fin: false,
            data: vec![1u8; 10],
        }],
    )
    .expect("first 10 bytes within 16");
    // Sending another 10 bytes before poll_transmit emits MAX_STREAM_DATA must fail.
    assert!(matches!(
        send_pkt(
            &mut fc_srv,
            1,
            vec![QuicFrame::Stream {
                stream_id: 0,
                offset: 10,
                fin: false,
                data: vec![2u8; 10],
            }],
        ),
        Err(QuicError::FlowControlError(_))
    ));
    let _ = fc_srv.poll_transmit(1).expect("emit MAX_STREAM_DATA");
    assert!(send_pkt(
        &mut fc_srv,
        2,
        vec![QuicFrame::Stream {
            stream_id: 0,
            offset: 10,
            fin: false,
            data: vec![2u8; 10],
        }],
    )
    .is_ok());

    // 3. SETTINGS_QPACK_BLOCKED_STREAMS must be enforced (limit=1 rejects 2nd blocked stream).
    let mut h_srv = H3Connection::new(
        true,
        H3Settings {
            qpack_max_table_capacity: 4096,
            qpack_blocked_streams: 1,
            ..H3Settings::default()
        },
    );
    h_srv.start(3, 7, 11).expect("server start");
    let mut enc = QpackEncoder::new(4096);
    let cap_instr = enc.set_capacity(4096).expect("peer cap");
    let sec1 = enc.encode_field_section(&hdrs(&[
        (":method", "GET"),
        (":scheme", "https"),
        (":authority", "a"),
        (":path", "/1"),
        ("x-custom-dyn", "value-one"),
    ]));
    let sec2 = enc.encode_field_section(&hdrs(&[
        (":method", "GET"),
        (":scheme", "https"),
        (":authority", "a"),
        (":path", "/2"),
        // Same custom name reuses dynamic name reference (T=0) cleanly!
        ("x-custom-dyn", "value-two"),
    ]));
    let (enc_stream, block1) = (sec1.encoder_stream, sec1.header_block);
    let (enc_stream2, block2) = (sec2.encoder_stream, sec2.header_block);
    assert!(enc_stream2.len() < "x-custom-dyn".len() + "value-two".len());
    let mut f1 = Vec::new();
    H3Frame::Headers(block1).encode(&mut f1).expect("enc h1");
    let mut f2 = Vec::new();
    H3Frame::Headers(block2).encode(&mut f2).expect("enc h2");
    // Stream 4 becomes blocked (1/1 allowed).
    let ev1 = h_srv.on_stream_data(4, &f1, true).expect("first blocked allowed");
    assert!(ev1.is_empty());
    // Stream 8 exceeds limit=1 -> QpackDecompressionFailed.
    let err = h_srv.on_stream_data(8, &f2, true).expect_err("second blocked rejected");
    assert_eq!(err.code, H3ErrorCode::QpackDecompressionFailed);

    // 4. Split QPACK encoder-stream instructions across two chunks must buffer instead of erroring.
    let mut uni_enc = vec![0x02u8]; // H3_STREAM_QPACK_ENCODER
    uni_enc.extend_from_slice(&cap_instr);
    uni_enc.extend_from_slice(&enc_stream);
    let split = 4usize.min(uni_enc.len());
    assert!(h_srv.on_stream_data(6, &uni_enc[..split], false).is_ok());
    let unblocked = h_srv.on_stream_data(6, &uni_enc[split..], false).expect("remainder unblocks");
    assert!(unblocked.iter().any(|e| matches!(e, H3Event::Headers { stream_id: 4, .. })));

    let mut dec = QpackDecoder::new(4096, 1);
    assert!(dec.apply_encoder_stream(&enc_stream[..1]).is_err());
}
