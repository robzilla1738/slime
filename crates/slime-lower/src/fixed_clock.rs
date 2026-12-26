//! Lower a lexical fixed delta without installing a process-wide provider.
use super::*;

const CLOCK_PARAM: &str = "$fixed_clock_delta";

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
        let mut needs = CapabilitySet::from_names(function.needs.iter().cloned());
        if !function.vis.is_pub() {
            if let Some(inferred) = self.check.inferred_caps.get(&function.def_id) {
                needs.caps.extend(inferred.iter().cloned());
            }
        }
        if function.body.as_ref().is_some_and(block_uses_host_replay) {
            needs.insert("Replay");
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
        for provider in providers {
            let explicit_clock = clock_binding(provider);
            let provider = explicit_clock.unwrap_or(provider);
            if let Some(delta) = fixed_delta(provider) {
                let span = Self::mir_span(delta.span);
                let value = self.lower_expr_coerced(bc, delta, &Type::F32, span);
                // Snapshot the evaluated value even if the scope later writes
                // to the local used to construct this provider.
                bc.fixed_clock = Some(bc.value_local(value, Type::F32, span));
            } else if bc.fixed_clock.is_some()
                && (explicit_clock.is_some() || extract_cap_name(provider).as_deref() == Some("Clock"))
            {
                bc.fixed_clock = previous_clock;
                return self.unsupported_value(Self::mir_span(provider.span), "cannot replace Clock.Fixed with this provider");
            }
        }
        let result = self.lower_block(bc, body).unwrap_or(Operand::Const(ConstValue::Unit));
        bc.fixed_clock = previous_clock;
        result
    }
}

fn clock_binding(provider: &HirExpr) -> Option<&HirExpr> {
    let HirExprKind::Call { callee, args, .. } = &provider.kind else {
        return None;
    };
    let [arg] = args.as_slice() else { return None };
    if matches!(arg.label.as_deref(), Some("provide" | "provide_dyn"))
        && matches!(&callee.kind, HirExprKind::Path { segments, .. } if segments.first().is_some_and(|name| name == "Clock"))
    {
        return Some(&arg.value);
    }
    None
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
            Type::Array(inner, _) | Type::Ref { mutable: false, inner } =>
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

fn indexed(local: LocalId, original: &Place) -> Place {
    let mut place = Place::local(local);
    for part in &original.projections {
        if let Projection::Index(index) = part {
            place = place.index(*index);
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
        (Type::Ref { mutable: false, inner }, _) => fixed_type(module, inner, fields),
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
    matches!(f.locals[id.index()].ty, Type::Func(_) | Type::Struct(_) | Type::Tuple(_) | Type::Array(..) | Type::Ref { mutable: false, .. })
}

enum Source {
    Write(BlockId, usize),
    Argument(Node),
    Return(FuncId, MirSpan),
    Unsupported(Place, MirSpan),
}

#[derive(Default)]
struct ClockFlow {
    incoming: HashMap<Node, Vec<Source>>,
    pending: Vec<(Node, Route)>,
    needed: HashMap<Node, BTreeSet<Route>>,
    targets: HashMap<FuncId, FuncId>,
    returns: std::collections::BTreeMap<FuncId, BTreeSet<Route>>,
}

impl ClockFlow {
    // A mutable view can replace a pointer without a visible assignment to
    // its owner. Block only the affected field when such a view is created.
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
                        if let Rvalue::Borrow { mutable: true, place: p }
                            | Rvalue::Subslice { mutable: true, place: p, .. } = rvalue {
                            self.unsupported(f, p, *span);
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
                        self.unsupported(f, a, *span);
                        self.unsupported(f, b, *span);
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
            while let Some((dst, fields)) = self.pending.pop() {
                if !self.needed.entry(dst).or_default().insert(fields.clone()) {
                    continue;
                }
                let f = &ctx.module.functions[dst.0.index()];
                if dst.1.index() < f.param_count && f.is_pub {
                    return Err(f.locals[dst.1.index()].span);
                }
                for source in self.incoming.get(&dst).into_iter().flatten() {
                    match source {
                        Source::Argument(src) => self.pending.push((*src, fields.clone())),
                        Source::Return(id, span) => {
                            let callee = &ctx.module.functions[id.index()];
                            if callee.is_pub || callee.blocks.is_empty()
                                || callee.return_loan_mut_mask != 0 || callee.return_loan_shared_mask != 0
                                || ctx.module.type_needs_drop(&callee.ret_ty)
                                || ctx.module.is_type_linear(&callee.ret_ty)
                            {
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
                            if let Rvalue::Borrow { mutable: false, place: p } = rvalue {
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
                rvalue: Rvalue::Use(Operand::Copy(source)),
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
            operands.push(Operand::copy_local(*fixed.ok_or(span)?));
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
            Operand::copy_local(bundle)
        };
        let Terminator::Call { args, .. } = &mut f.block_mut(block).terminator else { unreachable!() };
        args.push(value);
        Ok(())
    }
}

impl ClockFlow {
    fn shadow_operand(&self, shadows: &Shadows, caller: FuncId, value: &Operand, fields: &[u32]) -> Option<Operand> {
        match value {
            Operand::FuncRef(id) => Some(Operand::FuncRef(*self.targets.get(id)?)),
            Operand::Copy(p) | Operand::Move(p) => {
                let src = shadows.get(&(caller, p.local))?.get(&route(p, fields)?)?;
                Some(Operand::Copy(indexed(*src, p)))
            }
            _ => None,
        }
    }

    fn shadow_value(
        &self,
        shadows: &Shadows,
        caller: FuncId,
        rvalue: &Rvalue,
        tail: &[u32],
        dest: &Place,
        ty: &Type,
    ) -> Option<Rvalue> {
        // A shared borrow freezes the selected callbacks for its lifetime.
        // Copy just those pointers, using the already evaluated indices.
        if let Rvalue::Borrow { mutable: false, place } = rvalue {
            let src = shadows.get(&(caller, place.local))?.get(&route(place, tail)?)?;
            return Some(Rvalue::Use(Operand::Copy(indexed(*src, place))));
        }
        let (values, rest) = inputs(rvalue, tail)?;
        let shadow = |value: &Operand| self.shadow_operand(shadows, caller, value, rest);
        if !matches!(rvalue, Rvalue::Aggregate { kind: AggregateKind::Array(_), .. }) {
            return Some(Rvalue::Use(shadow(values.first()?)?));
        }
        let mut array = ty;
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
    fn pair_returns(&self, module: &mut Module, shadows: &Shadows) -> Result<(), MirSpan> {
        if self.returns.is_empty() {
            return Ok(());
        }
        let mut variants = HashMap::new();
        let mut owners = HashMap::new();
        for (&id, routes) in &self.returns {
            let mut f = module.functions[id.index()].clone();
            f.name = format!("__clock_result_{}_{}", id.0, f.name);
            let mut types = vec![f.ret_ty.clone()];
            for route in routes {
                types.push(fixed_type(module, &f.ret_ty, route).ok_or(f.span)?);
            }
            f.ret_ty = Type::Tuple(types);
            let result = f.add_local(RESULT, f.ret_ty.clone(), false, f.span);
            for block in &mut f.blocks {
                let Terminator::Return { value, span } = &mut block.terminator else { continue };
                let mut operands = vec![value.clone()];
                for fields in routes {
                    let fixed = self.shadow_operand(shadows, id, value, fields).ok_or(*span)?;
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
        }
        for f in &mut module.functions {
            let owner = owners.get(&f.id).copied().unwrap_or(f.id);
            for i in 0..f.blocks.len() {
                let Terminator::Call {
                    callee: Operand::FuncRef(id), dst: Some(dst), next, span, ..
                } = &f.blocks[i].terminator else { continue };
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
                let result = f.add_local(RESULT, ty.clone(), false, span);
                let edge = f.add_block();
                let unpack = f.block_mut(edge);
                for (place, index) in outputs {
                    unpack.stmts.push(Statement::Assign {
                        place,
                        rvalue: Rvalue::Use(Operand::Move(Place::local(result).field(index))),
                        span,
                    });
                }
                unpack.set_term(Terminator::Goto(next));
                let Terminator::Call { callee, dst, next, .. } = &mut f.blocks[i].terminator else { unreachable!() };
                *callee = Operand::FuncRef(*variant);
                *dst = Some(Place::local(result));
                *next = edge;
            }
        }
        Ok(())
    }

    fn rewrite(&self, module: &mut Module) -> Result<(), MirSpan> {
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
                        f.add_local(SLOT, ty, true, span)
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
        for f in &mut module.functions {
            for i in 0..f.blocks.len() {
                let block = &f.blocks[i];
                if let Terminator::Call { callee: Operand::FuncRef(id), .. } = &block.terminator {
                    if let Some(callbacks) = extra.get(id) {
                        callbacks.append(f, block.id, &shadows)?;
                    }
                }
                let block = &mut f.blocks[i];
                for stmt in std::mem::take(&mut block.stmts) {
                    if let Statement::Assign { place, rvalue, span } = &stmt {
                        let routes = shadows.get(&(f.id, place.local));
                        if let Rvalue::Use(Operand::FuncRef(id)) = rvalue {
                            // A pointer's signature cannot acquire extra callback
                            // environment arguments after its indirect callers were lowered.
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
                                let dest = indexed(dst, place);
                                let value = self.shadow_value(
                                    &shadows, f.id, rvalue, tail, &dest, &f.locals[dst.index()].ty,
                                ).ok_or(*span)?;
                                block.stmts.push(Statement::Assign { place: dest, rvalue: value, span: *span });
                            }
                            if f.locals[place.local.index()].name == TARGET {
                                continue;
                            }
                        }
                    }
                    block.stmts.push(stmt);
                }
            }
        }
        self.pair_returns(module, &shadows)
    }
}
