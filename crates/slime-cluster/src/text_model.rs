//! Distributed M03 causal text model (`vocab=8, d_model=4, num_heads=2, seq=6`,
//! Embedding + Causal MHA + Residual + LayerNorm + LM-head + AdamW) running
//! over real OS worker processes (`slime-cluster-worker`) connected via TCP
//! loopback with exact `i128` gradient exchange, snapshot recovery, worker
//! kill/respawn, and idempotent effect execution.

use crate::collectives::{all_reduce_exact_sum_i128, f64_to_fixed, fixed_to_f64};
use crate::effect_log::{CheckpointSnapshot, EffectId, EffectLedger};
use crate::sha256::{sha256_f32_le, sha256_hex};
use crate::wire::{read_frame, write_frame, Frame, FrameType, LinkAccounting};
use std::collections::BTreeSet;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub const VOCAB: usize = 8;
pub const D_MODEL: usize = 4;
pub const NUM_HEADS: usize = 2;
pub const HEAD_DIM: usize = D_MODEL / NUM_HEADS;
pub const SEQ_LEN: usize = 6;

// Flat layout: emb[8*4=32], gamma[4], beta[4], head_w[8*4=32], head_b[8] => 80 params.
pub const EMB_OFF: usize = 0;
pub const GAMMA_OFF: usize = 32;
pub const BETA_OFF: usize = 36;
pub const HW_OFF: usize = 40;
pub const HB_OFF: usize = 72;
pub const TOTAL_PARAMS: usize = 80;

#[derive(Debug, Clone)]
pub struct M03TextParams {
    pub flat: Vec<f64>,
}

pub type M03TextModel = M03TextParams;

struct SplitMix64(u64);
impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 { 0x9e3779b97f4a7c15 } else { seed })
    }
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn sym(&mut self, lim: f64) -> f64 {
        let u = (self.next_u64() >> 11) as f64 / 9007199254740992.0;
        (u * 2.0 - 1.0) * lim
    }
}

pub fn init_m03_text_model(seed: u64) -> M03TextParams {
    let mut flat = vec![0.0f64; TOTAL_PARAMS];
    let mut re = SplitMix64::new(seed);
    for i in 0..32 {
        flat[EMB_OFF + i] = re.sym(0.25);
    }
    for i in 0..4 {
        flat[GAMMA_OFF + i] = 1.0;
        flat[BETA_OFF + i] = 0.0;
    }
    let lim = (6.0f64 / (D_MODEL + VOCAB) as f64).sqrt();
    let mut rh = SplitMix64::new(seed + 13);
    for i in 0..32 {
        flat[HW_OFF + i] = rh.sym(lim);
    }
    M03TextParams { flat }
}

/// Generates a deterministic sequence sample `(tokens, targets)` for `sample_id`.
pub fn sequence_sample(sample_id: usize) -> ([u32; SEQ_LEN], [u32; SEQ_LEN]) {
    let shift = (sample_id % VOCAB) as u32;
    let mut tokens = [0u32; SEQ_LEN];
    let mut targets = [0u32; SEQ_LEN];
    for t in 0..SEQ_LEN {
        tokens[t] = (shift + t as u32) % VOCAB as u32;
        targets[t] = (shift + t as u32 + 1) % VOCAB as u32;
    }
    (tokens, targets)
}

/// Computes `(loss_sum_f64, grad_sum_i128)` for one single example.
/// Note: returns **unnormalized** sum scaled to exact `i128` so summing across
/// any partition of a batch onto 1, 2, or 4 machines is strictly invariant!
pub fn sample_grad_i128(params: &[f64], sample_id: usize, extra_iters: usize) -> Result<(f64, Vec<i128>), String> {
    let (tokens, targets) = sequence_sample(sample_id);
    // Optional repeated evaluation models heavy transformer micro-batch compute for scaling tests.
    let mut last_loss = 0.0f64;
    let mut last_grad = vec![0.0f64; TOTAL_PARAMS];
    let reps = extra_iters.max(1);
    for _ in 0..reps {
        let mut x = [0.0f64; SEQ_LEN * D_MODEL];
        for t in 0..SEQ_LEN {
            let id = tokens[t] as usize;
            for d in 0..D_MODEL {
                x[t * D_MODEL + d] = params[EMB_OFF + id * D_MODEL + d];
            }
        }
        // Causal multi-head self-attention forward (Q=K=V=x matching M03 train_text_model).
        let scale = 1.0 / (HEAD_DIM as f64).sqrt();
        let mut a = [0.0f64; SEQ_LEN * D_MODEL];
        let mut all_probs = [[0.0f64; SEQ_LEN]; NUM_HEADS * SEQ_LEN];
        for h in 0..NUM_HEADS {
            let ho = h * HEAD_DIM;
            for i in 0..SEQ_LEN {
                let mut scores = [0.0f64; SEQ_LEN];
                let mut max_s = f64::NEG_INFINITY;
                for j in 0..=i {
                    let mut dot = 0.0;
                    for d in 0..HEAD_DIM {
                        dot += x[i * D_MODEL + ho + d] * x[j * D_MODEL + ho + d];
                    }
                    let s = dot * scale;
                    scores[j] = s;
                    if s > max_s {
                        max_s = s;
                    }
                }
                let mut se = 0.0;
                for sc in scores.iter_mut().take(i + 1) {
                    *sc = (*sc - max_s).exp();
                    se += *sc;
                }
                for j in 0..=i {
                    let p = scores[j] / se;
                    all_probs[h * SEQ_LEN + i][j] = p;
                    for d in 0..HEAD_DIM {
                        a[i * D_MODEL + ho + d] += p * x[j * D_MODEL + ho + d];
                    }
                }
            }
        }
        let mut h_res = [0.0f64; SEQ_LEN * D_MODEL];
        for i in 0..SEQ_LEN * D_MODEL {
            h_res[i] = x[i] + a[i];
        }
        // LayerNorm forward (Welford).
        let mut hn = [0.0f64; SEQ_LEN * D_MODEL];
        let mut xhat = [0.0f64; SEQ_LEN * D_MODEL];
        let mut inv_stds = [0.0f64; SEQ_LEN];
        for r in 0..SEQ_LEN {
            let mut mean = 0.0;
            let mut m2 = 0.0;
            for c in 0..D_MODEL {
                let v = h_res[r * D_MODEL + c];
                let d1 = v - mean;
                mean += d1 / (c + 1) as f64;
                m2 += d1 * (v - mean);
            }
            let inv = 1.0 / (m2 / D_MODEL as f64 + 1.0e-5).sqrt();
            inv_stds[r] = inv;
            for c in 0..D_MODEL {
                let xh = (h_res[r * D_MODEL + c] - mean) * inv;
                xhat[r * D_MODEL + c] = xh;
                hn[r * D_MODEL + c] = xh * params[GAMMA_OFF + c] + params[BETA_OFF + c];
            }
        }
        // LM head + Softmax Cross-Entropy (averaged over SEQ_LEN tokens).
        let mut loss = 0.0;
        let mut d_logits = [0.0f64; SEQ_LEN * VOCAB];
        let inv_seq = 1.0 / SEQ_LEN as f64;
        for r in 0..SEQ_LEN {
            let mut logits = [0.0f64; VOCAB];
            let mut max_v = f64::NEG_INFINITY;
            for o in 0..VOCAB {
                let mut s = params[HB_OFF + o];
                for k in 0..D_MODEL {
                    s += hn[r * D_MODEL + k] * params[HW_OFF + o * D_MODEL + k];
                }
                logits[o] = s;
                if s > max_v {
                    max_v = s;
                }
            }
            let mut se = 0.0;
            for &lv in &logits {
                se += (lv - max_v).exp();
            }
            let lse = max_v + se.ln();
            let tgt = targets[r] as usize;
            loss += (lse - logits[tgt]) * inv_seq;
            for o in 0..VOCAB {
                let p = (logits[o] - lse).exp();
                d_logits[r * VOCAB + o] = if o == tgt { p - 1.0 } else { p } * inv_seq;
            }
        }
        last_loss = loss;
        // Backward.
        let mut g = vec![0.0f64; TOTAL_PARAMS];
        let mut d_hn = [0.0f64; SEQ_LEN * D_MODEL];
        for r in 0..SEQ_LEN {
            for o in 0..VOCAB {
                let dl = d_logits[r * VOCAB + o];
                g[HB_OFF + o] += dl;
                for k in 0..D_MODEL {
                    g[HW_OFF + o * D_MODEL + k] += dl * hn[r * D_MODEL + k];
                    d_hn[r * D_MODEL + k] += dl * params[HW_OFF + o * D_MODEL + k];
                }
            }
        }
        let mut d_h = [0.0f64; SEQ_LEN * D_MODEL];
        for r in 0..SEQ_LEN {
            let mut sg = 0.0;
            let mut sgx = 0.0;
            for c in 0..D_MODEL {
                let xh = xhat[r * D_MODEL + c];
                let dy = d_hn[r * D_MODEL + c];
                g[GAMMA_OFF + c] += dy * xh;
                g[BETA_OFF + c] += dy;
                let gx = dy * params[GAMMA_OFF + c];
                sg += gx;
                sgx += gx * xh;
            }
            let inv = inv_stds[r];
            for c in 0..D_MODEL {
                let xh = xhat[r * D_MODEL + c];
                let gx = d_hn[r * D_MODEL + c] * params[GAMMA_OFF + c];
                d_h[r * D_MODEL + c] = inv * (gx - (sg + xh * sgx) / D_MODEL as f64);
            }
        }
        let mut dx = d_h;
        for h in 0..NUM_HEADS {
            let ho = h * HEAD_DIM;
            for i in 0..SEQ_LEN {
                let mut dp = [0.0f64; SEQ_LEN];
                let mut dot_p_dp = 0.0;
                for j in 0..=i {
                    let p = all_probs[h * SEQ_LEN + i][j];
                    let mut gp = 0.0;
                    for d in 0..HEAD_DIM {
                        let dy = d_h[i * D_MODEL + ho + d];
                        dx[j * D_MODEL + ho + d] += p * dy;
                        gp += dy * x[j * D_MODEL + ho + d];
                    }
                    dp[j] = gp;
                    dot_p_dp += p * gp;
                }
                for j in 0..=i {
                    let ds = all_probs[h * SEQ_LEN + i][j] * (dp[j] - dot_p_dp) * scale;
                    for d in 0..HEAD_DIM {
                        dx[i * D_MODEL + ho + d] += ds * x[j * D_MODEL + ho + d];
                        dx[j * D_MODEL + ho + d] += ds * x[i * D_MODEL + ho + d];
                    }
                }
            }
        }
        for t in 0..SEQ_LEN {
            let id = tokens[t] as usize;
            for d in 0..D_MODEL {
                g[EMB_OFF + id * D_MODEL + d] += dx[t * D_MODEL + d];
            }
        }
        last_grad = g;
    }

    let mut q = Vec::with_capacity(TOTAL_PARAMS);
    for v in last_grad {
        q.push(f64_to_fixed(v)?);
    }
    Ok((last_loss, q))
}

pub fn batch_micro_gradients_i128(
    params: &[f64],
    sample_start: usize,
    sample_end: usize,
    extra_iters: usize,
) -> Result<(f64, Vec<i128>), String> {
    let mut loss_sum = 0.0;
    let mut grad_sum = vec![0i128; TOTAL_PARAMS];
    for sid in sample_start..sample_end {
        let (l, g) = sample_grad_i128(params, sid, extra_iters)?;
        loss_sum += l;
        for i in 0..TOTAL_PARAMS {
            grad_sum[i] = grad_sum[i]
                .checked_add(g[i])
                .ok_or("E_FIXED_OVERFLOW: micro-batch sum overflow")?;
        }
    }
    Ok((loss_sum, grad_sum))
}

pub fn encode_shard_request(
    step: u64,
    sample_start: usize,
    sample_end: usize,
    extra_iters: usize,
    params: &[f64],
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(8 + 8 + 8 + 8 + params.len() * 8);
    buf.extend_from_slice(&step.to_le_bytes());
    buf.extend_from_slice(&(sample_start as u64).to_le_bytes());
    buf.extend_from_slice(&(sample_end as u64).to_le_bytes());
    buf.extend_from_slice(&(extra_iters as u64).to_le_bytes());
    for &p in params {
        buf.extend_from_slice(&p.to_le_bytes());
    }
    buf
}

pub fn decode_shard_request(raw: &[u8]) -> Result<(u64, usize, usize, usize, Vec<f64>), String> {
    if raw.len() != 32 + TOTAL_PARAMS * 8 {
        return Err("E_BAD_SHARD_REQ".to_string());
    }
    let step = u64::from_le_bytes(raw[0..8].try_into().expect("8-byte step"));
    let s0 = u64::from_le_bytes(raw[8..16].try_into().expect("8-byte s0")) as usize;
    let s1 = u64::from_le_bytes(raw[16..24].try_into().expect("8-byte s1")) as usize;
    let extra = u64::from_le_bytes(raw[24..32].try_into().expect("8-byte extra")) as usize;
    if s0 >= s1 || extra == 0 {
        return Err("E_BAD_SHARD_REQ: invalid slice or extra_iters".to_string());
    }
    let mut params = Vec::with_capacity(TOTAL_PARAMS);
    for i in 0..TOTAL_PARAMS {
        let o = 32 + i * 8;
        let x = f64::from_le_bytes(raw[o..o + 8].try_into().expect("8-byte param"));
        if !x.is_finite() {
            return Err("E_NON_FINITE_PARAM".to_string());
        }
        params.push(x);
    }
    Ok((step, s0, s1, extra, params))
}

pub fn encode_grad_response(loss_sum: f64, grad_i128: &[i128]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(8 + grad_i128.len() * 16);
    buf.extend_from_slice(&loss_sum.to_le_bytes());
    for &g in grad_i128 {
        buf.extend_from_slice(&g.to_le_bytes());
    }
    buf
}

pub fn decode_grad_response(raw: &[u8]) -> Result<(f64, Vec<i128>), String> {
    if raw.len() != 8 + TOTAL_PARAMS * 16 {
        return Err("E_BAD_GRAD_RESP".to_string());
    }
    let loss_sum = f64::from_le_bytes(raw[0..8].try_into().expect("8-byte loss"));
    if !loss_sum.is_finite() {
        return Err("E_NON_FINITE_LOSS".to_string());
    }
    let mut g = Vec::with_capacity(TOTAL_PARAMS);
    for i in 0..TOTAL_PARAMS {
        let o = 8 + i * 16;
        g.push(i128::from_le_bytes(raw[o..o + 16].try_into().expect("16-byte grad")));
    }
    Ok((loss_sum, g))
}

#[derive(Debug, Clone)]
pub struct TrainClusterConfig {
    pub seed: u64,
    pub steps: usize,
    pub total_batch: usize,
    pub world_size: usize,
    pub lr: f64,
    pub extra_iters: usize,
    /// Steps at which to intentionally SIGKILL one worker and recover from the last snapshot.
    pub kill_steps: Vec<usize>,
}

#[derive(Debug, Clone)]
pub struct TrainClusterResult {
    pub initial_loss: f64,
    pub final_loss: f64,
    pub weights_sha256: String,
    pub elapsed_ms: f64,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    pub recoveries: usize,
    pub unique_effects_committed: usize,
    pub effect_executions: usize,
}

fn spawn_workers(
    worker_bin: &Path,
    world_size: usize,
) -> Result<(Vec<Child>, Vec<std::net::TcpStream>), String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    listener
        .set_nonblocking(false)
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let mut children = Vec::with_capacity(world_size);
    let mut streams = Vec::with_capacity(world_size);
    for rank in 0..world_size {
        let child = Command::new(worker_bin)
            .arg(addr.to_string())
            .arg(rank.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("spawn worker {rank}: {e}"))?;
        let (stream, _) = listener.accept().map_err(|e| e.to_string())?;
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .map_err(|e| e.to_string())?;
        stream
            .set_nodelay(true)
            .map_err(|e| e.to_string())?;
        children.push(child);
        streams.push(stream);
    }
    Ok((children, streams))
}

fn shutdown_workers(children: &mut [Child], streams: &mut [std::net::TcpStream], epoch: u64) {
    for (r, st) in streams.iter_mut().enumerate() {
        let _ = write_frame(
            st,
            &Frame {
                frame_type: FrameType::Shutdown,
                epoch,
                rank: r as u32,
                seq: u64::MAX,
                payload: Vec::new(),
            },
        );
    }
    for c in children.iter_mut() {
        let _ = c.wait();
    }
}

struct WorkerPool {
    children: Vec<Child>,
    streams: Vec<std::net::TcpStream>,
}

impl WorkerPool {
    fn kill_all(&mut self) {
        for c in &mut self.children {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.children.clear();
        self.streams.clear();
    }

    fn shutdown(mut self, epoch: u64) {
        shutdown_workers(&mut self.children, &mut self.streams, epoch);
        self.children.clear();
        self.streams.clear();
    }
}

impl Drop for WorkerPool {
    fn drop(&mut self) {
        for c in &mut self.children {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

pub fn run_cluster_training_with_faults(
    worker_bin: &Path,
    snapshot_path: &Path,
    cfg: &TrainClusterConfig,
) -> Result<TrainClusterResult, String> {
    if cfg.steps == 0
        || !cfg.lr.is_finite()
        || cfg.lr <= 0.0
        || cfg.world_size == 0
        || cfg.total_batch == 0
        || !cfg.total_batch.is_multiple_of(cfg.world_size)
    {
        return Err("E_INVALID_SHARD: invalid steps/lr or total_batch not divisible by world_size".to_string());
    }
    let shard = cfg.total_batch / cfg.world_size;
    let kill_set: BTreeSet<usize> = cfg.kill_steps.iter().copied().collect();

    let mut params = init_m03_text_model(cfg.seed).flat;
    let mut adam_m = vec![0.0f64; TOTAL_PARAMS];
    let mut adam_v = vec![0.0f64; TOTAL_PARAMS];
    let mut epoch = 1u64;
    let mut ledger = EffectLedger::default();
    let mut effect_exec_count = 0usize;
    let mut accounting = LinkAccounting::default();
    let mut recoveries = 0usize;

    let (children, streams) = spawn_workers(worker_bin, cfg.world_size)?;
    let mut pool = WorkerPool { children, streams };
    // Save initial snapshot at step 0.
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
    let mut killed_once: BTreeSet<usize> = BTreeSet::new();

    while step < cfg.steps {
        // Optional deterministic fault injection: SIGKILL one worker, fence old epoch,
        // restore last verified atomic snapshot, and respawn replacement worker pool.
        if kill_set.contains(&step) && killed_once.insert(step) {
            let victim = step % cfg.world_size;
            let _ = pool.children[victim].kill();
            let _ = pool.children[victim].wait();
            pool.kill_all();
            epoch += 1;
            recoveries += 1;
            let snap = CheckpointSnapshot::load_verified(snapshot_path)?;
            step = snap.step as usize;
            params = snap.weights;
            adam_m = snap.adam_m;
            adam_v = snap.adam_v;
            ledger = EffectLedger::from_ids(snap.committed_effects);
            let (next_children, next_streams) = spawn_workers(worker_bin, cfg.world_size)?;
            pool = WorkerPool {
                children: next_children,
                streams: next_streams,
            };
            // Re-attempt an already committed effect on step-1 (if any) to prove zero repeat!
            if step > 0 {
                let prev_id = EffectId {
                    step: (step - 1) as u64,
                    kind: "audit_log".to_string(),
                    key: format!("step-{}", step - 1),
                };
                ledger.execute_once(prev_id, || effect_exec_count += 1);
            }
        }

        // Dispatch all workers concurrently over real TCP loopback.
        for (r, st) in pool.streams.iter_mut().enumerate().take(cfg.world_size) {
            let req = Frame {
                frame_type: FrameType::AssignShard,
                epoch,
                rank: r as u32,
                seq: step as u64,
                payload: encode_shard_request(
                    step as u64,
                    r * shard,
                    (r + 1) * shard,
                    cfg.extra_iters,
                    &params,
                ),
            };
            let n = write_frame(st, &req).map_err(|e| e.to_string())?;
            accounting.record_tx("coord", &format!("rank-{r}"), n);
        }

        let mut rank_grads = Vec::with_capacity(cfg.world_size);
        let mut step_loss_sum = 0.0;
        for (r, st) in pool.streams.iter_mut().enumerate().take(cfg.world_size) {
            let (resp, n) = read_frame(st).map_err(|e| e.to_string())?;
            accounting.fence_frame(&resp, epoch, cfg.world_size as u32).map_err(|e| e.to_string())?;
            if resp.frame_type != FrameType::GradFixedI128
                || resp.rank != r as u32
                || resp.seq != step as u64
            {
                return Err(format!(
                    "E_PROTOCOL_MISMATCH: expected GradFixedI128 rank={r} seq={step}, got {:?} rank={} seq={}",
                    resp.frame_type, resp.rank, resp.seq
                ));
            }
            accounting.record_rx(&format!("rank-{r}"), "coord", n);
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

        let t = (step + 1) as f64;
        let bc1 = 1.0 - 0.9f64.powf(t);
        let bc2 = 1.0 - 0.999f64.powf(t);
        let inv_b = 1.0 / cfg.total_batch as f64;
        for i in 0..TOTAL_PARAMS {
            let g = fixed_to_f64(reduced[i]) * inv_b;
            adam_m[i] = 0.9 * adam_m[i] + 0.1 * g;
            adam_v[i] = 0.999 * adam_v[i] + 0.001 * g * g;
            params[i] -= cfg.lr * (adam_m[i] / bc1) / ((adam_v[i] / bc2).sqrt() + 1.0e-8);
        }

        // Commit one idempotent step effect.
        let ef_id = EffectId {
            step: step as u64,
            kind: "audit_log".to_string(),
            key: format!("step-{step}"),
        };
        ledger.execute_once(ef_id, || effect_exec_count += 1);
        step += 1;

        // Atomic snapshot every step so recovery always resumes cleanly without repeating effects.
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
    pool.shutdown(epoch);

    let f32_weights: Vec<f32> = params.iter().map(|&x| x as f32).collect();
    let weights_sha256 = sha256_hex(&sha256_f32_le(&f32_weights));
    Ok(TrainClusterResult {
        initial_loss,
        final_loss,
        weights_sha256,
        elapsed_ms,
        bytes_tx: accounting.bytes_tx,
        bytes_rx: accounting.bytes_rx,
        recoveries,
        unique_effects_committed: ledger.len(),
        effect_executions: effect_exec_count,
    })
}

/// Runs distributed M03 training over configurable `--bind` or explicit remote `--peers`
/// with mandatory authenticated/encrypted `SLMCLST2` framing and mutual peer identity proof.
pub fn run_cluster_training_with_auth(
    worker_bin: &Path,
    bind_addr: &str,
    external_peers: &[String],
    auth_key_hex: &str,
    cfg: &TrainClusterConfig,
) -> Result<TrainClusterResult, String> {
    use crate::auth::{
        peer_auth_proof, read_frame_v2_expected_dir, try_fresh_session_challenge,
        verify_peer_auth_proof, write_frame_v2_dir, SessionKey, DIR_C2W, DIR_W2C,
    };
    if cfg.steps == 0
        || !cfg.lr.is_finite()
        || cfg.lr <= 0.0
        || cfg.world_size == 0
        || cfg.total_batch == 0
        || !cfg.total_batch.is_multiple_of(cfg.world_size)
    {
        return Err("E_INVALID_SHARD: invalid steps/lr or total_batch not divisible by world_size".to_string());
    }
    let master_key = SessionKey::from_hex(auth_key_hex)?;
    let shard = cfg.total_batch / cfg.world_size;

    let mut children: Vec<Child> = Vec::new();
    let mut streams: Vec<std::net::TcpStream> = Vec::with_capacity(cfg.world_size);
    if !external_peers.is_empty() {
        if external_peers.len() != cfg.world_size {
            return Err("E_PEER_COUNT: external_peers must match world_size".to_string());
        }
        for peer in external_peers {
            let st = std::net::TcpStream::connect(peer).map_err(|e| format!("connect {peer}: {e}"))?;
            st.set_read_timeout(Some(Duration::from_secs(10))).map_err(|e| e.to_string())?;
            st.set_nodelay(true).map_err(|e| e.to_string())?;
            streams.push(st);
        }
    } else {
        let listener = TcpListener::bind(bind_addr).map_err(|e| format!("bind {bind_addr}: {e}"))?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        for rank in 0..cfg.world_size {
            let child = Command::new(worker_bin)
                .args([
                    "--connect",
                    &addr.to_string(),
                    "--rank",
                    &rank.to_string(),
                    "--auth-key-hex",
                    auth_key_hex,
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn()
                .map_err(|e| format!("spawn auth worker {rank}: {e}"))?;
            let (st, _) = listener.accept().map_err(|e| e.to_string())?;
            st.set_read_timeout(Some(Duration::from_secs(10))).map_err(|e| e.to_string())?;
            st.set_nodelay(true).map_err(|e| e.to_string())?;
            children.push(child);
            streams.push(st);
        }
    }
    let mut pool = WorkerPool { children, streams };
    let epoch = 1u64;
    let mut accounting = LinkAccounting::default();
    let mut session_keys: Vec<SessionKey> = Vec::with_capacity(cfg.world_size);

    // Mutual peer authentication challenge handshake (SLMCLST2) with per-session derived keys.
    for (r, st) in pool.streams.iter_mut().enumerate() {
        let challenge = try_fresh_session_challenge(r as u32, cfg.seed)?;
        let proof = peer_auth_proof(&master_key, &format!("coord->rank-{r}"), &challenge);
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
        let n = write_frame_v2_dir(st, &hs, &master_key, DIR_C2W).map_err(|e| e.to_string())?;
        accounting.record_tx("coord", &format!("rank-{r}"), n);
        let (ack, nr) = read_frame_v2_expected_dir(st, &master_key, Some(DIR_W2C)).map_err(|e| e.to_string())?;
        if ack.frame_type != FrameType::Ack || ack.rank != r as u32 || ack.epoch != epoch || ack.seq != hs.seq {
            return Err("E_AUTH_HANDSHAKE: bad worker ack header".to_string());
        }
        verify_peer_auth_proof(&master_key, &format!("rank-{r}->coord"), &challenge, &ack.payload)
            .map_err(|e| format!("E_AUTH_HANDSHAKE: {e}"))?;
        accounting.record_rx(&format!("rank-{r}"), "coord", nr);
        session_keys.push(master_key.derive_session(&challenge));
    }

    let mut params = init_m03_text_model(cfg.seed).flat;
    let mut adam_m = vec![0.0f64; TOTAL_PARAMS];
    let mut adam_v = vec![0.0f64; TOTAL_PARAMS];
    let mut initial_loss = 0.0;
    let mut final_loss = 0.0;
    let t0 = Instant::now();

    for step in 0..cfg.steps {
        let seq = (step + 1) as u64; // seq 0 was handshake; strictly unique nonce per frame
        for (r, st) in pool.streams.iter_mut().enumerate().take(cfg.world_size) {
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
            let n = write_frame_v2_dir(st, &req, &session_keys[r], DIR_C2W).map_err(|e| e.to_string())?;
            accounting.record_tx("coord", &format!("rank-{r}"), n);
        }
        let mut rank_grads = Vec::with_capacity(cfg.world_size);
        let mut step_loss_sum = 0.0;
        for (r, st) in pool.streams.iter_mut().enumerate().take(cfg.world_size) {
            let (resp, nr) = read_frame_v2_expected_dir(st, &session_keys[r], Some(DIR_W2C)).map_err(|e| e.to_string())?;
            accounting.fence_frame(&resp, epoch, cfg.world_size as u32).map_err(|e| e.to_string())?;
            if resp.frame_type != FrameType::GradFixedI128 || resp.rank != r as u32 || resp.seq != seq {
                return Err("E_PROTOCOL_MISMATCH: auth response mismatch".to_string());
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
        let t = (step + 1) as f64;
        let bc1 = 1.0 - 0.9f64.powf(t);
        let bc2 = 1.0 - 0.999f64.powf(t);
        let inv_b = 1.0 / cfg.total_batch as f64;
        for i in 0..TOTAL_PARAMS {
            let g = fixed_to_f64(reduced[i]) * inv_b;
            adam_m[i] = 0.9 * adam_m[i] + 0.1 * g;
            adam_v[i] = 0.999 * adam_v[i] + 0.001 * g * g;
            params[i] -= cfg.lr * (adam_m[i] / bc1) / ((adam_v[i] / bc2).sqrt() + 1.0e-8);
        }
    }

    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    for (r, st) in pool.streams.iter_mut().enumerate() {
        let _ = write_frame_v2_dir(
            st,
            &Frame {
                frame_type: FrameType::Shutdown,
                epoch,
                rank: r as u32,
                seq: u64::MAX,
                payload: Vec::new(),
            },
            &session_keys[r],
            DIR_C2W,
        );
    }
    for c in &mut pool.children {
        let _ = c.wait();
    }
    pool.children.clear();
    pool.streams.clear();

    let f32_weights: Vec<f32> = params.iter().map(|&x| x as f32).collect();
    let weights_sha256 = sha256_hex(&sha256_f32_le(&f32_weights));
    Ok(TrainClusterResult {
        initial_loss,
        final_loss,
        weights_sha256,
        elapsed_ms,
        bytes_tx: accounting.bytes_tx,
        bytes_rx: accounting.bytes_rx,
        recoveries: 0,
        unique_effects_committed: cfg.steps,
        effect_executions: cfg.steps,
    })
}
