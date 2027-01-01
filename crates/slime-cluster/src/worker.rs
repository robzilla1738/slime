//! Reusable authenticated `SLMCLST2` worker server and checkpointed
//! multi-process coordinator execution helpers shared by `slime cluster`.

use std::collections::BTreeSet;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::auth::{
    fence_frame_v2, fresh_session_challenge, peer_auth_proof, read_frame_v2_expected_dir,
    verify_peer_auth_proof, write_frame_v2_dir, SessionKey, DIR_C2W, DIR_W2C,
};
use crate::collectives::{all_reduce_exact_sum_i128, fixed_to_f64};
use crate::effect_log::{CheckpointSnapshot, EffectId, EffectLedger};
use crate::sha256::{sha256_f32_le, sha256_hex};
use crate::text_model::{
    batch_micro_gradients_i128, decode_grad_response, decode_shard_request, encode_grad_response,
    encode_shard_request, init_m03_text_model, TrainClusterConfig, TrainClusterResult,
    TOTAL_PARAMS,
};
use crate::wire::{Frame, FrameType, LinkAccounting};

/// Serves one coordinator TCP stream for `rank` using mandatory `SLMCLST2` framing.
pub fn serve_worker_stream(
    mut stream: TcpStream,
    rank: u32,
    world_size: u32,
    master_key: &SessionKey,
) -> Result<(), String> {
    if world_size == 0 || rank >= world_size {
        return Err(format!("E_RANK_OOB: rank {rank} out of bounds for world_size {world_size}"));
    }
    stream.set_nodelay(true).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|e| e.to_string())?;
    let mut accounting = LinkAccounting::default();
    let (hs, _) = read_frame_v2_expected_dir(&mut stream, master_key, Some(DIR_C2W))
        .map_err(|e| format!("auth handshake rejected: {e}"))?;
    if hs.frame_type != FrameType::Ack || hs.payload.len() != 48 || hs.rank != rank || hs.epoch < 1 {
        return Err("auth handshake invalid header or payload".to_owned());
    }
    fence_frame_v2(&mut accounting, &hs, 1, world_size)
        .map_err(|e| format!("auth handshake fence rejected: {e}"))?;
    let min_epoch = hs.epoch;
    let challenge: [u8; 16] = hs.payload[0..16]
        .try_into()
        .map_err(|_| "invalid challenge length".to_owned())?;
    verify_peer_auth_proof(master_key, &format!("coord->rank-{rank}"), &challenge, &hs.payload[16..48])
        .map_err(|_| "auth handshake coordinator identity mismatch".to_owned())?;
    let wproof = peer_auth_proof(master_key, &format!("rank-{rank}->coord"), &challenge);
    let ack = Frame {
        frame_type: FrameType::Ack,
        epoch: hs.epoch,
        rank,
        seq: hs.seq,
        payload: wproof.to_vec(),
    };
    write_frame_v2_dir(&mut stream, &ack, master_key, DIR_W2C).map_err(|e| e.to_string())?;
    let session_key = master_key.derive_session(&challenge);

    loop {
        let mut first = [0u8; 1];
        match stream.peek(&mut first) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(e) => return Err(format!("worker stream read error: {e}")),
        }
        let (frame, _) = read_frame_v2_expected_dir(&mut stream, &session_key, Some(DIR_C2W))
            .map_err(|e| format!("worker rejected frame: {e}"))?;
        if frame.rank != rank || frame.epoch < min_epoch {
            return Err("worker rejected unauthorized rank/epoch frame".to_owned());
        }
        fence_frame_v2(&mut accounting, &frame, min_epoch, world_size)
            .map_err(|e| format!("worker rejected replayed or stale frame: {e}"))?;
        match frame.frame_type {
            FrameType::Shutdown => return Ok(()),
            FrameType::AssignShard => {
                let (_step, s0, s1, extra, params) = decode_shard_request(&frame.payload)?;
                let (loss_sum, grad_i128) = batch_micro_gradients_i128(&params, s0, s1, extra)?;
                let resp = Frame {
                    frame_type: FrameType::GradFixedI128,
                    epoch: frame.epoch,
                    rank,
                    seq: frame.seq,
                    payload: encode_grad_response(loss_sum, &grad_i128),
                };
                if write_frame_v2_dir(&mut stream, &resp, &session_key, DIR_W2C).is_err() {
                    return Ok(());
                }
            }
            other => return Err(format!("unexpected frame type: {other:?}")),
        }
    }
}

/// Binds `bind_addr`, prints `READY <local_addr>` to stdout, accepts one coordinator, and serves it.
pub fn run_worker_listen(
    bind_addr: &str,
    rank: u32,
    world_size: u32,
    master_key: &SessionKey,
) -> Result<(), String> {
    if world_size == 0 || rank >= world_size {
        return Err(format!("E_RANK_OOB: rank {rank} out of bounds for world_size {world_size}"));
    }
    let listener = TcpListener::bind(bind_addr).map_err(|e| format!("bind {bind_addr}: {e}"))?;
    let local = listener.local_addr().map_err(|e| e.to_string())?;
    println!("READY {local}");
    let _ = std::io::stdout().flush();
    let (stream, _) = listener.accept().map_err(|e| format!("accept: {e}"))?;
    serve_worker_stream(stream, rank, world_size, master_key)
}

fn validate_cfg(cfg: &TrainClusterConfig) -> Result<usize, String> {
    if cfg.steps == 0
        || !cfg.lr.is_finite()
        || cfg.lr <= 0.0
        || cfg.world_size == 0
        || cfg.total_batch == 0
        || !cfg.total_batch.is_multiple_of(cfg.world_size)
    {
        return Err(
            "E_INVALID_SHARD: invalid steps/lr or total_batch not divisible by world_size"
                .to_owned(),
        );
    }
    Ok(cfg.total_batch / cfg.world_size)
}

fn handshake_peers(
    peers: &[String],
    master_key: &SessionKey,
    epoch: u64,
    salt: u64,
    accounting: &mut LinkAccounting,
) -> Result<(Vec<TcpStream>, Vec<SessionKey>), String> {
    let mut streams = Vec::with_capacity(peers.len());
    let mut session_keys = Vec::with_capacity(peers.len());
    for (r, peer) in peers.iter().enumerate() {
        let mut st = TcpStream::connect(peer).map_err(|e| format!("connect {peer}: {e}"))?;
        st.set_read_timeout(Some(Duration::from_secs(10)))
            .map_err(|e| e.to_string())?;
        st.set_nodelay(true).map_err(|e| e.to_string())?;
        let challenge = fresh_session_challenge(r as u32, salt.wrapping_add(epoch));
        let proof = peer_auth_proof(master_key, &format!("coord->rank-{r}"), &challenge);
        let mut payload = Vec::with_capacity(48);
        payload.extend_from_slice(&challenge);
        payload.extend_from_slice(&proof);
        let hs = Frame {
            frame_type: FrameType::Ack,
            epoch,
            rank: r as u32,
            seq: 0,
            payload,
        };
        let n = write_frame_v2_dir(&mut st, &hs, master_key, DIR_C2W).map_err(|e| e.to_string())?;
        accounting.record_tx("coord", &format!("rank-{r}"), n);
        let (ack, nr) = read_frame_v2_expected_dir(&mut st, master_key, Some(DIR_W2C))
            .map_err(|e| e.to_string())?;
        if ack.frame_type != FrameType::Ack
            || ack.rank != r as u32
            || ack.epoch != epoch
            || ack.seq != hs.seq
        {
            return Err("E_AUTH_HANDSHAKE: bad worker ack header".to_owned());
        }
        verify_peer_auth_proof(master_key, &format!("rank-{r}->coord"), &challenge, &ack.payload)
            .map_err(|e| format!("E_AUTH_HANDSHAKE: {e}"))?;
        accounting.record_rx(&format!("rank-{r}"), "coord", nr);
        session_keys.push(master_key.derive_session(&challenge));
        streams.push(st);
    }
    Ok((streams, session_keys))
}

fn shutdown_v2(streams: &mut [TcpStream], keys: &[SessionKey], epoch: u64) {
    for (r, (st, key)) in streams.iter_mut().zip(keys.iter()).enumerate() {
        let _ = write_frame_v2_dir(
            st,
            &Frame {
                frame_type: FrameType::Shutdown,
                epoch,
                rank: r as u32,
                seq: u64::MAX,
                payload: Vec::new(),
            },
            key,
            DIR_C2W,
        );
    }
}

fn apply_adamw_step(
    params: &mut [f64],
    adam_m: &mut [f64],
    adam_v: &mut [f64],
    reduced: &[i128],
    step: usize,
    total_batch: usize,
    lr: f64,
) {
    let t = (step + 1) as f64;
    let bc1 = 1.0 - 0.9f64.powf(t);
    let bc2 = 1.0 - 0.999f64.powf(t);
    let inv_b = 1.0 / total_batch as f64;
    for i in 0..TOTAL_PARAMS {
        let g = fixed_to_f64(reduced[i]) * inv_b;
        adam_m[i] = 0.9 * adam_m[i] + 0.1 * g;
        adam_v[i] = 0.999 * adam_v[i] + 0.001 * g * g;
        params[i] -= lr * (adam_m[i] / bc1) / ((adam_v[i] / bc2).sqrt() + 1.0e-8);
    }
}

/// Computes the exact single-node reference SHA-256 weight digest using the same `i128` fixed-point math.
pub fn single_node_exact_sha256(cfg: &TrainClusterConfig) -> Result<(f64, f64, String), String> {
    let _ = validate_cfg(cfg)?;
    let mut params = init_m03_text_model(cfg.seed).flat;
    let mut adam_m = vec![0.0f64; TOTAL_PARAMS];
    let mut adam_v = vec![0.0f64; TOTAL_PARAMS];
    let mut initial_loss = 0.0;
    let mut final_loss = 0.0;
    for step in 0..cfg.steps {
        let (ls, g) = batch_micro_gradients_i128(&params, 0, cfg.total_batch, cfg.extra_iters)?;
        let loss = ls / cfg.total_batch as f64;
        if step == 0 {
            initial_loss = loss;
        }
        final_loss = loss;
        apply_adamw_step(&mut params, &mut adam_m, &mut adam_v, &g, step, cfg.total_batch, cfg.lr);
    }
    let f32_weights: Vec<f32> = params.iter().map(|&x| x as f32).collect();
    Ok((initial_loss, final_loss, sha256_hex(&sha256_f32_le(&f32_weights))))
}

/// Connects to live external `SLMCLST2` workers and runs checkpointed, idempotent training.
pub fn run_on_live_workers(
    peers: &[String],
    auth_key_hex: &str,
    snapshot_path: Option<&Path>,
    cfg: &TrainClusterConfig,
) -> Result<TrainClusterResult, String> {
    let shard = validate_cfg(cfg)?;
    if peers.len() != cfg.world_size {
        return Err("E_PEER_COUNT: worker address count must match world_size".to_owned());
    }
    let master_key = SessionKey::from_hex(auth_key_hex)?;
    let mut accounting = LinkAccounting::default();

    let (mut step, mut epoch, mut params, mut adam_m, mut adam_v, mut ledger) =
        if let Some(sp) = snapshot_path.filter(|p| p.exists()) {
            let snap = CheckpointSnapshot::load_verified(sp)?;
            (
                snap.step as usize,
                snap.epoch + 1,
                snap.weights,
                snap.adam_m,
                snap.adam_v,
                EffectLedger::from_ids(snap.committed_effects),
            )
        } else {
            (
                0usize,
                1u64,
                init_m03_text_model(cfg.seed).flat,
                vec![0.0f64; TOTAL_PARAMS],
                vec![0.0f64; TOTAL_PARAMS],
                EffectLedger::default(),
            )
        };
    let mut effect_exec_count = ledger.len();
    let (mut streams, session_keys) =
        handshake_peers(peers, &master_key, epoch, cfg.seed, &mut accounting)?;
    if let Some(sp) = snapshot_path {
        CheckpointSnapshot {
            step: step as u64,
            epoch,
            weights: params.clone(),
            adam_m: adam_m.clone(),
            adam_v: adam_v.clone(),
            committed_effects: ledger.all(),
        }
        .save_atomic(sp)?;
    }

    let t0 = Instant::now();
    let mut initial_loss = 0.0;
    let mut final_loss = 0.0;
    while step < cfg.steps {
        let seq = (step + 1) as u64;
        for (r, st) in streams.iter_mut().enumerate() {
            let req = Frame {
                frame_type: FrameType::AssignShard,
                epoch,
                rank: r as u32,
                seq,
                payload: encode_shard_request(
                    step as u64,
                    r * shard,
                    (r + 1) * shard,
                    cfg.extra_iters,
                    &params,
                ),
            };
            let n = write_frame_v2_dir(st, &req, &session_keys[r], DIR_C2W)
                .map_err(|e| e.to_string())?;
            accounting.record_tx("coord", &format!("rank-{r}"), n);
        }
        let mut rank_grads = Vec::with_capacity(cfg.world_size);
        let mut step_loss_sum = 0.0;
        for (r, st) in streams.iter_mut().enumerate() {
            let (resp, nr) = read_frame_v2_expected_dir(st, &session_keys[r], Some(DIR_W2C))
                .map_err(|e| e.to_string())?;
            accounting
                .fence_frame(&resp, epoch, cfg.world_size as u32)
                .map_err(|e| e.to_string())?;
            if resp.frame_type != FrameType::GradFixedI128
                || resp.rank != r as u32
                || resp.seq != seq
            {
                return Err("E_PROTOCOL_MISMATCH: worker response header mismatch".to_owned());
            }
            accounting.record_rx(&format!("rank-{r}"), "coord", nr);
            let (ls, g_i128) = decode_grad_response(&resp.payload)?;
            step_loss_sum += ls;
            rank_grads.push(g_i128);
        }
        let reduced = all_reduce_exact_sum_i128(&rank_grads)?;
        let step_loss = step_loss_sum / cfg.total_batch as f64;
        if step == 0 || initial_loss == 0.0 {
            initial_loss = step_loss;
        }
        final_loss = step_loss;
        apply_adamw_step(&mut params, &mut adam_m, &mut adam_v, &reduced, step, cfg.total_batch, cfg.lr);
        let ef_id = EffectId {
            step: step as u64,
            kind: "audit_log".to_owned(),
            key: format!("step-{step}"),
        };
        ledger.execute_once(ef_id, || effect_exec_count += 1);
        step += 1;
        if let Some(sp) = snapshot_path {
            CheckpointSnapshot {
                step: step as u64,
                epoch,
                weights: params.clone(),
                adam_m: adam_m.clone(),
                adam_v: adam_v.clone(),
                committed_effects: ledger.all(),
            }
            .save_atomic(sp)?;
        }
    }
    epoch = epoch.max(1);
    shutdown_v2(&mut streams, &session_keys, epoch);
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let f32_weights: Vec<f32> = params.iter().map(|&x| x as f32).collect();
    Ok(TrainClusterResult {
        initial_loss,
        final_loss,
        weights_sha256: sha256_hex(&sha256_f32_le(&f32_weights)),
        elapsed_ms,
        bytes_tx: accounting.bytes_tx,
        bytes_rx: accounting.bytes_rx,
        recoveries: 0,
        unique_effects_committed: ledger.len(),
        effect_executions: effect_exec_count,
    })
}

struct ChildGuard(Vec<Child>);

impl ChildGuard {
    fn new(cap: usize) -> Self {
        Self(Vec::with_capacity(cap))
    }
    fn push(&mut self, child: Child) {
        self.0.push(child);
    }
    fn last_mut(&mut self) -> &mut Child {
        self.0.last_mut().expect("child just pushed")
    }
    fn kill_one(&mut self, idx: usize) {
        if let Some(c) = self.0.get_mut(idx) {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
    fn kill_all(&mut self) {
        for c in &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.0.clear();
    }
    fn wait_all(mut self) {
        for mut c in self.0.drain(..) {
            let _ = c.wait();
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill_all();
    }
}

const WORKER_SECRET_ENV: &str = "SLIME_CLUSTER_SECRET";

fn spawn_cli_workers(
    slime_bin: &Path,
    world_size: usize,
    auth_key_hex: &str,
) -> Result<(ChildGuard, Vec<String>), String> {
    use std::io::{BufRead, BufReader};
    let mut children = ChildGuard::new(world_size);
    let mut addrs = Vec::with_capacity(world_size);
    for rank in 0..world_size {
        let child = Command::new(slime_bin)
            .args([
                "cluster",
                "worker",
                "--listen",
                "127.0.0.1:0",
                "--rank",
                &rank.to_string(),
                "--world-size",
                &world_size.to_string(),
                "--secret",
                "env:SLIME_CLUSTER_SECRET",
            ])
            .env(WORKER_SECRET_ENV, auth_key_hex)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("spawn slime cluster worker {rank}: {e}"))?;
        children.push(child);
        let stdout = children
            .last_mut()
            .stdout
            .take()
            .ok_or_else(|| "missing worker stdout".to_owned())?;
        let mut line = String::new();
        BufReader::new(stdout)
            .read_line(&mut line)
            .map_err(|e| format!("read worker {rank} ready line: {e}"))?;
        let addr = line
            .trim()
            .strip_prefix("READY ")
            .ok_or_else(|| format!("worker {rank} did not emit READY line, got `{}`", line.trim()))?
            .to_owned();
        addrs.push(addr);
    }
    Ok((children, addrs))
}

/// Self-contained loopback rehearsal spawning real `slime cluster worker` child OS processes,
/// `SIGKILL`ing one worker mid-run, recovering from an atomic checkpoint with zero repeated effects,
/// and asserting exact 256-bit SHA-256 parity against single-node execution.
pub fn verify_multi_process_with_faults(
    slime_bin: &Path,
    snapshot_path: &Path,
    auth_key_hex: &str,
    cfg: &TrainClusterConfig,
) -> Result<(TrainClusterResult, String), String> {
    let shard = validate_cfg(cfg)?;
    let master_key = SessionKey::from_hex(auth_key_hex)?;
    let kill_set: BTreeSet<usize> = cfg.kill_steps.iter().copied().collect();
    let mut killed_once = BTreeSet::new();

    let mut params = init_m03_text_model(cfg.seed).flat;
    let mut adam_m = vec![0.0f64; TOTAL_PARAMS];
    let mut adam_v = vec![0.0f64; TOTAL_PARAMS];
    let mut epoch = 1u64;
    let mut seq_base = 0u64;
    let mut ledger = EffectLedger::default();
    let mut effect_exec_count = 0usize;
    let mut accounting = LinkAccounting::default();
    let mut recoveries = 0usize;

    let (mut children, addrs) = spawn_cli_workers(slime_bin, cfg.world_size, auth_key_hex)?;
    let (mut streams, mut session_keys) =
        handshake_peers(&addrs, &master_key, epoch, cfg.seed, &mut accounting)?;
    CheckpointSnapshot {
        step: 0,
        epoch,
        weights: params.clone(),
        adam_m: adam_m.clone(),
        adam_v: adam_v.clone(),
        committed_effects: ledger.all(),
    }
    .save_atomic(snapshot_path)?;

    let t0 = Instant::now();
    let mut initial_loss = 0.0;
    let mut final_loss = 0.0;
    let mut step = 0usize;

    while step < cfg.steps {
        if kill_set.contains(&step) && killed_once.insert(step) {
            let victim = step % cfg.world_size;
            children.kill_one(victim);
            children.kill_all();
            streams.clear();
            epoch += 1;
            recoveries += 1;
            let snap = CheckpointSnapshot::load_verified(snapshot_path)?;
            step = snap.step as usize;
            params = snap.weights;
            adam_m = snap.adam_m;
            adam_v = snap.adam_v;
            ledger = EffectLedger::from_ids(snap.committed_effects);
            let (next_children, next_addrs) =
                spawn_cli_workers(slime_bin, cfg.world_size, auth_key_hex)?;
            children = next_children;
            let (next_streams, next_keys) =
                handshake_peers(&next_addrs, &master_key, epoch, cfg.seed, &mut accounting)?;
            streams = next_streams;
            session_keys = next_keys;
            seq_base = 0;
            if step > 0 {
                let prev = EffectId {
                    step: (step - 1) as u64,
                    kind: "audit_log".to_owned(),
                    key: format!("step-{}", step - 1),
                };
                ledger.execute_once(prev, || effect_exec_count += 1);
            }
        }
        seq_base += 1;
        let seq = seq_base;
        for (r, st) in streams.iter_mut().enumerate() {
            let req = Frame {
                frame_type: FrameType::AssignShard,
                epoch,
                rank: r as u32,
                seq,
                payload: encode_shard_request(
                    step as u64,
                    r * shard,
                    (r + 1) * shard,
                    cfg.extra_iters,
                    &params,
                ),
            };
            let n = write_frame_v2_dir(st, &req, &session_keys[r], DIR_C2W)
                .map_err(|e| e.to_string())?;
            accounting.record_tx("coord", &format!("rank-{r}"), n);
        }
        let mut rank_grads = Vec::with_capacity(cfg.world_size);
        let mut step_loss_sum = 0.0;
        for (r, st) in streams.iter_mut().enumerate() {
            let (resp, nr) = read_frame_v2_expected_dir(st, &session_keys[r], Some(DIR_W2C))
                .map_err(|e| e.to_string())?;
            accounting
                .fence_frame(&resp, epoch, cfg.world_size as u32)
                .map_err(|e| e.to_string())?;
            if resp.frame_type != FrameType::GradFixedI128
                || resp.rank != r as u32
                || resp.seq != seq
            {
                return Err("E_PROTOCOL_MISMATCH: verify response mismatch".to_owned());
            }
            accounting.record_rx(&format!("rank-{r}"), "coord", nr);
            let (ls, g_i128) = decode_grad_response(&resp.payload)?;
            step_loss_sum += ls;
            rank_grads.push(g_i128);
        }
        let reduced = all_reduce_exact_sum_i128(&rank_grads)?;
        let step_loss = step_loss_sum / cfg.total_batch as f64;
        if step == 0 {
            initial_loss = step_loss;
        }
        final_loss = step_loss;
        apply_adamw_step(&mut params, &mut adam_m, &mut adam_v, &reduced, step, cfg.total_batch, cfg.lr);
        let ef_id = EffectId {
            step: step as u64,
            kind: "audit_log".to_owned(),
            key: format!("step-{step}"),
        };
        ledger.execute_once(ef_id, || effect_exec_count += 1);
        step += 1;
        CheckpointSnapshot {
            step: step as u64,
            epoch,
            weights: params.clone(),
            adam_m: adam_m.clone(),
            adam_v: adam_v.clone(),
            committed_effects: ledger.all(),
        }
        .save_atomic(snapshot_path)?;
    }

    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    shutdown_v2(&mut streams, &session_keys, epoch);
    children.wait_all();
    let f32_weights: Vec<f32> = params.iter().map(|&x| x as f32).collect();
    let weights_sha256 = sha256_hex(&sha256_f32_le(&f32_weights));
    let (_, _, ref_sha) = single_node_exact_sha256(cfg)?;
    if weights_sha256 != ref_sha {
        return Err(format!(
            "E_PARITY_MISMATCH: cluster sha256 {weights_sha256} != single-node {ref_sha}"
        ));
    }
    if effect_exec_count != ledger.len() || ledger.len() != cfg.steps {
        return Err(format!(
            "E_EFFECT_REPEAT: exec={effect_exec_count} unique={} steps={}",
            ledger.len(),
            cfg.steps
        ));
    }
    Ok((
        TrainClusterResult {
            initial_loss,
            final_loss,
            weights_sha256,
            elapsed_ms,
            bytes_tx: accounting.bytes_tx,
            bytes_rx: accounting.bytes_rx,
            recoveries,
            unique_effects_committed: ledger.len(),
            effect_executions: effect_exec_count,
        },
        ref_sha,
    ))
}
