//! Lower a lexical fixed delta without installing a process-wide provider.
use super::*;

const CLOCK_PARAM: &str = "$fixed_clock_delta";

#[derive(Clone)]
struct UserCapBinding {
    func: FuncId,
    cap: String,
    prov_local: LocalId,
    prov_def: DefId,
}

thread_local! {
    static USER_CAP_STACK: std::cell::RefCell<Vec<UserCapBinding>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) fn lookup_user_cap(func: FuncId, cap: &str) -> Option<(LocalId, DefId)> {
    USER_CAP_STACK.with(|stack| {
        stack
            .borrow()
            .iter()
            .rev()
            .find(|b| b.func == func && b.cap == cap)
            .map(|b| (b.prov_local, b.prov_def))
    })
}

struct UserCapGuard(usize);
impl Drop for UserCapGuard {
    fn drop(&mut self) {
        USER_CAP_STACK.with(|stack| stack.borrow_mut().truncate(self.0));
    }
}

pub(super) fn add_clock_param(bc: &mut BodyCtx, span: MirSpan) {
    let delta = bc.func.add_param(CLOCK_PARAM, Type::F32, false, span);
    bc.func.needs.caps.remove("Clock");
    bc.fixed_clock = Some(delta);
}

pub(super) fn has_clock_param(function: &Function) -> bool {
    function.param_locals().last().is_some_and(|param| param.name == CLOCK_PARAM)
}

impl MirLowerCtx<'_> {
    pub(super) fn function_needs(&self, function: &HirFn) -> CapabilitySet {
        let generic_names: std::collections::HashSet<&str> = function
            .generics
            .iter()
            .filter(|g| !g.is_const)
            .map(|g| g.name.as_str())
            .collect();
        let mut needs = CapabilitySet::from_names(
            function
                .needs
                .iter()
                .filter(|cap| !generic_names.contains(cap.as_str()))
                .cloned(),
        );
        if !function.vis.is_pub() {
            if let Some(inferred) = self.check.inferred_caps.get(&function.def_id) {
                needs.caps.extend(
                    inferred
                        .iter()
                        .filter(|cap| !generic_names.contains(cap.as_str()))
                        .cloned(),
                );
            }
        }
        if let Some(body) = function.body.as_ref() {
            collect_provided_caps_block_full(body, &mut needs);
            if block_uses_host_replay(body) {
                needs.insert("Replay");
            }
        }
        needs
    }

    pub(super) fn clock_for(&self, bc: &BodyCtx, function: &HirFn) -> Option<LocalId> {
        bc.fixed_clock.filter(|_| {
            function.needs.iter().any(|name| name == "Clock")
                || (!function.vis.is_pub() && self.check.inferred_caps.get(&function.def_id)
                    .is_some_and(|caps| caps.contains("Clock")))
        })
    }

    pub(super) fn rebind_clock_callback(&mut self, id: FuncId) -> Option<FuncId> {
        if let Some((instance, _)) = self.specializations.iter().find(|(_, fid)| **fid == id) {
            let instance = instance.clone();
            let function = self.hir.fns.get(&instance.definition)?;
            return Some(self.monomorphize_fn(
                function, &instance.parameters, instance.result, &instance.callbacks,
                instance.type_args, true,
            ));
        }
        let definitions = self.external_func_map.unwrap_or(&self.func_map);
        let (&definition, _) = definitions.iter().find(|(_, fid)| **fid == id)?;
        let function = self.hir.fns.get(&definition)?;
        function.body.as_ref()?;
        let compiled = &self.module.functions[id.index()];
        let params: Vec<_> = compiled.param_locals().iter().map(|param| param.ty.clone()).collect();
        let ret = compiled.ret_ty.clone();
        Some(self.monomorphize_fn(function, &params, ret, &[], Vec::new(), true))
    }

    pub(super) fn lower_provide(
        &mut self,
        bc: &mut BodyCtx,
        providers: &[HirExpr],
        body: &HirBlock,
    ) -> Operand {
        let previous_clock = bc.fixed_clock;
        let mut next_clock = previous_clock;
        let mut pending_caps: Vec<UserCapBinding> = Vec::new();
        // Evaluate every provider expression against the outer scope before activating bindings.
        for provider in providers {
            let explicit = cap_binding(provider);
            let explicit_clock = explicit.and_then(|(name, val)| (name == "Clock").then_some(val));
            let val_expr = explicit.map_or(provider, |(_, val)| val);
            if let Some(delta) = fixed_delta(val_expr) {
                let span = Self::mir_span(delta.span);
                let value = self.lower_expr_coerced(bc, delta, &Type::F32, span);
                // Snapshot the evaluated value even if the scope later writes
                // to the local used to construct this provider.
                next_clock = Some(bc.value_local(value, Type::F32, span));
            } else if previous_clock.is_some()
                && (explicit_clock.is_some()
                    || extract_cap_name(val_expr).as_deref() == Some("Clock"))
            {
                return self.unsupported_value(
                    Self::mir_span(provider.span),
                    "cannot replace Clock.Fixed with this provider",
                );
            } else if let Some((cap_name, val)) = explicit {
                if self.hir.capabilities.contains_key(cap_name) {
                    let prov_ty_chk = self
                        .check
                        .expr_types
                        .get(&val.id)
                        .map(|t| slime_check::ty::subst_ty(t, &self.type_args));
                    let prov_def = prov_ty_chk.as_ref().and_then(|t| match t {
                        Ty::Named(did, _) => Some(*did),
                        Ty::TypeRef(inner) => match inner.as_ref() {
                            Ty::Named(did, _) => Some(*did),
                            _ => None,
                        },
                        _ => None,
                    });
                    if let Some(prov_def) = prov_def {
                        let span = Self::mir_span(val.span);
                        let prov_ty = prov_ty_chk
                            .as_ref()
                            .map(|t| self.lower_checked_ty(t))
                            .unwrap_or(Type::Unit);
                        let lowered = self.lower_expr(bc, val);
                        let prov_local = bc.value_local(lowered, prov_ty, span);
                        bc.func.locals[prov_local.index()].mutable = true;
                        pending_caps.push(UserCapBinding {
                            func: bc.func.id,
                            cap: cap_name.to_owned(),
                            prov_local,
                            prov_def,
                        });
                    }
                }
            } else if let HirExprKind::MethodCall {
                base, method, args, ..
            } = &val_expr.kind
            {
                if method == "Virtual"
                    && args.len() == 2
                    && matches!(
                        &base.kind,
                        HirExprKind::Path {
                            res: Resolution::Builtin(sym),
                            ..
                        } if sym.capability_name() == Some("Window")
                    )
                {
                    let w_arg = args
                        .iter()
                        .find(|a| a.label.as_deref() == Some("width"))
                        .unwrap_or(&args[0]);
                    let h_arg = args
                        .iter()
                        .find(|a| a.label.as_deref() == Some("height"))
                        .unwrap_or(&args[1]);
                    let span = Self::mir_span(val_expr.span);
                    let w = self.lower_expr_coerced(bc, &w_arg.value, &Type::U32, span);
                    let h = self.lower_expr_coerced(bc, &h_arg.value, &Type::U32, span);
                    bc.emit(Statement::CapabilityCall {
                        cap: "Window".to_owned(),
                        method: "open".to_owned(),
                        args: vec![w, h],
                        dst: None,
                        span,
                    });
                }
            }
        }
        bc.fixed_clock = next_clock;
        let saved_len = USER_CAP_STACK.with(|stack| {
            let mut s = stack.borrow_mut();
            let len = s.len();
            s.extend(pending_caps);
            len
        });
        let _guard = UserCapGuard(saved_len);
        let result = self.lower_block(bc, body).unwrap_or(Operand::Const(ConstValue::Unit));
        drop(_guard);
        bc.fixed_clock = previous_clock;
        result
    }
}

pub(super) fn cap_binding(provider: &HirExpr) -> Option<(&str, &HirExpr)> {
    let HirExprKind::Call { callee, args, .. } = &provider.kind else {
        return None;
    };
    let [arg] = args.as_slice() else { return None };
    if matches!(arg.label.as_deref(), Some("provide" | "provide_dyn")) {
        if let HirExprKind::Path { segments, .. } = &callee.kind {
            return segments.first().map(|name| (name.as_str(), &arg.value));
        }
    }
    None
}

fn collect_provided_caps_block_full(block: &HirBlock, caps: &mut CapabilitySet) {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let {
                init, else_branch, ..
            } => {
                collect_provided_caps_expr_full(init, caps);
                if let Some(eb) = else_branch {
                    collect_provided_caps_block_full(eb, caps);
                }
            }
            HirStmtKind::Assign { target, value, .. } => {
                collect_provided_caps_expr_full(target, caps);
                collect_provided_caps_expr_full(value, caps);
            }
            HirStmtKind::Expr { expr, .. }
            | HirStmtKind::Defer { body: expr }
            | HirStmtKind::ErrDefer { body: expr } => collect_provided_caps_expr_full(expr, caps),
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_provided_caps_expr_full(tail, caps);
    }
}

fn collect_provided_caps_expr_full(expr: &HirExpr, caps: &mut CapabilitySet) {
    match &expr.kind {
        HirExprKind::Provide { providers, body } => {
            for p in providers {
                let explicit = cap_binding(p);
                let val_expr = explicit.map_or(p, |(_, val)| val);
                if fixed_delta(val_expr).is_some() {
                    continue;
                }
                if let Some((name, _)) = explicit {
                    caps.insert(name);
                } else if let Some(name) = extract_cap_name(p) {
                    caps.insert(name);
                }
            }
            collect_provided_caps_block_full(body, caps);
        }
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } | HirExprKind::ComptimeFor { body: b, .. } => {
            collect_provided_caps_block_full(b, caps);
        }
        HirExprKind::When { then_branch, else_branch, .. } => {
            collect_provided_caps_block_full(then_branch, caps);
            if let Some(eb) = else_branch {
                collect_provided_caps_expr_full(eb, caps);
            }
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_provided_caps_expr_full(cond, caps);
            collect_provided_caps_block_full(then_branch, caps);
            if let Some(eb) = else_branch {
                collect_provided_caps_expr_full(eb, caps);
            }
        }
        HirExprKind::While { cond, body, .. } => {
            collect_provided_caps_expr_full(cond, caps);
            collect_provided_caps_block_full(body, caps);
        }
        HirExprKind::For { iter, body, .. } => {
            collect_provided_caps_expr_full(iter, caps);
            collect_provided_caps_block_full(body, caps);
        }
        HirExprKind::Match { scrutinee, arms } => {
            collect_provided_caps_expr_full(scrutinee, caps);
            for a in arms {
                if let Some(g) = &a.guard {
                    collect_provided_caps_expr_full(g, caps);
                }
                collect_provided_caps_expr_full(&a.body, caps);
            }
        }
        HirExprKind::Call { callee, args, .. } => {
            collect_provided_caps_expr_full(callee, caps);
            for a in args {
                collect_provided_caps_expr_full(&a.value, caps);
            }
        }
        HirExprKind::MethodCall { base, args, .. } => {
            collect_provided_caps_expr_full(base, caps);
            for a in args {
                collect_provided_caps_expr_full(&a.value, caps);
            }
        }
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            collect_provided_caps_expr_full(lhs, caps);
            collect_provided_caps_expr_full(rhs, caps);
        }
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::FieldProject { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. }
        | HirExprKind::Return(Some(e))
        | HirExprKind::Break { value: Some(e), .. }
        | HirExprKind::Yield(e) => collect_provided_caps_expr_full(e, caps),
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                collect_provided_caps_expr_full(e, caps);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            for (_, e, _) in fields {
                collect_provided_caps_expr_full(e, caps);
            }
            if let Some(r) = rest {
                collect_provided_caps_expr_full(r, caps);
            }
        }
        _ => {}
    }
}

fn fixed_delta(provider: &HirExpr) -> Option<&HirExpr> {
    let HirExprKind::MethodCall { base, method, args, .. } = &provider.kind else {
        return None;
    };
    if method == "Fixed"
        && matches!(&base.kind, HirExprKind::Path { res: Resolution::Builtin(symbol), .. } if symbol.capability_name() == Some("Clock"))
    {
        return args.first().map(|arg| &arg.value);
    }
    None
}

// A selected function may be called under both host and lexical providers.
// Keep its host pointer intact. Only copies that reach a fixed call need a
// second pointer accepting the delta as its final argument.
const TARGET: &str = "$fixed_target";
const SLOT: &str = "$fixed_callback";
const RESULT: &str = "$clock_result";

// The single-body patcher cannot independently refresh a helper's
// specialized result or a named callback's delta-taking implementation.
pub(super) fn has_clock_variant(module: &Module, registered: usize, id: FuncId) -> bool {
    let span = module.functions[id.index()].span;
    !module.func_sigs.is_empty() && module.functions[registered..].iter().any(|other| {
        other.span == span && other.locals.iter().any(|l| matches!(l.name.as_str(), CLOCK_PARAM | RESULT))
    })
}

pub(super) fn call_target(bc: &mut BodyCtx, source: Operand, ty: Type, span: MirSpan) -> LocalId {
    let target = bc.func.add_local(TARGET, ty, false, span);
    bc.emit(Statement::Assign {
        place: Place::local(target),
        rvalue: Rvalue::Use(source),
        span,
    });
    target
}

// MIR parameters must precede locals. Reserve a single slot per helper,
// independent of how many fields its callers may end up using.
pub(super) fn reserve_callback_slot(module: &Module, function: &mut Function) {
    if function.is_pub || module.func_sigs.is_empty() {
        return;
    }
    fn contains_callback(module: &Module, ty: &Type, seen: &mut BTreeSet<StructId>) -> bool {
        match ty {
            Type::Func(_) => true,
            Type::Array(inner, _) | Type::Ref { inner, .. } =>
                contains_callback(module, inner, seen),
            Type::Tuple(fields) => fields.iter().any(|t| contains_callback(module, t, seen)),
            Type::Struct(id) if seen.insert(*id) => module.structs[id.index()].fields.iter()
                .any(|field| contains_callback(module, &field.ty, seen)),
            _ => false,
        }
    }
    let mut seen = BTreeSet::new();
    if function.param_locals().iter().any(|p| contains_callback(module, &p.ty, &mut seen)) {
        function.add_local(SLOT, Type::Unit, false, function.span);
    }
}

pub(super) fn has_callback_params(function: &Function) -> bool {
    function.param_locals().last().is_some_and(|param| param.name == SLOT)
}

type Node = (FuncId, LocalId);

fn local(value: &Operand) -> Option<LocalId> {
    match value {
        Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => Some(p.local),
        _ => None,
    }
}

// A shadow keeps one callback field and the array dimensions along the way.
// Record and tuple fields choose a distinct shadow, while every index reuses
// the original MIR index temporary, including for nested and mutable arrays.
type Route = Vec<u32>;
type Shadows = HashMap<Node, std::collections::BTreeMap<Route, LocalId>>;

fn route(place: &Place, tail: &[u32]) -> Option<Route> {
    let mut fields = Vec::new();
    for part in &place.projections {
        match part {
            Projection::Field(i) => fields.push(*i),
            Projection::Index(_) | Projection::Deref => {}
            _ => return None,
        }
    }
    fields.extend_from_slice(tail);
    Some(fields)
}

fn indexed(local: LocalId, original: &Place, keep_deref: bool) -> Place {
    let mut place = Place::local(local);
    for part in &original.projections {
        match part {
            Projection::Index(index) => place = place.index(*index),
            Projection::Deref if keep_deref => place = place.deref(),
            _ => {}
        }
    }
    place
}

fn fixed_type(module: &mut Module, ty: &Type, fields: &[u32]) -> Option<Type> {
    match (ty, fields) {
        (Type::Func(id), []) => {
            let mut sig = module.func_sigs[id.index()].clone();
            sig.params.push(Type::F32);
            Some(Type::Func(module.intern_sig(sig)))
        }
        (Type::Ref { mutable, inner }, _) => {
            let fixed = fixed_type(module, inner, fields)?;
            if *mutable {
                Some(Type::Ref { mutable: true, inner: Box::new(fixed) })
            } else {
                Some(fixed)
            }
        }
        (Type::Array(element, length), _) =>
            Some(Type::Array(Box::new(fixed_type(module, element, fields)?), *length)),
        (Type::Tuple(types), [i, tail @ ..]) => fixed_type(module, types.get(*i as usize)?, tail),
        (Type::Struct(id), [i, tail @ ..]) => {
            let field = module.structs[id.index()].fields.get(*i as usize)?.ty.clone();
            fixed_type(module, &field, tail)
        }
        _ => None,
    }
}

fn inputs<'a>(value: &'a Rvalue, fields: &'a [u32]) -> Option<(&'a [Operand], &'a [u32])> {
    match value {
        Rvalue::Use(op) => Some((std::slice::from_ref(op), fields)),
        Rvalue::Aggregate { kind: AggregateKind::Array(_), operands } => Some((operands, fields)),
        Rvalue::Aggregate { kind: AggregateKind::Struct(_) | AggregateKind::Tuple, operands } => {
            let (&i, tail) = fields.split_first()?;
            Some((std::slice::from_ref(operands.get(i as usize)?), tail))
        }
        _ => None,
    }
}

fn candidate(f: &Function, id: LocalId) -> bool {
    matches!(f.locals[id.index()].ty, Type::Func(_) | Type::Struct(_) | Type::Tuple(_) | Type::Array(..) | Type::Ref { .. })
}

enum Source {
    Write(BlockId, usize),
    Swap(Place, Place, MirSpan),
    Argument(Node),
    Return(FuncId, MirSpan),
    IndirectReturn(LocalId, MirSpan),
    Unsupported(Place, MirSpan),
}

#[derive(Default)]
struct ClockFlow {
    incoming: HashMap<Node, Vec<Source>>,
    pending: Vec<(Node, Route)>,
    needed: HashMap<Node, BTreeSet<Route>>,
    targets: HashMap<FuncId, FuncId>,
    returns: std::collections::BTreeMap<FuncId, BTreeSet<Route>>,
    // Indirect factory locals that must carry a paired-return shadow pointer.
    factory_pending: Vec<(Node, Route)>,
    factory_needed: HashMap<Node, BTreeSet<Route>>,
    factory_targets: HashMap<(FuncId, Route), FuncId>,
    factory_ids: HashMap<FuncId, Vec<(Route, FuncId)>>,
    // Forward edges for mutable borrows/params so mutations inside callees update caller shadows.
    forward: HashMap<Node, Vec<(Route, Node, Route)>>,
}

impl ClockFlow {
    fn unsupported(&mut self, f: &Function, p: &Place, span: MirSpan) {
        if candidate(f, p.local) {
            self.incoming.entry((f.id, p.local)).or_default()
                .push(Source::Unsupported(p.clone(), span));
        }
    }

    fn index(&mut self, f: &Function) {
        for block in &f.blocks {
            for (i, stmt) in block.stmts.iter().enumerate() {
                match stmt {
                    Statement::Assign { place, rvalue, span } => {
                        if let Rvalue::Subslice { mutable: true, place: p, .. } = rvalue {
                            self.unsupported(f, p, *span);
                        }
                        if let Rvalue::Borrow { mutable: true, place: p } = rvalue {
                            if place.is_plain_local() && candidate(f, place.local) && candidate(f, p.local) {
                                if let Some(prefix) = route(p, &[]) {
                                    let entry = self.forward.entry((f.id, p.local)).or_default();
                                    entry.push((prefix, (f.id, place.local), Vec::new()));
                                }
                            }
                        }
                        if candidate(f, place.local) {
                            let dst = (f.id, place.local);
                            if f.locals[place.local.index()].name == TARGET {
                                self.pending.push((dst, Vec::new()));
                            }
                            self.incoming.entry(dst).or_default().push(Source::Write(block.id, i));
                        }
                    }
                    Statement::Swap { a, b, span } => {
                        if candidate(f, a.local) && candidate(f, b.local) {
                            self.incoming.entry((f.id, a.local)).or_default()
                                .push(Source::Swap(a.clone(), b.clone(), *span));
                            self.incoming.entry((f.id, b.local)).or_default()
                                .push(Source::Swap(b.clone(), a.clone(), *span));
                        } else {
                            self.unsupported(f, a, *span);
                            self.unsupported(f, b, *span);
                        }
                    }
                    _ => {}
                }
            }
            if let Terminator::Call { callee, args, dst, span, .. } = &block.terminator {
                if let Some(p) = dst {
                    match callee {
                        Operand::FuncRef(id) if p.is_plain_local() && candidate(f, p.local) => {
                            self.incoming.entry((f.id, p.local)).or_default()
                                .push(Source::Return(*id, *span));
                        }
                        Operand::Copy(cp) | Operand::Move(cp)
                            if cp.is_plain_local() && p.is_plain_local() && candidate(f, p.local) =>
                        {
                            self.incoming.entry((f.id, p.local)).or_default()
                                .push(Source::IndirectReturn(cp.local, *span));
                        }
                        _ => self.unsupported(f, p, *span),
                    }
                }
                if let Operand::FuncRef(id) = callee {
                    for (i, value) in args.iter().enumerate() {
                        if let Some(arg) = local(value).filter(|l| candidate(f, *l)) {
                            let param = (*id, LocalId(i as u32));
                            let source = (f.id, arg);
                            if let Some(routes) = self.needed.get(&param) {
                                // A new specialization called an already traced helper.
                                self.pending.extend(routes.iter().map(|path| (source, path.clone())));
                            }
                            if matches!(f.locals[arg.index()].ty, Type::Ref { mutable: true, .. }) {
                                self.forward.entry(source).or_default().push((Vec::new(), param, Vec::new()));
                                if let Some(routes) = self.needed.get(&source) {
                                    self.pending.extend(routes.iter().map(|path| (param, path.clone())));
                                }
                            }
                            // A later specialization may demand another field.
                            self.incoming.entry(param).or_default().push(Source::Argument(source));
                        }
                    }
                }
            }
        }
    }

    fn trace(&mut self, ctx: &mut MirLowerCtx<'_>) -> Result<(), MirSpan> {
        let mut indexed = 0;
        while indexed < ctx.module.functions.len() {
            for f in &ctx.module.functions[indexed..] {
                self.index(f);
            }
            indexed = ctx.module.functions.len();
            let mut targets = Vec::new();
            let mut factory_sources = Vec::new();
            while !self.pending.is_empty() || !self.factory_pending.is_empty() {
                while let Some((dst, fields)) = self.pending.pop() {
                    if !self.needed.entry(dst).or_default().insert(fields.clone()) {
                        continue;
                    }
                    let f = &ctx.module.functions[dst.0.index()];
                    if dst.1.index() < f.param_count && f.is_pub {
                        return Err(f.locals[dst.1.index()].span);
                    }
                    if let Some(edges) = self.forward.get(&dst) {
                        for (src_prefix, target_node, dst_prefix) in edges {
                            if let Some(tail) = fields.strip_prefix(src_prefix.as_slice()) {
                                let mut next = dst_prefix.clone();
                                next.extend_from_slice(tail);
                                self.pending.push((*target_node, next));
                            }
                        }
                    }
                    for source in self.incoming.get(&dst).into_iter().flatten() {
                        match source {
                            Source::Argument(src) => self.pending.push((*src, fields.clone())),
                            Source::Swap(me, other, span) => {
                                let prefix = route(me, &[]).ok_or(*span)?;
                                if let Some(tail) = fields.strip_prefix(prefix.as_slice()) {
                                    let other_route = route(other, tail).ok_or(*span)?;
                                    self.pending.push(((f.id, other.local), other_route));
                                    // Ensure both sides carry the shadow across the swap.
                                    self.pending.push((dst, fields.clone()));
                                }
                            }
                            Source::Return(id, span) => {
                                let callee = &ctx.module.functions[id.index()];
                                if callee.blocks.is_empty() {
                                    return Err(*span);
                                }
                                if !self.returns.entry(*id).or_default().insert(fields.clone()) {
                                    continue;
                                }
                                for block in &callee.blocks {
                                    if let Terminator::Return { value, span } = &block.terminator {
                                        match value {
                                            Operand::FuncRef(target) => targets.push(*target),
                                            Operand::Copy(p) | Operand::Move(p) =>
                                                self.pending.push(((*id, p.local), route(p, &fields).ok_or(*span)?)),
                                            _ => return Err(*span),
                                        }
                                    }
                                }
                            }
                            Source::IndirectReturn(fac_local, _span) => {
                                self.factory_pending.push(((f.id, *fac_local), fields.clone()));
                            }
                            Source::Unsupported(place, span) => {
                                if fields.starts_with(&route(place, &[]).ok_or(*span)?) {
                                    return Err(*span);
                                }
                            }
                            Source::Write(block, i) => {
                                let Statement::Assign { place, rvalue, span } =
                                    &f.blocks[block.index()].stmts[*i] else { unreachable!() };
                                let prefix = route(place, &[]).ok_or(*span)?;
                                let Some(tail) = fields.strip_prefix(prefix.as_slice()) else { continue };
                                if let Rvalue::Borrow { place: p, .. } = rvalue {
                                    self.pending.push(((f.id, p.local), route(p, tail).ok_or(*span)?));
                                    continue;
                                }
                                let (values, rest) = inputs(rvalue, tail).ok_or(*span)?;
                                for value in values {
                                    match value {
                                        Operand::FuncRef(id) => targets.push(*id),
                                        Operand::Copy(p) | Operand::Move(p) =>
                                            self.pending.push(((f.id, p.local), route(p, rest).ok_or(*span)?)),
                                        _ => return Err(*span),
                                    }
                                }
                            }
                        }
                    }
                }
                while let Some((fac, ret_route)) = self.factory_pending.pop() {
                    if !self.factory_needed.entry(fac).or_default().insert(ret_route.clone()) {
                        continue;
                    }
                    let f = &ctx.module.functions[fac.0.index()];
                    if fac.1.index() < f.param_count && f.is_pub {
                        return Err(f.locals[fac.1.index()].span);
                    }
                    for source in self.incoming.get(&fac).into_iter().flatten() {
                        match source {
                            Source::Argument(src) => self.factory_pending.push((*src, ret_route.clone())),
                            Source::Swap(_, other, _) => {
                                self.factory_pending.push(((f.id, other.local), ret_route.clone()));
                            }
                            Source::Write(block, i) => {
                                let Statement::Assign { rvalue, span, .. } =
                                    &f.blocks[block.index()].stmts[*i] else { unreachable!() };
                                let (values, _) = inputs(rvalue, &[]).ok_or(*span)?;
                                for value in values {
                                    match value {
                                        Operand::FuncRef(id) => {
                                            let callee = &ctx.module.functions[id.index()];
                                            if callee.blocks.is_empty() {
                                                return Err(*span);
                                            }
                                            if self.returns.entry(*id).or_default().insert(ret_route.clone()) {
                                                for cb in &callee.blocks {
                                                    if let Terminator::Return { value: rv, span: rspan } = &cb.terminator {
                                                        match rv {
                                                            Operand::FuncRef(target) => targets.push(*target),
                                                            Operand::Copy(p) | Operand::Move(p) =>
                                                                self.pending.push(((*id, p.local), route(p, &ret_route).ok_or(*rspan)?)),
                                                            _ => return Err(*rspan),
                                                        }
                                                    }
                                                }
                                            }
                                            factory_sources.push((*id, ret_route.clone()));
                                        }
                                        Operand::Copy(p) | Operand::Move(p) => {
                                            self.factory_pending.push(((f.id, p.local), ret_route.clone()));
                                        }
                                        _ => return Err(*span),
                                    }
                                }
                            }
                            _ => return Err(f.locals[fac.1.index()].span),
                        }
                    }
                }
            }
            let _ = factory_sources;
            for id in targets {
                if let std::collections::hash_map::Entry::Vacant(slot) = self.targets.entry(id) {
                    let fixed = ctx.rebind_clock_callback(id).ok_or(ctx.module.functions[id.index()].span)?;
                    ctx.function_value_type(fixed);
                    slot.insert(fixed);
                }
            }
        }
        Ok(())
    }
}
impl MirLowerCtx<'_> {
    pub(super) fn finish_clock_callbacks(&mut self) {
        if !self.dynamic_clock || !self.diagnostics.is_empty() {
            return;
        }
        let mut flow = ClockFlow::default();
        if let Err(span) = flow.trace(self).and_then(|_| flow.rewrite(&mut self.module)) {
            self.unsupported_value(span, "Clock.Fixed requires named callbacks selected locally or passed through private helpers");
        }
    }
}

// Use one direct pointer for a single route, or a tuple in parameter/field
// order for multiple routes. This never changes an exported signature.
struct CallbackArgs {
    routes: Vec<(usize, Route)>,
    ty: Type,
}

impl CallbackArgs {
    fn bind(f: &mut Function, routes: Vec<(usize, Route)>, locals: Vec<LocalId>) -> Result<Self, MirSpan> {
        let slot = f.locals.get(f.param_count).filter(|l| l.name == SLOT).ok_or(f.span)?.id;
        let types: Vec<_> = locals.iter().map(|id| f.locals[id.index()].ty.clone()).collect();
        let ty = if types.len() == 1 { types[0].clone() } else { Type::Tuple(types) };
        f.locals[slot.index()].ty = ty.clone();
        f.param_count += 1;
        let entry = &mut f.blocks[f.entry_block.index()];
        let unpack = locals.iter().enumerate().map(|(i, &id)| {
            let mut source = Place::local(slot);
            if locals.len() > 1 {
                source = source.field(i as u32);
            }
            Statement::Assign {
                place: Place::local(id),
                rvalue: Rvalue::Use(Operand::Move(source)),
                span: f.span,
            }
        });
        entry.stmts.splice(..0, unpack);
        Ok(Self { routes, ty })
    }

    fn append(&self, f: &mut Function, block: BlockId, shadows: &Shadows) -> Result<(), MirSpan> {
        let Terminator::Call { args, span, .. } = &f.blocks[block.index()].terminator else { unreachable!() };
        let span = *span;
        let mut operands = Vec::new();
        for (index, path) in &self.routes {
            let arg = args.get(*index).and_then(local).ok_or(span)?;
            let fixed = shadows.get(&(f.id, arg)).and_then(|fields| fields.get(path));
            let local_id = *fixed.ok_or(span)?;
            let op = if matches!(f.locals[local_id.index()].ty, Type::Ref { mutable: true, .. }) {
                Operand::move_local(local_id)
            } else {
                Operand::copy_local(local_id)
            };
            operands.push(op);
        }
        let value = if operands.len() == 1 {
            operands.pop().ok_or(span)?
        } else {
            let bundle = f.add_local(SLOT, self.ty.clone(), false, span);
            f.block_mut(block).stmts.push(Statement::Assign {
                place: Place::local(bundle),
                rvalue: Rvalue::Aggregate { kind: AggregateKind::Tuple, operands },
                span,
            });
            Operand::move_local(bundle)
        };
        let Terminator::Call { args, .. } = &mut f.block_mut(block).terminator else { unreachable!() };
        args.push(value);
        Ok(())
    }
}

impl ClockFlow {
    fn shadow_operand(&self, shadows: &Shadows, module: &Module, caller: FuncId, value: &Operand, fields: &[u32]) -> Option<Operand> {
        match value {
            Operand::FuncRef(id) => Some(Operand::FuncRef(*self.targets.get(id)?)),
            Operand::Copy(p) | Operand::Move(p) => {
                let src = shadows.get(&(caller, p.local))?.get(&route(p, fields)?)?;
                let keep_deref = matches!(module.functions[caller.index()].locals[src.index()].ty, Type::Ref { mutable: true, .. });
                Some(Operand::Copy(indexed(*src, p, keep_deref)))
            }
            _ => None,
        }
    }

    fn shadow_value(
        &self,
        shadows: &Shadows,
        module: &Module,
        caller: FuncId,
        rvalue: &Rvalue,
        tail: &[u32],
        dest: &Place,
    ) -> Option<Rvalue> {
        // A shared borrow freezes the selected callbacks for its lifetime.
        // A mutable borrow reborrows the shadow slot so writes update the owner.
        if let Rvalue::Borrow { mutable, place } = rvalue {
            let src = shadows.get(&(caller, place.local))?.get(&route(place, tail)?)?;
            let src_mut = matches!(module.functions[caller.index()].locals[src.index()].ty, Type::Ref { mutable: true, .. });
            if *mutable {
                return Some(Rvalue::Borrow {
                    mutable: true,
                    place: indexed(*src, place, src_mut),
                });
            }
            return Some(Rvalue::Use(Operand::Copy(indexed(*src, place, src_mut))));
        }
        let (values, rest) = inputs(rvalue, tail)?;
        let shadow = |value: &Operand| self.shadow_operand(shadows, module, caller, value, rest);
        if !matches!(rvalue, Rvalue::Aggregate { kind: AggregateKind::Array(_), .. }) {
            return Some(Rvalue::Use(shadow(values.first()?)?));
        }
        let mut array = &module.functions[caller.index()].locals[dest.local.index()].ty;
        for _ in &dest.projections {
            let Type::Array(element, _) = array else { return None };
            array = element;
        }
        let Type::Array(element, _) = array else { return None };
        Some(Rvalue::Aggregate {
            kind: AggregateKind::Array((**element).clone()),
            operands: values.iter().map(shadow).collect::<Option<_>>()?,
        })
    }

    // Keep the original ABI for host calls and function values. Only a call
    // needing a fixed target uses the paired variant. It executes the helper
    // once and receives both values along the same control-flow edge.
    fn pair_returns(&mut self, module: &mut Module, shadows: &Shadows) -> Result<(), MirSpan> {
        if self.returns.is_empty() {
            return Ok(());
        }
        let mut variants = HashMap::new();
        let mut owners = HashMap::new();
        let return_entries: Vec<(FuncId, BTreeSet<Route>)> = self
            .returns
            .iter()
            .map(|(&id, routes)| (id, routes.clone()))
            .collect();
        for (id, routes) in return_entries {
            let mut f = module.functions[id.index()].clone();
            f.is_pub = false;
            f.name = format!("__clock_result_{}_{}", id.0, f.name);
            let mut types = vec![f.ret_ty.clone()];
            for route in &routes {
                types.push(fixed_type(module, &f.ret_ty, route).ok_or(f.span)?);
            }
            f.ret_ty = Type::Tuple(types);
            let result = f.add_local(RESULT, f.ret_ty.clone(), false, f.span);
            for block in &mut f.blocks {
                let Terminator::Return { value, span } = &mut block.terminator else { continue };
                let mut operands = vec![value.clone()];
                for fields in &routes {
                    let fixed = match value {
                        Operand::FuncRef(target) => Operand::FuncRef(*self.targets.get(target).ok_or(*span)?),
                        Operand::Copy(p) | Operand::Move(p) => {
                            let src = shadows.get(&(id, p.local)).and_then(|m| m.get(&route(p, fields)?)).ok_or(*span)?;
                            let keep_deref = matches!(f.locals[src.index()].ty, Type::Ref { mutable: true, .. });
                            Operand::Copy(indexed(*src, p, keep_deref))
                        }
                        _ => return Err(*span),
                    };
                    operands.push(fixed);
                }
                block.stmts.push(Statement::Assign {
                    place: Place::local(result),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Tuple, operands },
                    span: *span,
                });
                *value = Operand::move_local(result);
            }
            let ty = f.ret_ty.clone();
            let variant = module.add_function(f);
            variants.insert(id, (variant, ty));
            owners.insert(variant, id);
            for route in &routes {
                self.factory_targets.insert((id, route.clone()), variant);
                self.factory_ids.entry(id).or_default().push((route.clone(), variant));
            }
        }
        // Rewrite indirect factory locals to hold the paired-return variant pointer.
        let mut fac_shadows = HashMap::<(FuncId, LocalId, Route), LocalId>::new();
        for i in 0..module.functions.len() {
            let fid = module.functions[i].id;
            let entries: Vec<(LocalId, Route)> = self
                .factory_needed
                .iter()
                .filter(|((f, _), _)| *f == fid)
                .flat_map(|((_, l), routes)| routes.iter().cloned().map(|r| (*l, r)))
                .collect();
            for (fl, r) in entries {
                let Some(orig_ty) = module.functions[i].locals.get(fl.index()).map(|d| d.ty.clone()) else { continue };
                let Type::Func(sig_id) = orig_ty else { continue };
                let ret_ty = module.func_sigs[sig_id.index()].ret.clone();
                let mut sig = module.func_sigs[sig_id.index()].clone();
                let mut ret_types = vec![ret_ty.clone()];
                let Some(all_routes) = self.returns.values().find(|_| false).cloned().or_else(|| Some(std::iter::once(r.clone()).collect())) else { continue };
                let _ = all_routes;
                let fixed_r = fixed_type(module, &ret_ty, &r).ok_or(module.functions[i].locals[fl.index()].span)?;
                ret_types.push(fixed_r);
                sig.ret = Type::Tuple(ret_types);
                let new_sig = module.intern_sig(sig);
                let span = module.functions[i].locals[fl.index()].span;
                let sh = module.functions[i].add_local(SLOT, Type::Func(new_sig), false, span);
                fac_shadows.insert((fid, fl, r), sh);
            }
        }
        for i in 0..module.functions.len() {
            let fid = module.functions[i].id;
            for block in &mut module.functions[i].blocks {
                let stmts = std::mem::take(&mut block.stmts);
                let mut new_stmts = Vec::with_capacity(stmts.len());
                for stmt in stmts {
                    if let Statement::Assign { place, rvalue, span } = &stmt {
                        if place.is_plain_local() {
                            let keys: Vec<(Route, LocalId)> = fac_shadows
                                .iter()
                                .filter(|((f, l, _), _)| *f == fid && *l == place.local)
                                .map(|((_, _, r), &sh)| (r.clone(), sh))
                                .collect();
                            for (r, sh) in keys {
                                match rvalue {
                                    Rvalue::Use(Operand::FuncRef(target)) => {
                                        if let Some(&variant) = self.factory_targets.get(&(*target, r.clone())) {
                                            new_stmts.push(Statement::Assign {
                                                place: Place::local(sh),
                                                rvalue: Rvalue::Use(Operand::FuncRef(variant)),
                                                span: *span,
                                            });
                                        }
                                    }
                                    Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) if src.is_plain_local() => {
                                        if let Some(&src_sh) = fac_shadows.get(&(fid, src.local, r)) {
                                            new_stmts.push(Statement::Assign {
                                                place: Place::local(sh),
                                                rvalue: Rvalue::Use(Operand::copy_local(src_sh)),
                                                span: *span,
                                            });
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    new_stmts.push(stmt);
                }
                block.stmts = new_stmts;
            }
        }
        for i in 0..module.functions.len() {
            let owner = owners.get(&module.functions[i].id).copied().unwrap_or(module.functions[i].id);
            let block_count = module.functions[i].blocks.len();
            for bi in 0..block_count {
                let term = module.functions[i].blocks[bi].terminator.clone();
                if let Terminator::Call {
                    callee: Operand::FuncRef(id), dst: Some(dst), next, span, ..
                } = &term
                {
                    if !dst.is_plain_local() { continue; }
                    let Some((variant, ty)) = variants.get(id) else { continue };
                    let Some(fields) = shadows.get(&(owner, dst.local)) else { continue };
                    let span = *span;
                    let mut outputs = vec![(dst.clone(), 0)];
                    for (j, path) in self.returns[id].iter().enumerate() {
                        if let Some(&local) = fields.get(path) {
                            outputs.push((Place::local(local), j as u32 + 1));
                        }
                    }
                    let next = *next;
                    let result = module.functions[i].add_local(RESULT, ty.clone(), false, span);
                    let edge = module.functions[i].add_block();
                    let unpack = module.functions[i].block_mut(edge);
                    for (place, index) in outputs {
                        unpack.stmts.push(Statement::Assign {
                            place,
                            rvalue: Rvalue::Use(Operand::Move(Place::local(result).field(index))),
                            span,
                        });
                    }
                    unpack.set_term(Terminator::Goto(next));
                    let Terminator::Call { callee, dst, next, .. } = &mut module.functions[i].blocks[bi].terminator else { unreachable!() };
                    *callee = Operand::FuncRef(*variant);
                    *dst = Some(Place::local(result));
                    *next = edge;
                } else if let Terminator::Call {
                    callee: Operand::Copy(cp) | Operand::Move(cp), dst: Some(dst), next, span, ..
                } = &term
                {
                    if !cp.is_plain_local() || !dst.is_plain_local() { continue; }
                    let Some(fields) = shadows.get(&(owner, dst.local)) else { continue };
                    let matched: Vec<(Route, LocalId, LocalId)> = fields
                        .iter()
                        .filter_map(|(r, &dst_sh)| {
                            let &f_sh = fac_shadows.get(&(owner, cp.local, r.clone()))?;
                            Some((r.clone(), dst_sh, f_sh))
                        })
                        .collect();
                    let Some((_, dst_sh, f_sh)) = matched.first().cloned() else { continue };
                    if matched.len() != 1 {
                        return Err(*span);
                    }
                    let f_ty = module.functions[i].locals[f_sh.index()].ty.clone();
                    let Type::Func(sig_id) = f_ty else { continue };
                    let ret_ty = module.func_sigs[sig_id.index()].ret.clone();
                    let span = *span;
                    let next = *next;
                    let result = module.functions[i].add_local(RESULT, ret_ty, false, span);
                    let edge = module.functions[i].add_block();
                    let unpack = module.functions[i].block_mut(edge);
                    unpack.stmts.push(Statement::Assign {
                        place: dst.clone(),
                        rvalue: Rvalue::Use(Operand::Move(Place::local(result).field(0))),
                        span,
                    });
                    unpack.stmts.push(Statement::Assign {
                        place: Place::local(dst_sh),
                        rvalue: Rvalue::Use(Operand::Move(Place::local(result).field(1))),
                        span,
                    });
                    unpack.set_term(Terminator::Goto(next));
                    let Terminator::Call { callee, dst, next, .. } = &mut module.functions[i].blocks[bi].terminator else { unreachable!() };
                    *callee = Operand::copy_local(f_sh);
                    *dst = Some(Place::local(result));
                    *next = edge;
                }
            }
        }
        Ok(())
    }

    fn rewrite(&mut self, module: &mut Module) -> Result<(), MirSpan> {
        let mut shadows = Shadows::new();
        let mut extra = HashMap::new();
        for i in 0..module.functions.len() {
            let f = &module.functions[i];
            let id = f.id;
            let params = f.param_count;
            let mut routes_needed = Vec::new();
            let mut locals = Vec::new();
            for j in 0..f.locals.len() {
                let key = (id, LocalId(j as u32));
                let Some(routes) = self.needed.get(&key) else { continue };
                let decl = &module.functions[i].locals[j];
                let target = decl.name == TARGET;
                let original = decl.ty.clone();
                let span = decl.span;
                for fields in routes {
                    let ty = fixed_type(module, &original, fields).ok_or(span)?;
                    let f = &mut module.functions[i];
                    let dst = if target {
                        f.locals[j].ty = ty;
                        key.1
                    } else {
                        let is_copy = !matches!(ty, Type::Ref { mutable: true, .. });
                        f.add_local(SLOT, ty, is_copy, span)
                    };
                    if j < params {
                        routes_needed.push((j, fields.clone()));
                        locals.push(dst);
                    }
                    shadows.entry(key).or_default().insert(fields.clone(), dst);
                }
            }
            if !routes_needed.is_empty() {
                extra.insert(id, CallbackArgs::bind(&mut module.functions[i], routes_needed, locals)?);
            }
        }
        for fi in 0..module.functions.len() {
            let fid = module.functions[fi].id;
            let block_count = module.functions[fi].blocks.len();
            for i in 0..block_count {
                if let Terminator::Call { callee: Operand::FuncRef(id), .. } = &module.functions[fi].blocks[i].terminator {
                    if let Some(callbacks) = extra.get(id) {
                        callbacks.append(&mut module.functions[fi], BlockId(i as u32), &shadows)?;
                    }
                }
                let stmts = std::mem::take(&mut module.functions[fi].blocks[i].stmts);
                let mut new_stmts = Vec::with_capacity(stmts.len());
                for stmt in stmts {
                    if let Statement::Swap { a, b, span } = &stmt {
                        let mut swapped = BTreeSet::new();
                        if let Some(a_routes) = shadows.get(&(fid, a.local)) {
                            let pa = route(a, &[]).ok_or(*span)?;
                            let pb = route(b, &[]).ok_or(*span)?;
                            if let Some(b_routes) = shadows.get(&(fid, b.local)) {
                                for (fa, &sa) in a_routes {
                                    let Some(tail) = fa.strip_prefix(pa.as_slice()) else { continue };
                                    let mut fb = pb.clone();
                                    fb.extend_from_slice(tail);
                                    if let Some(&sb) = b_routes.get(&fb) {
                                        if swapped.insert((sa, sb)) {
                                            let ka = matches!(module.functions[fi].locals[sa.index()].ty, Type::Ref { mutable: true, .. });
                                            let kb = matches!(module.functions[fi].locals[sb.index()].ty, Type::Ref { mutable: true, .. });
                                            new_stmts.push(Statement::Swap {
                                                a: indexed(sa, a, ka),
                                                b: indexed(sb, b, kb),
                                                span: *span,
                                            });
                                        }
                                    }
                                }
                            }
                        }
                        new_stmts.push(stmt);
                        continue;
                    }
                    if let Statement::Assign { place, rvalue, span } = &stmt {
                        let routes = shadows.get(&(fid, place.local));
                        if let Rvalue::Use(Operand::FuncRef(id)) = rvalue {
                            if extra.contains_key(id) || (routes.is_some()
                                && self.targets.get(id).is_some_and(|fixed| extra.contains_key(fixed)))
                            {
                                return Err(*span);
                            }
                        }
                        if let Some(routes) = routes {
                            let prefix = route(place, &[]).ok_or(*span)?;
                            for (fields, &dst) in routes {
                                let Some(tail) = fields.strip_prefix(prefix.as_slice()) else { continue };
                                let dst_ty = &module.functions[fi].locals[dst.index()].ty;
                                let keep_deref = matches!(dst_ty, Type::Ref { mutable: true, .. });
                                let dest = indexed(dst, place, keep_deref);
                                let value = self.shadow_value(
                                    &shadows, module, fid, rvalue, tail, &dest,
                                ).ok_or(*span)?;
                                new_stmts.push(Statement::Assign { place: dest, rvalue: value, span: *span });
                            }
                            if module.functions[fi].locals[place.local.index()].name == TARGET {
                                continue;
                            }
                        }
                    }
                    new_stmts.push(stmt);
                }
                module.functions[fi].blocks[i].stmts = new_stmts;
            }
        }
        self.pair_returns(module, &shadows)
    }
}
