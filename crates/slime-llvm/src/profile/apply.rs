//! Applies a validated [`ProfileData`] to emitted LLVM IR (entry counts,
//! branch weights, hot/cold/inline attributes, optional ELF sections, and
//! deterministic linker symbol-ordering lists).

use std::collections::BTreeMap;

use slime_mir::opt::ProfileData;
use slime_mir::{Module, Terminator};

use super::pgo::{scale_branch_weights, FnTemp, ProfileSummary};
use super::specialize::GuardHint;
use crate::debug::DebugInfo;
use crate::tbaa::Tbaa;

/// Precomputed LLVM metadata IDs and temperature summary for a `PgoMode::Use` build.
#[derive(Clone, Debug)]
pub(crate) struct PgoApply {
    pub(crate) profile: ProfileData,
    pub(crate) summary: ProfileSummary,
    extra_hits: BTreeMap<String, u64>,
    entry_meta: BTreeMap<String, usize>,
    branch_meta: BTreeMap<(String, u32), usize>,
    guard_weights: BTreeMap<(String, u32), usize>,
}

impl PgoApply {
    pub(crate) fn new(
        module: &Module,
        profile: ProfileData,
        guard_hints: &[GuardHint],
        tbaa: &mut Tbaa,
        mut debug: Option<&mut DebugInfo<'_>>,
    ) -> Self {
        let summary = ProfileSummary::from_profile(&profile);
        let mut extra_hits = BTreeMap::new();
        for h in guard_hints {
            extra_hits.insert(h.spec_name.clone(), h.hot_hits);
        }
        let mut entry_meta = BTreeMap::new();
        for f in &module.functions {
            let hits_opt = profile
                .func_hits
                .get(&f.name)
                .copied()
                .or_else(|| extra_hits.get(&f.name).copied());
            if let Some(hits) = hits_opt {
                let clamped = hits.min(i64::MAX as u64);
                let text = format!("!{{!\"function_entry_count\", i64 {clamped}}}");
                let id = tbaa.alloc_raw_node(text, debug.as_deref_mut());
                entry_meta.insert(f.name.clone(), id);
            }
        }
        let mut branch_meta = BTreeMap::new();
        for f in &module.functions {
            for bb in &f.blocks {
                let counts: Vec<u64> = match &bb.terminator {
                    Terminator::Branch {
                        then_block,
                        else_block,
                        ..
                    } => {
                        let t = profile.edge_count(&f.name, bb.id.0, then_block.0);
                        let e = profile.edge_count(&f.name, bb.id.0, else_block.0);
                        vec![t, e]
                    }
                    Terminator::SwitchInt {
                        targets, otherwise, ..
                    } => {
                        // Divide recorded `(from -> to)` hits evenly across arms sharing
                        // the same destination block so total branch weight is not inflated.
                        let mut arm_counts: BTreeMap<u32, u64> = BTreeMap::new();
                        *arm_counts.entry(otherwise.0).or_insert(0) += 1;
                        for (_, tb) in targets {
                            *arm_counts.entry(tb.0).or_insert(0) += 1;
                        }
                        let share = |dest: u32| -> u64 {
                            let raw = profile.edge_count(&f.name, bb.id.0, dest);
                            if raw == 0 {
                                0
                            } else {
                                let n = arm_counts.get(&dest).copied().unwrap_or(1).max(1);
                                (raw / n).max(1)
                            }
                        };
                        let mut cs = Vec::with_capacity(targets.len() + 1);
                        cs.push(share(otherwise.0));
                        for (_, tb) in targets {
                            cs.push(share(tb.0));
                        }
                        cs
                    }
                    _ => continue,
                };
                if let Some(weights) = scale_branch_weights(&counts) {
                    let fields: Vec<String> =
                        weights.into_iter().map(|w| format!("i32 {w}")).collect();
                    let text = format!("!{{!\"branch_weights\", {}}}", fields.join(", "));
                    let id = tbaa.alloc_raw_node(text, debug.as_deref_mut());
                    branch_meta.insert((f.name.clone(), bb.id.0), id);
                }
            }
        }
        let mut guard_weights = BTreeMap::new();
        for h in guard_hints {
            if let Some(weights) = scale_branch_weights(&[h.hot_hits, h.slow_hits]) {
                let text = format!(
                    "!{{!\"branch_weights\", i32 {}, i32 {}}}",
                    weights[0], weights[1]
                );
                let id = tbaa.alloc_raw_node(text, debug.as_deref_mut());
                guard_weights.insert((h.orig_name.clone(), h.guard_bb), id);
            }
        }
        Self {
            profile,
            summary,
            extra_hits,
            entry_meta,
            branch_meta,
            guard_weights,
        }
    }

    pub(crate) fn fn_temp(&self, name: &str) -> FnTemp {
        if self.summary.max_fn_hits == 0 {
            return FnTemp::Unknown;
        }
        let hits_opt = self
            .profile
            .func_hits
            .get(name)
            .copied()
            .or_else(|| self.extra_hits.get(name).copied());
        let Some(hits) = hits_opt else {
            return FnTemp::Unknown;
        };
        if hits >= self.summary.hot_fn_threshold {
            FnTemp::Hot
        } else if hits <= self.summary.cold_fn_threshold {
            FnTemp::Cold
        } else {
            FnTemp::Warm
        }
    }

    pub(crate) fn entry_prof_attr(&self, name: &str) -> String {
        self.entry_meta
            .get(name)
            .map_or_else(String::new, |id| format!(" !prof !{id}"))
    }

    pub(crate) fn branch_prof_suffix(&self, func_name: &str, bb_id: u32) -> String {
        if let Some(id) = self.guard_weights.get(&(func_name.to_owned(), bb_id)) {
            return format!(", !prof !{id}");
        }
        self.branch_meta
            .get(&(func_name.to_owned(), bb_id))
            .map_or_else(String::new, |id| format!(", !prof !{id}"))
    }

    /// Returns an ELF section suffix for hot/cold placement on Linux targets.
    /// Mach-O uses `-Wl,-order_file` in `driver.rs` instead of custom sections.
    pub(crate) fn section_attr(&self, name: &str, target_triple: &str) -> &'static str {
        if !target_triple.contains("linux") {
            return "";
        }
        match self.fn_temp(name) {
            FnTemp::Hot => " section \".text.hot\"",
            FnTemp::Cold => " section \".text.unlikely\"",
            FnTemp::Warm | FnTemp::Unknown => "",
        }
    }

    /// Chooses PGO-aware inline attributes while respecting `alwaysinline` and `noinline`.
    pub(crate) fn inline_attr(
        &self,
        f: &slime_mir::Function,
        is_exported: bool,
        has_debug: bool,
        default_small: bool,
    ) -> &'static str {
        match self.fn_temp(&f.name) {
            FnTemp::Cold => " cold noinline",
            FnTemp::Hot if !is_exported && !has_debug => {
                let stmt_count: usize = f.blocks.iter().map(|b| b.stmts.len()).sum();
                let has_calls = f
                    .blocks
                    .iter()
                    .any(|b| matches!(b.terminator, Terminator::Call { .. }));
                let within_hot = !has_calls
                    && f.blocks.len() <= self.summary.inline_hot_blocks
                    && stmt_count <= self.summary.inline_hot_stmts;
                if within_hot || default_small {
                    " hot inlinehint"
                } else {
                    " hot"
                }
            }
            FnTemp::Hot => " hot",
            FnTemp::Warm | FnTemp::Unknown if !is_exported && !has_debug && default_small => {
                " inlinehint"
            }
            FnTemp::Warm | FnTemp::Unknown => "",
        }
    }
}
