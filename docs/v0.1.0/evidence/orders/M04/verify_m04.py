#!/usr/bin/env python3
"""Independent Python oracle for M04 distributed M03 causal text model training.

Reimplements SplitMix64 initialization, causal multi-head self-attention,
Welford LayerNorm, softmax cross-entropy, backward pass, exact 10^12-scaled
integer gradient AllReduce, AdamW, and f32-LE SHA-256 weight hashing from
scratch, and compares against `crates/slime-cluster` output.
"""

from __future__ import annotations

import hashlib
import math
import struct
import sys

VOCAB = 8
D_MODEL = 4
NUM_HEADS = 2
HEAD_DIM = D_MODEL // NUM_HEADS
SEQ_LEN = 6

EMB_OFF = 0
GAMMA_OFF = 32
BETA_OFF = 36
HW_OFF = 40
HB_OFF = 72
TOTAL_PARAMS = 80
FIXED_SCALE = 1.0e12
MASK64 = (1 << 64) - 1


def round_ties_even(x: float) -> int:
    # Python's built-in round(float) uses IEEE-754 round-half-to-even.
    return round(x)


class SplitMix64:
    def __init__(self, seed: int) -> None:
        self.state = 0x9E3779B97F4A7C15 if seed == 0 else (seed & MASK64)

    def next_u64(self) -> int:
        self.state = (self.state + 0x9E3779B97F4A7C15) & MASK64
        z = self.state
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & MASK64
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & MASK64
        return (z ^ (z >> 31)) & MASK64

    def sym(self, lim: float) -> float:
        u = (self.next_u64() >> 11) / 9007199254740992.0
        return (u * 2.0 - 1.0) * lim


def init_params(seed: int) -> list[float]:
    flat = [0.0] * TOTAL_PARAMS
    re = SplitMix64(seed)
    for i in range(32):
        flat[EMB_OFF + i] = re.sym(0.25)
    for i in range(4):
        flat[GAMMA_OFF + i] = 1.0
        flat[BETA_OFF + i] = 0.0
    lim = math.sqrt(6.0 / (D_MODEL + VOCAB))
    rh = SplitMix64(seed + 13)
    for i in range(32):
        flat[HW_OFF + i] = rh.sym(lim)
    return flat


def sequence_sample(sample_id: int) -> tuple[list[int], list[int]]:
    shift = sample_id % VOCAB
    tokens = [(shift + t) % VOCAB for t in range(SEQ_LEN)]
    targets = [(shift + t + 1) % VOCAB for t in range(SEQ_LEN)]
    return tokens, targets


def sample_grad_fixed(params: list[float], sample_id: int) -> tuple[float, list[int]]:
    tokens, targets = sequence_sample(sample_id)
    x = [0.0] * (SEQ_LEN * D_MODEL)
    for t in range(SEQ_LEN):
        tid = tokens[t]
        for d in range(D_MODEL):
            x[t * D_MODEL + d] = params[EMB_OFF + tid * D_MODEL + d]

    scale = 1.0 / math.sqrt(HEAD_DIM)
    a = [0.0] * (SEQ_LEN * D_MODEL)
    all_probs = [[0.0] * SEQ_LEN for _ in range(NUM_HEADS * SEQ_LEN)]
    for h in range(NUM_HEADS):
        ho = h * HEAD_DIM
        for i in range(SEQ_LEN):
            scores = [0.0] * SEQ_LEN
            max_s = -math.inf
            for j in range(i + 1):
                dot = 0.0
                for d in range(HEAD_DIM):
                    dot += x[i * D_MODEL + ho + d] * x[j * D_MODEL + ho + d]
                s = dot * scale
                scores[j] = s
                if s > max_s:
                    max_s = s
            se = 0.0
            for j in range(i + 1):
                scores[j] = math.exp(scores[j] - max_s)
                se += scores[j]
            for j in range(i + 1):
                p = scores[j] / se
                all_probs[h * SEQ_LEN + i][j] = p
                for d in range(HEAD_DIM):
                    a[i * D_MODEL + ho + d] += p * x[j * D_MODEL + ho + d]

    h_res = [x[i] + a[i] for i in range(SEQ_LEN * D_MODEL)]
    hn = [0.0] * (SEQ_LEN * D_MODEL)
    xhat = [0.0] * (SEQ_LEN * D_MODEL)
    inv_stds = [0.0] * SEQ_LEN
    for r in range(SEQ_LEN):
        mean = 0.0
        m2 = 0.0
        for c in range(D_MODEL):
            v = h_res[r * D_MODEL + c]
            d1 = v - mean
            mean += d1 / (c + 1)
            m2 += d1 * (v - mean)
        inv = 1.0 / math.sqrt(m2 / D_MODEL + 1.0e-5)
        inv_stds[r] = inv
        for c in range(D_MODEL):
            xh = (h_res[r * D_MODEL + c] - mean) * inv
            xhat[r * D_MODEL + c] = xh
            hn[r * D_MODEL + c] = xh * params[GAMMA_OFF + c] + params[BETA_OFF + c]

    loss = 0.0
    d_logits = [0.0] * (SEQ_LEN * VOCAB)
    inv_seq = 1.0 / SEQ_LEN
    for r in range(SEQ_LEN):
        logits = [0.0] * VOCAB
        max_v = -math.inf
        for o in range(VOCAB):
            s = params[HB_OFF + o]
            for k in range(D_MODEL):
                s += hn[r * D_MODEL + k] * params[HW_OFF + o * D_MODEL + k]
            logits[o] = s
            if s > max_v:
                max_v = s
        se = sum(math.exp(lv - max_v) for lv in logits)
        lse = max_v + math.log(se)
        tgt = targets[r]
        loss += (lse - logits[tgt]) * inv_seq
        for o in range(VOCAB):
            p = math.exp(logits[o] - lse)
            d_logits[r * VOCAB + o] = ((p - 1.0) if o == tgt else p) * inv_seq

    g = [0.0] * TOTAL_PARAMS
    d_hn = [0.0] * (SEQ_LEN * D_MODEL)
    for r in range(SEQ_LEN):
        for o in range(VOCAB):
            dl = d_logits[r * VOCAB + o]
            g[HB_OFF + o] += dl
            for k in range(D_MODEL):
                g[HW_OFF + o * D_MODEL + k] += dl * hn[r * D_MODEL + k]
                d_hn[r * D_MODEL + k] += dl * params[HW_OFF + o * D_MODEL + k]

    d_h = [0.0] * (SEQ_LEN * D_MODEL)
    for r in range(SEQ_LEN):
        sg = 0.0
        sgx = 0.0
        for c in range(D_MODEL):
            xh = xhat[r * D_MODEL + c]
            dy = d_hn[r * D_MODEL + c]
            g[GAMMA_OFF + c] += dy * xh
            g[BETA_OFF + c] += dy
            gx = dy * params[GAMMA_OFF + c]
            sg += gx
            sgx += gx * xh
        inv = inv_stds[r]
        for c in range(D_MODEL):
            xh = xhat[r * D_MODEL + c]
            gx = d_hn[r * D_MODEL + c] * params[GAMMA_OFF + c]
            d_h[r * D_MODEL + c] = inv * (gx - (sg + xh * sgx) / D_MODEL)

    dx = list(d_h)
    for h in range(NUM_HEADS):
        ho = h * HEAD_DIM
        for i in range(SEQ_LEN):
            dp = [0.0] * SEQ_LEN
            dot_p_dp = 0.0
            for j in range(i + 1):
                p = all_probs[h * SEQ_LEN + i][j]
                gp = 0.0
                for d in range(HEAD_DIM):
                    dy = d_h[i * D_MODEL + ho + d]
                    dx[j * D_MODEL + ho + d] += p * dy
                    gp += dy * x[j * D_MODEL + ho + d]
                dp[j] = gp
                dot_p_dp += p * gp
            for j in range(i + 1):
                ds = all_probs[h * SEQ_LEN + i][j] * (dp[j] - dot_p_dp) * scale
                for d in range(HEAD_DIM):
                    dx[i * D_MODEL + ho + d] += ds * x[j * D_MODEL + ho + d]
                    dx[j * D_MODEL + ho + d] += ds * x[i * D_MODEL + ho + d]

    for t in range(SEQ_LEN):
        tid = tokens[t]
        for d in range(D_MODEL):
            g[EMB_OFF + tid * D_MODEL + d] += dx[t * D_MODEL + d]

    return loss, [round_ties_even(v * FIXED_SCALE) for v in g]


def train_reference(seed: int, steps: int, total_batch: int, lr: float, world_size: int) -> tuple[float, float, str]:
    assert total_batch % world_size == 0
    shard = total_batch // world_size
    params = init_params(seed)
    adam_m = [0.0] * TOTAL_PARAMS
    adam_v = [0.0] * TOTAL_PARAMS
    initial_loss = 0.0
    final_loss = 0.0
    for step in range(steps):
        rank_grads: list[list[int]] = []
        loss_sum = 0.0
        for r in range(world_size):
            g_acc = [0] * TOTAL_PARAMS
            for sid in range(r * shard, (r + 1) * shard):
                ls, gq = sample_grad_fixed(params, sid)
                loss_sum += ls
                for i in range(TOTAL_PARAMS):
                    g_acc[i] += gq[i]
            rank_grads.append(g_acc)
        reduced = [0] * TOTAL_PARAMS
        for g_acc in rank_grads:
            for i in range(TOTAL_PARAMS):
                reduced[i] += g_acc[i]
        step_loss = loss_sum / total_batch
        if step == 0:
            initial_loss = step_loss
        final_loss = step_loss

        t = step + 1.0
        bc1 = 1.0 - (0.9 ** t)
        bc2 = 1.0 - (0.999 ** t)
        inv_b = 1.0 / total_batch
        for i in range(TOTAL_PARAMS):
            g = (reduced[i] / FIXED_SCALE) * inv_b
            adam_m[i] = 0.9 * adam_m[i] + 0.1 * g
            adam_v[i] = 0.999 * adam_v[i] + 0.001 * g * g
            params[i] -= lr * (adam_m[i] / bc1) / (math.sqrt(adam_v[i] / bc2) + 1.0e-8)

    raw_f32 = b"".join(struct.pack("<f", p) for p in params)
    digest = hashlib.sha256(raw_f32).hexdigest()
    return initial_loss, final_loss, digest


def main() -> int:
    # Parity config (matches m03_text_model_exact_hash_parity_across_1_2_4_processes_and_kill_recovery).
    l0_1, ln_1, h1 = train_reference(2026, 60, 8, 0.08, 1)
    _, _, h2 = train_reference(2026, 60, 8, 0.08, 2)
    _, _, h4 = train_reference(2026, 60, 8, 0.08, 4)
    assert h1 == h2 == h4, f"partition mismatch: {h1} {h2} {h4}"
    print(f"ORACLE_PARITY_60 sha256={h1} loss0={l0_1:.6f} lossN={ln_1:.6f}")

    # Scale config (8 steps).
    _, _, hs1 = train_reference(2026, 8, 8, 0.08, 1)
    _, _, hs4 = train_reference(2026, 8, 8, 0.08, 4)
    assert hs1 == hs4, f"scale partition mismatch: {hs1} {hs4}"
    print(f"ORACLE_SCALE_8 sha256={hs1}")

    if len(sys.argv) == 3:
        exp_p, exp_s = sys.argv[1], sys.argv[2]
        assert h1 == exp_p, f"parity hash mismatch: oracle={h1} rust={exp_p}"
        assert hs1 == exp_s, f"scale hash mismatch: oracle={hs1} rust={exp_s}"
        print("ORACLE_CROSS_LANG_EXACT_MATCH")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
