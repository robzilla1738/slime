#![allow(missing_docs, clippy::unwrap_used)]

use slime_cluster::{
    all_gather_f64, all_reduce_exact_sum_i128, all_reduce_rank_ordered_f64, broadcast_f64,
    f64_to_fixed, reduce_scatter_f64, run_cluster_training_with_faults, sha256_bytes, sha256_hex,
    CheckpointSnapshot, ClusterGraph, ClusterNode, DeviceKind, EffectId, EffectLedger,
    EffectOutcome, Frame, FrameType, LinkAccounting, NodeId, StageId, StageOp, StageSpec,
    TensorEdge, TrainClusterConfig, WireError,
};
use std::path::PathBuf;

fn worker_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime-cluster-worker"))
}

fn temp_snap_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_m04_{}_{}", std::process::id(), tag));
    let _ = std::fs::create_dir_all(&dir);
    dir.join("ckpt.slmsnp")
}

#[test]
fn fips_sha256_and_naive_float_partition_drift_control() {
    assert_eq!(
        sha256_hex(&sha256_bytes(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    // Failing-first control showing naive FP64 partition ordering changes bits:
    let vals = [1.0e16f64, 1.0, -1.0e16, 1.0];
    let left_pair = (vals[0] + vals[1]) + (vals[2] + vals[3]); // (1e16) + (-1e16) = 0.0
    let split_1_3 = (vals[0] + vals[2]) + (vals[1] + vals[3]); // 0.0 + 2.0 = 2.0
    assert_ne!(left_pair.to_bits(), split_1_3.to_bits());

    // Exact i128 fixed-point AllReduce produces bit-identical sums under every partition!
    let p_1 = vec![vec![vals
        .iter()
        .map(|&x| f64_to_fixed(x).unwrap())
        .sum::<i128>()]];
    let p_2 = vec![
        vec![f64_to_fixed(vals[0]).unwrap() + f64_to_fixed(vals[1]).unwrap()],
        vec![f64_to_fixed(vals[2]).unwrap() + f64_to_fixed(vals[3]).unwrap()],
    ];
    let p_4: Vec<Vec<i128>> = vals
        .iter()
        .map(|&x| vec![f64_to_fixed(x).unwrap()])
        .collect();
    assert_eq!(
        all_reduce_exact_sum_i128(&p_1).unwrap(),
        all_reduce_exact_sum_i128(&p_2).unwrap()
    );
    assert_eq!(
        all_reduce_exact_sum_i128(&p_2).unwrap(),
        all_reduce_exact_sum_i128(&p_4).unwrap()
    );
    assert_eq!(all_reduce_exact_sum_i128(&p_4).unwrap()[0], f64_to_fixed(2.0).unwrap());
}

#[test]
fn wire_fencing_tamper_snapshot_and_negative_controls() {
    let f = Frame {
        frame_type: FrameType::AssignShard,
        epoch: 2,
        rank: 1,
        seq: 10,
        payload: b"payload".to_vec(),
    };
    let mut enc = f.encode().unwrap();
    assert_eq!(Frame::decode(&enc).unwrap(), f);

    // Tampered byte -> ChecksumMismatch
    let last = enc.len() - 1;
    enc[last] ^= 0x01;
    assert_eq!(Frame::decode(&enc), Err(WireError::ChecksumMismatch));

    // Bad magic / truncation / unsupported version
    assert_eq!(Frame::decode(b"BADMAGIC").unwrap_err(), WireError::Truncated);
    let mut bad_m = f.encode().unwrap();
    bad_m[0] = b'X';
    assert_eq!(Frame::decode(&bad_m), Err(WireError::BadMagic));
    let mut bad_v = f.encode().unwrap();
    bad_v[8] = 99;
    assert_eq!(Frame::decode(&bad_v), Err(WireError::UnsupportedVersion(99)));

    // Split-brain stale epoch, OOB rank, duplicate seq
    let mut acct = LinkAccounting::default();
    assert!(acct.fence_frame(&f, 2, 4).is_ok());
    assert_eq!(
        acct.fence_frame(&f, 2, 4),
        Err(WireError::DuplicateSequence {
            epoch: 2,
            rank: 1,
            seq: 10
        })
    );
    assert_eq!(
        acct.fence_frame(&f, 3, 4),
        Err(WireError::StaleEpoch { got: 2, min: 3 })
    );
    assert_eq!(
        acct.fence_frame(&f, 1, 1),
        Err(WireError::RankOutOfBounds { rank: 1, world: 1 })
    );

    // Non-finite gradient & overflow rejected.
    assert!(f64_to_fixed(f64::NAN).is_err());
    assert!(f64_to_fixed(f64::INFINITY).is_err());
    assert!(f64_to_fixed(1.0e30).is_err());
    assert!(all_reduce_exact_sum_i128(&[vec![i128::MAX], vec![1]]).is_err());

    // Corrupt snapshot rejected.
    let snap_path = temp_snap_path("corrupt");
    let snap = CheckpointSnapshot {
        step: 5,
        epoch: 1,
        weights: vec![1.0, 2.0],
        adam_m: vec![0.0, 0.0],
        adam_v: vec![0.0, 0.0],
        committed_effects: vec![EffectId {
            step: 4,
            kind: "audit".to_string(),
            key: "k4".to_string(),
        }],
    };
    snap.save_atomic(&snap_path).unwrap();
    assert_eq!(CheckpointSnapshot::load_verified(&snap_path).unwrap(), snap);
    let mut raw = std::fs::read(&snap_path).unwrap();
    raw[10] ^= 0xff;
    std::fs::write(&snap_path, raw).unwrap();
    assert!(CheckpointSnapshot::load_verified(&snap_path).is_err());
    let _ = std::fs::remove_dir_all(snap_path.parent().unwrap());

    // Crafted valid-SHA256 snapshot with huge elen must fail closed without OOM.
    let mut oom_body = Vec::new();
    oom_body.extend_from_slice(b"SLMSNP01");
    oom_body.extend_from_slice(&0u64.to_le_bytes());
    oom_body.extend_from_slice(&1u64.to_le_bytes());
    oom_body.extend_from_slice(&0u32.to_le_bytes()); // plen = 0
    oom_body.extend_from_slice(&u32::MAX.to_le_bytes()); // elen = u32::MAX
    let oom_tag = sha256_bytes(&oom_body);
    oom_body.extend_from_slice(&oom_tag);
    assert!(CheckpointSnapshot::decode(&oom_body)
        .unwrap_err()
        .contains("truncated effect list"));

    // Reserved wire header byte must fail closed.
    let mut bad_rsv = f.encode().unwrap();
    bad_rsv[10] = 1;
    assert_eq!(Frame::decode(&bad_rsv), Err(WireError::UnsupportedVersion(1)));

    // Idempotent effect ledger executes at most once.
    let mut ledger = EffectLedger::default();
    let mut count = 0;
    let id = EffectId {
        step: 1,
        kind: "commit".to_string(),
        key: "tx1".to_string(),
    };
    assert_eq!(ledger.execute_once(id.clone(), || count += 1), EffectOutcome::Executed);
    assert_eq!(
        ledger.execute_once(id, || count += 1),
        EffectOutcome::AlreadyCommitted
    );
    assert_eq!(count, 1);
}

#[test]
fn typed_multi_machine_gpu_graph_placement_link_bytes_and_collectives() {
    let g = ClusterGraph {
        nodes: vec![
            ClusterNode {
                id: NodeId(0),
                host: "node-a".into(),
                devices: vec![DeviceKind::Cpu, DeviceKind::Gpu(0), DeviceKind::Gpu(1)],
                mem_bytes: 16 * 1024 * 1024,
                link_bw_bps: 25_000_000_000,
            },
            ClusterNode {
                id: NodeId(1),
                host: "node-b".into(),
                devices: vec![DeviceKind::Cpu, DeviceKind::Gpu(0)],
                mem_bytes: 16 * 1024 * 1024,
                link_bw_bps: 25_000_000_000,
            },
        ],
        stages: vec![
            StageSpec {
                id: StageId(0),
                name: "enc_gpu0".into(),
                op: StageOp::AttentionStep,
                mem_required_bytes: 1024 * 1024,
                prefers_gpu: true,
                pinned_node: Some(NodeId(0)),
                pinned_device: Some(DeviceKind::Gpu(0)),
            },
            StageSpec {
                id: StageId(1),
                name: "enc_gpu1".into(),
                op: StageOp::MatMul,
                mem_required_bytes: 1024 * 1024,
                prefers_gpu: true,
                pinned_node: Some(NodeId(0)),
                pinned_device: Some(DeviceKind::Gpu(1)),
            },
            StageSpec {
                id: StageId(2),
                name: "allreduce_node_b".into(),
                op: StageOp::GradAllReduce,
                mem_required_bytes: 1024 * 1024,
                prefers_gpu: true,
                pinned_node: Some(NodeId(1)),
                pinned_device: Some(DeviceKind::Gpu(0)),
            },
            StageSpec {
                id: StageId(3),
                name: "checkpoint_cpu".into(),
                op: StageOp::Checkpoint,
                mem_required_bytes: 512 * 1024,
                prefers_gpu: false,
                pinned_node: Some(NodeId(1)),
                pinned_device: None,
            },
        ],
        edges: vec![
            TensorEdge {
                src: StageId(0),
                dst: StageId(1),
                tensor_name: "acts".into(),
                numel: 1024,
                elem_bytes: 4,
            },
            TensorEdge {
                src: StageId(1),
                dst: StageId(2),
                tensor_name: "grads".into(),
                numel: 2048,
                elem_bytes: 8,
            },
            TensorEdge {
                src: StageId(2),
                dst: StageId(3),
                tensor_name: "ckpt".into(),
                numel: 512,
                elem_bytes: 8,
            },
        ],
    };
    let (places, links) = g.place_stages().unwrap();
    assert_eq!(places.len(), 4);
    assert_eq!(places[3].device, DeviceKind::Cpu); // checkpoint stays on CPU
    let inter: u64 = links.iter().filter(|l| l.inter_machine).map(|l| l.bytes).sum();
    let intra: u64 = links.iter().filter(|l| !l.inter_machine).map(|l| l.bytes).sum();
    assert_eq!(inter, 16_384); // 2048 * 8 crossing node-a -> node-b
    assert_eq!(intra, 4_096 + 4_096); // GPU0->GPU1 + GPU0->CPU

    // Cycle rejection negative control.
    let mut bad = g.clone();
    bad.edges.push(TensorEdge {
        src: StageId(3),
        dst: StageId(0),
        tensor_name: "cycle".into(),
        numel: 4,
        elem_bytes: 4,
    });
    assert!(bad.validate().unwrap_err().contains("E_GRAPH_CYCLE"));

    // Collectives check.
    let r = vec![vec![1.0, 2.0], vec![3.0, 4.0]];
    assert_eq!(all_reduce_rank_ordered_f64(&r).unwrap(), vec![4.0, 6.0]);
    assert_eq!(all_gather_f64(&r).unwrap(), vec![1.0, 2.0, 3.0, 4.0]);
    assert_eq!(reduce_scatter_f64(&r).unwrap(), vec![vec![4.0], vec![6.0]]);
    assert_eq!(broadcast_f64(1, &r).unwrap(), vec![vec![3.0, 4.0], vec![3.0, 4.0]]);
    assert!(broadcast_f64(5, &r).is_err());
    // Round 2 regressions: empty reduce_scatter must not panic; finite Neumaier overflow must Err.
    assert!(reduce_scatter_f64(&[vec![], vec![]])
        .unwrap_err()
        .contains("E_EMPTY_PAYLOAD"));
    assert!(all_reduce_rank_ordered_f64(&[vec![1.0e308], vec![1.0e308]])
        .unwrap_err()
        .contains("E_NON_FINITE"));
    assert!(reduce_scatter_f64(&[vec![1.0e308], vec![1.0e308]]).is_err());
    // Unpinned Checkpoint must not silently fall back to GPU on a GPU-only node.
    let gpu_only = ClusterGraph {
        nodes: vec![ClusterNode {
            id: NodeId(0),
            host: "gpu-only".into(),
            devices: vec![DeviceKind::Gpu(0)],
            mem_bytes: 1024 * 1024,
            link_bw_bps: 10_000_000_000,
        }],
        stages: vec![StageSpec {
            id: StageId(0),
            name: "ckpt".into(),
            op: StageOp::Checkpoint,
            mem_required_bytes: 1024,
            prefers_gpu: false,
            pinned_node: None,
            pinned_device: None,
        }],
        edges: vec![],
    };
    assert!(gpu_only
        .place_stages()
        .unwrap_err()
        .contains("E_PLACEMENT_CAPACITY"));
}

#[test]
fn m03_text_model_exact_hash_parity_across_1_2_4_processes_and_kill_recovery() {
    let wb = worker_bin();
    let mk_cfg = |world: usize, kills: Vec<usize>| TrainClusterConfig {
        seed: 2026,
        steps: 60,
        total_batch: 8,
        world_size: world,
        lr: 0.08,
        extra_iters: 1,
        kill_steps: kills,
    };

    // Deterministic seeded draw of 3 distinct kill points across [1, 59], plus step 0 edge case.
    let mut rng_state: u64 = 0x004d_3034_5eed_2026;
    let mut pick = || {
        rng_state = rng_state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = rng_state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        1 + ((z ^ (z >> 31)) as usize % 59)
    };
    let mut kill_pts: Vec<usize> = vec![0];
    while kill_pts.len() < 4 {
        let s = pick();
        if !kill_pts.contains(&s) {
            kill_pts.push(s);
        }
    }
    kill_pts.sort_unstable();

    let s1 = temp_snap_path("w1");
    let s2 = temp_snap_path("w2");
    let s4 = temp_snap_path("w4");
    let s4k = temp_snap_path("w4_kill");

    let r1 = run_cluster_training_with_faults(&wb, &s1, &mk_cfg(1, vec![])).unwrap();
    let r2 = run_cluster_training_with_faults(&wb, &s2, &mk_cfg(2, vec![])).unwrap();
    let r4 = run_cluster_training_with_faults(&wb, &s4, &mk_cfg(4, vec![])).unwrap();
    let r4k = run_cluster_training_with_faults(&wb, &s4k, &mk_cfg(4, kill_pts.clone())).unwrap();

    for p in [&s1, &s2, &s4, &s4k] {
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    assert!(r1.final_loss < r1.initial_loss * 0.25);
    assert_eq!(r1.weights_sha256, r2.weights_sha256);
    assert_eq!(r2.weights_sha256, r4.weights_sha256);
    assert_eq!(r4.weights_sha256, r4k.weights_sha256);
    assert_eq!(r4k.recoveries, kill_pts.len());
    assert_eq!(r4k.unique_effects_committed, 60);
    assert_eq!(r4k.effect_executions, 60); // ZERO repeated effects across SIGKILL recoveries!
    assert!(r4.bytes_tx > 0 && r4.bytes_rx > 0);
    eprintln!(
        "M04_PARITY sha256={} loss0={:.6} lossN={:.6} tx4={} rx4={} kills={:?} recoveries={} effects={}/{}",
        r1.weights_sha256,
        r1.initial_loss,
        r1.final_loss,
        r4.bytes_tx,
        r4.bytes_rx,
        kill_pts,
        r4k.recoveries,
        r4k.effect_executions,
        r4k.unique_effects_committed
    );
}

#[test]
fn m04_multi_process_scaling_1_2_4_workers() {
    let wb = worker_bin();
    let mut times = Vec::new();
    let mut hashes = Vec::new();
    for world in [1usize, 2, 4] {
        let sp = temp_snap_path(&format!("scale_{world}"));
        let cfg = TrainClusterConfig {
            seed: 2026,
            steps: 8,
            total_batch: 8,
            world_size: world,
            lr: 0.08,
            extra_iters: 24000, // compute-heavy micro-batch with full per-step fsync active
            kill_steps: vec![],
        };
        let res = run_cluster_training_with_faults(&wb, &sp, &cfg).unwrap();
        let _ = std::fs::remove_dir_all(sp.parent().unwrap());
        times.push((world, res.elapsed_ms, res.bytes_tx, res.bytes_rx));
        hashes.push(res.weights_sha256);
    }
    assert_eq!(hashes[0], hashes[1]);
    assert_eq!(hashes[1], hashes[2]);
    let t1 = times[0].1;
    let sp2 = t1 / times[1].1;
    let sp4 = t1 / times[2].1;
    eprintln!(
        "M04_SCALE sha256={} w1={:.2}ms w2={:.2}ms ({:.2}x, {:.1}% eff) w4={:.2}ms ({:.2}x, {:.1}% eff)",
        hashes[0],
        times[0].1,
        times[1].1,
        sp2,
        (sp2 / 2.0) * 100.0,
        times[2].1,
        sp4,
        (sp4 / 4.0) * 100.0
    );
}

#[test]
fn slmclst2_auth_encryption_tamper_downgrade_and_live_tcp_training() {
    use slime_cluster::{
        auth::{hmac_sha256, open_frame_v2, peer_auth_proof, seal_frame_v2, verify_peer_auth_proof, SessionKey},
        text_model::run_cluster_training_with_auth,
    };

    // RFC 4231 test case 2 (HMAC-SHA256).
    let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
    assert_eq!(
        sha256_hex(&mac),
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );

    let key_hex = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
    let key = SessionKey::from_hex(key_hex).unwrap();
    let bad_key = SessionKey::from_hex("ff112233445566778899aabbccddeeff00112233445566778899aabbccddeeff").unwrap();
    let f = Frame {
        frame_type: FrameType::AssignShard,
        epoch: 1,
        rank: 0,
        seq: 7,
        payload: b"secret-gradients-payload".to_vec(),
    };
    let sealed = seal_frame_v2(&f, &key).unwrap();
    // Ciphertext must differ from plaintext bytes.
    assert_ne!(&sealed[36..36 + f.payload.len()], f.payload.as_slice());
    assert_eq!(open_frame_v2(&sealed, &key).unwrap(), f);
    // Wrong key rejected.
    assert_eq!(open_frame_v2(&sealed, &bad_key), Err(WireError::ChecksumMismatch));
    // Tampered ciphertext rejected.
    let mut bad_ct = sealed.clone();
    bad_ct[38] ^= 0x01;
    assert_eq!(open_frame_v2(&bad_ct, &key), Err(WireError::ChecksumMismatch));
    // Plaintext SLMCLST1 downgrade rejected.
    let plain = f.encode().unwrap();
    assert_eq!(open_frame_v2(&plain, &key), Err(WireError::BadMagic));
    // Mutual peer identity proof check.
    let ch = [42u8; 16];
    let proof = peer_auth_proof(&key, "coord->rank-0", &ch);
    assert!(verify_peer_auth_proof(&key, "coord->rank-0", &ch, &proof).is_ok());
    assert!(verify_peer_auth_proof(&key, "coord->rank-1", &ch, &proof).is_err());
    assert!(verify_peer_auth_proof(&bad_key, "coord->rank-0", &ch, &proof).is_err());

    // Live 2-process authenticated SLMCLST2 training matches exact M04 parity digest.
    let cfg = TrainClusterConfig {
        seed: 2026,
        steps: 60,
        total_batch: 8,
        world_size: 2,
        lr: 0.08,
        extra_iters: 1,
        kill_steps: vec![],
    };
    let res = run_cluster_training_with_auth(&worker_bin(), "127.0.0.1:0", &[], key_hex, &cfg).unwrap();
    assert_eq!(
        res.weights_sha256,
        "c961aa0b454b48b2578183e29c57c1a0a783fddfe91aea00440ec70e31492d0f"
    );
    // Live --listen / --peers mode (remote worker binding).
    let l0 = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let a0 = l0.local_addr().unwrap().to_string();
    drop(l0);
    let mut w0 = std::process::Command::new(worker_bin())
        .args(["--listen", &a0, "--rank", "0", "--auth-key-hex", key_hex])
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(80));
    let cfg1 = TrainClusterConfig { world_size: 1, ..cfg };
    let res1 = run_cluster_training_with_auth(&worker_bin(), "127.0.0.1:0", &[a0], key_hex, &cfg1).unwrap();
    assert!(w0.wait().unwrap().success());
    assert_eq!(
        res1.weights_sha256,
        "c961aa0b454b48b2578183e29c57c1a0a783fddfe91aea00440ec70e31492d0f"
    );

    // Round 2 regressions: zero two-time pad across directions/frame types at same (epoch, rank, seq).
    use slime_cluster::auth::{
        open_frame_v2_expected_dir, seal_frame_v2_dir, write_frame_v2_dir, DIR_C2W, DIR_W2C,
    };
    let pt_a = vec![0x00u8; 48];
    let pt_b = vec![0xffu8; 48];
    let f_a = Frame { frame_type: FrameType::Ack, epoch: 1, rank: 0, seq: 0, payload: pt_a.clone() };
    let f_b = Frame { frame_type: FrameType::Ack, epoch: 1, rank: 0, seq: 0, payload: pt_b.clone() };
    let ct_a = seal_frame_v2_dir(&f_a, &key, DIR_C2W).unwrap();
    let ct_b = seal_frame_v2_dir(&f_b, &key, DIR_W2C).unwrap();
    let xor_ct: Vec<u8> = ct_a[36..84].iter().zip(&ct_b[36..84]).map(|(x, y)| x ^ y).collect();
    assert_ne!(xor_ct, vec![0xffu8; 48]);
    assert_eq!(open_frame_v2_expected_dir(&ct_a, &key, Some(DIR_W2C)), Err(WireError::ChecksumMismatch));
    // Also distinct keystreams when calling seal_frame_v2 on AssignShard vs GradFixedI128 at same seq.
    let f_s = Frame { frame_type: FrameType::AssignShard, epoch: 1, rank: 0, seq: 5, payload: pt_a };
    let f_g = Frame { frame_type: FrameType::GradFixedI128, epoch: 1, rank: 0, seq: 5, payload: pt_b };
    let cs = seal_frame_v2(&f_s, &key).unwrap();
    let cg = seal_frame_v2(&f_g, &key).unwrap();
    let xor_sg: Vec<u8> = cs[36..84].iter().zip(&cg[36..84]).map(|(x, y)| x ^ y).collect();
    assert_ne!(xor_sg, vec![0xffu8; 48]);

    // Round 2 regression: live worker MUST reject replayed raw AssignShard frame.
    let l1 = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let a1 = l1.local_addr().unwrap().to_string();
    drop(l1);
    let mut w1 = std::process::Command::new(worker_bin())
        .args(["--listen", &a1, "--rank", "0", "--auth-key-hex", key_hex])
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(80));
    let mut st = std::net::TcpStream::connect(&a1).unwrap();
    st.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
    let chal = [7u8; 16];
    let mut hp = Vec::with_capacity(48);
    hp.extend_from_slice(&chal);
    hp.extend_from_slice(&peer_auth_proof(&key, "coord->rank-0", &chal));
    write_frame_v2_dir(&mut st, &Frame { frame_type: FrameType::Ack, epoch: 1, rank: 0, seq: 0, payload: hp }, &key, DIR_C2W).unwrap();
    let (ack_r, _) = slime_cluster::auth::read_frame_v2_expected_dir(&mut st, &key, Some(DIR_W2C)).unwrap();
    assert!(verify_peer_auth_proof(&key, "rank-0->coord", &chal, &ack_r.payload).is_ok());
    let sk = key.derive_session(&chal);
    let params = slime_cluster::init_m03_text_model(2026).flat;
    let shard_raw = seal_frame_v2_dir(
        &Frame {
            frame_type: FrameType::AssignShard,
            epoch: 1,
            rank: 0,
            seq: 1,
            payload: slime_cluster::text_model::encode_shard_request(0, 0, 8, 1, &params),
        },
        &sk,
        DIR_C2W,
    )
    .unwrap();
    use std::io::Write;
    st.write_all(&shard_raw).unwrap();
    st.flush().unwrap();
    let (g1, _) = slime_cluster::auth::read_frame_v2_expected_dir(&mut st, &sk, Some(DIR_W2C)).unwrap();
    assert_eq!(g1.frame_type, FrameType::GradFixedI128);
    // Replay exact same raw frame — worker MUST reject and NOT send a second gradient.
    let _ = st.write_all(&shard_raw);
    let _ = st.flush();
    assert!(slime_cluster::auth::read_frame_v2_expected_dir(&mut st, &sk, Some(DIR_W2C)).is_err());
    assert!(!w1.wait().unwrap().success());
}
