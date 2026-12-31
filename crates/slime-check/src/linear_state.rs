//! Linear-state lattice, control-flow frames, parameter modes and pattern-local helpers.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ValState {
    Live(Span),
    MaybeLive(Span),
    Consumed,
}

impl ValState {
    pub(crate) fn is_potentially_live(self) -> bool {
        matches!(self, Self::Live(_) | Self::MaybeLive(_))
    }

    pub(crate) fn join(self, other: Self) -> Self {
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
pub(crate) struct Flow {
    pub(crate) states: HashMap<LocalId, ValState>,
    pub(crate) cleanup_consumed: HashSet<LocalId>,
    pub(crate) reachable: bool,
}

impl Flow {
    pub(crate) fn new() -> Self {
        Self {
            states: HashMap::new(),
            cleanup_consumed: HashSet::new(),
            reachable: true,
        }
    }

    pub(crate) fn state(&self, lid: LocalId) -> ValState {
        self.states.get(&lid).copied().unwrap_or(ValState::Consumed)
    }

    pub(crate) fn set(&mut self, lid: LocalId, st: ValState) {
        if matches!(st, ValState::Live(_)) {
            self.cleanup_consumed.remove(&lid);
        }
        self.states.insert(lid, st);
    }

    pub(crate) fn join_from(&mut self, other: &Self) -> bool {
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
        for &lid in &other.cleanup_consumed {
            changed |= self.cleanup_consumed.insert(lid);
        }
        changed
    }
}

pub(crate) struct LoopFrame {
    pub(crate) label: Option<String>,
    pub(crate) entry_locals: HashSet<LocalId>,
    pub(crate) continue_states: Vec<Flow>,
    pub(crate) break_states: Vec<Flow>,
}

pub(crate) struct CleanupItem<'a> {
    pub(crate) is_err: bool,
    pub(crate) body: &'a HirExpr,
    pub(crate) ran: bool,
}

pub(crate) struct CleanupScope<'a> {
    pub(crate) loop_depth: usize,
    pub(crate) items: Vec<CleanupItem<'a>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReturnOutcome {
    Ok,
    Err,
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UseMode {
    Consume,
    Borrow,
    Discard,
}

pub(crate) enum ParamModes {
    List(Vec<ParamMode>),
    AllTake,
}

impl ParamModes {
    pub(crate) fn is_take(&self, idx: usize) -> bool {
        match self {
            Self::List(v) => v.get(idx).copied() == Some(ParamMode::Take),
            Self::AllTake => true,
        }
    }
}

pub(crate) fn collect_pat_locals(pat: &HirPattern, out: &mut Vec<LocalId>) {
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

pub(super) fn classify_return_expr(expr: &HirExpr) -> Option<ReturnOutcome> {
    match &expr.kind {
        HirExprKind::Call { callee, .. } => match &callee.kind {
            HirExprKind::Path {
                res: Resolution::Builtin(slime_hir::BuiltinSym::Ok | slime_hir::BuiltinSym::Some),
                ..
            } => Some(ReturnOutcome::Ok),
            HirExprKind::Path {
                res: Resolution::Builtin(slime_hir::BuiltinSym::Err),
                ..
            } => Some(ReturnOutcome::Err),
            _ => None,
        },
        HirExprKind::Path {
            res: Resolution::Builtin(slime_hir::BuiltinSym::None),
            ..
        } => Some(ReturnOutcome::Err),
        HirExprKind::EnumShorthand { name, .. } => match name.as_str() {
            "Ok" | "Some" => Some(ReturnOutcome::Ok),
            "Err" | "None" => Some(ReturnOutcome::Err),
            _ => None,
        },
        HirExprKind::TypeApply { expr: inner, .. } => classify_return_expr(inner),
        HirExprKind::Block(b) => b.tail.as_deref().and_then(classify_return_expr),
        _ => None,
    }
}

pub(super) fn named_fields_for_pat(
    hir: &HirModule,
    tctx: &TypeCtx,
    res: &Resolution,
    shorthand_name: Option<&str>,
    ty: &Ty,
) -> Option<Vec<(String, Ty)>> {
    let (did, args) = match ty {
        Ty::Named(d, a) => (*d, a.as_slice()),
        _ => return None,
    };
    if let Some(s) = hir.structs.get(&did) {
        return Some(
            s.fields
                .iter()
                .map(|f| (f.name.clone(), tctx.zonk(&subst_ty(&resolve_hir_type(hir, &f.ty), args), true)))
                .collect(),
        );
    }
    let e = hir.enums.get(&did)?;
    let variant = match (res, shorthand_name) {
        (Resolution::Variant(_, idx), _) => e.variants.get(*idx)?,
        (_, Some(name)) => e.variants.iter().find(|v| v.name == name)?,
        _ => return None,
    };
    match &variant.kind {
        HirVariantKind::Struct(fs) => Some(
            fs.iter()
                .map(|f| (f.name.clone(), tctx.zonk(&subst_ty(&resolve_hir_type(hir, &f.ty), args), true)))
                .collect(),
        ),
        _ => None,
    }
}

pub(super) fn variant_tuple_types(
    hir: &HirModule,
    tctx: &TypeCtx,
    ty: &Ty,
    name: &str,
) -> Option<Vec<Ty>> {
    match ty {
        Ty::Option(inner) if name == "Some" => Some(vec![(**inner).clone()]),
        Ty::Result(ok, _) if name == "Ok" => Some(vec![(**ok).clone()]),
        Ty::Result(_, err) if name == "Err" => Some(vec![(**err).clone()]),
        Ty::Named(did, args) => {
            let e = hir.enums.get(did)?;
            let v = e.variants.iter().find(|v| v.name == name)?;
            match &v.kind {
                HirVariantKind::Tuple(ts) => Some(
                    ts.iter()
                        .map(|t| tctx.zonk(&subst_ty(&resolve_hir_type(hir, t), args), true))
                        .collect(),
                ),
                _ => None,
            }
        }
        _ => None,
    }
}

pub(super) fn tuple_struct_or_variant_types(
    hir: &HirModule,
    tctx: &TypeCtx,
    ty: &Ty,
    res: &Resolution,
) -> Option<Vec<Ty>> {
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
            let e = hir.enums.get(did)?;
            let v = e.variants.get(*vidx)?;
            match &v.kind {
                HirVariantKind::Tuple(ts) => Some(
                    ts.iter()
                        .map(|t| tctx.zonk(&subst_ty(&resolve_hir_type(hir, t), args), true))
                        .collect(),
                ),
                _ => None,
            }
        }
        (Ty::Named(did, args), _) => {
            let s = hir.structs.get(did)?;
            Some(
                s.fields
                    .iter()
                    .map(|f| tctx.zonk(&subst_ty(&resolve_hir_type(hir, &f.ty), args), true))
                    .collect(),
            )
        }
        _ => None,
    }
}

pub(super) fn callee_param_modes(
    fn_sigs: &HashMap<DefId, SharedSignature>,
    callee_ty: &Ty,
    callee: &HirExpr,
) -> ParamModes {
    match &callee.kind {
        HirExprKind::Path {
            res: Resolution::Def(did),
            ..
        } => ParamModes::List(
            fn_sigs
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
        _ => match callee_ty {
            Ty::Fn { params, .. } => {
                ParamModes::List(params.iter().map(|(m, _)| *m).collect())
            }
            _ => ParamModes::List(Vec::new()),
        },
    }
}

pub(super) fn method_param_modes(
    hir: &HirModule,
    fn_sigs: &HashMap<DefId, SharedSignature>,
    base_ty: &Ty,
    method: &str,
) -> (ParamMode, ParamModes) {
    if let Ty::TypeRef(inner) = base_ty {
        if let Ty::Named(did, _) = inner.as_ref() {
            if let Some(mid) = hir
                .inherent_methods
                .get(&(*did, method.to_owned()))
                .or_else(|| {
                    hir.all_trait_impl_methods
                        .get(&(*did, method.to_owned()))
                        .and_then(|cs| cs.first().map(|c| &c.fn_id))
                })
            {
                if let Some(sig) = fn_sigs.get(mid) {
                    return (
                        ParamMode::Read,
                        ParamModes::List(sig.params.iter().map(|(_, m, _, _, _)| *m).collect()),
                    );
                }
            }
            if hir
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
        if let Some(mid) = hir
            .inherent_methods
            .get(&(*did, method.to_owned()))
            .or_else(|| {
                hir.all_trait_impl_methods
                    .get(&(*did, method.to_owned()))
                    .and_then(|cs| cs.first().map(|c| &c.fn_id))
            })
        {
            if let Some(sig) = fn_sigs.get(mid) {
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
        if let Some(mid) = hir
            .builtin_inherent_methods
            .get(&(sym, method.to_owned()))
        {
            if let Some(sig) = fn_sigs.get(mid) {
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
