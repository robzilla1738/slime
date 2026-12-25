//! Lightweight per-function MIR and `@gpu` summaries for LSP code lenses.

use std::collections::HashMap;

use slime_diagnostics::{FileId, Span};
use slime_lower::summarize_gpu_entries;
use slime_mir::{Rvalue, Statement, Terminator};

use crate::db::SlimeDb;

/// Code-lens metadata attached to a top-level function or `@gpu` entry point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeLensInfo {
    /// Function name as declared in source.
    pub fn_name: String,
    /// Declaration span where the lens attaches.
    pub span: Span,
    /// Compact human-readable lens label.
    pub title: String,
    /// Total MIR trap/bounds/overflow sites inside the function body.
    pub traps: usize,
    /// Total MIR allocation sites inside the function body.
    pub allocs: usize,
    /// Whether the function is marked `@no_alloc`.
    pub is_no_alloc: bool,
    /// Optional `@gpu` stage (`"vertex"`, `"fragment"`, `"compute"`).
    pub gpu_stage: Option<&'static str>,
    /// Number of referenced SoA columns (vertex shaders).
    pub used_columns: usize,
    /// Number of pruned SoA columns (vertex shaders).
    pub pruned_columns: usize,
}

fn count_mir_traps_allocs(func: &slime_mir::Function) -> (usize, usize) {
    let mut traps = 0usize;
    let mut allocs = 0usize;
    for bb in &func.blocks {
        for stmt in &bb.stmts {
            match stmt {
                Statement::Assert { .. }
                | Statement::TableSet { .. }
                | Statement::TableSetAt { .. }
                | Statement::TableRemove { .. }
                | Statement::TableSwapRemove { .. }
                | Statement::ColumnsSetAt { .. }
                | Statement::ColumnsRemove { .. }
                | Statement::ColumnsSwapRemove { .. } => traps += 1,
                Statement::Assign { rvalue, .. } => match rvalue {
                    Rvalue::Subslice { .. }
                    | Rvalue::TableGet { .. }
                    | Rvalue::TableGetMut { .. }
                    | Rvalue::TableGetAt { .. }
                    | Rvalue::ColumnsGetAt { .. } => traps += 1,
                    Rvalue::TableNew { .. }
                    | Rvalue::TableInsert { .. }
                    | Rvalue::ColumnsNew { .. }
                    | Rvalue::ColumnsIntoTable { .. }
                    | Rvalue::Alloc { .. } => allocs += 1,
                    _ => {}
                },
                Statement::TableReserve { .. }
                | Statement::ColumnsReserve { .. }
                | Statement::ColumnsPush { .. } => allocs += 1,
                _ => {}
            }
        }
        if matches!(bb.terminator, Terminator::Trap { .. }) {
            traps += 1;
        }
    }
    (traps, allocs)
}

impl SlimeDb {
    /// Computes lightweight code-lens summaries for top-level functions and `@gpu`
    /// entry points in `file` using the cached HIR, type check, and verified MIR.
    pub fn code_lenses(&self, file: FileId) -> Vec<CodeLensInfo> {
        let Some(hir) = self.hir(file) else {
            return Vec::new();
        };
        let mir = self.verified_mir(file);
        let gpu_map: HashMap<String, _> = self
            .check_result(file)
            .filter(|c| !c.diagnostics.has_errors())
            .map(|check| {
                let name = self.file_path(file).unwrap_or("module");
                summarize_gpu_entries(name, hir, check)
                    .into_iter()
                    .map(|g| (g.name.clone(), g))
                    .collect()
            })
            .unwrap_or_default();

        let mut fns: Vec<_> = hir.fns.values().filter(|f| f.owner.is_none()).collect();
        fns.sort_by_key(|f| (f.span.start, f.def_id.0));

        let mut out = Vec::with_capacity(fns.len());
        for f in fns {
            let (traps, allocs) = mir
                .and_then(|m| m.func_by_name(&f.name))
                .map(count_mir_traps_allocs)
                .unwrap_or((0, 0));
            let gpu = gpu_map.get(&f.name);
            let mut parts = Vec::new();
            if let Some(g) = gpu {
                parts.push(format!("@gpu({})", g.stage));
                if g.used_columns > 0 || g.pruned_columns > 0 {
                    let total = g.used_columns + g.pruned_columns;
                    parts.push(format!("{}/{total} cols ({} pruned)", g.used_columns, g.pruned_columns));
                }
            }
            if f.attrs.is_no_alloc {
                parts.push("@no_alloc".to_owned());
            }
            parts.push(format!("{traps} trap{}", if traps == 1 { "" } else { "s" }));
            parts.push(format!("{allocs} alloc{}", if allocs == 1 { "" } else { "s" }));
            let title = parts.join(" · ");
            out.push(CodeLensInfo {
                fn_name: f.name.clone(),
                span: f.span,
                title,
                traps,
                allocs,
                is_no_alloc: f.attrs.is_no_alloc,
                gpu_stage: gpu.map(|g| g.stage),
                used_columns: gpu.map_or(0, |g| g.used_columns),
                pruned_columns: gpu.map_or(0, |g| g.pruned_columns),
            });
        }
        out
    }
}
