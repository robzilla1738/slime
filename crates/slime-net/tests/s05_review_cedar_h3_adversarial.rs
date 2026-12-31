//! Blind adversarial review tests for PR #528 (S05 QPACK, QUIC v1, HTTP/3).
//! Written before reading `crates/slime-net/tests/s05_http3_quic.rs`.

use slime_net::http3::{H3Connection, H3ErrorCode, H3Frame, H3Settings, H3_STREAM_CONTROL};
use slime_net::qpack::{
    encode_insert_count_increment, QpackDecoder, QpackEncoder, QpackError, QPACK_STATIC_TABLE,
};
use slime_net::quic::{
    decode_packet, decode_packet_number, encode_packet, encode_varint, QuicConfig, QuicConnection,
    QuicError, QuicFrame, QuicHeader, MAX_CID_LEN, MAX_VARINT, QUIC_VERSION_1,
};

fn h3_ctrl_settings(s: H3Settings) -> Vec<u8> {
    let mut out = Vec::new();
    encode_varint(&mut out, H3_STREAM_CONTROL).expect("varint");
    H3Frame::Settings(s).encode(&mut out).expect("settings");
    out
}

#[test]
fn qpack_adversarial_truncation_indices_capacity_wrap_and_decoder_stream() {
    assert_eq!(QPACK_STATIC_TABLE.len(), 99);

    // Truncated field section / prefix / string / Huffman.
    let mut dec = QpackDecoder::new(256, 2);
    assert_eq!(dec.decode_field_section(&[]), Err(QpackError::Truncated));
    assert_eq!(dec.decode_field_section(&[0x00]), Err(QpackError::Truncated));
    // Static index 99 (out of range: valid 0..=98).
    let mut bad_static = vec![0x00, 0x00];
    bad_static.extend_from_slice(&[0xff, 36]); // 63 + 36 = 99
    assert!(matches!(
        dec.decode_field_section(&bad_static),
        Err(QpackError::InvalidIndex(99))
    ));
    // Truncated Huffman string literal.
    assert!(dec.decode_field_section(&[0x00, 0x00, 0x28, b'a']).is_err());

    // Encoder-stream capacity overflow rejected.
    let mut cap_over = Vec::new();
    // Set Dynamic Table Capacity = 512 (> 256 limit).
    cap_over.push(0x3f);
    cap_over.extend_from_slice(&[0xe1, 0x03]); // 31 + 481 = 512
    assert!(matches!(
        dec.apply_encoder_stream(&cap_over),
        Err(QpackError::CapacityExceeded { requested: 512, limit: 256 })
    ));

    // Duplicate on empty table rejected.
    assert!(matches!(
        dec.apply_encoder_stream(&[0x00]),
        Err(QpackError::InvalidIndex(0))
    ));

    // Dynamic table eviction + wraparound beyond 2 * max_entries (max_cap=64 -> max_entries=2, full_range=4).
    let mut enc = QpackEncoder::new(64);
    let cap_inst = enc.set_capacity(64).expect("set cap");
    let mut dec_small = QpackDecoder::new(64, 4);
    assert_eq!(dec_small.apply_encoder_stream(&cap_inst).expect("cap"), 0);
    for i in 0..8 {
        let hdrs = vec![(format!("x-{i}"), format!("v{i}"))];
        let sec = enc.encode_field_section(&hdrs);
        let ins = dec_small
            .apply_encoder_stream(&sec.encoder_stream)
            .expect("apply enc");
        let (got, _) = dec_small
            .decode_field_section(&sec.header_block)
            .expect("decode wrapped");
        assert_eq!(got, hdrs);
        if ins > 0 {
            let inc = encode_insert_count_increment(ins).expect("inc");
            enc.apply_decoder_stream(&inc).expect("ack inc");
        }
    }
    // Zero and over-increment on decoder stream rejected.
    assert!(encode_insert_count_increment(0).is_err());
    assert!(matches!(
        enc.apply_decoder_stream(&[0x00]),
        Err(QpackError::DecoderStreamError(_))
    ));
    assert!(matches!(
        enc.apply_decoder_stream(&[0x3e]),
        Err(QpackError::DecoderStreamError(_))
    ));

    // Dynamic reference with zero required insert count rejected.
    let bad_dyn = [0x00, 0x00, 0x80];
    assert!(matches!(
        dec_small.decode_field_section(&bad_dyn),
        Err(QpackError::InvalidIndex(_)) | Err(QpackError::DecompressionFailed(_))
    ));
}

#[test]
fn quic_adversarial_cids_headers_pn_wrap_flow_control_and_fuzz_no_panic() {
    // CID > 20 bytes rejected on both encode and decode.
    let too_long_cid = vec![0xaa; MAX_CID_LEN + 1];
    let bad_hdr = QuicHeader::Short {
        key_phase: false,
        spin: false,
        dcid: too_long_cid.clone(),
        pn: 1,
        pn_len: 1,
    };
    assert!(matches!(
        encode_packet(&bad_hdr, b"x"),
        Err(QuicError::InvalidCidLen(21))
    ));
    let mut raw_long = vec![0xc0];
    raw_long.extend_from_slice(&QUIC_VERSION_1.to_be_bytes());
    raw_long.push(21);
    raw_long.extend_from_slice(&too_long_cid);
    assert!(matches!(
        decode_packet(&raw_long, 8),
        Err(QuicError::InvalidCidLen(21))
    ));

    // Missing fixed bit rejected; truncated Long/Short rejected.
    assert!(matches!(
        decode_packet(&[0x00, 0x01, 0x02], 4),
        Err(QuicError::InvalidPacket(_))
    ));
    assert!(matches!(decode_packet(&[0xc0, 0, 0], 4), Err(QuicError::Truncated)));
    assert!(matches!(decode_packet(&[0x40, 1, 2], 4), Err(QuicError::Truncated)));

    // Varint overflow rejected.
    assert!(matches!(
        encode_varint(&mut Vec::new(), MAX_VARINT + 1),
        Err(QuicError::VarintOverflow)
    ));

    // Packet number reconstruction across 8-bit wraparound (RFC 9000 App A.3).
    assert_eq!(decode_packet_number(Some(0x00fe), 0x01, 8), 0x0101);
    assert_eq!(decode_packet_number(Some(0x1000), 0xff, 8), 0x0fff);
    assert_eq!(decode_packet_number(Some(0xa82f_30ea), 0x9b32, 16), 0xa82f_9b32);

    // Flow-control & FINAL_SIZE_ERROR checks.
    let mut cfg = QuicConfig::new(vec![1, 2, 3, 4], vec![5, 6, 7, 8]);
    cfg.initial_max_stream_data = 16;
    cfg.initial_max_data = 32;
    let mut srv = QuicConnection::new(true, cfg);

    let send_frames = |pn: u32, frames: Vec<QuicFrame>| -> Vec<u8> {
        let mut payload = Vec::new();
        for f in frames {
            f.encode(&mut payload).expect("encode frame");
        }
        let hdr = QuicHeader::Short {
            key_phase: false,
            spin: false,
            dcid: vec![1, 2, 3, 4],
            pn,
            pn_len: 1,
        };
        encode_packet(&hdr, &payload).expect("encode pkt")
    };

    // Initial 6 bytes on stream 0 (offset 0..6, below half-window 8 so no MAX_STREAM_DATA update yet).
    srv.on_datagram(
        &send_frames(
            0,
            vec![QuicFrame::Stream {
                stream_id: 0,
                offset: 0,
                fin: false,
                data: vec![b'a'; 6],
            }],
        ),
        10,
    )
    .expect("initial 6B");

    // Stream receive window exceeded (offset 6 + 11 = 17 > 16).
    let over_win = srv.on_datagram(
        &send_frames(
            1,
            vec![QuicFrame::Stream {
                stream_id: 0,
                offset: 6,
                fin: false,
                data: vec![b'b'; 11],
            }],
        ),
        11,
    );
    assert!(matches!(over_win, Err(QuicError::FlowControlError(_))), "{over_win:?}");

    // RESET_STREAM with final_size (3) smaller than already-received bytes (6) MUST fail FINAL_SIZE_ERROR.
    let bad_reset = srv.on_datagram(
        &send_frames(
            2,
            vec![QuicFrame::ResetStream {
                stream_id: 0,
                error_code: 1,
                final_size: 3,
            }],
        ),
        12,
    );
    assert!(
        matches!(bad_reset, Err(QuicError::FinalSizeError(_))),
        "RESET_STREAM final_size=3 < received=6 must fail with FinalSizeError, got {bad_reset:?}"
    );

    // Deterministic fuzz across malformed packets/frames must never panic.
    let mut seed = 0xfeed_cafe_1234_5678u64;
    for _ in 0..500 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let len = (seed as usize) % 96;
        let mut buf = Vec::with_capacity(len);
        for _ in 0..len {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            buf.push((seed >> 32) as u8);
        }
        let _ = decode_packet(&buf, len % 21);
        let _ = QuicFrame::decode_all(&buf);
    }
}

#[test]
fn http3_adversarial_reserved_frames_settings_goaway_duplicate_and_blocked_limit() {
    // Reserved HTTP/2 frame types (0x02, 0x06, 0x08, 0x09) MUST be rejected.
    for h2_ty in [0x02u8, 0x06, 0x08, 0x09] {
        let raw = [h2_ty, 0x00];
        let res = H3Frame::decode_one(&raw);
        assert!(
            matches!(res, Err(ref e) if e.code == H3ErrorCode::FrameUnexpected),
            "H2 frame type 0x{h2_ty:02x} must fail FrameUnexpected, got {res:?}"
        );
    }

    // Reserved HTTP/2 settings IDs (0x02..=0x05) MUST be rejected.
    for h2_setting in [0x02u8, 0x03, 0x04, 0x05] {
        let raw = [0x04, 0x02, h2_setting, 0x00];
        let res = H3Frame::decode_one(&raw);
        assert!(
            matches!(res, Err(ref e) if e.code == H3ErrorCode::SettingsError),
            "H2 setting 0x{h2_setting:02x} must fail SettingsError, got {res:?}"
        );
    }

    let settings = H3Settings {
        qpack_blocked_streams: 1,
        max_field_section_size: 128,
        ..H3Settings::default()
    };
    let mut srv = H3Connection::new(true, settings);
    srv.start(3, 7, 11).expect("start");

    // First control frame: valid SETTINGS.
    let mut ctrl = h3_ctrl_settings(settings);
    srv.on_stream_data(2, &ctrl, false).expect("settings ok");

    // Duplicate SETTINGS MUST be rejected.
    let mut dup_settings = Vec::new();
    H3Frame::Settings(settings).encode(&mut dup_settings).expect("enc");
    let dup_res = srv.on_stream_data(2, &dup_settings, false);
    assert!(
        matches!(dup_res, Err(ref e) if e.code == H3ErrorCode::FrameUnexpected),
        "duplicate SETTINGS must fail FrameUnexpected, got {dup_res:?}"
    );

    // Decreasing GOAWAY allowed; increasing GOAWAY MUST be rejected.
    let mut go10 = Vec::new();
    H3Frame::Goaway(10).encode(&mut go10).expect("go10");
    srv.on_stream_data(2, &go10, false).expect("go10 ok");
    let mut go12 = Vec::new();
    H3Frame::Goaway(12).encode(&mut go12).expect("go12");
    let inc_res = srv.on_stream_data(2, &go12, false);
    assert!(
        matches!(inc_res, Err(ref e) if e.code == H3ErrorCode::IdError),
        "increasing GOAWAY must fail IdError, got {inc_res:?}"
    );

    // Field section exceeding SETTINGS_MAX_FIELD_SECTION_SIZE MUST be rejected.
    let mut enc = QpackEncoder::new(0);
    let big_hdrs = vec![
        (":method".into(), "GET".into()),
        (":scheme".into(), "https".into()),
        (":authority".into(), "example.com".into()),
        (":path".into(), format!("/{}", "a".repeat(200))),
    ];
    let sec = enc.encode_field_section(&big_hdrs);
    let mut hframe = Vec::new();
    H3Frame::Headers(sec.header_block).encode(&mut hframe).expect("hdr");
    let big_res = srv.on_stream_data(0, &hframe, true);
    assert!(
        matches!(big_res, Err(ref e) if e.code == H3ErrorCode::MessageError),
        "oversized field section must fail, got {big_res:?}"
    );

    // Exceeding SETTINGS_QPACK_BLOCKED_STREAMS (1) MUST be rejected.
    let mut blk_enc = QpackEncoder::new(settings.qpack_max_table_capacity);
    let _ = blk_enc.set_capacity(settings.qpack_max_table_capacity).expect("cap");
    let dyn_hdrs = vec![
        (":method".into(), "GET".into()),
        (":scheme".into(), "https".into()),
        (":authority".into(), "example.com".into()),
        (":path".into(), "/blocked".into()),
        ("x-custom-blk".into(), "value".into()),
    ];
    let blk_sec = blk_enc.encode_field_section(&dyn_hdrs);
    let mut blk_frame = Vec::new();
    H3Frame::Headers(blk_sec.header_block).encode(&mut blk_frame).expect("blk");

    // Stream 4 becomes the 1st blocked stream (within limit=1).
    let mut srv2 = H3Connection::new(true, settings);
    srv2.start(3, 7, 11).expect("start2");
    ctrl.clear();
    ctrl.extend_from_slice(&h3_ctrl_settings(settings));
    srv2.on_stream_data(2, &ctrl, false).expect("settings2");
    srv2.on_stream_data(4, &blk_frame, true).expect("1st blocked ok");
    // Stream 8 becomes the 2nd blocked stream (> limit=1) -> MUST fail.
    let blk2 = srv2.on_stream_data(8, &blk_frame, true);
    assert!(
        blk2.is_err(),
        "2nd blocked stream with SETTINGS_QPACK_BLOCKED_STREAMS=1 must fail, got {blk2:?}"
    );
}
