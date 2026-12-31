//! Standalone OS worker process spawned by `slime-cluster` coordinator.
//! Connects over TCP loopback, processes assigned shards using exact `i128`
//! gradient accumulation, and replies with authenticated `SLMCLST1` frames.

#![forbid(unsafe_code)]

use slime_cluster::{
    batch_micro_gradients_i128,
    text_model::{decode_shard_request, encode_grad_response},
    wire::{read_frame, write_frame, Frame, FrameType},
};
use std::net::TcpStream;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("usage: slime-cluster-worker <coord_addr> <rank>");
        std::process::exit(2);
    }
    let addr = &args[1];
    let rank: u32 = args[2].parse().expect("rank u32");
    let mut stream = TcpStream::connect(addr).expect("connect coordinator");
    stream.set_nodelay(true).expect("nodelay");

    loop {
        let (frame, _) = match read_frame(&mut stream) {
            Ok(v) => v,
            Err(_) => return, // coordinator closed or killed us
        };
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
                if write_frame(&mut stream, &resp).is_err() {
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
