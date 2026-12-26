//! Trace minimization, secret scrubbing, and diagnostic notes for replay.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use slime_replay::releases::ReleaseGuard;
use slime_replay::{PropValue, ReplayToken, REPLAY_TOKEN_VERSION};

use crate::checkpoint::{hex_bytes, SessionTrace, TraceOp};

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
/// across ops, `initial_mem`, checkpoint pages/keyframes, task-frame locals, and field paths
/// using length-preserving redaction placeholders.
pub fn scrub_secrets(session: &mut SessionTrace) {
    let secrets: Vec<String> = session
        .metadata
        .secrets
        .iter()
        .filter(|s| !s.is_empty())
        .cloned()
        .collect();
    if secrets.is_empty() {
        for op in &mut session.ops {
            if let TraceOp::Cap(c) = op {
                if c.is_secret {
                    c.outcome = redact_len(c.outcome.len());
                    c.canonical_args = redact_len(c.canonical_args.len());
                }
            }
        }
        return;
    }

    session.initial_mem.scrub_substrings(&secrets);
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
                if let Some(fp) = w.field_path.as_mut() {
                    scrub_str(fp, &secrets);
                }
            }
            TraceOp::Trap(t) => {
                scrub_str(&mut t.message, &secrets);
            }
            TraceOp::TaskSwitch { .. } => {}
        }
    }
    for cp in &mut session.checkpoints {
        cp.scrub_pages(&secrets);
        for tf in &mut cp.task_frames {
            for (k, v) in &mut tf.locals {
                scrub_str(k, &secrets);
                scrub_str(v, &secrets);
                scrub_hex_str(v, &secrets);
            }
        }
    }
}

/// Verify that no `Secret<T>` plaintext substring remains anywhere in `session`
/// (ops, `initial_mem`, checkpoints, keyframe/dirty pages, task-frame locals, or field paths).
pub fn verify_no_secret_leaks(session: &SessionTrace) -> Result<(), String> {
    for secret in &session.metadata.secrets {
        if secret.is_empty() {
            continue;
        }
        let sb = secret.as_bytes();
        let shex = hex_bytes(sb);
        if session.initial_mem.contains_bytes(sb) {
            return Err("secret leaked in initial_mem".to_string());
        }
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
                    if w.field_path.as_deref().is_some_and(|fp| fp.contains(secret)) {
                        return Err(format!("secret leaked in write field_path @ step {}", w.step));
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
        for cp in &session.checkpoints {
            if cp.pages_contain_bytes(sb) {
                return Err(format!("secret leaked in checkpoint pages @ step {}", cp.step));
            }
            for tf in &cp.task_frames {
                for (k, v) in &tf.locals {
                    if k.contains(secret) || v.contains(secret) || v.contains(&shex) {
                        return Err(format!(
                            "secret leaked in task frame local @ step {} task {}",
                            cp.step, tf.task_id
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

/// Emit an executable test for a scalar function. The expectation must come
/// from the caller. Validate the generated source in the target module before
/// saving it, as the trace library cannot check that module's signature.
pub fn emit_scalar_test(
    name: &str,
    function: &str,
    args: Vec<PropValue>,
    expected: PropValue,
) -> Result<String, String> {
    emit_scalar_test_with_clock(name, function, args, expected, None)
}

/// Include a complete clock fixture for a standalone provider-backed regression.
pub fn emit_scalar_test_with_clock(
    name: &str,
    function: &str,
    args: Vec<PropValue>,
    expected: PropValue,
    clock: Option<&slime_replay::clock::ClockTape>,
) -> Result<String, String> {
    emit_scalar_test_with_guards(name, function, args, expected, clock, None)
}

/// Preserve observed collection lifetimes alongside the result and provider inputs.
pub fn emit_scalar_test_with_guards(
    name: &str,
    function: &str,
    mut args: Vec<PropValue>,
    expected: PropValue,
    clock: Option<&slime_replay::clock::ClockTape>,
    releases: Option<&ReleaseGuard>,
) -> Result<String, String> {
    let mut chars = function.chars();
    if !chars.next().is_some_and(|c| c == '_' || c.is_alphabetic())
        || !chars.all(|c| c == '_' || c.is_alphanumeric())
    {
        return Err("expected a scalar function identifier".into());
    }
    let count = args.len();
    args.push(expected);
    for arg in &args {
        match arg {
            PropValue::Bool(_)
            | PropValue::I32(_)
            | PropValue::U32(_)
            | PropValue::I64(_)
            | PropValue::U64(_) => {}
            PropValue::F32(v) if v.is_finite() => {}
            PropValue::F64(v) if v.is_finite() => {}
            _ => return Err("regression requires finite scalar values".into()),
        }
    }
    let params = (0..count)
        .map(|i| format!("arg{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let assertion = format!("assert {function}({params}) == arg{count}");
    Ok(render_test(name, args, &assertion, clock, releases))
}

fn render_test(
    name: &str,
    args: Vec<PropValue>,
    body: &str,
    clock: Option<&slime_replay::clock::ClockTape>,
    releases: Option<&ReleaseGuard>,
) -> String {
    let token = ReplayToken {
        version: REPLAY_TOKEN_VERSION,
        seed: 0,
        case_index: 0,
        module_path: String::new(),
        test_name: name.into(),
        args,
    };
    slime_replay::prop::render_test_with_guards(&token, &[], &[], Some(name), body, clock, releases)
}

/// Legacy trace-only scaffold. Preserve the deterministic capabilities but
/// fail visibly until the author supplies an assertion about a real call.
#[deprecated(note = "use emit_scalar_test for a runnable regression with an expectation")]
pub fn emit_slime_test(name: &str, session: &SessionTrace) -> String {
    let mut caps = BTreeSet::new();
    for op in &session.ops {
        if let TraceOp::Cap(c) = op {
            if !c.is_secret {
                caps.insert(c.capability.as_str());
            }
        }
    }
    let mut out = String::from("with { ");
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
                    let ident = sanitize_ident(other);
                    let _ = write!(out, "{ident}: {ident}.Mock()");
                }
            }
        }
    }
    out.push_str(" } {\n");
    if let Ok(notes) = render_trace_notes(session) {
        out.push_str(&notes);
    }
    out.push_str(
        "// Replace this assertion with an expectation for the recorded call.\nassert false\n}",
    );
    let test = render_test(name, Vec::new(), &out, None, None);
    if session
        .metadata
        .secrets
        .iter()
        .any(|s| !s.is_empty() && test.contains(s))
    {
        return String::new();
    }
    test
}

fn sanitize_ident(s: &str) -> String {
    let clean: String = s
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
        .collect();
    if clean.is_empty() || clean.starts_with(|c: char| c.is_ascii_digit()) {
        format!("Cap_{clean}")
    } else {
        clean
    }
}

/// Render comments for a scrubbed trace. An executable regression additionally
/// needs a callable entry point, typed inputs and an independent expectation.
pub fn render_trace_notes(session: &SessionTrace) -> Result<String, String> {
    verify_no_secret_leaks(session)?;
    let mut out = String::new();
    for op in &session.ops {
        match op {
            TraceOp::Cap(c) if c.is_secret => {
                let _ = writeln!(out, "// step #{}: [redacted capability]", c.step);
            }
            TraceOp::Cap(c) => {
                let _ = writeln!(
                    out,
                    "// step #{}: t{} {}.{}({}) -> {}",
                    c.step,
                    c.task_id,
                    sanitize_comment(&c.capability),
                    sanitize_comment(&c.method),
                    sanitize_comment(&c.canonical_args),
                    sanitize_comment(&c.outcome)
                );
            }
            TraceOp::Trap(t) => {
                let _ = writeln!(
                    out,
                    "// step #{}: {} @ {}:{}:{}",
                    t.step,
                    sanitize_comment(&t.message),
                    sanitize_comment(&t.loc.file),
                    t.loc.line,
                    t.loc.col
                );
            }
            TraceOp::Write(_) | TraceOp::TaskSwitch { .. } => {}
        }
    }
    for secret in &session.metadata.secrets {
        if !secret.is_empty() && out.contains(secret) {
            return Err("secret leaked in trace notes".into());
        }
    }
    Ok(out)
}

fn sanitize_comment(s: &str) -> String {
    s.chars()
        .map(|ch| if matches!(ch, '\r' | '\n') { ' ' } else { ch })
        .collect()
}

fn redact_len(len: usize) -> String {
    "*".repeat(len)
}

fn scrub_hex_str(target: &mut String, secrets: &[String]) {
    for secret in secrets {
        let shex = hex_bytes(secret.as_bytes());
        if target.contains(shex.as_str()) {
            let mask = hex_bytes(&vec![b'*'; secret.len()]);
            *target = target.replace(shex.as_str(), &mask);
        }
    }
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
