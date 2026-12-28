//! Path-sensitive linearity verifier for opt-in `@linear` must-consume types.
//!
//! Runs after bidirectional type checking for functions/tests in modules that
//! declare at least one `@linear` struct or enum. Modules without `@linear`
//! types skip this pass in O(1).

use std::collections::{HashMap, HashSet};

use crate::HirIdMap;

use slime_diagnostics::{Diagnostic, DiagnosticBag, Span};
use slime_hir::{
    DefId, HirBlock, HirEnumPatPayload, HirExpr, HirExprKind, HirFn, HirId,
    HirModule, HirPattern, HirPatternKind, HirStmt, HirStmtKind, HirTest, HirType, HirVariantKind,
    LocalId, Resolution,
};
use slime_syntax::ast::{ArgMode, AssignOp, BinaryOp, ParamMode};

use crate::checker::{resolve_hir_type, FnSigInfo};
use crate::ty::{subst_ty, Ty, TypeCtx};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ValState {
    Live(Span),
    MaybeLive(Span),
    Consumed,
}

impl ValState {
    fn is_potentially_live(self) -> bool {
        matches!(self, Self::Live(_) | Self::MaybeLive(_))
    }

    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Consumed, Self::Consumed) => Self::Consumed,
            (Self::Live(s), Self::Live(_)) => Self::Live(s),
            (Self::Live(s), Self::Consumed)
            | (Self::Consumed, Self::Live(s))
            | (Self::MaybeLive(s), _)
            | (_, Self::MaybeLive(s)) => Self::MaybeLive(s),
        }
    }
}

#[derive(Clone, Debug)]
struct Flow {
    states: HashMap<LocalId, ValState>,
    reachable: bool,
}

impl Flow {
    fn new() -> Self {
        Self {
            states: HashMap::new(),
            reachable: true,
        }
    }

    fn state(&self, lid: LocalId) -> ValState {
        self.states.get(&lid).copied().unwrap_or(ValState::Consumed)
    }

    fn set(&mut self, lid: LocalId, st: ValState) {
        self.states.insert(lid, st);
    }

    fn join_from(&mut self, other: &Self) -> bool {
        if !other.reachable {
            return false;
        }
        if !self.reachable {
            *self = other.clone();
            return true;
        }
        let mut changed = false;
        let keys: Vec<LocalId> = self
            .states
            .keys()
            .chain(other.states.keys())
            .copied()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        for k in keys {
            let a = self.state(k);
            let b = other.state(k);
            let j = a.join(b);
            if j != a {
                self.states.insert(k, j);
                changed = true;
            }
        }
        changed
    }
}

struct LoopFrame {
    entry_locals: HashSet<LocalId>,
    continue_states: Vec<Flow>,
    break_states: Vec<Flow>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UseMode {
    Consume,
    Borrow,
    Discard,
}

struct LinearChecker<'a> {
    hir: &'a HirModule,
    local_types: &'a HashMap<LocalId, Ty>,
    expr_types: &'a HirIdMap<Ty>,
    fn_sigs: &'a HashMap<DefId, FnSigInfo>,
    call_type_args: &'a HirIdMap<Vec<Ty>>,
    tctx: &'a TypeCtx,
    diagnostics: &'a mut DiagnosticBag,
    loops: Vec<LoopFrame>,
    reported: HashSet<(LocalId, Span)>,
    reported_msgs: HashSet<(Span, String)>,
    closure_outer_locals: Option<HashSet<LocalId>>,
    borrowed_linear_params: HashSet<LocalId>,
}
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_fn(
    hir: &HirModule,
    local_types: &HashMap<LocalId, Ty>,
    expr_types: &HirIdMap<Ty>,
    fn_sigs: &HashMap<DefId, FnSigInfo>,
    call_type_args: &HirIdMap<Vec<Ty>>,
    tctx: &TypeCtx,
    f: &HirFn,
    diagnostics: &mut DiagnosticBag,
) {
    let Some(ref body) = f.body else {
        return;
    };
    let mut lc = LinearChecker {
        hir,
        local_types,
        expr_types,
        fn_sigs,
        call_type_args,
        tctx,
        diagnostics,
        loops: Vec::new(),
        reported: HashSet::new(),
        reported_msgs: HashSet::new(),
        closure_outer_locals: None,
        borrowed_linear_params: HashSet::new(),
    };
    let mut flow = Flow::new();
    for p in &f.params {
        if lc.is_local_linear(p.local) {
            if p.mode == ParamMode::Take {
                flow.set(p.local, ValState::Live(p.span));
            } else {
                lc.borrowed_linear_params.insert(p.local);
            }
        }
    }
    let _ = lc.check_block(body, &mut flow, UseMode::Consume);
    if flow.reachable {
        lc.assert_all_consumed(&flow, body.span, "function exits");
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn check_test(
    hir: &HirModule,
    local_types: &HashMap<LocalId, Ty>,
    expr_types: &HirIdMap<Ty>,
    fn_sigs: &HashMap<DefId, FnSigInfo>,
    call_type_args: &HirIdMap<Vec<Ty>>,
    tctx: &TypeCtx,
    t: &HirTest,
    diagnostics: &mut DiagnosticBag,
) {
    let mut lc = LinearChecker {
        hir,
        local_types,
        expr_types,
        fn_sigs,
        call_type_args,
        tctx,
        diagnostics,
        loops: Vec::new(),
        reported: HashSet::new(),
        reported_msgs: HashSet::new(),
        closure_outer_locals: None,
        borrowed_linear_params: HashSet::new(),
    };
    let mut flow = Flow::new();
    let _ = lc.check_block(&t.body, &mut flow, UseMode::Discard);
    if flow.reachable {
        lc.assert_all_consumed(&flow, t.body.span, "test exits");
    }
}

impl<'a> LinearChecker<'a> {
    fn zonk_ty(&self, ty: &Ty) -> Ty {
        self.tctx.zonk(ty, true)
    }

    fn expr_ty(&self, id: HirId) -> Ty {
        self.expr_types
            .get(&id)
            .map(|t| self.zonk_ty(t))
            .unwrap_or(Ty::Error)
    }

    fn is_ty_linear(&self, ty: &Ty) -> bool {
        self.zonk_ty(ty).is_linear(self.hir)
    }

    fn is_local_linear(&self, lid: LocalId) -> bool {
        self.local_types
            .get(&lid)
            .is_some_and(|t| self.is_ty_linear(t))
    }

    fn lower_ty(&self, hty: &HirType) -> Ty {
        self.zonk_ty(&resolve_hir_type(self.hir, hty))
    }

    fn err_unconsumed(&mut self, msg: impl Into<String>, span: Span, help: &str) {
        let msg = msg.into();
        if !self.reported_msgs.insert((span, msg.clone())) {
            return;
        }
        self.diagnostics.push(
            Diagnostic::error(msg)
                .with_code("E_LINEAR_UNCONSUMED")
                .with_primary(span, "linear value not consumed")
                .with_help(help),
        );
    }

    fn check_discard(&mut self, expr: &HirExpr, flow: &mut Flow, msg: &str) {
        if self.check_expr(expr, flow, UseMode::Discard) {
            self.err_unconsumed(
                msg,
                expr.span,
                "bind the `@linear` value with `let` and consume it explicitly",
            );
        }
    }

    fn err_local_unconsumed(&mut self, lid: LocalId, live_span: Span, at: Span, reason: &str) {
        if !self.reported.insert((lid, at)) {
            return;
        }
        let name = self
            .hir
            .local(lid)
            .map(|l| l.name.as_str())
            .unwrap_or("value");
        self.diagnostics.push(
            Diagnostic::error(format!(
                "`@linear` value `{name}` is unconsumed when {reason}"
            ))
            .with_code("E_LINEAR_UNCONSUMED")
            .with_primary(at, format!("`{name}` must be consumed before this point"))
            .with_secondary(live_span, format!("`{name}` created or bound here"))
            .with_help("call a consuming `take self` method (e.g. `commit()` / `rollback()`), return it, or destructure it explicitly"),
        );
    }

    fn assert_all_consumed(&mut self, flow: &Flow, at: Span, reason: &str) {
        let mut live: Vec<(LocalId, Span)> = flow
            .states
            .iter()
            .filter_map(|(&lid, st)| match *st {
                ValState::Live(s) | ValState::MaybeLive(s) => Some((lid, s)),
                ValState::Consumed => None,
            })
            .collect();
        live.sort_by_key(|(lid, _)| lid.0);
        for (lid, live_span) in live {
            self.err_local_unconsumed(lid, live_span, at, reason);
        }
    }

    fn assert_locals_consumed(
        &mut self,
        flow: &Flow,
        locals: &HashSet<LocalId>,
        at: Span,
        reason: &str,
    ) {
        let mut live: Vec<(LocalId, Span)> = locals
            .iter()
            .filter_map(|&lid| match flow.state(lid) {
                ValState::Live(s) | ValState::MaybeLive(s) => Some((lid, s)),
                ValState::Consumed => None,
            })
            .collect();
        live.sort_by_key(|(lid, _)| lid.0);
        for (lid, live_span) in live {
            self.err_local_unconsumed(lid, live_span, at, reason);
        }
    }

    fn check_block(&mut self, block: &HirBlock, flow: &mut Flow, mode: UseMode) -> bool {
        let mut scope_locals = Vec::new();
        for stmt in &block.stmts {
            if !flow.reachable {
                break;
            }
            if let HirStmtKind::Let { pattern, .. } = &stmt.kind {
                collect_pat_locals(pattern, &mut scope_locals);
            }
            self.check_stmt(stmt, flow);
        }
        let produced = if flow.reachable {
            if let Some(ref tail) = block.tail {
                self.check_expr(tail, flow, mode)
            } else {
                false
            }
        } else {
            false
        };
        if flow.reachable {
            for lid in scope_locals {
                match flow.state(lid) {
                    ValState::Live(s) | ValState::MaybeLive(s) => {
                        self.err_local_unconsumed(lid, s, block.span, "scope exits");
                        flow.set(lid, ValState::Consumed);
                    }
                    ValState::Consumed => {}
                }
            }
        }
        produced
    }

    fn check_stmt(&mut self, stmt: &HirStmt, flow: &mut Flow) {
        match &stmt.kind {
            HirStmtKind::Let {
                pattern,
                ty,
                init,
                else_branch,
                ..
            } => {
                let _ = self.check_expr(init, flow, UseMode::Consume);
                let final_ty = ty
                    .as_ref()
                    .map(|t| self.lower_ty(t))
                    .unwrap_or_else(|| self.expr_ty(init.id));
                if let Some(fallback) = else_branch {
                    let mut fb_flow = flow.clone();
                    let _ = self.check_block(fallback, &mut fb_flow, UseMode::Discard);
                    if fb_flow.reachable {
                        self.assert_all_consumed(&fb_flow, fallback.span, "`let ... else` exits");
                    }
                }
                self.bind_pattern(pattern, &final_ty, flow, false);
            }
            HirStmtKind::Assign { target, op, value } => {
                // Evaluate RHS first so `tx = transform(take tx)` consumes old `tx` before overwrite.
                let _ = self.check_expr(value, flow, UseMode::Consume);
                if *op == AssignOp::Assign {
                    if let HirExprKind::Path {
                        segments,
                        res: Resolution::Local(lid),
                    } = &target.kind
                    {
                        if segments.len() == 1 && self.is_local_linear(*lid) {
                            match flow.state(*lid) {
                                ValState::Live(s) | ValState::MaybeLive(s) => {
                                    self.err_local_unconsumed(
                                        *lid,
                                        s,
                                        target.span,
                                        "overwritten by assignment",
                                    );
                                }
                                ValState::Consumed => {}
                            }
                            flow.set(*lid, ValState::Live(target.span));
                            return;
                        }
                    }
                }
                let target_ty = self.expr_ty(target.id);
                if self.is_ty_linear(&target_ty) {
                    self.err_unconsumed(
                        "cannot overwrite a `@linear` field or element without consuming it first",
                        target.span,
                        "destructure the enclosing container to extract and consume the old value",
                    );
                }
                let _ = self.check_expr(target, flow, UseMode::Borrow);
            }
            HirStmtKind::Expr { expr, .. } => {
                let produced = self.check_expr(expr, flow, UseMode::Discard);
                if produced {
                    self.err_unconsumed(
                        "expression statement discards a `@linear` value",
                        expr.span,
                        "bind it with `let`, return it, or call a consuming `take self` method",
                    );
                }
            }
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }

    fn bind_pattern(&mut self, pat: &HirPattern, ty: &Ty, flow: &mut Flow, allow_borrow_discard: bool) {
        let resolved = self.zonk_ty(ty);
        match &pat.kind {
            HirPatternKind::Wildcard => {
                if !allow_borrow_discard && self.is_ty_linear(&resolved) {
                    self.err_unconsumed(
                        format!(
                            "wildcard pattern `_` discards `@linear` value of type `{}`",
                            resolved.display(self.hir)
                        ),
                        pat.span,
                        "bind the value and consume it explicitly",
                    );
                }
            }
            HirPatternKind::Binding {
                local, subpattern, ..
            } => {
                if self.is_local_linear(*local) {
                    flow.set(*local, ValState::Live(pat.span));
                }
                if let Some(sub) = subpattern {
                    let mut inner_locals = Vec::new();
                    collect_pat_locals(sub, &mut inner_locals);
                    if self.is_local_linear(*local)
                        && inner_locals.iter().any(|l| self.is_local_linear(*l))
                    {
                        self.err_unconsumed(
                            "cannot bind a `@linear` value and also move its `@linear` subfield in an `@` pattern",
                            sub.span,
                            "destructure without the outer `@` binding",
                        );
                    }
                    self.bind_pattern(sub, &resolved, flow, allow_borrow_discard);
                }
            }
            HirPatternKind::Tuple(elems) => {
                if let Ty::Tuple(ts) = resolved {
                    for (p, t) in elems.iter().zip(&ts) {
                        self.bind_pattern(p, t, flow, allow_borrow_discard);
                    }
                }
            }
            HirPatternKind::Slice(elems) => {
                if let Ty::Array(elem, _) | Ty::Slice(elem) = resolved {
                    for p in elems {
                        self.bind_pattern(p, &elem, flow, allow_borrow_discard);
                    }
                }
            }
            HirPatternKind::Struct {
                res,
                fields,
                has_rest,
                ..
            } => {
                self.bind_struct_or_variant_pat(
                    pat.span,
                    res,
                    None,
                    &resolved,
                    fields,
                    *has_rest,
                    flow,
                    allow_borrow_discard,
                );
            }
            HirPatternKind::EnumShorthand { name, payload } => match payload {
                HirEnumPatPayload::Unit => {}
                HirEnumPatPayload::Tuple(elems) => {
                    if let Some(pts) = self.variant_tuple_types(&resolved, name) {
                        for (p, t) in elems.iter().zip(&pts) {
                            self.bind_pattern(p, t, flow, allow_borrow_discard);
                        }
                    }
                }
                HirEnumPatPayload::Struct { fields, has_rest } => {
                    self.bind_struct_or_variant_pat(
                        pat.span,
                        &Resolution::Error,
                        Some(name.as_str()),
                        &resolved,
                        fields,
                        *has_rest,
                        flow,
                        allow_borrow_discard,
                    );
                }
            },
            HirPatternKind::TupleStruct { res, fields, .. } => {
                if let Some(pts) = self.tuple_struct_or_variant_types(&resolved, res) {
                    for (p, t) in fields.iter().zip(&pts) {
                        self.bind_pattern(p, t, flow, allow_borrow_discard);
                    }
                }
            }
            HirPatternKind::Or(alts) => {
                let base = flow.clone();
                let mut joined = base.clone();
                joined.reachable = false;
                for alt in alts {
                    let mut alt_flow = base.clone();
                    self.bind_pattern(alt, &resolved, &mut alt_flow, allow_borrow_discard);
                    joined.join_from(&alt_flow);
                }
                if joined.reachable {
                    *flow = joined;
                }
            }
            HirPatternKind::Range { .. }
            | HirPatternKind::Literal { .. }
            | HirPatternKind::Path(..)
            | HirPatternKind::Error => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_struct_or_variant_pat(
        &mut self,
        pat_span: Span,
        res: &Resolution,
        shorthand_name: Option<&str>,
        ty: &Ty,
        fields: &[slime_hir::HirStructPatField],
        has_rest: bool,
        flow: &mut Flow,
        allow_borrow_discard: bool,
    ) {
        let Some(field_types) = self.named_fields_for_pat(res, shorthand_name, ty) else {
            return;
        };
        let mut seen = HashSet::new();
        for f in fields {
            seen.insert(f.name.as_str());
            let Some((_, fty)) = field_types.iter().find(|(n, _)| n == &f.name) else {
                continue;
            };
            if let Some(lid) = f.shorthand_local {
                if self.is_local_linear(lid) {
                    flow.set(lid, ValState::Live(f.span));
                }
            } else if let Some(ref inner) = f.pattern {
                self.bind_pattern(inner, fty, flow, allow_borrow_discard);
            }
        }
        if has_rest && !allow_borrow_discard {
            for (fname, fty) in &field_types {
                if !seen.contains(fname.as_str()) && self.is_ty_linear(fty) {
                    self.err_unconsumed(
                        format!(
                            "pattern `..` omits `@linear` field `{fname}` of type `{}`",
                            fty.display(self.hir)
                        ),
                        pat_span,
                        "match the field explicitly and consume it",
                    );
                }
            }
        }
    }

    fn named_fields_for_pat(
        &self,
        res: &Resolution,
        shorthand_name: Option<&str>,
        ty: &Ty,
    ) -> Option<Vec<(String, Ty)>> {
        let (did, args) = match ty {
            Ty::Named(d, a) => (*d, a.as_slice()),
            _ => return None,
        };
        if let Some(s) = self.hir.structs.get(&did) {
            return Some(
                s.fields
                    .iter()
                    .map(|f| (f.name.clone(), subst_ty(&resolve_hir_type(self.hir, &f.ty), args)))
                    .collect(),
            );
        }
        let e = self.hir.enums.get(&did)?;
        let variant = match (res, shorthand_name) {
            (Resolution::Variant(_, idx), _) => e.variants.get(*idx)?,
            (_, Some(name)) => e.variants.iter().find(|v| v.name == name)?,
            _ => return None,
        };
        match &variant.kind {
            HirVariantKind::Struct(fs) => Some(
                fs.iter()
                    .map(|f| (f.name.clone(), subst_ty(&resolve_hir_type(self.hir, &f.ty), args)))
                    .collect(),
            ),
            _ => None,
        }
    }

    fn variant_tuple_types(&self, ty: &Ty, name: &str) -> Option<Vec<Ty>> {
        match ty {
            Ty::Option(inner) if name == "Some" => Some(vec![(**inner).clone()]),
            Ty::Result(ok, _) if name == "Ok" => Some(vec![(**ok).clone()]),
            Ty::Result(_, err) if name == "Err" => Some(vec![(**err).clone()]),
            Ty::Named(did, args) => {
                let e = self.hir.enums.get(did)?;
                let v = e.variants.iter().find(|v| v.name == name)?;
                match &v.kind {
                    HirVariantKind::Tuple(ts) => Some(
                        ts.iter()
                            .map(|t| subst_ty(&resolve_hir_type(self.hir, t), args))
                            .collect(),
                    ),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn tuple_struct_or_variant_types(&self, ty: &Ty, res: &Resolution) -> Option<Vec<Ty>> {
        match (ty, res) {
            (Ty::Option(inner), Resolution::Builtin(slime_hir::BuiltinSym::Some)) => {
                Some(vec![(**inner).clone()])
            }
            (Ty::Result(ok, _), Resolution::Builtin(slime_hir::BuiltinSym::Ok)) => {
                Some(vec![(**ok).clone()])
            }
            (Ty::Result(_, err), Resolution::Builtin(slime_hir::BuiltinSym::Err)) => {
                Some(vec![(**err).clone()])
            }
            (Ty::Named(did, args), Resolution::Variant(_, vidx)) => {
                let e = self.hir.enums.get(did)?;
                let v = e.variants.get(*vidx)?;
                match &v.kind {
                    HirVariantKind::Tuple(ts) => Some(
                        ts.iter()
                            .map(|t| subst_ty(&resolve_hir_type(self.hir, t), args))
                            .collect(),
                    ),
                    _ => None,
                }
            }
            (Ty::Named(did, args), _) => {
                let s = self.hir.structs.get(did)?;
                Some(
                    s.fields
                        .iter()
                        .map(|f| subst_ty(&resolve_hir_type(self.hir, &f.ty), args))
                        .collect(),
                )
            }
            _ => None,
        }
    }

    fn check_spawn_closure(&mut self, body: &HirExpr, flow: &mut Flow) {
        // Single-shot `spawn { ... }` takes ownership of any live outer `@linear`
        // locals it mentions (consumed in the outer flow and required to be
        // consumed before the task exits). Borrowed linear params stay forbidden.
        let mut free = Vec::new();
        super::collect_expr_free_locals(body, &HashSet::new(), &mut free);
        let mut cflow = Flow::new();
        let mut moved = HashSet::new();
        for (lid, _sp) in free {
            if self.is_local_linear(lid) && moved.insert(lid) {
                if self.borrowed_linear_params.contains(&lid) {
                    continue;
                }
                if flow
                    .states
                    .get(&lid)
                    .copied()
                    .is_some_and(ValState::is_potentially_live)
                {
                    flow.set(lid, ValState::Consumed);
                    cflow.set(lid, ValState::Live(body.span));
                }
            }
        }
        let mut outer = HashSet::new();
        outer.extend(self.borrowed_linear_params.iter().copied());
        if let Some(ref prev) = self.closure_outer_locals {
            outer.extend(prev.iter().copied());
        }
        let prev_outer = self.closure_outer_locals.replace(outer);
        let prev_borrowed = std::mem::take(&mut self.borrowed_linear_params);
        let prev_loops = std::mem::take(&mut self.loops);
        let _ = self.check_expr(body, &mut cflow, UseMode::Consume);
        if cflow.reachable {
            self.assert_all_consumed(&cflow, body.span, "spawned task exits");
        }
        self.loops = prev_loops;
        self.borrowed_linear_params = prev_borrowed;
        self.closure_outer_locals = prev_outer;
    }

    fn check_expr(&mut self, expr: &HirExpr, flow: &mut Flow, mode: UseMode) -> bool {
        let expr_ty = self.expr_ty(expr.id);
        let is_lin = self.is_ty_linear(&expr_ty);

        let produced = match &expr.kind {
            HirExprKind::Path {
                segments,
                res: Resolution::Local(lid),
            } if segments.len() == 1 => {
                if let Some(ref outer) = self.closure_outer_locals {
                    if outer.contains(lid) && self.is_local_linear(*lid) {
                        self.err_unconsumed(
                            "closure cannot capture a `@linear` value from an enclosing scope",
                            expr.span,
                            "pass the `@linear` handle into the closure with `take` or consume it outside",
                        );
                    }
                }
                if self.is_local_linear(*lid) {
                    match mode {
                        UseMode::Consume | UseMode::Discard => {
                            if self.borrowed_linear_params.contains(lid) {
                                self.err_unconsumed(
                                    "cannot consume or move out of a borrowed `@linear` parameter",
                                    expr.span,
                                    "mark the parameter `take` to transfer ownership",
                                );
                            }
                            flow.set(*lid, ValState::Consumed);
                            true
                        }
                        UseMode::Borrow => false,
                    }
                } else {
                    false
                }
            }
            HirExprKind::Block(b) => self.check_block(b, flow, mode),
            HirExprKind::Provide { providers, body } => {
                for p in providers {
                    self.check_discard(p, flow, "provider expression discards a `@linear` value");
                }
                self.check_block(body, flow, mode)
            }
            HirExprKind::FormatString { parts } => {
                for p in parts {
                    if let slime_hir::HirFormatPart::Expr { expr, .. } = p {
                        let _ = self.check_expr(expr, flow, UseMode::Borrow);
                    }
                }
                false
            }
            HirExprKind::ComptimeFor { body, .. } => self.check_block(body, flow, mode),
            HirExprKind::Unary { expr: inner, .. } => {
                self.check_discard(inner, flow, "unary operand discards a `@linear` value");
                false
            }
            HirExprKind::Binary { op, lhs, rhs } => {
                self.check_discard(lhs, flow, "binary operand discards a `@linear` value");
                if matches!(op, BinaryOp::And | BinaryOp::Or) {
                    let mut rhs_flow = flow.clone();
                    self.check_discard(rhs, &mut rhs_flow, "binary operand discards a `@linear` value");
                    flow.join_from(&rhs_flow);
                } else {
                    self.check_discard(rhs, flow, "binary operand discards a `@linear` value");
                }
                false
            }
            HirExprKind::Tuple(elems) | HirExprKind::Array(elems) => {
                for e in elems {
                    let _ = self.check_expr(e, flow, UseMode::Consume);
                }
                is_lin
            }
            HirExprKind::ArrayRepeat { value, count, .. } => {
                self.check_discard(count, flow, "array repeat count discards a `@linear` value");
                let val_lin = self.is_ty_linear(&self.expr_ty(value.id));
                let _ = self.check_expr(value, flow, UseMode::Consume);
                if val_lin {
                    is_lin
                } else {
                    false
                }
            }
            HirExprKind::Range { start, end, .. } => {
                if let Some(s) = start {
                    let _ = self.check_expr(s, flow, UseMode::Consume);
                }
                if let Some(e) = end {
                    let _ = self.check_expr(e, flow, UseMode::Consume);
                }
                is_lin
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                let mut provided = HashSet::new();
                for (fname, fval, _) in fields {
                    provided.insert(fname.as_str());
                    let _ = self.check_expr(fval, flow, UseMode::Consume);
                }
                if let Some(r) = rest {
                    let r_ty = self.expr_ty(r.id);
                    let _ = self.check_expr(r, flow, UseMode::Consume);
                    if let Ty::Named(did, args) = r_ty {
                        if let Some(s) = self.hir.structs.get(&did) {
                            for field in &s.fields {
                                if provided.contains(field.name.as_str()) {
                                    let fty = subst_ty(&resolve_hir_type(self.hir, &field.ty), &args);
                                    if self.is_ty_linear(&fty) {
                                        self.err_unconsumed(
                                            format!(
                                                "struct update overrides `@linear` field `{}` without consuming it",
                                                field.name
                                            ),
                                            r.span,
                                            "destructure the base struct and consume the replaced field",
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                is_lin
            }
            HirExprKind::Field { base, .. } | HirExprKind::FieldProject { base, .. } => {
                let base_lin = self.is_ty_linear(&self.expr_ty(base.id));
                if is_lin && mode == UseMode::Consume {
                    self.err_unconsumed(
                        "cannot move a `@linear` field out without destructuring the enclosing value",
                        expr.span,
                        "destructure the struct or tuple (e.g. `let Outer { tx, .. } = outer`) so all fields are accounted for",
                    );
                    let _ = self.check_expr(base, flow, UseMode::Borrow);
                    true
                } else {
                    let dropped_tmp = self.check_expr(base, flow, UseMode::Borrow);
                    if dropped_tmp && base_lin {
                        self.err_unconsumed(
                            "field projection drops temporary `@linear` value",
                            base.span,
                            "bind the value to a `let` and destructure or consume it explicitly",
                        );
                    }
                    false
                }
            }
            HirExprKind::Index { base, index } => {
                let base_lin = self.is_ty_linear(&self.expr_ty(base.id));
                self.check_discard(index, flow, "index expression discards a `@linear` value");
                if is_lin && mode == UseMode::Consume {
                    self.err_unconsumed(
                        "cannot move a `@linear` element out of an array or collection by indexing",
                        expr.span,
                        "destructure fixed arrays or consume the owning container",
                    );
                    let _ = self.check_expr(base, flow, UseMode::Borrow);
                    true
                } else {
                    let dropped_tmp = self.check_expr(base, flow, UseMode::Borrow);
                    if dropped_tmp && base_lin {
                        self.err_unconsumed(
                            "indexing drops temporary `@linear` container",
                            base.span,
                            "bind the container and consume its elements explicitly",
                        );
                    }
                    false
                }
            }
            HirExprKind::Try(inner) => {
                let inner_lin = self.check_expr(inner, flow, UseMode::Consume);
                // On the early-return error path, every live linear local leaks!
                self.assert_all_consumed(flow, expr.span, "`?` returns early");
                if inner_lin && !is_lin {
                    // e.g. `Result<(), Tx>?` propagates `Tx` to caller, not dropped!
                    // Only `Result<Tx, E>?` produces a live linear value for caller.
                    false
                } else {
                    is_lin
                }
            }
            HirExprKind::Return(val) => {
                if let Some(v) = val {
                    let _ = self.check_expr(v, flow, UseMode::Consume);
                }
                self.assert_all_consumed(flow, expr.span, "`return` exits the function");
                flow.reachable = false;
                false
            }
            HirExprKind::Break(val) => {
                if let Some(v) = val {
                    let _ = self.check_expr(v, flow, UseMode::Consume);
                }
                if let Some(frame) = self.loops.last() {
                    let locals_to_check: HashSet<LocalId> = flow
                        .states
                        .keys()
                        .copied()
                        .filter(|lid| !frame.entry_locals.contains(lid))
                        .collect();
                    self.assert_locals_consumed(flow, &locals_to_check, expr.span, "`break` exits the loop");
                    let snap = flow.clone();
                    if let Some(frame) = self.loops.last_mut() {
                        frame.break_states.push(snap);
                    }
                }
                flow.reachable = false;
                false
            }
            HirExprKind::Continue => {
                if let Some(frame) = self.loops.last() {
                    let locals_to_check: HashSet<LocalId> = flow
                        .states
                        .keys()
                        .copied()
                        .filter(|lid| !frame.entry_locals.contains(lid))
                        .collect();
                    self.assert_locals_consumed(flow, &locals_to_check, expr.span, "`continue` repeats the loop");
                    let snap = flow.clone();
                    if let Some(frame) = self.loops.last_mut() {
                        frame.continue_states.push(snap);
                    }
                }
                flow.reachable = false;
                false
            }
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                if self.check_expr(cond, flow, UseMode::Discard) {
                    self.err_unconsumed(
                        "`if` condition discards a `@linear` value",
                        cond.span,
                        "consume the `@linear` value before evaluating the condition",
                    );
                }
                let mut then_flow = flow.clone();
                let then_prod = self.check_block(then_branch, &mut then_flow, mode);
                let mut else_flow = flow.clone();
                let else_prod = if let Some(ref eb) = else_branch {
                    self.check_expr(eb, &mut else_flow, mode)
                } else {
                    false
                };
                if !then_flow.reachable {
                    *flow = else_flow;
                    else_prod
                } else if !else_flow.reachable {
                    *flow = then_flow;
                    then_prod
                } else {
                    then_flow.join_from(&else_flow);
                    *flow = then_flow;
                    then_prod || else_prod
                }
            }
            HirExprKind::Match { scrutinee, arms } => {
                let sc_ty = self.expr_ty(scrutinee.id);
                let _ = self.check_expr(scrutinee, flow, UseMode::Consume);
                let base_flow = flow.clone();
                let mut joined = base_flow.clone();
                joined.reachable = false;
                let mut any_produced = false;
                for arm in arms {
                    let mut arm_flow = base_flow.clone();
                    let mut arm_locals = Vec::new();
                    collect_pat_locals(&arm.pattern, &mut arm_locals);
                    self.bind_pattern(&arm.pattern, &sc_ty, &mut arm_flow, false);
                    let arm_lin_set: HashSet<LocalId> = arm_locals
                        .into_iter()
                        .filter(|l| self.is_local_linear(*l))
                        .collect();
                    if let Some(ref g) = arm.guard {
                        let pre_guard = arm_flow.clone();
                        if self.check_expr(g, &mut arm_flow, UseMode::Discard) {
                            self.err_unconsumed(
                                "`match` guard discards a `@linear` value",
                                g.span,
                                "consume the value inside the arm body instead of the guard",
                            );
                        }
                        if arm_flow.reachable {
                            // A failing guard falls through to the next arm, so it must not consume any linear binding.
                            let changed: Vec<(LocalId, Span)> = pre_guard
                                .states
                                .iter()
                                .filter_map(|(&lid, &pre_st)| match (pre_st, arm_flow.state(lid)) {
                                    (ValState::Live(s), ValState::Consumed | ValState::MaybeLive(_))
                                    | (ValState::MaybeLive(s), ValState::Consumed) => Some((lid, s)),
                                    _ => None,
                                })
                                .collect();
                            for (lid, live_span) in changed {
                                self.err_local_unconsumed(
                                    lid,
                                    live_span,
                                    g.span,
                                    "consumed inside a `match` guard (guard may evaluate to `false`)",
                                );
                            }
                        }
                    }
                    if arm_flow.reachable {
                        let p = self.check_expr(&arm.body, &mut arm_flow, mode);
                        if arm_flow.reachable {
                            self.assert_locals_consumed(
                                &arm_flow,
                                &arm_lin_set,
                                arm.body.span,
                                "`match` arm exits",
                            );
                            any_produced |= p;
                        }
                        joined.join_from(&arm_flow);
                    }
                }
                *flow = joined;
                any_produced
            }
            HirExprKind::Loop(body) => {
                let entry_locals: HashSet<LocalId> = flow.states.keys().copied().collect();
                let mut loop_entry = flow.clone();
                let (exit_flow, produced) = loop {
                    self.loops.push(LoopFrame {
                        entry_locals: entry_locals.clone(),
                        continue_states: Vec::new(),
                        break_states: Vec::new(),
                    });
                    let mut body_flow = loop_entry.clone();
                    let _ = self.check_block(body, &mut body_flow, UseMode::Discard);
                    let frame = self.loops.pop().expect("loop frame");
                    if body_flow.reachable {
                        let locals_to_check: HashSet<LocalId> = body_flow
                            .states
                            .keys()
                            .copied()
                            .filter(|lid| !entry_locals.contains(lid))
                            .collect();
                        self.assert_locals_consumed(
                            &body_flow,
                            &locals_to_check,
                            body.span,
                            "loop iteration ends",
                        );
                        for lid in &locals_to_check {
                            body_flow.states.remove(lid);
                        }
                    }
                    let mut changed = false;
                    if body_flow.reachable {
                        changed |= loop_entry.join_from(&body_flow);
                    }
                    for cs in &frame.continue_states {
                        changed |= loop_entry.join_from(cs);
                    }
                    let mut exit_flow = Flow {
                        states: HashMap::new(),
                        reachable: false,
                    };
                    for bs in frame.break_states {
                        exit_flow.join_from(&bs);
                    }
                    if !changed {
                        let produced = is_lin && exit_flow.reachable;
                        break (exit_flow, produced);
                    }
                };
                *flow = exit_flow;
                produced
            }
            HirExprKind::While { cond, body } => {
                let entry_locals: HashSet<LocalId> = flow.states.keys().copied().collect();
                let mut loop_entry = flow.clone();
                let exit_flow = loop {
                    let mut cond_flow = loop_entry.clone();
                    self.check_discard(
                        cond,
                        &mut cond_flow,
                        "`while` condition discards a `@linear` value",
                    );
                    self.loops.push(LoopFrame {
                        entry_locals: entry_locals.clone(),
                        continue_states: Vec::new(),
                        break_states: Vec::new(),
                    });
                    let mut body_flow = cond_flow.clone();
                    let _ = self.check_block(body, &mut body_flow, UseMode::Discard);
                    let frame = self.loops.pop().expect("loop frame");
                    if body_flow.reachable {
                        let locals_to_check: HashSet<LocalId> = body_flow
                            .states
                            .keys()
                            .copied()
                            .filter(|lid| !entry_locals.contains(lid))
                            .collect();
                        self.assert_locals_consumed(
                            &body_flow,
                            &locals_to_check,
                            body.span,
                            "`while` iteration ends",
                        );
                        for lid in &locals_to_check {
                            body_flow.states.remove(lid);
                        }
                    }
                    let mut changed = false;
                    if body_flow.reachable {
                        changed |= loop_entry.join_from(&body_flow);
                    }
                    for cs in &frame.continue_states {
                        changed |= loop_entry.join_from(cs);
                    }
                    let mut exit_flow = cond_flow;
                    for bs in frame.break_states {
                        exit_flow.join_from(&bs);
                    }
                    if !changed {
                        break exit_flow;
                    }
                };
                *flow = exit_flow;
                false
            }
            HirExprKind::For {
                binders,
                iter,
                body,
            } => {
                let iter_ty = self.expr_ty(iter.id);
                let iter_lin = self.is_ty_linear(&iter_ty);
                let _ = self.check_expr(iter, flow, if iter_lin { UseMode::Consume } else { UseMode::Borrow });
                let entry_locals: HashSet<LocalId> = flow.states.keys().copied().collect();
                let mut loop_entry = flow.clone();
                let elem_ty = match &iter_ty {
                    Ty::VecList(e)
                    | Ty::Table(e)
                    | Ty::Columns(e)
                    | Ty::Set(e)
                    | Ty::Slice(e)
                    | Ty::Array(e, _)
                    | Ty::Range(e) => (**e).clone(),
                    _ => Ty::Error,
                };
                let exit_flow = loop {
                    self.loops.push(LoopFrame {
                        entry_locals: entry_locals.clone(),
                        continue_states: Vec::new(),
                        break_states: Vec::new(),
                    });
                    let mut body_flow = loop_entry.clone();
                    let mut binder_locals = Vec::new();
                    for (_, pat) in binders {
                        collect_pat_locals(pat, &mut binder_locals);
                        self.bind_pattern(pat, &elem_ty, &mut body_flow, !iter_lin);
                    }
                    let _ = self.check_block(body, &mut body_flow, UseMode::Discard);
                    let frame = self.loops.pop().expect("loop frame");
                    if body_flow.reachable {
                        let locals_to_check: HashSet<LocalId> = body_flow
                            .states
                            .keys()
                            .copied()
                            .filter(|lid| !entry_locals.contains(lid))
                            .collect();
                        self.assert_locals_consumed(
                            &body_flow,
                            &locals_to_check,
                            body.span,
                            "`for` iteration ends",
                        );
                        for lid in &locals_to_check {
                            body_flow.states.remove(lid);
                        }
                    }
                    let mut changed = false;
                    if body_flow.reachable {
                        // Drop binder locals before joining back to loop entry.
                        for lid in &binder_locals {
                            body_flow.states.remove(lid);
                        }
                        changed |= loop_entry.join_from(&body_flow);
                    }
                    for cs in &frame.continue_states {
                        let mut cs = cs.clone();
                        for lid in &binder_locals {
                            cs.states.remove(lid);
                        }
                        changed |= loop_entry.join_from(&cs);
                    }
                    let mut exit_flow = loop_entry.clone();
                    for bs in frame.break_states {
                        let mut bs = bs;
                        for lid in &binder_locals {
                            bs.states.remove(lid);
                        }
                        exit_flow.join_from(&bs);
                    }
                    if !changed {
                        break exit_flow;
                    }
                };
                *flow = exit_flow;
                false
            }
            HirExprKind::Call { callee, args, .. } => {
                if matches!(
                    &callee.kind,
                    HirExprKind::Path {
                        res: Resolution::Builtin(slime_hir::BuiltinSym::FnSpawn),
                        ..
                    }
                ) {
                    if let Some(arg0) = args.first() {
                        if let HirExprKind::Closure { body, .. } = &arg0.value.kind {
                            self.check_spawn_closure(body, flow);
                            return false;
                        }
                    }
                }
                let param_modes = self.callee_param_modes(callee);
                self.check_discard(callee, flow, "callee expression discards a `@linear` value");
                for (i, arg) in args.iter().enumerate() {
                    let consumes = arg.mode == ArgMode::Take || param_modes.is_take(i);
                    let arg_lin = self.is_ty_linear(&self.expr_ty(arg.value.id));
                    let arg_mode = if consumes {
                        UseMode::Consume
                    } else {
                        UseMode::Borrow
                    };
                    let tmp_lin = self.check_expr(&arg.value, flow, arg_mode);
                    if !consumes && tmp_lin && arg_lin {
                        self.err_unconsumed(
                            "passing a temporary `@linear` value by borrow drops it after the call",
                            arg.span,
                            "bind the value to a `let` first and consume it after, or pass it to a `take` parameter",
                        );
                    }
                }
                is_lin
            }
            HirExprKind::MethodCall {
                base, method, args, ..
            } => {
                let base_ty = self.expr_ty(base.id);
                let base_lin = self.is_ty_linear(&base_ty);
                let (recv_mode, param_modes) = self.method_param_modes(&base_ty, method);
                let consumes_recv = recv_mode == ParamMode::Take;
                let recv_tmp = self.check_expr(
                    base,
                    flow,
                    if consumes_recv {
                        UseMode::Consume
                    } else {
                        UseMode::Borrow
                    },
                );
                if !consumes_recv && recv_tmp && base_lin {
                    self.err_unconsumed(
                        format!(
                            "calling non-consuming method `.{method}()` on a temporary `@linear` value drops it"
                        ),
                        base.span,
                        "bind the value to a `let` first and finalize it with a `take self` method",
                    );
                }
                if base_lin
                    && (matches!(
                        method.as_str(),
                        "clear" | "retain_mut" | "retain_id_mut" | "set" | "set_at" | "fill" | "copy_from"
                    ) || (method == "insert" && matches!(base_ty, Ty::Map(..) | Ty::Set(_))))
                {
                    self.err_unconsumed(
                        format!("method `.{method}()` may drop `@linear` elements inside the container"),
                        expr.span,
                        "remove and consume each `@linear` element explicitly",
                    );
                }
                for (i, arg) in args.iter().enumerate() {
                    let consumes = arg.mode == ArgMode::Take || param_modes.is_take(i);
                    let arg_lin = self.is_ty_linear(&self.expr_ty(arg.value.id));
                    let tmp_lin = self.check_expr(
                        &arg.value,
                        flow,
                        if consumes {
                            UseMode::Consume
                        } else {
                            UseMode::Borrow
                        },
                    );
                    if !consumes && tmp_lin && arg_lin {
                        self.err_unconsumed(
                            "passing a temporary `@linear` value by borrow drops it after the call",
                            arg.span,
                            "bind the value to a `let` first and consume it after, or pass it to a `take` parameter",
                        );
                    }
                }
                is_lin
            }
            HirExprKind::Closure { params, body, .. } => {
                let mut outer: HashSet<LocalId> = flow
                    .states
                    .iter()
                    .filter(|(_, st)| st.is_potentially_live())
                    .map(|(&lid, _)| lid)
                    .collect();
                outer.extend(self.borrowed_linear_params.iter().copied());
                if let Some(ref prev) = self.closure_outer_locals {
                    outer.extend(prev.iter().copied());
                }
                let prev_outer = self.closure_outer_locals.replace(outer);
                let prev_borrowed = std::mem::take(&mut self.borrowed_linear_params);
                let prev_loops = std::mem::take(&mut self.loops);
                let mut cflow = Flow::new();
                for (mode, pat, _) in params {
                    let mut pls = Vec::new();
                    collect_pat_locals(pat, &mut pls);
                    for l in pls {
                        if self.is_local_linear(l) {
                            if *mode == ParamMode::Take {
                                cflow.set(l, ValState::Live(pat.span));
                            } else {
                                self.borrowed_linear_params.insert(l);
                            }
                        }
                    }
                }
                let _ = self.check_expr(body, &mut cflow, UseMode::Consume);
                if cflow.reachable {
                    self.assert_all_consumed(&cflow, body.span, "closure exits");
                }
                self.loops = prev_loops;
                self.borrowed_linear_params = prev_borrowed;
                self.closure_outer_locals = prev_outer;
                false
            }
            HirExprKind::Assert { cond, message } => {
                self.check_discard(cond, flow, "`assert` condition discards a `@linear` value");
                if let Some(m) = message {
                    self.check_discard(m, flow, "`assert` message discards a `@linear` value");
                }
                false
            }
            HirExprKind::TypeApply { expr: inner, .. } => self.check_expr(inner, flow, mode),
            HirExprKind::EnumShorthand { args, .. } => {
                if let Some(args) = args {
                    for arg in args {
                        let _ = self.check_expr(&arg.value, flow, UseMode::Consume);
                    }
                }
                is_lin
            }
            HirExprKind::MapLit(entries) => {
                for (k, v) in entries {
                    let _ = self.check_expr(k, flow, UseMode::Consume);
                    let _ = self.check_expr(v, flow, UseMode::Consume);
                }
                is_lin
            }
            HirExprKind::Literal(_) | HirExprKind::Path { .. } | HirExprKind::Error => false,
        };

        let _ = self.call_type_args;
        if mode == UseMode::Discard && produced && is_lin {
            if !matches!(
                expr.kind,
                HirExprKind::Block(_)
                    | HirExprKind::If { .. }
                    | HirExprKind::Match { .. }
                    | HirExprKind::Provide { .. }
            ) {
                return true;
            }
            self.err_unconsumed(
                "expression discards a `@linear` value",
                expr.span,
                "bind it with `let`, return it, or call a consuming `take self` method",
            );
            return false;
        }
        produced && is_lin
    }

    fn callee_param_modes(&self, callee: &HirExpr) -> ParamModes {
        match &callee.kind {
            HirExprKind::Path {
                res: Resolution::Def(did),
                ..
            } => ParamModes::List(
                self.fn_sigs
                    .get(did)
                    .map(|s| s.params.iter().map(|(_, m, _, _, _)| *m).collect())
                    .unwrap_or_default(),
            ),
            HirExprKind::Path {
                res: Resolution::Builtin(
                    slime_hir::BuiltinSym::Some
                    | slime_hir::BuiltinSym::Ok
                    | slime_hir::BuiltinSym::Err,
                ),
                ..
            }
            | HirExprKind::Path {
                res: Resolution::Variant(..),
                ..
            } => ParamModes::AllTake,
            _ => match self.expr_ty(callee.id) {
                Ty::Fn { params, .. } => {
                    ParamModes::List(params.iter().map(|(m, _)| *m).collect())
                }
                _ => ParamModes::List(Vec::new()),
            },
        }
    }

    fn method_param_modes(&self, base_ty: &Ty, method: &str) -> (ParamMode, ParamModes) {
        if let Ty::TypeRef(inner) = base_ty {
            if let Ty::Named(did, _) = inner.as_ref() {
                if let Some(mid) = self
                    .hir
                    .inherent_methods
                    .get(&(*did, method.to_owned()))
                    .or_else(|| {
                        self.hir
                            .all_trait_impl_methods
                            .get(&(*did, method.to_owned()))
                            .and_then(|cs| cs.first().map(|c| &c.fn_id))
                    })
                {
                    if let Some(sig) = self.fn_sigs.get(mid) {
                        return (
                            ParamMode::Read,
                            ParamModes::List(sig.params.iter().map(|(_, m, _, _, _)| *m).collect()),
                        );
                    }
                }
                if self
                    .hir
                    .enums
                    .get(did)
                    .is_some_and(|e| e.variants.iter().any(|v| v.name == method))
                {
                    return (ParamMode::Read, ParamModes::AllTake);
                }
            }
            return (ParamMode::Read, ParamModes::List(Vec::new()));
        }
        if let Ty::Named(did, _) = base_ty {
            if let Some(mid) = self
                .hir
                .inherent_methods
                .get(&(*did, method.to_owned()))
                .or_else(|| {
                    self.hir
                        .all_trait_impl_methods
                        .get(&(*did, method.to_owned()))
                        .and_then(|cs| cs.first().map(|c| &c.fn_id))
                })
            {
                if let Some(sig) = self.fn_sigs.get(mid) {
                    let recv = sig
                        .params
                        .first()
                        .map(|(_, m, _, _, _)| *m)
                        .unwrap_or(ParamMode::Read);
                    let rest = sig.params.iter().skip(1).map(|(_, m, _, _, _)| *m).collect();
                    return (recv, ParamModes::List(rest));
                }
            }
        }
        if let Some((sym, _)) = crate::ty::builtin_method_owner(base_ty) {
            if let Some(mid) = self
                .hir
                .builtin_inherent_methods
                .get(&(sym, method.to_owned()))
            {
                if let Some(sig) = self.fn_sigs.get(mid) {
                    let recv = sig
                        .params
                        .first()
                        .map(|(_, m, _, _, _)| *m)
                        .unwrap_or(ParamMode::Read);
                    let rest = sig.params.iter().skip(1).map(|(_, m, _, _, _)| *m).collect();
                    return (recv, ParamModes::List(rest));
                }
            }
        }
        if let Ty::BuiltinHandle(hk) = base_ty {
            if hk.is_consuming_method(method) {
                return (ParamMode::Take, ParamModes::List(Vec::new()));
            }
            let recv = if matches!(
                (*hk, method),
                (crate::ty::HandleKind::File, "write" | "sync")
                    | (crate::ty::HandleKind::TcpStream, "read" | "write" | "shutdown_write")
                    | (crate::ty::HandleKind::DbConn, "begin_tx" | "set_busy_deadline")
                    | (
                        crate::ty::HandleKind::DbStmt,
                        "bind_i64" | "bind_f64" | "bind_text" | "bind_blob" | "bind_null" | "query" | "exec"
                    )
                    | (crate::ty::HandleKind::TlsServerCtx, "rotate")
                    | (crate::ty::HandleKind::TlsStream, "read" | "write" | "shutdown" | "set_timeout")
            ) {
                ParamMode::Mut
            } else {
                ParamMode::Read
            };
            let arg_modes = match (*hk, method) {
                (crate::ty::HandleKind::TlsServerCtx, "accept") => {
                    vec![ParamMode::Take, ParamMode::Read]
                }
                (crate::ty::HandleKind::TlsClientCtx, "connect") => {
                    vec![ParamMode::Take, ParamMode::Read, ParamMode::Read]
                }
                _ => Vec::new(),
            };
            return (recv, ParamModes::List(arg_modes));
        }
        // Built-in container mutating/consuming methods.
        if matches!(method, "into_table" | "into_columns") {
            return (ParamMode::Take, ParamModes::List(Vec::new()));
        }
        if matches!(method, "push" | "try_push" | "set" | "set_at" | "insert") {
            return (ParamMode::Mut, ParamModes::AllTake);
        }
        if matches!(method, "send" | "try_send_owned" | "send_wait") && matches!(base_ty, Ty::Chan(_)) {
            return (ParamMode::Read, ParamModes::List(vec![ParamMode::Take]));
        }
        (ParamMode::Read, ParamModes::List(Vec::new()))
    }
}

enum ParamModes {
    List(Vec<ParamMode>),
    AllTake,
}

impl ParamModes {
    fn is_take(&self, idx: usize) -> bool {
        match self {
            Self::List(v) => v.get(idx).copied() == Some(ParamMode::Take),
            Self::AllTake => true,
        }
    }
}

fn collect_pat_locals(pat: &HirPattern, out: &mut Vec<LocalId>) {
    match &pat.kind {
        HirPatternKind::Binding {
            local, subpattern, ..
        } => {
            out.push(*local);
            if let Some(sub) = subpattern {
                collect_pat_locals(sub, out);
            }
        }
        HirPatternKind::Tuple(ps) | HirPatternKind::Slice(ps) | HirPatternKind::Or(ps) => {
            for p in ps {
                collect_pat_locals(p, out);
            }
        }
        HirPatternKind::TupleStruct { fields, .. } => {
            for p in fields {
                collect_pat_locals(p, out);
            }
        }
        HirPatternKind::Struct { fields, .. } => {
            for f in fields {
                if let Some(l) = f.shorthand_local {
                    out.push(l);
                }
                if let Some(ref p) = f.pattern {
                    collect_pat_locals(p, out);
                }
            }
        }
        HirPatternKind::EnumShorthand { payload, .. } => match payload {
            HirEnumPatPayload::Unit => {}
            HirEnumPatPayload::Tuple(ps) => {
                for p in ps {
                    collect_pat_locals(p, out);
                }
            }
            HirEnumPatPayload::Struct { fields, .. } => {
                for f in fields {
                    if let Some(l) = f.shorthand_local {
                        out.push(l);
                    }
                    if let Some(ref p) = f.pattern {
                        collect_pat_locals(p, out);
                    }
                }
            }
        },
        HirPatternKind::Wildcard
        | HirPatternKind::Range { .. }
        | HirPatternKind::Literal { .. }
        | HirPatternKind::Path(..)
        | HirPatternKind::Error => {}
    }
}
