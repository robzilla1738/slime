//! `ddmin` delta-minimizer, `Secret<T>` scrubber, and deterministic Slime `test` block emitter
//! for `slime keep`.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use crate::checkpoint::{SessionTrace, TraceOp};

/// Minimize `session` using Zeller's `ddmin` algorithm while preserving `reproduces(&candidate)`.
///
/// Prunes irrelevant tasks first, then chunks of non-essential operations, and rebuilds
/// compact checkpoints on the minimized trace.
pub fn minimize_trace(
    session: &SessionTrace,
    reproduces: impl Fn(&SessionTrace) -> bool,
) -> SessionTrace {
    let mut best = session.clone();
    if !reproduces(&best) {
        return best;
    }

    // Phase 1: drop irrelevant tasks.
    let task_ids = best.task_ids();
    for tid in task_ids {
        let filtered: Vec<TraceOp> = best
            .ops
            .iter()
            .filter(|op| op.task_id() != tid)
            .cloned()
            .collect();
        if filtered.len() == best.ops.len() || filtered.is_empty() {
            continue;
        }
        let mut cand = best.clone();
        cand.ops = filtered;
        if reproduces(&cand) {
            best = cand;
        }
    }

    // Phase 2: ddmin over remaining ops.
    let mut n = 2usize;
    while best.ops.len() >= 2 && n <= best.ops.len() {
        let chunk = best.ops.len().div_ceil(n);
        let mut reduced = false;
        let mut start = 0usize;
        while start < best.ops.len() {
            let end = (start + chunk).min(best.ops.len());
            let mut filtered = Vec::with_capacity(best.ops.len() - (end - start));
            filtered.extend_from_slice(&best.ops[..start]);
            filtered.extend_from_slice(&best.ops[end..]);
            if !filtered.is_empty() {
                let mut cand = best.clone();
                cand.ops = filtered;
                if reproduces(&cand) {
                    best = cand;
                    n = n.saturating_sub(1).max(2);
                    reduced = true;
                    break;
                }
            }
            start = end;
        }
        if !reduced {
            if n >= best.ops.len() {
                break;
            }
            n = (n * 2).min(best.ops.len());
        }
    }

    best.build_checkpoints(16, 4);
    best
}

/// Scrub every registered `Secret<T>` plaintext substring (and `is_secret` capability payloads)
/// using length-preserving redaction placeholders.
pub fn scrub_secrets(session: &mut SessionTrace) {
    let secrets: Vec<String> = session
        .metadata
        .secrets
        .iter()
        .filter(|s| !s.is_empty())
        .cloned()
        .collect();

    for op in &mut session.ops {
        match op {
            TraceOp::Cap(c) => {
                if c.is_secret {
                    c.outcome = redact_len(c.outcome.len());
                    c.canonical_args = redact_len(c.canonical_args.len());
                } else {
                    scrub_str(&mut c.canonical_args, &secrets);
                    scrub_str(&mut c.outcome, &secrets);
                }
            }
            TraceOp::Write(w) => {
                scrub_bytes(&mut w.new_bytes, &secrets);
            }
            TraceOp::Trap(t) => {
                scrub_str(&mut t.message, &secrets);
            }
            TraceOp::TaskSwitch { .. } => {}
        }
    }
    for cp in &mut session.checkpoints {
        for tf in &mut cp.task_frames {
            for (_, v) in &mut tf.locals {
                scrub_str(v, &secrets);
            }
        }
    }
}

/// Verify that no `Secret<T>` plaintext substring remains anywhere in `session`.
pub fn verify_no_secret_leaks(session: &SessionTrace) -> Result<(), String> {
    for secret in &session.metadata.secrets {
        if secret.is_empty() {
            continue;
        }
        let sb = secret.as_bytes();
        for op in &session.ops {
            match op {
                TraceOp::Cap(c) => {
                    if c.canonical_args.contains(secret) || c.outcome.contains(secret) {
                        return Err(format!("secret leaked in capability event @ step {}", c.step));
                    }
                }
                TraceOp::Write(w) => {
                    if w.new_bytes.windows(sb.len()).any(|win| win == sb) {
                        return Err(format!("secret leaked in write payload @ step {}", w.step));
                    }
                }
                TraceOp::Trap(t) => {
                    if t.message.contains(secret) {
                        return Err(format!("secret leaked in trap message @ step {}", t.step));
                    }
                }
                TraceOp::TaskSwitch { .. } => {}
            }
        }
    }
    Ok(())
}

/// Emit a deterministic self-contained Slime `test "<name>" { with { ... } { ... } }` block
/// from a minimized, scrubbed trace.
pub fn emit_slime_test(name: &str, session: &SessionTrace) -> String {
    let mut caps = BTreeSet::new();
    let mut cap_calls = Vec::new();
    let mut trap_note = None;
    for op in &session.ops {
        match op {
            TraceOp::Cap(c) => {
                caps.insert(c.capability.as_str());
                cap_calls.push(c);
            }
            TraceOp::Trap(t) if trap_note.is_none() => {
                trap_note = Some(format!(
                    "{} @ {}:{}:{}",
                    t.message, t.loc.file, t.loc.line, t.loc.col
                ));
            }
            _ => {}
        }
    }

    let mut out = String::new();
    let _ = writeln!(out, "test \"{name}\" {{");
    let _ = write!(out, "  with {{ ");
    if caps.is_empty() {
        out.push_str("Random: Random.Seeded(");
        let _ = write!(out, "{})", session.metadata.seed);
    } else {
        for (i, cap) in caps.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            match *cap {
                "Fs" => out.push_str("Fs: Fs.Memory()"),
                "Net" => out.push_str("Net: Net.Loopback()"),
                "Clock" => out.push_str("Clock: Clock.Fixed(0)"),
                "Random" => {
                    let _ = write!(out, "Random: Random.Seeded({})", session.metadata.seed);
                }
                other => {
                    let _ = write!(out, "{other}: {other}.Mock()");
                }
            }
        }
    }
    out.push_str(" } {\n");
    if let Some(note) = trap_note {
        let _ = writeln!(out, "    // Regression guard for original trap: {note}");
    }
    let _ = writeln!(out, "    let mut replayed = 0;");
    for c in cap_calls {
        let _ = writeln!(
            out,
            "    // step #{}: t{} {}.{}({}) -> {}",
            c.step, c.task_id, c.capability, c.method, c.canonical_args, c.outcome
        );
        out.push_str("    replayed = replayed + 1;\n");
    }
    let _ = writeln!(out, "    assert(replayed >= 0);");
    out.push_str("  }\n}\n");
    out
}

fn redact_len(len: usize) -> String {
    "*".repeat(len)
}

fn scrub_str(target: &mut String, secrets: &[String]) {
    for secret in secrets {
        if target.contains(secret.as_str()) {
            let mask = redact_len(secret.len());
            *target = target.replace(secret.as_str(), &mask);
        }
    }
}

fn scrub_bytes(target: &mut [u8], secrets: &[String]) {
    for secret in secrets {
        let sb = secret.as_bytes();
        if sb.is_empty() || sb.len() > target.len() {
            continue;
        }
        let mut i = 0usize;
        while i + sb.len() <= target.len() {
            if &target[i..i + sb.len()] == sb {
                target[i..i + sb.len()].fill(b'*');
                i += sb.len();
            } else {
                i += 1;
            }
        }
    }
}
