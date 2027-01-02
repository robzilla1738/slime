//! Static taint, misuse, and constant-time checker for `Secret<T>` values (`D05`).
//!
//! Runs after bidirectional type checking so every expression carries its resolved,
//! zonked [`Ty`]. Returns immediately when `!hir.has_secrets`, adding zero overhead
//! to ordinary modules.
//!
//! Enforced diagnostics:
//! - `E0335`: Early/non-constant-time comparison (`==`, `!=`, `<`, `<=`, `>`, `>=`,
//!   or prefix/search/cmp methods) on a `Secret<T>` or secret-tainted value.
//! - `E0336`: Secret-dependent control flow (`if`, `while`, `for` bound/dynamic
//!   iterable, `match`, guard, `&&`, `||`, `assert`, `?`), variable-time operations
//!   (`/`, `%`, variable shift/rotate amount), indirect unchecked function-pointer
//!   calls with secret arguments, or calls into functions whose parameter reaches
//!   a secret-sensitive sink.
//! - `E0337`: Secret indexing, slice range bounds, or `Map`/`Set` lookup/insertion
//!   key (cache/hash timing leaks).
//! - `E0338`: Secret or secret-tainted value passed to recording, logging, tracing,
//!   replay, storage, filesystem, network, or database sinks.

use std::collections::{HashMap, HashSet};

use slime_diagnostics::Span;
use slime_hir::{DefId, HirExpr, HirExprKind, HirModule, LocalId, Resolution};
use slime_syntax::ast::BinaryOp;

use crate::checker::{resolve_hir_type, CheckResult};
use crate::ty::{subst_ty, Ty};

mod analyzer;
mod calls;

use analyzer::Analyzer;

/// Source-level secret violation kind attached to interprocedural parameter summaries.
#[derive(Clone, Debug)]
pub(super) struct SinkInfo {
    pub(super) code: &'static str,
    pub(super) message: String,
    pub(super) label: &'static str,
    pub(super) help: &'static str,
    pub(super) span: Span,
}

/// Summary of how each function parameter interacts with secrets.
#[derive(Clone, Debug, Default)]
pub(super) struct FnSummary {
    /// `param_to_ret[i]` is true when taint on parameter `i` flows into the return value.
    pub(super) param_to_ret: Vec<bool>,
    /// Return taint produced independently of parameter taint.
    pub(super) returns_taint: Taint,
    /// `param_sinks[i]` records distinct secret-sensitive sink codes reached by parameter `i`.
    pub(super) param_sinks: Vec<Vec<SinkInfo>>,
    /// `param_elem_sinks[i]` records sinks reached when only elements of a slice/array/vec parameter are secret.
    pub(super) param_elem_sinks: Vec<Vec<SinkInfo>>,
    /// `param_elem_ret[i]` records return taint when only elements of a slice/array/vec parameter are secret.
    pub(super) param_elem_ret: Vec<Taint>,
    /// `param_to_mut[i][j]` is true when taint on parameter `j` flows into `mut` parameter `i`.
    pub(super) param_to_mut: Vec<Vec<bool>>,
}

impl FnSummary {
    fn new(arity: usize) -> Self {
        Self {
            param_to_ret: vec![false; arity],
            returns_taint: Taint::PUBLIC,
            param_sinks: vec![Vec::new(); arity],
            param_elem_sinks: vec![Vec::new(); arity],
            param_elem_ret: vec![Taint::PUBLIC; arity],
            param_to_mut: vec![vec![false; arity]; arity],
        }
    }

    fn merge_from(&mut self, other: &Self) -> bool {
        let mut changed = false;
        if other.returns_taint != self.returns_taint {
            let joined = self.returns_taint.join(other.returns_taint);
            if joined != self.returns_taint {
                self.returns_taint = joined;
                changed = true;
            }
        }
        for (dst, src) in self.param_to_ret.iter_mut().zip(&other.param_to_ret) {
            if *src && !*dst {
                *dst = true;
                changed = true;
            }
        }
        for (dst, src) in self.param_sinks.iter_mut().zip(&other.param_sinks) {
            for sink in src {
                if !dst.iter().any(|existing| existing.code == sink.code) && dst.len() < 4 {
                    dst.push(sink.clone());
                    changed = true;
                }
            }
        }
        for (dst, src) in self.param_elem_sinks.iter_mut().zip(&other.param_elem_sinks) {
            for sink in src {
                if !dst.iter().any(|existing| existing.code == sink.code) && dst.len() < 4 {
                    dst.push(sink.clone());
                    changed = true;
                }
            }
        }
        for (dst, src) in self.param_elem_ret.iter_mut().zip(&other.param_elem_ret) {
            let joined = dst.join(*src);
            if joined != *dst {
                *dst = joined;
                changed = true;
            }
        }
        for (dst_row, src_row) in self.param_to_mut.iter_mut().zip(&other.param_to_mut) {
            for (dst, src) in dst_row.iter_mut().zip(src_row) {
                if *src && !*dst {
                    *dst = true;
                    changed = true;
                }
            }
        }
        changed
    }
}

/// Expression taint lattice distinguishing direct secrets/exposed values from
/// aggregate containers that embed a `Secret<T>` field (e.g., `Option<Key32>`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Taint {
    /// Value itself is `Secret<T>` or derived from `.expose_secret()`.
    pub(super) direct: bool,
    /// Value transitively contains a `Secret<T>` field/element.
    pub(super) contains: bool,
}

impl Taint {
    pub(super) const PUBLIC: Self = Self {
        direct: false,
        contains: false,
    };
    pub(super) const DIRECT: Self = Self {
        direct: true,
        contains: true,
    };
    pub(super) const CONTAINS: Self = Self {
        direct: false,
        contains: true,
    };

    #[inline]
    pub(super) fn any(self) -> bool {
        self.direct || self.contains
    }

    #[inline]
    pub(super) fn join(self, other: Self) -> Self {
        Self {
            direct: self.direct || other.direct,
            contains: self.contains || other.contains,
        }
    }
}

/// Returns `true` if `ty` is or transitively contains a `Secret<T>` value.
pub fn ty_contains_secret(hir: &HirModule, ty: &Ty) -> bool {
    let mut visited = HashSet::new();
    ty_contains_secret_inner(hir, ty, &mut visited)
}

fn ty_contains_secret_inner(hir: &HirModule, ty: &Ty, visited: &mut HashSet<DefId>) -> bool {
    match ty {
        Ty::Secret(_) => true,
        Ty::Option(t)
        | Ty::Array(t, _)
        | Ty::VecList(t)
        | Ty::Table(t)
        | Ty::Columns(t)
        | Ty::Set(t)
        | Ty::Slice(t)
        | Ty::View(t)
        | Ty::MutView(t)
        | Ty::Owned(t)
        | Ty::Shared(t)
        | Ty::Weak(t)
        | Ty::Box(t)
        | Ty::Chan(t)
        | Ty::Lock(t)
        | Ty::OnceLock(t)
        | Ty::RecvState(t)
        | Ty::SendOwnedResult(t)
        | Ty::RecvWaitResult(t)
        | Ty::SendWaitResult(t)
        | Ty::WaitEvent(t) => ty_contains_secret_inner(hir, t, visited),
        Ty::Result(a, b) | Ty::Map(a, b) | Ty::MapEntry(a, b) => {
            ty_contains_secret_inner(hir, a, visited) || ty_contains_secret_inner(hir, b, visited)
        }
        Ty::Tuple(ts) => ts.iter().any(|t| ty_contains_secret_inner(hir, t, visited)),
        Ty::Named(did, args) => {
            if !visited.insert(*did) {
                return false;
            }
            let found = hir.structs.get(did).is_some_and(|s| {
                s.fields.iter().any(|f| {
                    ty_contains_secret_inner(
                        hir,
                        &subst_ty(&resolve_hir_type(hir, &f.ty), args),
                        visited,
                    )
                })
            }) || hir.enums.get(did).is_some_and(|e| {
                e.variants.iter().any(|v| match &v.kind {
                    slime_hir::HirVariantKind::Unit => false,
                    slime_hir::HirVariantKind::Tuple(ts) => ts.iter().any(|t| {
                        ty_contains_secret_inner(
                            hir,
                            &subst_ty(&resolve_hir_type(hir, t), args),
                            visited,
                        )
                    }),
                    slime_hir::HirVariantKind::Struct(fs) => fs.iter().any(|f| {
                        ty_contains_secret_inner(
                            hir,
                            &subst_ty(&resolve_hir_type(hir, &f.ty), args),
                            visited,
                        )
                    }),
                })
            });
            visited.remove(did);
            found || args.iter().any(|a| ty_contains_secret_inner(hir, a, visited))
        }
        _ => false,
    }
}

/// Checks a module for `Secret<T>` misuse and secret-dependent timing leaks.
pub(crate) fn check_module_secrets(hir: &HirModule, result: &mut CheckResult) {
    // Incremental fast paths may restore prior diagnostics before re-running this
    // whole-module pass; drop earlier E0335-E0338 entries so they never duplicate or go stale.
    result.diagnostics.retain(|d| {
        !matches!(
            d.code.map(|c| c.as_str()),
            Some("E0335" | "E0336" | "E0337" | "E0338")
        )
    });
    if !hir.has_secrets {
        return;
    }

    let mut fn_ids: Vec<DefId> = hir.fns.keys().copied().collect();
    fn_ids.sort_unstable_by_key(|d| d.0);

    // Phase 1: Interprocedural fixed-point summary computation.
    // Every function gets an initial summary from its declared parameter/return types,
    // then iterates until summaries stabilize (bounded by fn count + slack for safety).
    let mut summaries: HashMap<DefId, FnSummary> = HashMap::new();
    for &fid in &fn_ids {
        let f = &hir.fns[&fid];
        let mut s = FnSummary::new(f.params.len());
        if let Some(ret) = &f.ret {
            let rty = resolve_hir_type(hir, ret);
            if ty_contains_secret(hir, &rty) {
                s.returns_taint = seed_taint_for_ty(hir, &rty);
            }
        }
        summaries.insert(fid, s);
    }

    let resolve_param_ty = |f: &slime_hir::HirFn, p: &slime_hir::HirParam| -> Ty {
        match &p.ty {
            Some(ht) => resolve_hir_type(hir, ht),
            None => match f.owner {
                Some(did) => Ty::Named(did, Vec::new()),
                None => Ty::Error,
            },
        }
    };

    let max_iters = fn_ids.len().saturating_mul(2).clamp(4, 64);
    for _ in 0..max_iters {
        let mut any_changed = false;
        for &fid in &fn_ids {
            let f = &hir.fns[&fid];
            let Some(body) = &f.body else { continue };
            let mut next = summaries
                .get(&fid)
                .cloned()
                .unwrap_or_else(|| FnSummary::new(f.params.len()));

            let base_local_types: HashMap<LocalId, Ty> = f
                .params
                .iter()
                .map(|p| (p.local, resolve_param_ty(f, p)))
                .collect();

            // Check whether the function returns a secret independently of parameter taint.
            {
                let mut pub_analyzer = Analyzer {
                    hir,
                    expr_types: &result.expr_types,
                    summaries: &summaries,
                    locals: HashMap::new(),
                    field_taint: HashMap::new(),
                    local_types: base_local_types.clone(),
                    closures: HashMap::new(),
                    diagnostics: None,
                    reported: HashSet::new(),
                    ret_taint: Taint::PUBLIC,
                    param_sinks_hit: Vec::new(),
                    active_param: None,
                    branch_depth: 0,
                    enclosing_fn_name: f.name.as_str(),
                };
                let pub_out = pub_analyzer.eval_block_fixed(body).join(pub_analyzer.ret_taint);
                let joined = next.returns_taint.join(pub_out);
                if joined != next.returns_taint {
                    next.returns_taint = joined;
                    any_changed = true;
                }
            }

            // Probe each parameter independently for return-flow, mut-param-flow, and sinks.
            for (idx, param) in f.params.iter().enumerate() {
                let mut locals = HashMap::new();
                locals.insert(param.local, Taint::DIRECT);
                let mut analyzer = Analyzer {
                    hir,
                    expr_types: &result.expr_types,
                    summaries: &summaries,
                    locals,
                    field_taint: HashMap::new(),
                    local_types: base_local_types.clone(),
                    closures: HashMap::new(),
                    diagnostics: None,
                    reported: HashSet::new(),
                    ret_taint: Taint::PUBLIC,
                    param_sinks_hit: Vec::new(),
                    active_param: Some(idx),
                    branch_depth: 0,
                    enclosing_fn_name: f.name.as_str(),
                };
                let tail = analyzer.eval_block_fixed(body);
                if (tail.any() || analyzer.ret_taint.any()) && !next.param_to_ret[idx] {
                    next.param_to_ret[idx] = true;
                    any_changed = true;
                }
                for sink in analyzer.param_sinks_hit {
                    if !next.param_sinks[idx].iter().any(|s| s.code == sink.code)
                        && next.param_sinks[idx].len() < 4
                    {
                        next.param_sinks[idx].push(sink);
                        any_changed = true;
                    }
                }
                if matches!(
                    base_local_types.get(&param.local),
                    Some(Ty::Slice(_) | Ty::Array(_, _) | Ty::VecList(_))
                ) {
                    let mut elocals = HashMap::new();
                    elocals.insert(param.local, Taint::CONTAINS);
                    let mut efields = HashMap::new();
                    efields.insert((param.local, "[]".to_owned()), Taint::DIRECT);
                    let mut ean = Analyzer {
                        hir,
                        expr_types: &result.expr_types,
                        summaries: &summaries,
                        locals: elocals,
                        field_taint: efields,
                        local_types: base_local_types.clone(),
                        closures: HashMap::new(),
                        diagnostics: None,
                        reported: HashSet::new(),
                        ret_taint: Taint::PUBLIC,
                        param_sinks_hit: Vec::new(),
                        active_param: Some(idx),
                        branch_depth: 0,
                        enclosing_fn_name: f.name.as_str(),
                    };
                    let eret = ean.eval_block_fixed(body).join(ean.ret_taint);
                    let joined_eret = next.param_elem_ret[idx].join(eret);
                    if joined_eret != next.param_elem_ret[idx] {
                        next.param_elem_ret[idx] = joined_eret;
                        any_changed = true;
                    }
                    for sink in ean.param_sinks_hit {
                        if !next.param_elem_sinks[idx].iter().any(|s| s.code == sink.code)
                            && next.param_elem_sinks[idx].len() < 4
                        {
                            next.param_elem_sinks[idx].push(sink);
                            any_changed = true;
                        }
                    }
                }
                for (dst_idx, dst_param) in f.params.iter().enumerate() {
                    if dst_idx != idx
                        && matches!(dst_param.mode, slime_syntax::ast::ParamMode::Mut)
                        && analyzer.locals.get(&dst_param.local).copied().unwrap_or_default().any()
                        && !next.param_to_mut[dst_idx][idx]
                    {
                        next.param_to_mut[dst_idx][idx] = true;
                        any_changed = true;
                    }
                }
            }

            if let Some(slot) = summaries.get_mut(&fid) {
                any_changed |= slot.merge_from(&next);
            }
        }
        if !any_changed {
            break;
        }
    }

    // Phase 2: Emit diagnostics on every function and test body.
    let mut emitted: HashSet<(u32, u32, u32, &'static str)> = HashSet::new();
    for &fid in &fn_ids {
        let f = &hir.fns[&fid];
        let Some(body) = &f.body else { continue };
        let mut locals = HashMap::new();
        let mut local_types = HashMap::new();
        for p in &f.params {
            let pty = resolve_param_ty(f, p);
            let t = seed_taint_for_ty(hir, &pty);
            if t.any() {
                locals.insert(p.local, t);
            }
            local_types.insert(p.local, pty);
        }
        let mut analyzer = Analyzer {
            hir,
            expr_types: &result.expr_types,
            summaries: &summaries,
            locals,
            field_taint: HashMap::new(),
            local_types,
            closures: HashMap::new(),
            diagnostics: Some(&mut result.diagnostics),
            reported: std::mem::take(&mut emitted),
            ret_taint: Taint::PUBLIC,
            param_sinks_hit: Vec::new(),
            active_param: None,
            branch_depth: 0,
            enclosing_fn_name: f.name.as_str(),
        };
        let _ = analyzer.eval_block_fixed(body);
        emitted = analyzer.reported;
    }

    for t in &hir.tests {
        let mut analyzer = Analyzer {
            hir,
            expr_types: &result.expr_types,
            summaries: &summaries,
            locals: HashMap::new(),
            field_taint: HashMap::new(),
            local_types: HashMap::new(),
            closures: HashMap::new(),
            diagnostics: Some(&mut result.diagnostics),
            reported: std::mem::take(&mut emitted),
            ret_taint: Taint::PUBLIC,
            param_sinks_hit: Vec::new(),
            active_param: None,
            branch_depth: 0,
            enclosing_fn_name: t.name.as_str(),
        };
        let _ = analyzer.eval_block_fixed(&t.body);
        emitted = analyzer.reported;
    }
}

pub(super) fn seed_taint_for_ty(hir: &HirModule, ty: &Ty) -> Taint {
    match ty {
        Ty::Secret(_) => Taint::DIRECT,
        other if ty_contains_secret(hir, other) => Taint::CONTAINS,
        _ => Taint::PUBLIC,
    }
}

pub(super) fn place_root_and_field(expr: &HirExpr) -> Option<(LocalId, Option<String>)> {
    match &expr.kind {
        HirExprKind::Path {
            res: Resolution::Local(loc),
            ..
        } => Some((*loc, None)),
        HirExprKind::Field { base, field, .. } => {
            let (root, outer) = place_root_and_field(base)?;
            Some((root, outer.or_else(|| Some(field.clone()))))
        }
        HirExprKind::Index { base, .. } => {
            let (root, outer) = place_root_and_field(base)?;
            Some((root, outer.or_else(|| Some("[]".to_owned()))))
        }
        HirExprKind::FieldProject { base, .. } => place_root_and_field(base),
        _ => None,
    }
}

pub(super) fn place_root_local(expr: &HirExpr) -> Option<LocalId> {
    place_root_and_field(expr).map(|(loc, _)| loc)
}

pub(super) fn cap_prefix_name(expr: &HirExpr) -> Option<&str> {
    match &expr.kind {
        HirExprKind::Path { segments, .. } if segments.len() == 1 => {
            Some(segments[0].as_str())
        }
        _ => None,
    }
}

pub(super) fn is_recording_or_io_cap(name: &str) -> bool {
    matches!(
        name,
        "Record"
            | "Trace"
            | "Log"
            | "Console"
            | "Replay"
            | "Store"
            | "Audit"
            | "Metrics"
            | "Telemetry"
            | "Fs"
            | "Net"
            | "Db"
            | "Http"
            | "Ws"
    )
}

pub(super) fn binary_op_str(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Eq => "==",
        BinaryOp::Ne => "!=",
        BinaryOp::Lt => "<",
        BinaryOp::Le => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::Ge => ">=",
        BinaryOp::And => "&&",
        BinaryOp::Or => "||",
        BinaryOp::Div => "/",
        BinaryOp::Rem => "%",
        _ => "<op>",
    }
}
