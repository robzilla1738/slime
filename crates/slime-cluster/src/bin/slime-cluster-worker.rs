//! Standalone OS worker process spawned by `slime-cluster` coordinator or run
//! standalone on a remote machine via `--listen <bind_addr> --rank <r>`.
//! Supports authenticated/encrypted `SLMCLST2` framing via `--auth-key-hex`.

#![forbid(unsafe_code)]

use slime_cluster::{
    auth::{
        fence_frame_v2, peer_auth_proof, read_frame_v2_expected_dir, verify_peer_auth_proof,
        write_frame_v2_dir, SessionKey, DIR_C2W, DIR_W2C,
    },
    batch_micro_gradients_i128,
    text_model::{decode_shard_request, encode_grad_response},
    wire::{read_frame, write_frame, Frame, FrameType, LinkAccounting},
};
use std::net::{TcpListener, TcpStream};

fn serve_stream(mut stream: TcpStream, rank: u32, auth: Option<SessionKey>) {
    stream.set_nodelay(true).expect("nodelay");
    let mut accounting = LinkAccounting::default();
    let mut min_epoch = 1u64;
    let session_key: Option<SessionKey> = if let Some(ref master_key) = auth {
        let (hs, _) = match read_frame_v2_expected_dir(&mut stream, master_key, Some(DIR_C2W)) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("auth handshake rejected: {e}");
                std::process::exit(4);
            }
        };
        if hs.frame_type != FrameType::Ack
            || hs.payload.len() != 48
            || hs.rank != rank
            || hs.epoch < min_epoch
        {
            eprintln!("auth handshake invalid header or payload");
            std::process::exit(4);
        }
        if let Err(e) = fence_frame_v2(&mut accounting, &hs, min_epoch, rank + 1) {
            eprintln!("auth handshake fence rejected: {e}");
            std::process::exit(4);
        }
        min_epoch = hs.epoch;
        let challenge: [u8; 16] = hs.payload[0..16]
            .try_into()
            .expect("handshake challenge length verified");
        let proof = &hs.payload[16..48];
        if verify_peer_auth_proof(master_key, &format!("coord->rank-{rank}"), &challenge, proof).is_err() {
            eprintln!("auth handshake coordinator identity mismatch");
            std::process::exit(4);
        }
        let wproof = peer_auth_proof(master_key, &format!("rank-{rank}->coord"), &challenge);
        let ack = Frame {
            frame_type: FrameType::Ack,
            epoch: hs.epoch,
            rank,
            seq: hs.seq,
            payload: wproof.to_vec(),
        };
        if write_frame_v2_dir(&mut stream, &ack, master_key, DIR_W2C).is_err() {
            return;
        }
        Some(master_key.derive_session(&challenge))
    } else {
        None
    };

    loop {
        let (frame, _) = match session_key {
            Some(ref key) => match read_frame_v2_expected_dir(&mut stream, key, Some(DIR_C2W)) {
                Ok(v) => v,
                Err(_) => return,
            },
            None => match read_frame(&mut stream) {
                Ok(v) => v,
                Err(_) => return,
            },
        };
        if session_key.is_some() {
            if frame.rank != rank || frame.epoch < min_epoch {
                eprintln!("worker rejected unauthorized rank/epoch frame");
                std::process::exit(4);
            }
            if fence_frame_v2(&mut accounting, &frame, min_epoch, rank + 1).is_err() {
                eprintln!("worker rejected replayed or stale frame");
                std::process::exit(4);
            }
        }
        match frame.frame_type {
            FrameType::Shutdown => return,
            FrameType::AssignShard => {
                let (_step, s0, s1, extra, params) =
                    decode_shard_request(&frame.payload).expect("decode shard request");
                let (loss_sum, grad_i128) =
                    batch_micro_gradients_i128(&params, s0, s1, extra).expect("grad compute");
                let resp = Frame {
                    frame_type: FrameType::GradFixedI128,
                    epoch: frame.epoch,
                    rank,
                    seq: frame.seq,
                    payload: encode_grad_response(loss_sum, &grad_i128),
                };
                let wr = match session_key {
                    Some(ref key) => write_frame_v2_dir(&mut stream, &resp, key, DIR_W2C),
                    None => write_frame(&mut stream, &resp),
                };
                if wr.is_err() {
                    return;
                }
            }
            _ => {
                eprintln!("unexpected frame type: {:?}", frame.frame_type);
                std::process::exit(3);
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 3 && !args[1].starts_with("--") {
        let rank: u32 = args[2].parse().expect("rank u32");
        let stream = TcpStream::connect(&args[1]).expect("connect coordinator");
        serve_stream(stream, rank, None);
        return;
    }

    let mut connect: Option<String> = None;
    let mut listen: Option<String> = None;
    let mut rank: Option<u32> = None;
    let mut auth_key: Option<SessionKey> = None;
    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--connect" => {
                connect = Some(args.get(i + 1).expect("--connect addr").clone());
                i += 2;
            }
            "--listen" => {
                listen = Some(args.get(i + 1).expect("--listen bind_addr").clone());
                i += 2;
            }
            "--rank" => {
                rank = Some(args.get(i + 1).expect("--rank u32").parse().expect("rank u32"));
                i += 2;
            }
            "--auth-key-hex" => {
                let hex = args.get(i + 1).expect("--auth-key-hex 64hex");
                auth_key = Some(SessionKey::from_hex(hex).expect("valid auth key"));
                i += 2;
            }
            other => {
                eprintln!("unknown flag: {other}");
                std::process::exit(2);
            }
        }
    }
    let rank = rank.expect("--rank required");
    match (connect, listen) {
        (Some(addr), None) => {
            let stream = TcpStream::connect(addr).expect("connect coordinator");
            serve_stream(stream, rank, auth_key);
        }
        (None, Some(bind_addr)) => {
            let listener = TcpListener::bind(&bind_addr).expect("bind worker listen addr");
            let (stream, _) = listener.accept().expect("accept coordinator");
            serve_stream(stream, rank, auth_key);
        }
        _ => {
            eprintln!("usage: slime-cluster-worker (--connect ADDR | --listen BIND) --rank R [--auth-key-hex HEX]");
            std::process::exit(2);
        }
    }
}
