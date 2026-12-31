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
    DefId, HirBlock, HirCallArg, HirExpr, HirExprKind, HirFn, HirModule, HirPatternKind,
    HirStmtKind, LocalId, Resolution, StorageAccess,
};
use slime_syntax::ast::Literal;
use slime_syntax::token::IntBase;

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
            state: FlowState::default(),
            plans: Vec::new(),
            buffer_names: HashMap::new(),
            emit_plans: true,
        };
        checker.visit_block(body);
        if !checker.plans.is_empty() {
            let mut gpu_dirty_masks = Vec::new();
            let mut ids: Vec<_> = checker.buffer_names.keys().copied().collect();
            ids.sort_unstable();
            for bid in ids {
                let mask = checker.state.exclusivity.gpu_dirty_mask(bid);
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
            state: FlowState::default(),
            plans: Vec::new(),
            buffer_names: HashMap::new(),
            emit_plans: true,
        };
        checker.visit_block(&t.body);
        if !checker.plans.is_empty() {
            let mut gpu_dirty_masks = Vec::new();
            let mut ids: Vec<_> = checker.buffer_names.keys().copied().collect();
            ids.sort_unstable();
            for bid in ids {
                let mask = checker.state.exclusivity.gpu_dirty_mask(bid);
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

#[derive(Clone, Default)]
struct FlowState {
    exclusivity: GpuBindingExclusivity,
    pending_reads: Vec<GpuResourceTarget>,
    pending_writes: Vec<GpuResourceTarget>,
    in_flight_reads: Vec<GpuResourceTarget>,
    in_flight_writes: Vec<GpuResourceTarget>,
    host_mapped_reads: Vec<GpuResourceTarget>,
    host_mapped_writes: Vec<GpuResourceTarget>,
    released_buffers: HashSet<u32>,
    abandoned_readbacks: HashSet<u32>,
    device_lost: bool,
    local_aliases: HashMap<LocalId, Vec<GpuResourceTarget>>,
}

impl FlowState {
    fn push_unique(list: &mut Vec<GpuResourceTarget>, item: GpuResourceTarget) {
        if !list.contains(&item) {
            list.push(item);
        }
    }

    fn merge_from(&mut self, other: &Self) {
        for &r in &other.pending_reads {
            Self::push_unique(&mut self.pending_reads, r);
        }
        for &r in &other.pending_writes {
            Self::push_unique(&mut self.pending_writes, r);
        }
        for &r in &other.in_flight_reads {
            Self::push_unique(&mut self.in_flight_reads, r);
        }
        for &r in &other.in_flight_writes {
            Self::push_unique(&mut self.in_flight_writes, r);
        }
        for &r in &other.host_mapped_reads {
            Self::push_unique(&mut self.host_mapped_reads, r);
        }
        for &r in &other.host_mapped_writes {
            Self::push_unique(&mut self.host_mapped_writes, r);
        }
        self.released_buffers.extend(&other.released_buffers);
        self.abandoned_readbacks.extend(&other.abandoned_readbacks);
        self.device_lost |= other.device_lost;
        // Retain only alias bindings consistent across both branches; merge union otherwise.
        for (&lid, targets) in &other.local_aliases {
            let entry = self.local_aliases.entry(lid).or_default();
            for &t in targets {
                Self::push_unique(entry, t);
            }
        }
        // Keep the union of GPU dirty masks on the outer state for conservative upload planning.
        self.exclusivity.merge_from(&other.exclusivity);
    }

    fn has_active_gpu_overlap(&self, target: GpuResourceTarget, include_reads: bool) -> bool {
        let write_hit = self.pending_writes.iter().any(|w| w.overlaps(target))
            || self.in_flight_writes.iter().any(|w| w.overlaps(target));
        if write_hit {
            return true;
        }
        include_reads
            && (self.pending_reads.iter().any(|r| r.overlaps(target))
                || self.in_flight_reads.iter().any(|r| r.overlaps(target)))
    }

    fn has_host_map_overlap(&self, target: GpuResourceTarget, include_reads: bool) -> bool {
        let write_hit = self.host_mapped_writes.iter().any(|w| w.overlaps(target));
        if write_hit {
            return true;
        }
        include_reads && self.host_mapped_reads.iter().any(|r| r.overlaps(target))
    }

    fn target_buffer_id(target: GpuResourceTarget) -> u32 {
        match target {
            GpuResourceTarget::Buffer { buffer_id }
            | GpuResourceTarget::Column { buffer_id, .. }
            | GpuResourceTarget::ByteRange { buffer_id, .. } => buffer_id,
        }
    }
}

struct DispatchChecker<'a> {
    hir: &'a HirModule,
    local_types: &'a HashMap<LocalId, Ty>,
    tctx: &'a TypeCtx,
    diagnostics: &'a mut DiagnosticBag,
    state: FlowState,
    plans: Vec<GpuDispatchPlan>,
    buffer_names: HashMap<u32, String>,
    emit_plans: bool,
}

impl<'a> DispatchChecker<'a> {
    fn visit_block(&mut self, block: &HirBlock) {
        for stmt in &block.stmts {
            match &stmt.kind {
                HirStmtKind::Let {
                    pattern,
                    init,
                    else_branch,
                    ..
                } => {
                    self.visit_expr(init);
                    if let HirPatternKind::Binding { local, .. } = pattern.kind {
                        let aliased = self.extract_targets(init);
                        if !aliased.is_empty() && Self::is_alias_init(init) {
                            self.state.local_aliases.insert(local, aliased);
                        } else {
                            self.state.local_aliases.remove(&local);
                        }
                    }
                    if let Some(eb) = else_branch {
                        let saved = self.state.clone();
                        self.visit_block(eb);
                        self.state.merge_from(&saved);
                    }
                }
                HirStmtKind::Assign { target, value, .. } => {
                    self.visit_expr(value);
                    let targets = self.extract_mutation_targets(target);
                    self.visit_assign_target_subexprs(target);
                    for res in &targets {
                        self.check_cpu_mutation(*res, stmt.span);
                        self.state.exclusivity.mark_cpu_dirty(*res);
                    }
                    // Update alias table if a mutable local alias binding is reassigned directly.
                    if let HirExprKind::Path {
                        res: Resolution::Local(lid),
                        ..
                    } = &target.kind
                    {
                        let rhs = self.extract_targets(value);
                        if !rhs.is_empty() && Self::is_alias_init(value) {
                            self.state.local_aliases.insert(*lid, rhs);
                        } else {
                            self.state.local_aliases.remove(lid);
                        }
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

    fn is_alias_init(expr: &HirExpr) -> bool {
        match &expr.kind {
            HirExprKind::Path {
                res: Resolution::Local(_),
                ..
            } => true,
            HirExprKind::MethodCall { method, .. } => {
                matches!(method.as_str(), "project" | "slice")
            }
            _ => false,
        }
    }

    fn visit_assign_target_subexprs(&mut self, expr: &HirExpr) {
        match &expr.kind {
            HirExprKind::Index { base, index } => {
                self.visit_expr(index);
                self.visit_assign_target_subexprs(base);
            }
            HirExprKind::Field { base, .. } | HirExprKind::FieldProject { base, .. } => {
                self.visit_assign_target_subexprs(base);
            }
            _ => self.visit_expr(expr),
        }
    }

    fn check_cpu_mutation(&mut self, target: GpuResourceTarget, span: Span) {
        let bid = FlowState::target_buffer_id(target);
        if self.state.device_lost {
            self.diagnostics.push(
                Diagnostic::error("cannot mutate GPU buffer after device loss")
                    .with_code("E_GPU_DEVICE_LOST")
                    .with_primary(span, "device epoch is lost; recover before accessing buffers"),
            );
            return;
        }
        if self.state.released_buffers.contains(&bid) {
            self.diagnostics.push(
                Diagnostic::error("cannot mutate released GPU buffer handle")
                    .with_code("E_GPU_STALE_HANDLE")
                    .with_primary(span, "buffer handle was already released"),
            );
            return;
        }
        if self.state.has_host_map_overlap(target, true) {
            self.diagnostics.push(
                Diagnostic::error("cannot directly mutate GPU buffer span while host-mapped")
                    .with_code("E_GPU_HOST_MAP")
                    .with_primary(span, "unmap the buffer or write through the active map handle"),
            );
            return;
        }
        if self.state.has_active_gpu_overlap(target, true) {
            self.diagnostics.push(
                Diagnostic::error("host write before GPU completion")
                    .with_code("E_GPU_IN_FLIGHT")
                    .with_primary(span, "buffer span has a pending or in-flight GPU access")
                    .with_help(
                        "wait for completion (`Gpu.wait(...)`) before mutating on the CPU, or write to a disjoint span or buffer",
                    ),
            );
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
                if self.is_gpu_cap_expr(base)
                    && self.handle_gpu_cap_method(method, args, expr.span)
                {
                    return;
                }
                if Self::is_mutating_host_method(method) {
                    let targets = self.extract_targets(base);
                    for res in targets {
                        self.check_cpu_mutation(res, expr.span);
                    }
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
            HirExprKind::Block(b) => self.visit_block(b),
            HirExprKind::Loop { body: b, .. } => self.visit_loop_body(b),
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.visit_expr(cond);
                let base = self.state.clone();
                self.visit_block(then_branch);
                let then_state = std::mem::replace(&mut self.state, base.clone());
                if let Some(e) = else_branch {
                    self.visit_expr(e);
                }
                self.state.merge_from(&then_state);
            }
            HirExprKind::While { cond, body, .. } => {
                self.visit_expr(cond);
                self.visit_loop_body(body);
            }
            HirExprKind::For { iter, body, .. } => {
                self.visit_expr(iter);
                self.visit_loop_body(body);
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.visit_expr(scrutinee);
                let base = self.state.clone();
                let mut joined: Option<FlowState> = None;
                for arm in arms {
                    self.state = base.clone();
                    if let Some(g) = &arm.guard {
                        self.visit_expr(g);
                    }
                    self.visit_expr(&arm.body);
                    match &mut joined {
                        Some(acc) => acc.merge_from(&self.state),
                        None => joined = Some(self.state.clone()),
                    }
                }
                self.state = joined.unwrap_or(base);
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
            HirExprKind::When { then_branch, else_branch, .. } => {
                self.visit_block(then_branch);
                if let Some(other) = else_branch {
                    self.visit_expr(other);
                }
            }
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
                self.visit_expr(index);
                for res in self.extract_targets(base) {
                    let bid = FlowState::target_buffer_id(res);
                    if self.state.device_lost {
                        self.diagnostics.push(
                            Diagnostic::error("cannot read GPU buffer after device loss")
                                .with_code("E_GPU_DEVICE_LOST")
                                .with_primary(expr.span, "device epoch is lost; recover before accessing buffers"),
                        );
                    } else if self.state.released_buffers.contains(&bid) {
                        self.diagnostics.push(
                            Diagnostic::error("cannot read released GPU buffer handle")
                                .with_code("E_GPU_STALE_HANDLE")
                                .with_primary(expr.span, "buffer handle was already released"),
                        );
                    } else if self.state.has_active_gpu_overlap(res, false) {
                        self.diagnostics.push(
                            Diagnostic::error("host read before GPU write completion")
                                .with_code("E_GPU_IN_FLIGHT")
                                .with_primary(expr.span, "buffer span has a pending or in-flight GPU write")
                                .with_help("wait for GPU completion before reading written elements on the CPU"),
                        );
                    } else if self.state.has_host_map_overlap(res, false) {
                        self.diagnostics.push(
                            Diagnostic::error("host read conflicts with active exclusive write map")
                                .with_code("E_GPU_HOST_MAP")
                                .with_primary(expr.span, "unmap the active write mapping before reading directly"),
                        );
                    }
                }
                self.visit_expr(base);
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
            HirExprKind::MapLit(pairs) => {
                for (k, v) in pairs {
                    self.visit_expr(k);
                    self.visit_expr(v);
                }
            }
            HirExprKind::EnumShorthand { args, .. } => {
                for a in args.iter().flatten() {
                    self.visit_expr(&a.value);
                }
            }
            HirExprKind::Range { start, end, .. } => {
                if let Some(s) = start {
                    self.visit_expr(s);
                }
                if let Some(e) = end {
                    self.visit_expr(e);
                }
            }
            _ => {}
        }
    }

    fn visit_loop_body(&mut self, body: &HirBlock) {
        let entry = self.state.clone();
        self.visit_block(body);
        // Check one back-edge pass without emitting duplicate plans.
        let prev_emit = self.emit_plans;
        let after_first = self.state.clone();
        self.emit_plans = false;
        self.visit_block(body);
        self.emit_plans = prev_emit;
        self.state.merge_from(&after_first);
        self.state.merge_from(&entry);
    }

    fn is_mutating_host_method(method: &str) -> bool {
        matches!(
            method,
            "write" | "push" | "pop" | "clear" | "insert" | "remove" | "truncate" | "set" | "fill"
        )
    }

    fn handle_gpu_cap_method(
        &mut self,
        method: &str,
        args: &[HirCallArg],
        span: Span,
    ) -> bool {
        if method == "dispatch" {
            self.check_dispatch_call(args, span);
            return true;
        }
        if !matches!(
            method,
            "submit"
                | "wait"
                | "fence_wait"
                | "cancel"
                | "readback"
                | "release"
                | "map_read"
                | "map_write"
                | "unmap"
                | "device_lost"
        ) {
            return false;
        }
        for a in args {
            self.visit_expr(&a.value);
        }
        match method {
            "submit" => {
                let pr = std::mem::take(&mut self.state.pending_reads);
                let pw = std::mem::take(&mut self.state.pending_writes);
                for r in pr {
                    FlowState::push_unique(&mut self.state.in_flight_reads, r);
                }
                for w in pw {
                    FlowState::push_unique(&mut self.state.in_flight_writes, w);
                }
                self.state.exclusivity.reset_encoder();
                true
            }
            "wait" | "fence_wait" => {
                if args.is_empty() {
                    self.state.pending_reads.clear();
                    self.state.pending_writes.clear();
                    self.state.in_flight_reads.clear();
                    self.state.in_flight_writes.clear();
                } else {
                    for a in args {
                        for t in self.extract_targets(&a.value) {
                            retain_minus_covered(&mut self.state.pending_reads, t);
                            retain_minus_covered(&mut self.state.pending_writes, t);
                            retain_minus_covered(&mut self.state.in_flight_reads, t);
                            retain_minus_covered(&mut self.state.in_flight_writes, t);
                        }
                    }
                }
                true
            }
            "cancel" => {
                if self.state.device_lost {
                    self.diagnostics.push(
                        Diagnostic::error("cannot cancel on lost device epoch")
                            .with_code("E_GPU_DEVICE_LOST")
                            .with_primary(span, "device epoch is lost"),
                    );
                    return true;
                }
                // Keep cancelled work in-flight until `Gpu.wait` confirms hardware retirement,
                // while marking readbacks from the cancelled generation abandoned immediately.
                if args.is_empty() {
                    for t in self
                        .state
                        .in_flight_writes
                        .iter()
                        .chain(&self.state.pending_writes)
                    {
                        self.state
                            .abandoned_readbacks
                            .insert(FlowState::target_buffer_id(*t));
                    }
                    let pr = std::mem::take(&mut self.state.pending_reads);
                    let pw = std::mem::take(&mut self.state.pending_writes);
                    for r in pr {
                        FlowState::push_unique(&mut self.state.in_flight_reads, r);
                    }
                    for w in pw {
                        FlowState::push_unique(&mut self.state.in_flight_writes, w);
                    }
                } else {
                    for a in args {
                        for t in self.extract_targets(&a.value) {
                            self.state
                                .abandoned_readbacks
                                .insert(FlowState::target_buffer_id(t));
                        }
                    }
                }
                true
            }
            "readback" => {
                for a in args {
                    for t in self.extract_targets(&a.value) {
                        let bid = FlowState::target_buffer_id(t);
                        if self.state.device_lost {
                            self.diagnostics.push(
                                Diagnostic::error("readback attempted on lost device epoch")
                                    .with_code("E_GPU_DEVICE_LOST")
                                    .with_primary(span, "device is lost"),
                            );
                        } else if self.state.released_buffers.contains(&bid) {
                            self.diagnostics.push(
                                Diagnostic::error("readback references released buffer handle")
                                    .with_code("E_GPU_STALE_HANDLE")
                                    .with_primary(span, "buffer was already released"),
                            );
                        } else if self.state.abandoned_readbacks.contains(&bid) {
                            self.diagnostics.push(
                                Diagnostic::error("readback from abandoned generation")
                                    .with_code("E_GPU_ABANDONED_GENERATION")
                                    .with_primary(span, "submission generation was cancelled"),
                            );
                        } else if self.state.has_active_gpu_overlap(t, false) {
                            self.diagnostics.push(
                                Diagnostic::error("readback before GPU completion")
                                    .with_code("E_GPU_IN_FLIGHT")
                                    .with_primary(span, "wait for GPU completion before readback"),
                            );
                        }
                    }
                }
                true
            }
            "release" => {
                if self.state.device_lost {
                    self.diagnostics.push(
                        Diagnostic::error("cannot release GPU buffer on lost device epoch")
                            .with_code("E_GPU_DEVICE_LOST")
                            .with_primary(span, "device epoch is lost"),
                    );
                    return true;
                }
                for a in args {
                    for t in self.extract_targets(&a.value) {
                        let bid = FlowState::target_buffer_id(t);
                        if !self.state.released_buffers.insert(bid) {
                            self.diagnostics.push(
                                Diagnostic::error("double release of GPU buffer handle")
                                    .with_code("E_GPU_STALE_HANDLE")
                                    .with_primary(span, "buffer handle was already released"),
                            );
                        }
                    }
                }
                true
            }
            "map_read" | "map_write" => {
                let is_write = method == "map_write";
                for a in args {
                    for t in self.extract_targets(&a.value) {
                        let bid = FlowState::target_buffer_id(t);
                        if self.state.device_lost {
                            self.diagnostics.push(
                                Diagnostic::error("cannot map GPU buffer on lost device epoch")
                                    .with_code("E_GPU_DEVICE_LOST")
                                    .with_primary(span, "device epoch is lost"),
                            );
                        } else if self.state.released_buffers.contains(&bid) {
                            self.diagnostics.push(
                                Diagnostic::error("cannot map released GPU buffer handle")
                                    .with_code("E_GPU_STALE_HANDLE")
                                    .with_primary(span, "buffer handle was already released"),
                            );
                        } else if self.state.has_host_map_overlap(t, is_write) {
                            self.diagnostics.push(
                                Diagnostic::error("overlapping host mapping on GPU buffer span")
                                    .with_code("E_GPU_HOST_MAP")
                                    .with_primary(span, "buffer span is already host-mapped"),
                            );
                        } else if self.state.has_active_gpu_overlap(t, is_write) {
                            self.diagnostics.push(
                                Diagnostic::error("cannot map GPU buffer span while in-flight")
                                    .with_code("E_GPU_IN_FLIGHT")
                                    .with_primary(span, "wait for completion before mapping"),
                            );
                        } else if is_write {
                            FlowState::push_unique(&mut self.state.host_mapped_writes, t);
                        } else {
                            FlowState::push_unique(&mut self.state.host_mapped_reads, t);
                        }
                    }
                }
                true
            }
            "unmap" => {
                if self.state.device_lost {
                    self.diagnostics.push(
                        Diagnostic::error("cannot unmap GPU buffer on lost device epoch")
                            .with_code("E_GPU_DEVICE_LOST")
                            .with_primary(span, "device epoch is lost"),
                    );
                    return true;
                }
                for a in args {
                    for t in self.extract_targets(&a.value) {
                        let removed_r = retain_minus_covered(&mut self.state.host_mapped_reads, t);
                        let removed_w = retain_minus_covered(&mut self.state.host_mapped_writes, t);
                        if !removed_r && !removed_w {
                            self.diagnostics.push(
                                Diagnostic::error("unmap targets stale or unmapped GPU buffer span")
                                    .with_code("E_GPU_STALE_HANDLE")
                                    .with_primary(span, "buffer span has no matching active host map"),
                            );
                        }
                    }
                }
                true
            }
            "device_lost" => {
                self.state.device_lost = true;
                for t in self
                    .state
                    .in_flight_writes
                    .iter()
                    .chain(&self.state.pending_writes)
                {
                    self.state
                        .abandoned_readbacks
                        .insert(FlowState::target_buffer_id(*t));
                }
                true
            }
            _ => false,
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

        // Include `@uniform` parameters in declaration order so storage arguments stay aligned.
        let bind_params: Vec<_> = kernel
            .params
            .iter()
            .filter(|p| p.attrs.storage.is_some() || p.attrs.is_uniform)
            .collect();
        // `Gpu.dispatch(kernel, grid, arg_0, arg_1, ...)`
        let bind_args = args.get(2..).unwrap_or(&[]);
        let mut bindings = Vec::new();

        for (idx, (param, arg)) in bind_params.iter().zip(bind_args).enumerate() {
            let access = match (param.attrs.storage, param.attrs.is_uniform) {
                (Some(StorageAccess::ReadWrite), _) => GpuAccessMode::ReadWrite,
                (Some(StorageAccess::Read), _) | (None, true) => GpuAccessMode::Read,
                (None, false) => continue,
            };
            let (group, binding) = param.attrs.binding.unwrap_or((0, idx as u32));
            let targets = self.extract_targets(&arg.value);
            if targets.is_empty() {
                continue;
            }
            for resource in targets {
                let bid = FlowState::target_buffer_id(resource);
                if self.state.device_lost {
                    self.diagnostics.push(
                        Diagnostic::error("cannot dispatch against lost device epoch")
                            .with_code("E_GPU_DEVICE_LOST")
                            .with_primary(span, "device epoch is lost"),
                    );
                    continue;
                }
                if self.state.released_buffers.contains(&bid) {
                    self.diagnostics.push(
                        Diagnostic::error("cannot bind released GPU buffer handle")
                            .with_code("E_GPU_STALE_HANDLE")
                            .with_primary(arg.span, "buffer handle was already released"),
                    );
                    continue;
                }
                if self
                    .state
                    .has_host_map_overlap(resource, access == GpuAccessMode::ReadWrite)
                {
                    self.diagnostics.push(
                        Diagnostic::error("cannot dispatch GPU access overlapping active host map")
                            .with_code("E_GPU_HOST_MAP")
                            .with_primary(arg.span, "unmap the buffer span before dispatching"),
                    );
                    continue;
                }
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
            bindings: bindings.clone(),
        };
        match self.state.exclusivity.record_dispatch(&spec) {
            Ok(plan) => {
                if self.emit_plans {
                    self.plans.push(plan);
                }
                for b in &bindings {
                    match b.access {
                        GpuAccessMode::Read => {
                            FlowState::push_unique(&mut self.state.pending_reads, b.resource);
                        }
                        GpuAccessMode::ReadWrite => {
                            // Starting a fresh write after prior cancelled work retired begins a new generation.
                            if !self.state.has_active_gpu_overlap(b.resource, true) {
                                self.state
                                    .abandoned_readbacks
                                    .remove(&FlowState::target_buffer_id(b.resource));
                            }
                            FlowState::push_unique(&mut self.state.pending_writes, b.resource);
                        }
                    }
                }
            }
            Err(err) => {
                if self.emit_plans {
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
    }

    fn extract_mutation_targets(&mut self, expr: &HirExpr) -> Vec<GpuResourceTarget> {
        match &expr.kind {
            HirExprKind::Index { base, .. }
            | HirExprKind::Field { base, .. }
            | HirExprKind::FieldProject { base, .. } => self.extract_mutation_targets(base),
            _ => self.extract_targets(expr),
        }
    }

    fn extract_targets(&mut self, expr: &HirExpr) -> Vec<GpuResourceTarget> {
        match &expr.kind {
            HirExprKind::Path {
                segments,
                res: Resolution::Local(lid),
            } => {
                if let Some(aliased) = self.state.local_aliases.get(lid).cloned() {
                    return aliased;
                }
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
            } if method == "slice" && args.len() == 2 => {
                let bases = self.extract_targets(base);
                let (Some(offset), Some(len)) = (
                    literal_u64(&args[0].value),
                    literal_u64(&args[1].value),
                ) else {
                    return bases;
                };
                bases
                    .into_iter()
                    .map(|t| match t {
                        GpuResourceTarget::ByteRange {
                            buffer_id,
                            offset: base_off,
                            len: base_len,
                        } => {
                            let in_bounds = offset
                                .checked_add(len)
                                .is_some_and(|rel_end| rel_end <= base_len);
                            let new_off = base_off.checked_add(offset);
                            if in_bounds {
                                if let Some(off) = new_off {
                                    return GpuResourceTarget::ByteRange {
                                        buffer_id,
                                        offset: off,
                                        len,
                                    };
                                }
                            }
                            t
                        }
                        GpuResourceTarget::Buffer { buffer_id } => GpuResourceTarget::ByteRange {
                            buffer_id,
                            offset,
                            len,
                        },
                        other => other,
                    })
                    .collect()
            }
            HirExprKind::MethodCall {
                base,
                method,
                args,
                ..
            } if method == "project" => {
                let (root_bid, root_lid) = match &base.kind {
                    HirExprKind::Path {
                        segments,
                        res: Resolution::Local(lid),
                    } => match self.state.local_aliases.get(lid).map(Vec::as_slice) {
                        Some([GpuResourceTarget::Buffer { buffer_id }]) => {
                            (*buffer_id, LocalId(*buffer_id))
                        }
                        _ => {
                            if let Some(name) = segments.first() {
                                self.buffer_names
                                    .entry(lid.0)
                                    .or_insert_with(|| name.clone());
                            }
                            (lid.0, *lid)
                        }
                    },
                    _ => {
                        let bases = self.extract_targets(base);
                        let Some(first) = bases.first() else {
                            return Vec::new();
                        };
                        let bid = FlowState::target_buffer_id(*first);
                        (bid, LocalId(bid))
                    }
                };
                let struct_def = self.local_types.get(&root_lid).and_then(|ty| {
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
                                    buffer_id: root_bid,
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

fn retain_minus_covered(list: &mut Vec<GpuResourceTarget>, covered: GpuResourceTarget) -> bool {
    let mut changed = false;
    let mut next = Vec::with_capacity(list.len());
    for item in list.drain(..) {
        if covered.covers(item) {
            changed = true;
            continue;
        }
        if let (
            GpuResourceTarget::ByteRange {
                buffer_id,
                offset: ao,
                len: al,
            },
            GpuResourceTarget::ByteRange {
                buffer_id: b_id,
                offset: bo,
                len: bl,
            },
        ) = (item, covered)
        {
            if buffer_id == b_id && item.overlaps(covered) {
                if let (Some(ae), Some(be)) = (ao.checked_add(al), bo.checked_add(bl)) {
                    changed = true;
                    if bo > ao {
                        next.push(GpuResourceTarget::ByteRange {
                            buffer_id,
                            offset: ao,
                            len: bo - ao,
                        });
                    }
                    if be < ae {
                        next.push(GpuResourceTarget::ByteRange {
                            buffer_id,
                            offset: be,
                            len: ae - be,
                        });
                    }
                    continue;
                }
            }
        }
        next.push(item);
    }
    *list = next;
    changed
}

fn literal_u64(expr: &HirExpr) -> Option<u64> {
    let HirExprKind::Literal(Literal::Int { base, text, .. }) = &expr.kind else {
        return None;
    };
    let radix = match base {
        IntBase::Binary => 2,
        IntBase::Octal => 8,
        IntBase::Decimal => 10,
        IntBase::Hex => 16,
    };
    let cleaned = text.replace('_', "");
    u64::from_str_radix(&cleaned, radix).ok()
}

fn stable_col_fallback(name: &str) -> u32 {
    let mut h: u32 = 2166136261;
    for &b in name.as_bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(16777619);
    }
    h
}
