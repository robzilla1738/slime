//! MIR optimization pipeline covering inlining, specialization, dead stores,
//! bounds elimination, copy removal, vectorization, fixed-size allocation, and
//! cold outlining under speed, size, and profile-guided build modes.
//!
//! Each pass executes independently and can be checked before/after by
//! [`crate::opt_verify`], producing per-pass cost, code-growth, and proof
//! coverage reports.

pub mod passes;
pub mod profile;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::Instant;

use crate::ir::{Function, Module};
use crate::opt_verify::{
    verify_pass_equivalence, EquivStatus, PassVerifyReport, ProofMethod, VerifyConfig,
};

pub use profile::{const_arg_key, parse_const_arg_key, sha256_hex, ProfileData, ProfileIdentity, PROFILE_SCHEMA_VERSION};

/// Optimization build mode controlling pass aggressiveness and PGO identity.
#[derive(Clone, Debug)]
pub enum OptMode {
    /// No MIR optimization passes run.
    None,
    /// Throughput-oriented thresholds (larger inline/specialization budgets, vectorization).
    Speed,
    /// Artifact-size-oriented thresholds (tighter inline/spec budgets, aggressive cold outlining).
    Size,
    /// Deterministic profile-guided thresholds driven by reproducible [`ProfileData`].
    ProfileGuided(ProfileData),
}

impl OptMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Speed => "speed",
            Self::Size => "size",
            Self::ProfileGuided(_) => "profile-guided",
        }
    }

    pub fn profile(&self) -> Option<&ProfileData> {
        match self {
            Self::ProfileGuided(p) => Some(p),
            _ => None,
        }
    }
}

/// Canonical identifier for the eight MIR optimization passes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PassId {
    Inline,
    Specialize,
    DeadStoreElim,
    BoundsElim,
    CopyRemoval,
    Vectorize,
    FixedSizeAlloc,
    ColdOutline,
}

impl PassId {
    /// Canonical execution order used by [`run_pipeline`] and [`run_pipeline_checked`].
    pub const ALL: [PassId; 8] = [
        Self::Inline,
        Self::Specialize,
        Self::DeadStoreElim,
        Self::BoundsElim,
        Self::CopyRemoval,
        Self::Vectorize,
        Self::FixedSizeAlloc,
        Self::ColdOutline,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inline => "inline",
            Self::Specialize => "specialize",
            Self::DeadStoreElim => "dead_store_elim",
            Self::BoundsElim => "bounds_elim",
            Self::CopyRemoval => "copy_removal",
            Self::Vectorize => "vectorize",
            Self::FixedSizeAlloc => "fixed_size_alloc",
            Self::ColdOutline => "cold_outline",
        }
    }
}

/// Size snapshot for one module before or after an optimization pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModuleWeight {
    pub funcs: usize,
    pub blocks: usize,
    pub stmts: usize,
    pub locals: usize,
}

impl ModuleWeight {
    pub fn measure(module: &Module) -> Self {
        let mut w = Self {
            funcs: module.functions.len(),
            blocks: 0,
            stmts: 0,
            locals: 0,
        };
        for f in &module.functions {
            w.blocks += f.blocks.len();
            w.locals += f.locals.len();
            for bb in &f.blocks {
                w.stmts += bb.stmts.len();
            }
        }
        w
    }

    pub fn ir_weight(self) -> usize {
        self.stmts + self.blocks
    }
}

/// Per-function verification summary recorded across the optimization pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FunctionProofOutcome {
    Unchanged,
    Proved { method: ProofMethod },
    FallbackTested { samples: usize, reason: String },
    Rejected { detail: String },
}

/// Per-pass cost, code-growth, and verification statistics.
#[derive(Clone, Debug)]
pub struct PassMetrics {
    pub pass: PassId,
    pub elapsed_us: u64,
    pub verify_elapsed_us: u64,
    pub funcs_visited: usize,
    pub funcs_changed: usize,
    pub before: ModuleWeight,
    pub after: ModuleWeight,
    pub code_growth_ratio: f64,
    pub proved_count: usize,
    pub fallback_count: usize,
    pub rejected_count: usize,
    pub fallback_functions: Vec<(String, String)>,
    pub rejected_functions: Vec<(String, String)>,
}

/// Failure returned by [`run_pipeline_checked`] when independent verification rejects a pass.
#[derive(Clone, Debug)]
pub struct OptVerifyFailure {
    pub pass: PassId,
    pub report: PassVerifyReport,
}

/// Complete report for a pipeline run, linking mode, PGO identity, and per-pass metrics.
#[derive(Clone, Debug)]
pub struct OptReport {
    pub module_name: String,
    pub mode: String,
    pub profile_identity: Option<ProfileIdentity>,
    pub passes: Vec<PassMetrics>,
    pub total_opt_us: u64,
    pub total_verify_us: u64,
    pub before_weight: ModuleWeight,
    pub after_weight: ModuleWeight,
    pub function_outcomes: BTreeMap<String, FunctionProofOutcome>,
}

impl OptReport {
    /// Total functions proved equal (including unchanged functions) vs total tracked.
    pub fn proof_coverage(&self) -> (usize, usize) {
        let total = self.function_outcomes.len();
        let proved = self
            .function_outcomes
            .values()
            .filter(|o| matches!(o, FunctionProofOutcome::Unchanged | FunctionProofOutcome::Proved { .. }))
            .count();
        (proved, total)
    }

    /// Functions that fell back to deterministic differential fuzzing, sorted by name.
    pub fn fallback_functions(&self) -> Vec<(&str, &str)> {
        self.function_outcomes
            .iter()
            .filter_map(|(name, outcome)| match outcome {
                FunctionProofOutcome::FallbackTested { reason, .. } => Some((name.as_str(), reason.as_str())),
                _ => None,
            })
            .collect()
    }

    /// Renders a concise Markdown report of per-pass cost, code growth, and proof counts.
    pub fn to_markdown(&self) -> String {
        let mut s = String::new();
        let (proved, total) = self.proof_coverage();
        let pct = if total == 0 {
            100.0
        } else {
            (proved as f64) * 100.0 / (total as f64)
        };
        let _ = writeln!(s, "### Optimization Report: `{}` (`{}`)", self.module_name, self.mode);
        if let Some(id) = &self.profile_identity {
            let _ = writeln!(
                s,
                "- Profile identity: `sha256:{}` (v{}, target `{}`, compiler `{}`, {} samples)",
                id.sha256, id.schema_version, id.target_triple, id.compiler_version, id.total_samples
            );
        }
        let _ = writeln!(
            s,
            "- Proof coverage: **{proved}/{total}** ({pct:.2}%) proved; {} fallback(s); opt={} us, verify={} us",
            self.fallback_functions().len(),
            self.total_opt_us,
            self.total_verify_us
        );
        let _ = writeln!(s);
        let _ = writeln!(
            s,
            "| Pass | Opt us | Verify us | Changed | Stmts | Blocks | Growth | Proved | Fallback | Rejected |"
        );
        let _ = writeln!(s, "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |");
        for p in &self.passes {
            let _ = writeln!(
                s,
                "| `{}` | {} | {} | {}/{} | {} -> {} | {} -> {} | {:.4}x | {} | {} | {} |",
                p.pass.as_str(),
                p.elapsed_us,
                p.verify_elapsed_us,
                p.funcs_changed,
                p.funcs_visited,
                p.before.stmts,
                p.after.stmts,
                p.before.blocks,
                p.after.blocks,
                p.code_growth_ratio,
                p.proved_count,
                p.fallback_count,
                p.rejected_count,
            );
        }
        s
    }

    /// Renders a deterministic JSON summary of the optimization and proof report.
    pub fn to_json(&self) -> String {
        let (proved, total) = self.proof_coverage();
        let mut s = String::new();
        let _ = write!(
            s,
            "{{\"module\":{},\"mode\":{},\"proved\":{proved},\"total\":{total},\"total_opt_us\":{},\"total_verify_us\":{},\"profile_sha256\":",
            json_quote(&self.module_name),
            json_quote(&self.mode),
            self.total_opt_us,
            self.total_verify_us,
        );
        match &self.profile_identity {
            Some(id) => {
                let _ = write!(s, "{}", json_quote(&id.sha256));
            }
            None => s.push_str("null"),
        }
        s.push_str(",\"passes\":[");
        for (i, p) in self.passes.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let _ = write!(
                s,
                "{{\"pass\":{},\"opt_us\":{},\"verify_us\":{},\"funcs_visited\":{},\"funcs_changed\":{},\"stmts_before\":{},\"stmts_after\":{},\"blocks_before\":{},\"blocks_after\":{},\"locals_before\":{},\"locals_after\":{},\"growth_ratio\":{:.6},\"proved\":{},\"fallback\":{},\"rejected\":{}}}",
                json_quote(p.pass.as_str()),
                p.elapsed_us,
                p.verify_elapsed_us,
                p.funcs_visited,
                p.funcs_changed,
                p.before.stmts,
                p.after.stmts,
                p.before.blocks,
                p.after.blocks,
                p.before.locals,
                p.after.locals,
                p.code_growth_ratio,
                p.proved_count,
                p.fallback_count,
                p.rejected_count,
            );
        }
        s.push_str("],\"fallbacks\":[");
        for (i, (name, reason)) in self.fallback_functions().into_iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let _ = write!(
                s,
                "{{\"function\":{},\"reason\":{}}}",
                json_quote(name),
                json_quote(reason)
            );
        }
        s.push_str("]}");
        s
    }
}

/// Runs a single optimization pass without verification.
pub fn run_single_pass(module: &mut Module, pass: PassId, mode: &OptMode) -> PassMetrics {
    let before = ModuleWeight::measure(module);
    let funcs_visited = module.functions.len();
    let t0 = Instant::now();
    let funcs_changed = if matches!(mode, OptMode::None) {
        0
    } else {
        passes::run(module, pass, mode)
    };
    let elapsed_us = t0.elapsed().as_micros() as u64;
    let after = ModuleWeight::measure(module);
    let code_growth_ratio = growth_ratio(before, after);
    PassMetrics {
        pass,
        elapsed_us,
        verify_elapsed_us: 0,
        funcs_visited,
        funcs_changed,
        before,
        after,
        code_growth_ratio,
        proved_count: 0,
        fallback_count: 0,
        rejected_count: 0,
        fallback_functions: Vec::new(),
        rejected_functions: Vec::new(),
    }
}

/// Runs the full 8-pass optimization pipeline without per-pass verification.
pub fn run_pipeline(module: &mut Module, mode: &OptMode) -> OptReport {
    let before_weight = ModuleWeight::measure(module);
    let mut pass_metrics = Vec::new();
    let mut total_opt_us = 0u64;
    if !matches!(mode, OptMode::None) {
        for pass in PassId::ALL {
            let m = run_single_pass(module, pass, mode);
            total_opt_us = total_opt_us.saturating_add(m.elapsed_us);
            pass_metrics.push(m);
        }
    }
    let after_weight = ModuleWeight::measure(module);
    OptReport {
        module_name: module.name.clone(),
        mode: mode.as_str().to_owned(),
        profile_identity: mode.profile().map(ProfileData::identity),
        passes: pass_metrics,
        total_opt_us,
        total_verify_us: 0,
        before_weight,
        after_weight,
        function_outcomes: BTreeMap::new(),
    }
}

/// Runs the 8-pass pipeline, independently checking before/after equivalence after every pass.
///
/// If a pass fails verification on any function, `module` is restored to the last
/// verified snapshot and `Err(OptVerifyFailure)` is returned immediately.
pub fn run_pipeline_checked(
    module: &mut Module,
    mode: &OptMode,
    verify_cfg: &VerifyConfig,
) -> Result<OptReport, OptVerifyFailure> {
    let before_weight = ModuleWeight::measure(module);
    let mut function_outcomes: BTreeMap<String, FunctionProofOutcome> = module
        .functions
        .iter()
        .map(|f| (f.name.clone(), FunctionProofOutcome::Unchanged))
        .collect();
    let mut pass_metrics = Vec::new();
    let mut total_opt_us = 0u64;
    let mut total_verify_us = 0u64;

    if !matches!(mode, OptMode::None) {
        for pass in PassId::ALL {
            let snapshot = module.clone();
            let mut metrics = run_single_pass(module, pass, mode);
            let tv = Instant::now();
            let vreport = verify_pass_equivalence(&snapshot, module, pass, verify_cfg);
            let verify_us = tv.elapsed().as_micros() as u64;
            metrics.verify_elapsed_us = verify_us;
            total_opt_us = total_opt_us.saturating_add(metrics.elapsed_us);
            total_verify_us = total_verify_us.saturating_add(verify_us);

            for fr in &vreport.functions {
                match &fr.status {
                    EquivStatus::Proved { method, .. } => {
                        metrics.proved_count += 1;
                        if fr.changed {
                            // Never let a later pass erase an earlier FallbackTested or Rejected verdict.
                            if !matches!(
                                function_outcomes.get(&fr.name),
                                Some(
                                    FunctionProofOutcome::Rejected { .. }
                                        | FunctionProofOutcome::FallbackTested { .. }
                                )
                            ) {
                                function_outcomes.insert(
                                    fr.name.clone(),
                                    FunctionProofOutcome::Proved { method: *method },
                                );
                            }
                        } else {
                            function_outcomes
                                .entry(fr.name.clone())
                                .or_insert(FunctionProofOutcome::Unchanged);
                        }
                    }
                    EquivStatus::EquivalentByFuzz {
                        samples,
                        fallback_reason,
                        ..
                    } => {
                        metrics.fallback_count += 1;
                        metrics
                            .fallback_functions
                            .push((fr.name.clone(), format!("samples={samples}; {fallback_reason}")));
                        let prev = function_outcomes.get(&fr.name);
                        let keep_prev = matches!(prev, Some(FunctionProofOutcome::Rejected { .. }))
                            || matches!(prev, Some(FunctionProofOutcome::FallbackTested { samples: 0, .. }) if *samples > 0);
                        if !keep_prev {
                            function_outcomes.insert(
                                fr.name.clone(),
                                FunctionProofOutcome::FallbackTested {
                                    samples: *samples,
                                    reason: fallback_reason.clone(),
                                },
                            );
                        }
                    }
                    EquivStatus::Mismatch { detail, .. } => {
                        metrics.rejected_count += 1;
                        metrics
                            .rejected_functions
                            .push((fr.name.clone(), detail.clone()));
                        function_outcomes.insert(
                            fr.name.clone(),
                            FunctionProofOutcome::Rejected {
                                detail: detail.clone(),
                            },
                        );
                    }
                }
            }

            if !vreport.all_ok() {
                *module = snapshot;
                return Err(OptVerifyFailure {
                    pass,
                    report: vreport,
                });
            }
            pass_metrics.push(metrics);
        }
    }

    let after_weight = ModuleWeight::measure(module);
    Ok(OptReport {
        module_name: module.name.clone(),
        mode: mode.as_str().to_owned(),
        profile_identity: mode.profile().map(ProfileData::identity),
        passes: pass_metrics,
        total_opt_us,
        total_verify_us,
        before_weight,
        after_weight,
        function_outcomes,
    })
}

pub(crate) fn growth_ratio(before: ModuleWeight, after: ModuleWeight) -> f64 {
    let b = before.ir_weight();
    let a = after.ir_weight();
    if b == 0 {
        if a == 0 { 1.0 } else { a as f64 }
    } else {
        (a as f64) / (b as f64)
    }
}

pub(crate) fn func_ir_size(f: &Function) -> usize {
    f.blocks.iter().map(|b| b.stmts.len() + 1).sum()
}

fn json_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
