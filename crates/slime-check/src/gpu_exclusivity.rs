//! Static GPU dispatch exclusivity checking and barrier/dirty-column planning
//! backed directly by [`slime_gpu::GpuBindingExclusivity`].
//!
//! Scans every host function and test block for `Gpu.dispatch(kernel, grid, args...)`
//! sequences (as well as `Gpu.dispatch` calls sharing a buffer or `columns<T>.project(...)`
//! view):
//! - Rejects aliased mutable storage bindings in the same dispatch with `E_GPU_BINDING_ALIAS`.
//! - Allows disjoint column projections of the same buffer within one dispatch.
//! - Computes exact RAW/WAR/WAW barrier plans (`GpuDispatchPlan`) and per-buffer
//!   dirty-column masks (`DirtyMask`) across consecutive dispatches.

use std::collections::{HashMap, HashSet};

use slime_diagnostics::{Diagnostic, DiagnosticBag, Span};
use slime_gpu::{
    DirtyMask, GpuAccessMode, GpuBindingExclusivity, GpuDispatchPlan, GpuDispatchSpec,
    GpuResourceBinding, GpuResourceTarget,
};
use slime_hir::{
    DefId, HirBlock, HirCallArg, HirExpr, HirExprKind, HirFn, HirModule, HirStmtKind, LocalId,
    Resolution, StorageAccess,
};

use crate::ty::{Ty, TypeCtx};

/// Computed dispatch barriers and dirty-column upload/readback masks for one host function.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GpuDispatchSchedule {
    /// Enclosing host function name (or test name).
    pub owner: String,
    /// Ordered validated dispatch barrier plans (RAW/WAR/WAW hazards).
    pub plans: Vec<GpuDispatchPlan>,
    /// Dirty-column bitmasks keyed by buffer local id (`LocalId.0`).
    pub gpu_dirty_masks: Vec<(String, DirtyMask)>,
}

/// Validates `Gpu.dispatch(...)` binding exclusivity across all functions and tests in `hir`,
/// emitting `E_GPU_BINDING_ALIAS` diagnostics on conflicting mutable aliases and returning
/// the computed barrier/dirty-column schedules.
pub fn check_gpu_dispatches(
    hir: &HirModule,
    local_types: &HashMap<LocalId, Ty>,
    tctx: &TypeCtx,
    diagnostics: &mut DiagnosticBag,
) -> Vec<GpuDispatchSchedule> {
    let mut schedules = Vec::new();
    let mut fns: Vec<&HirFn> = hir.fns.values().collect();
    fns.sort_unstable_by_key(|f| f.def_id);
    for f in fns {
        if f.attrs.gpu_stage.is_some() {
            continue;
        }
        let Some(ref body) = f.body else {
            continue;
        };
        let mut checker = DispatchChecker {
            hir,
            local_types,
            tctx,
            diagnostics,
            exclusivity: GpuBindingExclusivity::new(),
            plans: Vec::new(),
            buffer_names: HashMap::new(),
        };
        checker.visit_block(body);
        if !checker.plans.is_empty() {
            let mut gpu_dirty_masks = Vec::new();
            let mut ids: Vec<_> = checker.buffer_names.keys().copied().collect();
            ids.sort_unstable();
            for bid in ids {
                let mask = checker.exclusivity.gpu_dirty_mask(bid);
                if !mask.is_clean() {
                    gpu_dirty_masks.push((checker.buffer_names[&bid].clone(), mask));
                }
            }
            schedules.push(GpuDispatchSchedule {
                owner: f.name.clone(),
                plans: checker.plans,
                gpu_dirty_masks,
            });
        }
    }
    for t in &hir.tests {
        let mut checker = DispatchChecker {
            hir,
            local_types,
            tctx,
            diagnostics,
            exclusivity: GpuBindingExclusivity::new(),
            plans: Vec::new(),
            buffer_names: HashMap::new(),
        };
        checker.visit_block(&t.body);
        if !checker.plans.is_empty() {
            let mut gpu_dirty_masks = Vec::new();
            let mut ids: Vec<_> = checker.buffer_names.keys().copied().collect();
            ids.sort_unstable();
            for bid in ids {
                let mask = checker.exclusivity.gpu_dirty_mask(bid);
                if !mask.is_clean() {
                    gpu_dirty_masks.push((checker.buffer_names[&bid].clone(), mask));
                }
            }
            schedules.push(GpuDispatchSchedule {
                owner: format!("test:{}", t.name),
                plans: checker.plans,
                gpu_dirty_masks,
            });
        }
    }
    schedules
}

struct DispatchChecker<'a> {
    hir: &'a HirModule,
    local_types: &'a HashMap<LocalId, Ty>,
    tctx: &'a TypeCtx,
    diagnostics: &'a mut DiagnosticBag,
    exclusivity: GpuBindingExclusivity,
    plans: Vec<GpuDispatchPlan>,
    buffer_names: HashMap<u32, String>,
}

impl<'a> DispatchChecker<'a> {
    fn visit_block(&mut self, block: &HirBlock) {
        for stmt in &block.stmts {
            match &stmt.kind {
                HirStmtKind::Let {
                    init, else_branch, ..
                } => {
                    self.visit_expr(init);
                    if let Some(eb) = else_branch {
                        self.visit_block(eb);
                    }
                }
                HirStmtKind::Assign { target, value, .. } => {
                    self.visit_expr(target);
                    self.visit_expr(value);
                    // Track CPU writes as dirty upload masks for known buffer locals.
                    for res in self.extract_targets(target) {
                        self.exclusivity.mark_cpu_dirty(res);
                    }
                }
                HirStmtKind::Expr { expr, .. }
                | HirStmtKind::Defer { body: expr }
                | HirStmtKind::ErrDefer { body: expr } => self.visit_expr(expr),
                HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
            }
        }
        if let Some(ref tail) = block.tail {
            self.visit_expr(tail);
        }
    }

    fn visit_expr(&mut self, expr: &HirExpr) {
        match &expr.kind {
            HirExprKind::MethodCall {
                base,
                method,
                args,
                ..
            } => {
                if self.is_gpu_cap_expr(base) && method == "dispatch" {
                    self.check_dispatch_call(args, expr.span);
                    return;
                }
                if self.is_gpu_cap_expr(base) && method == "submit" {
                    self.exclusivity.reset_encoder();
                    return;
                }
                self.visit_expr(base);
                for a in args {
                    self.visit_expr(&a.value);
                }
            }
            HirExprKind::Call { callee, args, .. } => {
                self.visit_expr(callee);
                for a in args {
                    self.visit_expr(&a.value);
                }
            }
            HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => self.visit_block(b),
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.visit_expr(cond);
                self.visit_block(then_branch);
                if let Some(e) = else_branch {
                    self.visit_expr(e);
                }
            }
            HirExprKind::While { cond, body, .. } => {
                self.visit_expr(cond);
                self.visit_block(body);
            }
            HirExprKind::For { iter, body, .. } => {
                self.visit_expr(iter);
                self.visit_block(body);
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.visit_expr(scrutinee);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        self.visit_expr(g);
                    }
                    self.visit_expr(&arm.body);
                }
            }
            HirExprKind::Provide { providers, body } => {
                for p in providers {
                    self.visit_expr(p);
                }
                self.visit_block(body);
            }
            HirExprKind::FormatString { parts } => {
                for p in parts {
                    if let slime_hir::HirFormatPart::Expr { expr, .. } = p {
                        self.visit_expr(expr);
                    }
                }
            }
            HirExprKind::ComptimeFor { body, .. } => self.visit_block(body),
            HirExprKind::Array(xs) | HirExprKind::Tuple(xs) => {
                for x in xs {
                    self.visit_expr(x);
                }
            }
            HirExprKind::ArrayRepeat { value, count, .. } => {
                self.visit_expr(value);
                self.visit_expr(count);
            }
            HirExprKind::Binary { lhs, rhs, .. } => {
                self.visit_expr(lhs);
                self.visit_expr(rhs);
            }
            HirExprKind::Unary { expr: e, .. }
            | HirExprKind::Field { base: e, .. }
            | HirExprKind::FieldProject { base: e, .. }
            | HirExprKind::Try(e)
            | HirExprKind::TypeApply { expr: e, .. }
            | HirExprKind::Break { value: Some(e), .. }
            | HirExprKind::Return(Some(e))
            | HirExprKind::Yield(e) => self.visit_expr(e),
            HirExprKind::Index { base, index } => {
                self.visit_expr(base);
                self.visit_expr(index);
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, v, _) in fields {
                    self.visit_expr(v);
                }
                if let Some(r) = rest {
                    self.visit_expr(r);
                }
            }
            HirExprKind::Closure { body, .. } => self.visit_expr(body),
            HirExprKind::Assert { cond, message } => {
                self.visit_expr(cond);
                if let Some(m) = message {
                    self.visit_expr(m);
                }
            }
            _ => {}
        }
    }

    fn is_gpu_cap_expr(&self, expr: &HirExpr) -> bool {
        matches!(
            &expr.kind,
            HirExprKind::Path { segments, .. } if segments.len() == 1 && segments[0] == "Gpu"
        )
    }

    fn resolve_kernel(&self, expr: &HirExpr) -> Option<&'a HirFn> {
        let HirExprKind::Path {
            res: Resolution::Def(def_id),
            ..
        } = &expr.kind
        else {
            return None;
        };
        let f = self.hir.fns.get(def_id)?;
        if f.attrs.gpu_stage == Some(slime_hir::GpuStage::Compute) {
            Some(f)
        } else {
            None
        }
    }

    fn check_dispatch_call(&mut self, args: &[HirCallArg], span: Span) {
        for a in args {
            self.visit_expr(&a.value);
        }
        let Some(kernel_arg) = args.first() else {
            return;
        };
        let Some(kernel) = self.resolve_kernel(&kernel_arg.value) else {
            return;
        };

        // Collect `@storage(read)` / `@storage(read_write)` parameters in declaration order.
        let storage_params: Vec<_> = kernel
            .params
            .iter()
            .filter(|p| p.attrs.storage.is_some())
            .collect();
        // `Gpu.dispatch(kernel, grid, storage_arg_0, storage_arg_1, ...)`
        let bind_args = args.get(2..).unwrap_or(&[]);
        let mut bindings = Vec::new();

        for (idx, (param, arg)) in storage_params.iter().zip(bind_args).enumerate() {
            let access = match param.attrs.storage {
                Some(StorageAccess::ReadWrite) => GpuAccessMode::ReadWrite,
                Some(StorageAccess::Read) | None => GpuAccessMode::Read,
            };
            let (group, binding) = param.attrs.binding.unwrap_or((0, idx as u32));
            let targets = self.extract_targets(&arg.value);
            if targets.is_empty() {
                continue;
            }
            for resource in targets {
                bindings.push(GpuResourceBinding {
                    resource,
                    group,
                    binding,
                    access,
                });
            }
        }

        if bindings.is_empty() {
            return;
        }
        let spec = GpuDispatchSpec {
            name: kernel.name.clone(),
            bindings,
        };
        match self.exclusivity.record_dispatch(&spec) {
            Ok(plan) => self.plans.push(plan),
            Err(err) => {
                self.diagnostics.push(
                    Diagnostic::error(err.message)
                        .with_code("E_GPU_BINDING_ALIAS")
                        .with_primary(
                            span,
                            format!(
                                "dispatch to `{}` aliases a mutable `@storage(read_write)` binding",
                                kernel.name
                            ),
                        )
                        .with_help(
                            "bind disjoint `columns<T>.project(...)` views or split into separate dispatches",
                        ),
                );
            }
        }
    }

    fn extract_targets(&mut self, expr: &HirExpr) -> Vec<GpuResourceTarget> {
        match &expr.kind {
            HirExprKind::Path {
                segments,
                res: Resolution::Local(lid),
            } => {
                if let Some(name) = segments.first() {
                    self.buffer_names.entry(lid.0).or_insert_with(|| name.clone());
                }
                vec![GpuResourceTarget::Buffer { buffer_id: lid.0 }]
            }
            HirExprKind::MethodCall {
                base,
                method,
                args,
                ..
            } if method == "project" => {
                let HirExprKind::Path {
                    segments,
                    res: Resolution::Local(lid),
                } = &base.kind
                else {
                    return Vec::new();
                };
                if let Some(name) = segments.first() {
                    self.buffer_names.entry(lid.0).or_insert_with(|| name.clone());
                }
                let struct_def = self.local_types.get(lid).and_then(|ty| {
                    let resolved = self.tctx.resolve(ty);
                    match resolved {
                        Ty::Columns(inner) | Ty::Slice(inner) | Ty::Table(inner) => {
                            match self.tctx.resolve(&inner) {
                                Ty::Named(did, _) => Some(did),
                                _ => None,
                            }
                        }
                        Ty::ColumnsView { elem, .. } => match self.tctx.resolve(&elem) {
                            Ty::Named(did, _) => Some(did),
                            _ => None,
                        },
                        _ => None,
                    }
                });
                let mut seen = HashSet::new();
                let mut targets = Vec::new();
                for a in args {
                    if let HirExprKind::Path { segments: fs, .. } = &a.value.kind {
                        if let Some(fname) = fs.first() {
                            let col_idx = struct_def
                                .and_then(|did| self.field_index(did, fname))
                                .unwrap_or_else(|| stable_col_fallback(fname));
                            if seen.insert(col_idx) {
                                targets.push(GpuResourceTarget::Column {
                                    buffer_id: lid.0,
                                    column_index: col_idx,
                                });
                            }
                        }
                    }
                }
                targets
            }
            _ => Vec::new(),
        }
    }

    fn field_index(&self, def_id: DefId, field_name: &str) -> Option<u32> {
        let s = self.hir.structs.get(&def_id)?;
        s.fields
            .iter()
            .position(|f| f.name == field_name)
            .map(|i| i as u32)
    }
}

fn stable_col_fallback(name: &str) -> u32 {
    let mut h: u32 = 2166136261;
    for &b in name.as_bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(16777619);
    }
    h
}
