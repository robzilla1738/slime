//! Automatic shrinking for failing generated programs.

use crate::model::{Program, Section};
use crate::runner::{check_program, ProgramVerdict, RunnerConfig};

/// Result of shrinking a program.
#[derive(Clone, Debug)]
pub struct ShrinkResult {
    /// Minimal program that still reproduces the failure.
    pub program: Program,
    /// Number of sections removed.
    pub removed: usize,
    /// Number of shrink attempts evaluated.
    pub attempts: usize,
    /// Whether the input already failed as expected.
    pub reproduced: bool,
}

/// Shrinks a generated program by removing whole sections while the predicate
/// continues to hold on the reduced whole program and its recomputed oracle.
///
/// Uses classic delta debugging (contiguous chunk deletion with re-start after
/// each success). The module remains a complete program and keeps its oracle.
pub fn shrink_sections(
    program: &Program,
    mut predicate: impl FnMut(&Program) -> bool,
) -> ShrinkResult {
    let original_sections = program.sections.clone();
    let mut sections = original_sections.clone();
    let initial_fail = predicate(program);
    if !initial_fail || sections.len() <= 1 {
        return ShrinkResult {
            program: program.clone(),
            removed: 0,
            attempts: usize::from(!initial_fail),
            reproduced: initial_fail,
        };
    }
    let mut attempts = 0usize;
    let mut width = sections.len();
    while width > 0 && sections.len() > 1 {
        let mut removed_chunk = false;
        let mut start = 0usize;
        while start < sections.len() && sections.len() > 1 {
            let end = (start + width).min(sections.len());
            let mut candidate_sections: Vec<Section> = Vec::with_capacity(sections.len());
            candidate_sections.extend_from_slice(&sections[..start]);
            candidate_sections.extend_from_slice(&sections[end..]);
            if candidate_sections.is_empty() {
                break;
            }
            if let Ok(candidate) = program.with_sections(candidate_sections) {
                attempts += 1;
                if predicate(&candidate) {
                    sections = candidate.sections.clone();
                    removed_chunk = true;
                    break;
                }
            }
            start += 1;
        }
        if removed_chunk {
            width = sections.len();
        } else {
            width /= 2;
        }
    }
    let shrunk = program
        .with_sections(sections.clone())
        .unwrap_or_else(|_| program.clone());
    ShrinkResult {
        removed: original_sections
            .len()
            .saturating_sub(shrunk.sections.len()),
        program: shrunk,
        attempts,
        reproduced: true,
    }
}

/// Canonical failure identity preserved while shrinking so reduced reproducers
/// keep the original diagnostic identity and first mismatching observation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailureSignature {
    /// Coarse failure class (`stdout mismatch`, `diagnostic mismatch`, etc.).
    pub class: String,
    /// Stable diagnostic, trap, or first-mismatch detail (line-shift tolerant).
    pub detail: String,
}

fn unescape_debug_str(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn extract_quoted_pair(text: &str, prefix: &str, sep: &str) -> Option<(String, String)> {
    let rest = text.strip_prefix(prefix)?;
    let mid = rest.find(sep)?;
    let first = unescape_debug_str(&rest[..mid]);
    let after = &rest[mid + sep.len()..];
    let second = unescape_debug_str(after.strip_suffix('"')?);
    Some((first, second))
}

fn first_stdout_mismatch_key(expected: &str, actual: &str) -> String {
    let exp_lines: Vec<&str> = expected.lines().collect();
    let act_lines: Vec<&str> = actual.lines().collect();
    let max_len = exp_lines.len().max(act_lines.len());
    for i in 0..max_len {
        let e = exp_lines.get(i).copied();
        let a = act_lines.get(i).copied();
        if e != a {
            let e_str = e.unwrap_or("<eof>");
            let a_str = a.unwrap_or("<eof>");
            let e_sec = e_str.split('=').next().unwrap_or(e_str);
            return format!("{e_sec}|{e_str}!={a_str}");
        }
    }
    "<identical>".to_owned()
}

fn extract_diag_codes(text: &str) -> Vec<String> {
    let mut codes = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest.find("code: \"") {
        let after = &rest[pos + 7..];
        if let Some(end) = after.find('"') {
            codes.push(after[..end].to_owned());
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    codes.sort();
    codes
}

fn extract_trap_token(text: &str) -> String {
    if let Some(pos) = text.find("trap ") {
        let tail = &text[pos + 5..];
        let tok: String = tail
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if !tok.is_empty() {
            return tok;
        }
    }
    // Match located runtime errors (`<file>:<line>:<col>: <TrapName>[: ...]`).
    if let Some(pos) = text.rfind(": ") {
        let after = text[pos + 2..].trim_start();
        let candidate: String = after
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        let prefix = &text[..pos];
        if !candidate.is_empty()
            && candidate.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && prefix.ends_with(|c: char| c.is_ascii_digit())
            && prefix.contains(':')
        {
            return candidate;
        }
    }
    // Check explicit non-path tokens for diagnostic codes or known trap names.
    for raw in text.split_whitespace() {
        if raw.contains('/') || raw.contains('\\') {
            continue;
        }
        for word in raw.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
            if (word.starts_with('E')
                && word.len() >= 5
                && word[1..].bytes().all(|b| b.is_ascii_digit()))
                || word.starts_with("E_")
                || matches!(
                    word,
                    "BOUNDS"
                        | "DIV_ZERO"
                        | "OVERFLOW"
                        | "ASSERT"
                        | "IntegerOverflow"
                        | "DivideByZero"
                        | "OutOfBounds"
                        | "StaleHandle"
                        | "Panic"
                        | "AssertFailed"
                        | "OutOfMemory"
                        | "Unreachable"
                        | "AliasedPairMut"
                        | "Alignment"
                        | "WrongTable"
                        | "GenerationExhausted"
                        | "InvalidEnumTag"
                        | "MissingCapability"
                        | "InvalidRefinement"
                        | "AllocationInNoAlloc"
                        | "WorldConstraint"
                        | "StepLimit"
                        | "NullPointer"
                        | "ChannelClosed"
                        | "StackOverflow"
                        | "TaskPanic"
                        | "Overflow"
                )
            {
                return word.to_owned();
            }
        }
    }
    String::new()
}

/// Extracts the line-shift-tolerant failure signature used by [`shrink_failure`].
pub fn failure_signature(detail: &str) -> FailureSignature {
    let class = detail.split(':').next().unwrap_or(detail).trim().to_owned();
    let sig_detail = if let Some((exp, got)) =
        extract_quoted_pair(detail, "stdout mismatch: expected \"", "\", got \"")
    {
        first_stdout_mismatch_key(&exp, &got)
    } else if let Some(rest) = detail.strip_prefix("diagnostic mismatch: expected ") {
        let (exp_part, got_part) = rest.split_once(", got ").unwrap_or((rest, ""));
        format!(
            "exp={:?}|got={:?}",
            extract_diag_codes(exp_part),
            extract_diag_codes(got_part)
        )
    } else if let Some(rest) = detail.strip_prefix("run diagnostics missing ") {
        rest.split(':').next().unwrap_or(rest).to_owned()
    } else if let Some(rest) = detail.strip_prefix("expected trap ") {
        let expected_code = rest.split(',').next().unwrap_or(rest).trim();
        let actual_part = rest.split("got stderr:").nth(1).unwrap_or("");
        format!("{expected_code}|got={}", extract_trap_token(actual_part))
    } else if let Some(rest) = detail.strip_prefix("expected planned trap ") {
        rest.split(',').next().unwrap_or(rest).trim().to_owned()
    } else if class == "wasm probe mismatch" {
        // The probe checksum folds all surviving sections, so the numeric
        // checksum shifts legitimately when unrelated sections are deleted.
        "probe".to_owned()
    } else {
        extract_trap_token(detail)
    };
    FailureSignature {
        class,
        detail: sig_detail,
    }
}

/// Shrinks against the real backend runner, requiring the same engine,
/// diagnostic identity, and first mismatching observation as the original verdict.
pub fn shrink_failure(
    config: &RunnerConfig,
    program: &Program,
    original: &ProgramVerdict,
) -> ShrinkResult {
    let failure = original.observations.iter().find(|o| !o.passed);
    let Some(failure) = failure else {
        return ShrinkResult {
            program: program.clone(),
            removed: 0,
            attempts: 0,
            reproduced: false,
        };
    };
    let mut reduced_config = config.clone();
    reduced_config.engines = vec![failure.engine];
    let target_sig = failure_signature(&failure.detail);
    shrink_sections(program, |candidate| {
        if candidate.mode != program.mode {
            return false;
        }
        let verdict = check_program(&reduced_config, candidate);
        verdict.observations.iter().any(|o| {
            !o.passed && o.engine == failure.engine && failure_signature(&o.detail) == target_sig
        })
    })
}

/// Generic line-level delta debugger for arbitrary failing source text.
/// `fails` must return true only for candidates preserving the failure class.
pub fn shrink_source_lines<F: FnMut(&str) -> bool>(source: &str, mut fails: F) -> String {
    let mut lines: Vec<String> = source.lines().map(|l| format!("{l}\n")).collect();
    if !fails(source) {
        return source.to_owned();
    }
    let mut width = lines.len();
    while width > 0 && lines.len() > 1 {
        let mut removed = false;
        let mut start = 0usize;
        while start + width <= lines.len() {
            let mut candidate = lines.clone();
            candidate.drain(start..start + width);
            let text: String = candidate.concat();
            if fails(&text) {
                lines = candidate;
                removed = true;
                break;
            }
            start += 1;
        }
        if removed {
            width = lines.len();
        } else {
            width /= 2;
        }
    }
    lines.concat()
}
