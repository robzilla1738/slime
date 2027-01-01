//! Blind adversarial review tests for Wave 1E M04 (`SLMCLST2` auth/encryption,
//! replay fencing, downgrade rejection, and live TCP worker behavior).

#![allow(clippy::unwrap_used)]

use slime_cluster::{
    auth::{
        ct_eq32, fence_frame_v2, hmac_sha256, open_frame_v2, open_frame_v2_expected_dir,
        peer_auth_proof, read_frame_v2, read_frame_v2_expected_dir, seal_frame_v2,
        seal_frame_v2_dir, verify_peer_auth_proof, write_frame_v2_dir, SessionKey, DIR_C2W,
        DIR_W2C, MAGIC_V2, WIRE_VERSION_V2,
    },
    text_model::{decode_grad_response, encode_shard_request, init_m03_text_model},
    wire::{Frame, FrameType, LinkAccounting, WireError, HEADER_LEN, MAX_FRAME_BYTES},
};
use std::io::Cursor;
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::time::Duration;

const KEY_HEX_A: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
const KEY_HEX_B: &str = "01112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

fn key_a() -> SessionKey {
    SessionKey::from_hex(KEY_HEX_A).expect("valid key A")
}

fn key_b() -> SessionKey {
    SessionKey::from_hex(KEY_HEX_B).expect("valid key B")
}

#[test]
fn slmclst2_tamper_aad_downgrade_key_and_replay_controls() {
    let ka = key_a();
    let kb = key_b();

    // Key validation rejects empty, short, odd, overlong, and non-hex keys.
    for bad in [
        "",
        "00",
        "001122",
        "00112233445566778899aabbccddeeff00112233445566778899aabbccddeef",
        "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff00",
        "gg112233445566778899aabbccddeeff00112233445566778899aabbccddeeff",
    ] {
        assert!(SessionKey::from_hex(bad).is_err(), "accepted bad key: {bad:?}");
    }

    // Constant-time compare rejects mismatched lengths and single-bit flips.
    let tag = hmac_sha256(&ka.0, b"slime-test");
    assert!(ct_eq32(&tag, &tag));
    assert!(!ct_eq32(&tag[..31], &tag));
    assert!(!ct_eq32(&tag, &[0u8; 33]));
    for idx in [0usize, 15, 31] {
        let mut flipped = tag;
        flipped[idx] ^= 1;
        assert!(!ct_eq32(&tag, &flipped));
    }

    // Mutual peer auth proof rejects wrong peer ID, flipped challenge, flipped proof, short proof.
    let chal = [0x42u8; 16];
    let proof = peer_auth_proof(&ka, "coord->rank-0", &chal);
    assert!(verify_peer_auth_proof(&ka, "coord->rank-0", &chal, &proof).is_ok());
    assert!(verify_peer_auth_proof(&ka, "coord->rank-1", &chal, &proof).is_err());
    assert!(verify_peer_auth_proof(&ka, "rank-0->coord", &chal, &proof).is_err());
    let mut bad_chal = chal;
    bad_chal[7] ^= 0x80;
    assert!(verify_peer_auth_proof(&ka, "coord->rank-0", &bad_chal, &proof).is_err());
    let mut bad_proof = proof;
    bad_proof[31] ^= 0x01;
    assert!(verify_peer_auth_proof(&ka, "coord->rank-0", &chal, &bad_proof).is_err());
    assert!(verify_peer_auth_proof(&ka, "coord->rank-0", &chal, &proof[..16]).is_err());
    assert!(verify_peer_auth_proof(&kb, "coord->rank-0", &chal, &proof).is_err());

    // Zero-length payload round-trips cleanly.
    let empty = Frame {
        frame_type: FrameType::Shutdown,
        epoch: 3,
        rank: 0,
        seq: 9,
        payload: Vec::new(),
    };
    let empty_raw = seal_frame_v2(&empty, &ka).expect("seal empty");
    assert_eq!(open_frame_v2(&empty_raw, &ka).expect("open empty"), empty);
    assert_eq!(open_frame_v2(&empty_raw, &kb), Err(WireError::ChecksumMismatch));

    // Multi-block payload (spans >3 32-byte SHA-256 CTR blocks).
    let payload: Vec<u8> = (0u8..105).collect();
    let frame = Frame {
        frame_type: FrameType::AssignShard,
        epoch: 7,
        rank: 2,
        seq: 42,
        payload: payload.clone(),
    };
    let raw = seal_frame_v2(&frame, &ka).expect("seal multi-block");
    assert_eq!(&raw[0..8], MAGIC_V2);
    assert_eq!(raw[8], WIRE_VERSION_V2);
    assert_ne!(&raw[HEADER_LEN..HEADER_LEN + payload.len()], payload.as_slice());
    assert_eq!(open_frame_v2(&raw, &ka).expect("open multi-block"), frame);
    let mut cur = Cursor::new(raw.clone());
    assert_eq!(read_frame_v2(&mut cur, &ka).expect("read multi-block").0, frame);

    // Every 1-bit flip across header (AAD), ciphertext, and HMAC tag MUST fail closed.
    for i in 0..raw.len() {
        let mut mutated = raw.clone();
        mutated[i] ^= 0x01;
        assert!(
            open_frame_v2(&mutated, &ka).is_err(),
            "accepted 1-bit flip at offset {i}"
        );
    }

    // Truncated and trailing-byte frames fail closed.
    assert!(open_frame_v2(&raw[..raw.len() - 1], &ka).is_err());
    let mut extra = raw.clone();
    extra.push(0x00);
    assert!(open_frame_v2(&extra, &ka).is_err());

    // Plaintext SLMCLST1 downgrade MUST fail closed on both open_frame_v2 and read_frame_v2.
    let v1_bytes = frame.encode().expect("encode v1");
    assert_eq!(open_frame_v2(&v1_bytes, &ka), Err(WireError::BadMagic));
    let mut v1_cur = Cursor::new(v1_bytes);
    assert_eq!(read_frame_v2(&mut v1_cur, &ka), Err(WireError::BadMagic));

    // Oversized length field fails closed before allocation.
    let mut huge_hdr = [0u8; HEADER_LEN];
    huge_hdr[0..8].copy_from_slice(MAGIC_V2);
    huge_hdr[8] = WIRE_VERSION_V2;
    huge_hdr[9] = FrameType::AssignShard as u8;
    huge_hdr[32..36].copy_from_slice(&((MAX_FRAME_BYTES as u32) + 1).to_le_bytes());
    assert_eq!(
        read_frame_v2(&mut Cursor::new(huge_hdr), &ka),
        Err(WireError::FrameTooLarge(MAX_FRAME_BYTES + 1))
    );

    // Unit-level fencing rejects duplicate replay, stale epoch, and OOB rank.
    let mut acc = LinkAccounting::default();
    assert!(fence_frame_v2(&mut acc, &frame, 7, 4).is_ok());
    assert_eq!(
        fence_frame_v2(&mut acc, &frame, 7, 4),
        Err(WireError::DuplicateSequence {
            epoch: 7,
            rank: 2,
            seq: 42
        })
    );
    let stale = Frame {
        epoch: 6,
        seq: 43,
        ..frame.clone()
    };
    assert_eq!(
        fence_frame_v2(&mut acc, &stale, 7, 4),
        Err(WireError::StaleEpoch { got: 6, min: 7 })
    );
    let oob = Frame {
        rank: 4,
        seq: 44,
        ..frame.clone()
    };
    assert_eq!(
        fence_frame_v2(&mut acc, &oob, 7, 4),
        Err(WireError::RankOutOfBounds { rank: 4, world: 4 })
    );
}

#[test]
fn slmclst2_bidirectional_same_epoch_rank_seq_must_not_reuse_keystream() {
    // Mirrors text_model.rs:360-409 and slime-cluster-worker.rs:37-73 where both
    // coordinator->worker and worker->coordinator seal frames using the exact same
    // `(epoch, rank, seq)` tuple (handshake seq=0, step seq=step+1).
    let key = key_a();
    let pt_c2w = vec![0xAAu8; 48];
    let pt_w2c = vec![0x55u8; 48];
    let c2w = Frame {
        frame_type: FrameType::Ack,
        epoch: 1,
        rank: 0,
        seq: 0,
        payload: pt_c2w.clone(),
    };
    let w2c = Frame {
        frame_type: FrameType::Ack,
        epoch: 1,
        rank: 0,
        seq: 0,
        payload: pt_w2c.clone(),
    };
    let raw_c2w = seal_frame_v2_dir(&c2w, &key, DIR_C2W).expect("seal c2w");
    let raw_w2c = seal_frame_v2_dir(&w2c, &key, DIR_W2C).expect("seal w2c");
    assert_eq!(
        open_frame_v2_expected_dir(&raw_c2w, &key, Some(DIR_W2C)),
        Err(WireError::ChecksumMismatch),
        "direction reflection attack must fail closed"
    );
    let ct_c2w = &raw_c2w[HEADER_LEN..HEADER_LEN + 48];
    let ct_w2c = &raw_w2c[HEADER_LEN..HEADER_LEN + 48];
    let ct_xor: Vec<u8> = ct_c2w.iter().zip(ct_w2c).map(|(a, b)| a ^ b).collect();
    let pt_xor: Vec<u8> = pt_c2w.iter().zip(&pt_w2c).map(|(a, b)| a ^ b).collect();
    assert_ne!(
        ct_xor, pt_xor,
        "two-time pad: SLMCLST2 reused the exact same CTR keystream for both directions at (epoch=1, rank=0, seq=0)"
    );
}

#[test]
fn slmclst2_live_worker_rejects_downgrade_and_replayed_assign_shard() {
    let worker_bin = env!("CARGO_BIN_EXE_slime-cluster-worker");
    let key = key_a();

    // 1. Plaintext SLMCLST1 downgrade sent to an authenticated worker MUST be rejected.
    let listener1 = TcpListener::bind("127.0.0.1:0").expect("bind downgrade listener");
    let addr1 = listener1.local_addr().expect("addr1");
    let mut child1 = Command::new(worker_bin)
        .args([
            "--connect",
            &addr1.to_string(),
            "--rank",
            "0",
            "--auth-key-hex",
            KEY_HEX_A,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn downgrade worker");
    let (mut s1, _) = listener1.accept().expect("accept downgrade");
    s1.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
    let params = init_m03_text_model(1337).flat;
    let fake_v1 = Frame {
        frame_type: FrameType::AssignShard,
        epoch: 1,
        rank: 0,
        seq: 1,
        payload: encode_shard_request(0, 0, 2, 1, &params),
    };
    let v1_bytes = fake_v1.encode().expect("encode v1");
    use std::io::Write;
    let _ = s1.write_all(&v1_bytes);
    let _ = s1.flush();
    let status1 = child1.wait().expect("wait downgrade worker");
    assert!(!status1.success(), "worker accepted plaintext SLMCLST1 downgrade");

    // 2. Live authenticated worker MUST reject replayed AssignShard (same epoch, rank, seq)
    // and out-of-rank/stale-epoch frames after mutual auth handshake.
    let listener2 = TcpListener::bind("127.0.0.1:0").expect("bind replay listener");
    let addr2 = listener2.local_addr().expect("addr2");
    let mut child2 = Command::new(worker_bin)
        .args([
            "--connect",
            &addr2.to_string(),
            "--rank",
            "0",
            "--auth-key-hex",
            KEY_HEX_A,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn replay worker");
    let (mut s2, _) = listener2.accept().expect("accept replay");
    s2.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");

    // Complete legitimate mutual auth handshake at epoch=1, rank=0, seq=0.
    let challenge = [0x11u8; 16];
    let cproof = peer_auth_proof(&key, "coord->rank-0", &challenge);
    let mut hs_payload = Vec::with_capacity(48);
    hs_payload.extend_from_slice(&challenge);
    hs_payload.extend_from_slice(&cproof);
    let hs = Frame {
        frame_type: FrameType::Ack,
        epoch: 1,
        rank: 0,
        seq: 0,
        payload: hs_payload,
    };
    write_frame_v2_dir(&mut s2, &hs, &key, DIR_C2W).expect("write hs");
    let (ack, _) = read_frame_v2_expected_dir(&mut s2, &key, Some(DIR_W2C)).expect("read hs ack");
    assert!(verify_peer_auth_proof(&key, "rank-0->coord", &challenge, &ack.payload).is_ok());
    let skey = key.derive_session(&challenge);

    // First AssignShard (epoch=1, rank=0, seq=1) succeeds.
    let shard = Frame {
        frame_type: FrameType::AssignShard,
        epoch: 1,
        rank: 0,
        seq: 1,
        payload: encode_shard_request(0, 0, 2, 1, &params),
    };
    let shard_raw = seal_frame_v2_dir(&shard, &skey, DIR_C2W).expect("seal shard");
    s2.write_all(&shard_raw).expect("send shard 1");
    s2.flush().expect("flush shard 1");
    let (resp1, _) = read_frame_v2_expected_dir(&mut s2, &skey, Some(DIR_W2C)).expect("read resp 1");
    assert_eq!(resp1.frame_type, FrameType::GradFixedI128);
    assert!(decode_grad_response(&resp1.payload).is_ok());

    // Replay the EXACT raw AssignShard frame (epoch=1, rank=0, seq=1): worker MUST reject it!
    let replay_accepted = s2.write_all(&shard_raw).is_ok()
        && s2.flush().is_ok()
        && read_frame_v2_expected_dir(&mut s2, &skey, Some(DIR_W2C)).is_ok();
    let _ = child2.kill();
    let _ = child2.wait();
    assert!(
        !replay_accepted,
        "worker accepted replayed SLMCLST2 AssignShard frame with duplicate (epoch=1, rank=0, seq=1)"
    );
}
