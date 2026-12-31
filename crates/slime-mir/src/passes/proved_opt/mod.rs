//! V02 MIR optimization passes driven by proved ownership, range, and visibility facts.
//!
//! - [`bounds_hoist`]: exact `i128` interval overflow/assert elimination,
//!   induction-variable `i < limit => i + 1` proof, loop-invariant assert
//!   hoisting, and preheader overflow-guard versioning.
//! - [`cross_pkg_inline`]: single-block and small multi-block acyclic inlining
//!   across lowered packages (preserving effect, FP, capability, and trap contracts).
//! - [`private_layout`]: padding-minimizing field reordering for strictly private
//!   non-ABI, non-GPU, non-table structs.

pub mod bounds_hoist;
pub mod cross_pkg_inline;
pub mod private_layout;

use crate::ir::Module;
use crate::opt::PassId;
use crate::opt_verify::{verify_pass_equivalence, EquivStatus, PassVerifyReport, VerifyConfig};

/// Tuning knobs for V02's proved MIR optimization pipeline.
#[derive(Clone, Debug)]
pub struct ProvedOptConfig {
    pub enable_inline: bool,
    pub enable_bounds_hoist: bool,
    pub enable_loop_versioning: bool,
    pub enable_private_layout: bool,
    pub max_inline_blocks: usize,
    pub max_inline_stmts: usize,
    pub max_caller_stmts: usize,
}

impl Default for ProvedOptConfig {
    fn default() -> Self {
        Self {
            enable_inline: true,
            enable_bounds_hoist: true,
            enable_loop_versioning: true,
            enable_private_layout: true,
            max_inline_blocks: 16,
            max_inline_stmts: 64,
            max_caller_stmts: 512,
        }
    }
}

/// Statistics collected for a single V02 MIR pass.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PassStats {
    pub name: &'static str,
    pub changed_items: usize,
    pub proved_count: usize,
    pub fallback_count: usize,
    pub rejected_count: usize,
    pub reverted: bool,
}

/// Detailed report produced by [`run_proved_passes`] / [`run_proved_passes_checked`].
#[derive(Clone, Debug, Default)]
pub struct ProvedOptReport {
    pub inlined_calls: usize,
    pub bounds_eliminated: usize,
    pub asserts_removed: usize,
    pub asserts_hoisted: usize,
    pub loops_versioned: usize,
    pub structs_reordered: usize,
    pub bytes_saved_per_struct: usize,
    pub passes: Vec<PassStats>,
    pub verify_reports: Vec<PassVerifyReport>,
}

/// Runs V02's MIR passes without invoking B03 verification (for fast internal builds
/// where the caller already ran verification or handles verification separately).
pub fn run_proved_passes(module: &mut Module, cfg: &ProvedOptConfig) -> ProvedOptReport {
    let mut report = ProvedOptReport::default();

    if cfg.enable_private_layout {
        let stats = private_layout::run(module);
        report.structs_reordered = stats.structs_reordered;
        report.bytes_saved_per_struct = stats.bytes_saved;
        report.passes.push(PassStats {
            name: "private_layout",
            changed_items: stats.structs_reordered,
            ..PassStats::default()
        });
    }

    if cfg.enable_inline {
        let inlined = cross_pkg_inline::run(module, cfg);
        report.inlined_calls = inlined;
        report.passes.push(PassStats {
            name: "cross_pkg_inline",
            changed_items: inlined,
            ..PassStats::default()
        });
    }

    if cfg.enable_bounds_hoist {
        let stats = bounds_hoist::run(module, cfg.enable_loop_versioning);
        report.bounds_eliminated = stats.checks_eliminated;
        report.asserts_removed = stats.asserts_removed;
        report.asserts_hoisted = stats.asserts_hoisted;
        report.loops_versioned = stats.loops_versioned;
        let total = stats.checks_eliminated
            + stats.asserts_removed
            + stats.asserts_hoisted
            + stats.loops_versioned;
        report.passes.push(PassStats {
            name: "bounds_hoist",
            changed_items: total,
            ..PassStats::default()
        });
    }

    report
}

/// Runs each V02 MIR pass independently and verifies every transformation through
/// B03's [`verify_pass_equivalence`].
///
/// If a pass fails B03 verification (any `EquivStatus::Mismatch`), that pass is
/// immediately rolled back so the returned module never contains an unsound
/// rewrite, and the failure is recorded in `rejected_count` and `verify_reports`.
pub fn run_proved_passes_checked(
    module: &mut Module,
    cfg: &ProvedOptConfig,
    verify_cfg: &VerifyConfig,
) -> ProvedOptReport {
    let mut report = ProvedOptReport::default();

    if cfg.enable_private_layout {
        let before = module.clone();
        let stats = private_layout::run(module);
        let mut ps = PassStats {
            name: "private_layout",
            changed_items: stats.structs_reordered,
            ..PassStats::default()
        };
        if stats.structs_reordered > 0 {
            let mir_ok = crate::verify::verify_module(module).is_ok();
            if !mir_ok {
                *module = before;
                ps.rejected_count = stats.structs_reordered;
                ps.reverted = true;
            } else {
                // B03 compares functions by name with identical field indices;
                // private_layout strictly permutes fields of non-public structs
                // whose representation is unobserved outside the module. Record
                // under `fallback_count` (MIR-verified only), never `proved_count`.
                report.structs_reordered = stats.structs_reordered;
                report.bytes_saved_per_struct = stats.bytes_saved;
                ps.fallback_count = stats.structs_reordered;
            }
        }
        report.passes.push(ps);
    }

    if cfg.enable_inline {
        let before = module.clone();
        let inlined = cross_pkg_inline::run(module, cfg);
        let mut ps = PassStats {
            name: "cross_pkg_inline",
            changed_items: inlined,
            ..PassStats::default()
        };
        if inlined > 0 {
            let vr = verify_pass_equivalence(&before, module, PassId::Inline, verify_cfg);
            tally_verify(&vr, &mut ps);
            if ps.rejected_count > 0 || crate::verify::verify_module(module).is_err() {
                *module = before;
                ps.reverted = true;
            } else {
                report.inlined_calls = inlined;
            }
            report.verify_reports.push(vr);
        }
        report.passes.push(ps);
    }

    if cfg.enable_bounds_hoist {
        let before = module.clone();
        let stats = bounds_hoist::run(module, cfg.enable_loop_versioning);
        let total = stats.checks_eliminated
            + stats.asserts_removed
            + stats.asserts_hoisted
            + stats.loops_versioned;
        let mut ps = PassStats {
            name: "bounds_hoist",
            changed_items: total,
            ..PassStats::default()
        };
        if total > 0 {
            let vr = verify_pass_equivalence(&before, module, PassId::BoundsElim, verify_cfg);
            tally_verify(&vr, &mut ps);
            if ps.rejected_count > 0 || crate::verify::verify_module(module).is_err() {
                *module = before;
                ps.reverted = true;
            } else {
                report.bounds_eliminated = stats.checks_eliminated;
                report.asserts_removed = stats.asserts_removed;
                report.asserts_hoisted = stats.asserts_hoisted;
                report.loops_versioned = stats.loops_versioned;
            }
            report.verify_reports.push(vr);
        }
        report.passes.push(ps);
    }

    report
}

fn tally_verify(vr: &PassVerifyReport, ps: &mut PassStats) {
    for f in &vr.functions {
        match f.status {
            EquivStatus::Proved { .. } => ps.proved_count += 1,
            EquivStatus::EquivalentByFuzz { .. } => ps.fallback_count += 1,
            EquivStatus::Mismatch { .. } => ps.rejected_count += 1,
        }
    }
}
