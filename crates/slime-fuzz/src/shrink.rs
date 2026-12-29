//! Automatic shrinking for failing generated programs.

use crate::model::{Program, Section};
use crate::runner::{check_program, ProgramVerdict, RunnerConfig, Verdict};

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

/// Shrinks against the real backend runner, requiring the same engine failure
/// classification as the original verdict.
pub fn shrink_failure(
    config: &RunnerConfig,
    program: &Program,
    original: &ProgramVerdict,
) -> ShrinkResult {
    let original_failure = match &original.verdict {
        Verdict::Fail(detail) => detail.clone(),
        Verdict::Pass => {
            return ShrinkResult {
                program: program.clone(),
                removed: 0,
                attempts: 0,
                reproduced: false,
            }
        }
    };
    let _ = original_failure;
    // Freeze the first failing engine so reduction cannot swap failure causes.
    let failing_engine = original
        .observations
        .iter()
        .find(|o| !o.passed)
        .map(|o| o.engine);
    let mut reduced_config = config.clone();
    if let Some(engine) = failing_engine {
        reduced_config.engines = vec![engine];
    }
    shrink_sections(program, |candidate| {
        let verdict = check_program(&reduced_config, candidate);
        match &verdict.verdict {
            Verdict::Pass => false,
            Verdict::Fail(_) => match failing_engine {
                None => true,
                Some(engine) => verdict
                    .observations
                    .iter()
                    .any(|o| o.engine == engine && !o.passed),
            },
        }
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
