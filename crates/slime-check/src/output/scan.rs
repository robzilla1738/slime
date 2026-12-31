//! HIR body scanner collecting local contract facts for each function.

use super::*;
use slime_mir::semantics::{
    AllocationFact, Certainty, ContractVisibility, DisjointFact, Fact, FactOrigin,
    FunctionContract, SuspensionFact,
};

pub(super) struct HirContractScan<'a> {
    hir: &'a HirModule,
    func: &'a HirFn,
    check: &'a CheckResult,
    pub(super) contract: FunctionContract,
    pub(super) calls: Vec<(DefId, slime_diagnostics::Span)>,
    pub(super) unknown_call: Option<slime_diagnostics::Span>,
    local_names: HashMap<LocalId, String>,
    param_names: HashMap<LocalId, String>,
    field_accesses:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, slime_diagnostics::Span>>,
    has_transfer_boundary: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AccessMode {
    Read,
    Write,
    Consume,
}

impl<'a> HirContractScan<'a> {
    pub(super) fn new(
        hir: &'a HirModule,
        func: &'a HirFn,
        visibility: ContractVisibility,
        check: &'a CheckResult,
    ) -> Self {
        let mut param_names = HashMap::new();
        for param in &func.params {
            param_names.insert(param.local, param.name.clone());
        }
        let mut scan = Self {
            hir,
            func,
            check,
            contract: FunctionContract::new(func.name.clone(), visibility, contract_span(func.span)),
            calls: Vec::new(),
            unknown_call: None,
            local_names: HashMap::new(),
            param_names,
            field_accesses: std::collections::BTreeMap::new(),
            has_transfer_boundary: false,
        };
        scan.contract.allocation = Fact::proven(
            AllocationFact::NoAlloc,
            contract_span(func.span),
            FactOrigin::Body,
        );
        scan.contract.possible_suspension = Fact::proven(
            SuspensionFact::NoSuspend,
            contract_span(func.span),
            FactOrigin::Body,
        );
        for param in &func.params {
            if param.mode == ParamMode::Take {
                push_fact(
                    &mut scan.contract.consumed,
                    format!("param:{}", param.name),
                    param.span,
                    Certainty::Proven,
                    FactOrigin::Declared,
                );
            }
        }
        scan
    }

    pub(super) fn finish(&mut self, caps: &std::collections::BTreeSet<String>) {
        for cap in caps {
            let declared = self.func.needs.iter().any(|need| need == cap);
            let origin = if declared {
                FactOrigin::Declared
            } else if self.contract.visibility == ContractVisibility::Public {
                FactOrigin::PublicInference
            } else {
                FactOrigin::PrivateInference
            };
            push_fact(
                &mut self.contract.effects,
                cap.clone(),
                self.func.span,
                Certainty::Proven,
                origin,
            );
        }
        if self.func.attrs.is_no_alloc {
            push_fact(
                &mut self.contract.effects,
                "@no_alloc".to_owned(),
                self.func.span,
                Certainty::Proven,
                FactOrigin::Declared,
            );
        }
        let loans = super::super::infer_fn_return_loans(self.hir, self.func);
        for (index, param) in self.func.params.iter().enumerate() {
            if index < 64 && (loans.shared_mask & (1u64 << index)) != 0 {
                push_fact(
                    &mut self.contract.escaping_origins,
                    format!("return<-param:{}:shared", param.name),
                    self.func.span,
                    Certainty::Proven,
                    FactOrigin::Body,
                );
            }
            if index < 64 && (loans.mut_mask & (1u64 << index)) != 0 {
                push_fact(
                    &mut self.contract.escaping_origins,
                    format!("return<-param:{}:mut", param.name),
                    self.func.span,
                    Certainty::Proven,
                    FactOrigin::Body,
                );
            }
        }
        for (root, fields) in &self.field_accesses {
            let entries: Vec<(&String, &slime_diagnostics::Span)> = fields.iter().collect();
            for (i, (left, left_span)) in entries.iter().enumerate() {
                for (right, _) in entries.iter().skip(i + 1) {
                    if left == right {
                        continue;
                    }
                    let mut pair = [left.as_str(), right.as_str()];
                    pair.sort_unstable();
                    push_fact(
                        &mut self.contract.disjointness,
                        DisjointFact {
                            left: format!("{root}.{}", pair[0]),
                            right: format!("{root}.{}", pair[1]),
                        },
                        **left_span,
                        Certainty::Proven,
                        FactOrigin::Body,
                    );
                }
            }
        }
        if self.contract.trap_behavior.is_empty() {
            push_fact(
                &mut self.contract.trap_behavior,
                "none".to_owned(),
                self.func.span,
                Certainty::Proven,
                FactOrigin::Body,
            );
        }
        self.contract.transfer_obligations =
            transfer_obligations_for_hir_fn(self.hir, self.func, &[]);
        self.contract.type_transfer = infer_type_transfer(self.hir);
        self.contract.canonicalize();
    }

    fn note_path(
        &mut self,
        expr: &HirExpr,
        mode: AccessMode,
        span: slime_diagnostics::Span,
    ) -> Option<String> {
        let path = self.place_path(expr)?;
        if !path.starts_with("param:") {
            return Some(path);
        }
        let root = path.split('.').next().unwrap_or(&path).to_owned();
        if let Some(rest) = path.strip_prefix(&format!("{root}.")) {
            if !rest.contains('.') && !rest.contains('[') {
                let entry = self
                    .field_accesses
                    .entry(root.clone())
                    .or_default()
                    .entry(rest.to_owned())
                    .or_insert(span);
                if span < *entry {
                    *entry = span;
                }
            }
        }
        match mode {
            AccessMode::Read => push_fact(
                &mut self.contract.reads,
                path.clone(),
                span,
                Certainty::Proven,
                FactOrigin::Body,
            ),
            AccessMode::Write => push_fact(
                &mut self.contract.writes,
                path.clone(),
                span,
                Certainty::Proven,
                FactOrigin::Body,
            ),
            AccessMode::Consume => {
                push_fact(
                    &mut self.contract.reads,
                    path.clone(),
                    span,
                    Certainty::Proven,
                    FactOrigin::Body,
                );
                push_fact(
                    &mut self.contract.consumed,
                    path.clone(),
                    span,
                    Certainty::Proven,
                    FactOrigin::Body,
                );
            }
        }
        Some(path)
    }

    fn place_path(&self, expr: &HirExpr) -> Option<String> {
        match &expr.kind {
            HirExprKind::Path {
                res: Resolution::Local(local),
                ..
            } => {
                if let Some(name) = self.param_names.get(local) {
                    Some(format!("param:{name}"))
                } else {
                    self.local_names
                        .get(local)
                        .map(|name| format!("local:{name}"))
                }
            }
            HirExprKind::Field { base, field, .. } => {
                Some(format!("{}.{field}", self.place_path(base)?))
            }
            HirExprKind::Index { base, .. } => Some(format!("{}[]", self.place_path(base)?)),
            _ => None,
        }
    }

    fn bind_pattern(&mut self, pattern: &HirPattern) {
        match &pattern.kind {
            HirPatternKind::Binding { local, name, .. } => {
                self.local_names.insert(*local, name.clone());
            }
            HirPatternKind::Tuple(parts) | HirPatternKind::Slice(parts) | HirPatternKind::Or(parts) => {
                for part in parts {
                    self.bind_pattern(part);
                }
            }
            HirPatternKind::TupleStruct { fields, .. } => {
                for field in fields {
                    self.bind_pattern(field);
                }
            }
            HirPatternKind::Struct { fields, .. } => {
                for field in fields {
                    if let Some(local) = field.shorthand_local {
                        self.local_names.insert(local, field.name.clone());
                    }
                    if let Some(pattern) = &field.pattern {
                        self.bind_pattern(pattern);
                    }
                }
            }
            HirPatternKind::EnumShorthand { payload, .. } => match payload {
                HirEnumPatPayload::Unit => {}
                HirEnumPatPayload::Tuple(parts) => {
                    for part in parts {
                        self.bind_pattern(part);
                    }
                }
                HirEnumPatPayload::Struct { fields, .. } => {
                    for field in fields {
                        if let Some(local) = field.shorthand_local {
                            self.local_names.insert(local, field.name.clone());
                        }
                        if let Some(pattern) = &field.pattern {
                            self.bind_pattern(pattern);
                        }
                    }
                }
            },
            _ => {}
        }
    }

    pub(super) fn block(&mut self, block: &HirBlock) {
        for statement in &block.stmts {
            match &statement.kind {
                HirStmtKind::Let {
                    pattern,
                    init,
                    else_branch,
                    ..
                } => {
                    self.expr(init, AccessMode::Read);
                    self.bind_pattern(pattern);
                    if let Some(else_branch) = else_branch {
                        self.block(else_branch);
                    }
                }
                HirStmtKind::Assign { target, op, value } => {
                    self.expr(target, AccessMode::Write);
                    if !matches!(op, AssignOp::Assign) {
                        self.expr(target, AccessMode::Read);
                        if matches!(self.check.expr_types.get(&target.id), Some(Ty::Int(_))) {
                            if matches!(
                                op,
                                AssignOp::AddAssign
                                    | AssignOp::SubAssign
                                    | AssignOp::MulAssign
                                    | AssignOp::DivAssign
                                    | AssignOp::RemAssign
                                    | AssignOp::ShlAssign
                                    | AssignOp::ShrAssign
                            ) {
                                push_fact(
                                    &mut self.contract.trap_behavior,
                                    "IntegerOverflow".to_owned(),
                                    statement.span,
                                    Certainty::Proven,
                                    FactOrigin::Body,
                                );
                            }
                            if matches!(op, AssignOp::DivAssign | AssignOp::RemAssign) {
                                push_fact(
                                    &mut self.contract.trap_behavior,
                                    "DivideByZero".to_owned(),
                                    statement.span,
                                    Certainty::Proven,
                                    FactOrigin::Body,
                                );
                            }
                        }
                    }
                    self.expr(value, AccessMode::Read);
                }
                HirStmtKind::Expr { expr, .. }
                | HirStmtKind::Defer { body: expr }
                | HirStmtKind::ErrDefer { body: expr } => self.expr(expr, AccessMode::Read),
                HirStmtKind::WorkgroupVar { local, name, .. } => {
                    self.local_names.insert(*local, name.clone());
                }
                HirStmtKind::Item => {}
            }
        }
        if let Some(tail) = &block.tail {
            self.expr(tail, AccessMode::Read);
        }
    }

    fn call_arg_mode(mode: ArgMode) -> AccessMode {
        match mode {
            ArgMode::Normal => AccessMode::Read,
            ArgMode::Mut => AccessMode::Write,
            ArgMode::Take => AccessMode::Consume,
        }
    }

    fn note_direct_call(&mut self, callee: &HirExpr, span: slime_diagnostics::Span) {
        match &callee.kind {
            HirExprKind::Path {
                res: Resolution::Def(def_id),
                ..
            } => {
                if self.hir.fns.contains_key(def_id) {
                    self.calls.push((*def_id, span));
                } else {
                    self.unknown_call.get_or_insert(span);
                }
            }
            HirExprKind::TypeApply { expr, .. } => self.note_direct_call(expr, span),
            HirExprKind::Path {
                res: Resolution::Builtin(symbol),
                segments,
                ..
            } => {
                use slime_hir::BuiltinSym;
                match symbol {
                    BuiltinSym::FnPrint | BuiltinSym::FnPrintln => {
                        push_fact(
                            &mut self.contract.effects,
                            "io".to_owned(),
                            span,
                            Certainty::Proven,
                            FactOrigin::Body,
                        );
                        self.contract.allocation =
                            Fact::proven(AllocationFact::MayAlloc, contract_span(span), FactOrigin::Body);
                    }
                    BuiltinSym::FnTasks | BuiltinSym::FnRace | BuiltinSym::FnSelect | BuiltinSym::FnSpawn | BuiltinSym::FnParFor => {
                        self.has_transfer_boundary = true;
                        self.contract.possible_suspension = Fact::proven(
                            SuspensionFact::MaySuspend,
                            contract_span(span),
                            FactOrigin::Body,
                        );
                    }
                    _ => {
                        let _ = segments;
                        if segments.last().is_some_and(|name| name == "panic") {
                            push_fact(
                                &mut self.contract.trap_behavior,
                                "Panic".to_owned(),
                                span,
                                Certainty::Proven,
                                FactOrigin::Body,
                            );
                        }
                    }
                }
            }
            HirExprKind::Path { segments, .. }
                if segments.last().is_some_and(|name| name == "panic") =>
            {
                push_fact(
                    &mut self.contract.trap_behavior,
                    "Panic".to_owned(),
                    span,
                    Certainty::Proven,
                    FactOrigin::Body,
                );
            }
            HirExprKind::Path { .. } => {
                self.unknown_call.get_or_insert(span);
            }
            _ => {
                self.unknown_call.get_or_insert(span);
            }
        }
    }

    fn method_effect(
        &mut self,
        base: &HirExpr,
        method: &str,
        span: slime_diagnostics::Span,
        capability_call: bool,
    ) {
        const ALLOC_METHODS: &[&str] = &[
            "push", "push_str", "insert", "reserve", "clone", "to_string", "collect",
            "extend", "sort", "sort_by", "sort_by_key", "format", "into_bytes", "concat",
            "bounded", "rendezvous",
        ];
        const SUSPEND_METHODS: &[&str] = &[
            "recv", "send", "recv_wait", "send_wait", "wait", "wait_event", "join",
            "sleep", "acquire", "lock",
        ];
        const PURE_METHODS: &[&str] = &[
            "len", "is_empty", "get", "get_mut", "first", "last", "as_slice",
            "as_mut_slice", "contains", "keys", "values", "iter", "next", "cap",
            "capacity", "has", "is_some", "is_none", "is_ok", "is_err",
        ];
        let receiver_ty = self.check.expr_types.get(&base.id);
        let is_lock_with = method == "with"
            && (matches!(receiver_ty, Some(Ty::Lock(_)))
                || matches!(
                    &base.kind,
                    HirExprKind::Path {
                        res: Resolution::Builtin(BuiltinSym::Lock),
                        ..
                    }
                ));
        let is_string_join = method == "join"
            && matches!(
                receiver_ty,
                Some(Ty::Str | Ty::String | Ty::Slice(_) | Ty::VecList(_))
            );
        if capability_call && self.contract.allocation.value == AllocationFact::NoAlloc {
            self.contract.allocation = Fact::unknown(
                AllocationFact::Unknown,
                contract_span(span),
                FactOrigin::Unknown,
            );
        }
        if (ALLOC_METHODS.contains(&method) || is_string_join)
            && !matches!(self.contract.allocation.value, AllocationFact::MayAlloc)
        {
            self.contract.allocation =
                Fact::proven(AllocationFact::MayAlloc, contract_span(span), FactOrigin::Body);
        }
        if (SUSPEND_METHODS.contains(&method) && !is_string_join) || is_lock_with {
            self.has_transfer_boundary = true;
            if !matches!(self.contract.possible_suspension.value, SuspensionFact::MaySuspend) {
                self.contract.possible_suspension = Fact::proven(
                    SuspensionFact::MaySuspend,
                    contract_span(span),
                    FactOrigin::Body,
                );
            }
        }
        if matches!(method, "unwrap" | "expect") {
            push_fact(
                &mut self.contract.trap_behavior,
                "Panic".to_owned(),
                span,
                Certainty::Proven,
                FactOrigin::Body,
            );
            return;
        }
        if ALLOC_METHODS.contains(&method)
            || SUSPEND_METHODS.contains(&method)
            || is_lock_with
            || PURE_METHODS.contains(&method)
            || capability_call
        {
            return;
        }
        if let Some(Ty::Named(did, _)) = receiver_ty {
            if let Some(method_did) = self
                .hir
                .inherent_methods
                .get(&(*did, method.to_owned()))
                .copied()
                .or_else(|| {
                    self.hir
                        .trait_impl_methods
                        .get(&(*did, method.to_owned()))
                        .map(|(_, f)| *f)
                })
            {
                if self.hir.fns.contains_key(&method_did) {
                    self.calls.push((method_did, span));
                    return;
                }
            }
        }
        self.unknown_call.get_or_insert(span);
    }

    fn expr(&mut self, expr: &HirExpr, mode: AccessMode) {
        match &expr.kind {
            HirExprKind::Literal(_) => {
                if self.check.is_coerced_string_literal(expr.id) {
                    if !matches!(self.contract.allocation.value, AllocationFact::MayAlloc) {
                        self.contract.allocation = Fact::proven(
                            AllocationFact::MayAlloc,
                            contract_span(expr.span),
                            FactOrigin::Body,
                        );
                    }
                    push_fact(
                        &mut self.contract.trap_behavior,
                        "IntegerOverflow".to_owned(),
                        expr.span,
                        Certainty::Proven,
                        FactOrigin::Body,
                    );
                }
            }
            HirExprKind::Error => {}
            HirExprKind::Path { .. } => {
                if self.note_path(expr, mode, expr.span).is_none() {
                    if let HirExprKind::Path {
                        res: Resolution::Builtin(BuiltinSym::FnPrint | BuiltinSym::FnPrintln),
                        ..
                    } = &expr.kind
                    {
                        self.note_direct_call(expr, expr.span);
                    }
                }
            }
            HirExprKind::EnumShorthand { args, .. } => {
                if let Some(args) = args {
                    for arg in args {
                        self.expr(&arg.value, Self::call_arg_mode(arg.mode));
                    }
                }
            }
            HirExprKind::Tuple(items) | HirExprKind::Array(items) => {
                for item in items {
                    self.expr(item, AccessMode::Read);
                }
            }
            HirExprKind::ArrayRepeat { value, count, .. } => {
                self.expr(value, AccessMode::Read);
                self.expr(count, AccessMode::Read);
            }
            HirExprKind::MapLit(entries) => {
                for (key, value) in entries {
                    self.expr(key, AccessMode::Read);
                    self.expr(value, AccessMode::Read);
                }
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, value, _) in fields {
                    self.expr(value, AccessMode::Read);
                }
                if let Some(rest) = rest {
                    self.expr(rest, AccessMode::Read);
                }
            }
            HirExprKind::Unary { op, expr: inner } => {
                self.expr(inner, AccessMode::Read);
                if matches!(op, UnaryOp::Neg)
                    && matches!(self.check.expr_types.get(&expr.id), Some(Ty::Int(_)))
                {
                    push_fact(
                        &mut self.contract.trap_behavior,
                        "IntegerOverflow".to_owned(),
                        expr.span,
                        Certainty::Proven,
                        FactOrigin::Body,
                    );
                }
            }
            HirExprKind::Try(inner) => self.expr(inner, AccessMode::Read),
            HirExprKind::Binary { op, lhs, rhs } => {
                self.expr(lhs, AccessMode::Read);
                self.expr(rhs, AccessMode::Read);
                let integer = matches!(self.check.expr_types.get(&expr.id), Some(Ty::Int(_)));
                if integer {
                    if matches!(
                        op,
                        BinaryOp::Add
                            | BinaryOp::Sub
                            | BinaryOp::Mul
                            | BinaryOp::Div
                            | BinaryOp::Rem
                            | BinaryOp::Shl
                            | BinaryOp::Shr
                    ) {
                        push_fact(
                            &mut self.contract.trap_behavior,
                            "IntegerOverflow".to_owned(),
                            expr.span,
                            Certainty::Proven,
                            FactOrigin::Body,
                        );
                    }
                    if matches!(op, BinaryOp::Div | BinaryOp::Rem) {
                        push_fact(
                            &mut self.contract.trap_behavior,
                            "DivideByZero".to_owned(),
                            expr.span,
                            Certainty::Proven,
                            FactOrigin::Body,
                        );
                    }
                }
            }
            HirExprKind::Range { start, end, .. } => {
                if let Some(start) = start {
                    self.expr(start, AccessMode::Read);
                }
                if let Some(end) = end {
                    self.expr(end, AccessMode::Read);
                }
            }
            HirExprKind::Field { base, .. } => {
                let recorded = self.note_path(expr, mode, expr.span).is_some();
                if !recorded
                    || !matches!(
                        base.kind,
                        HirExprKind::Path { .. } | HirExprKind::Field { .. }
                    )
                {
                    self.expr(base, AccessMode::Read);
                }
            }
            HirExprKind::FieldProject { base, .. } => self.expr(base, AccessMode::Read),
            HirExprKind::MethodCall {
                base,
                method,
                method_span,
                args,
                ..
            } => {
                let capability_call = matches!(
                    &base.kind,
                    HirExprKind::Path {
                        res: Resolution::Builtin(symbol),
                        ..
                    } if symbol.capability_name().is_some()
                );
                if matches!(
                    &base.kind,
                    HirExprKind::Path {
                        res: Resolution::Builtin(BuiltinSym::Lock | BuiltinSym::Chan),
                        ..
                    }
                ) {
                    self.has_transfer_boundary = true;
                }
                let mutates = matches!(
                    method.as_str(),
                    "push" | "push_str" | "insert" | "reserve" | "pop" | "remove"
                        | "clear" | "set" | "sort" | "sort_by" | "sort_by_key" | "swap" | "extend" | "retain"
                );
                let receiver_int = matches!(
                    self.check.expr_types.get(&base.id),
                    Some(Ty::Int(_))
                );
                self.expr(
                    base,
                    if mutates {
                        AccessMode::Write
                    } else {
                        AccessMode::Read
                    },
                );
                if receiver_int {
                    match method.as_str() {
                        "checked_add" | "checked_sub" | "checked_mul" | "checked_neg" => {
                            push_fact(
                                &mut self.contract.trap_behavior,
                                "IntegerOverflow".to_owned(),
                                *method_span,
                                Certainty::Proven,
                                FactOrigin::Body,
                            );
                        }
                        "checked_div" | "checked_rem" => {
                            push_fact(
                                &mut self.contract.trap_behavior,
                                "IntegerOverflow".to_owned(),
                                *method_span,
                                Certainty::Proven,
                                FactOrigin::Body,
                            );
                            push_fact(
                                &mut self.contract.trap_behavior,
                                "DivideByZero".to_owned(),
                                *method_span,
                                Certainty::Proven,
                                FactOrigin::Body,
                            );
                        }
                        _ => {}
                    }
                }
                self.method_effect(base, method, *method_span, capability_call);
                for arg in args {
                    self.expr(&arg.value, Self::call_arg_mode(arg.mode));
                }
            }
            HirExprKind::TypeApply { expr, .. } => self.expr(expr, mode),
            HirExprKind::Call { callee, args, .. } => {
                self.note_direct_call(callee, expr.span);
                for arg in args {
                    self.expr(&arg.value, Self::call_arg_mode(arg.mode));
                }
            }
            HirExprKind::Index { base, index } => {
                if self.note_path(expr, mode, expr.span).is_none() {
                    self.expr(base, AccessMode::Read);
                }
                self.expr(index, AccessMode::Read);
                push_fact(
                    &mut self.contract.trap_behavior,
                    "OutOfBounds".to_owned(),
                    expr.span,
                    Certainty::Proven,
                    FactOrigin::Body,
                );
            }
            HirExprKind::Block(block) => self.block(block),
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.expr(cond, AccessMode::Read);
                self.block(then_branch);
                if let Some(else_branch) = else_branch {
                    self.expr(else_branch, AccessMode::Read);
                }
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee, AccessMode::Read);
                for arm in arms {
                    if let Some(guard) = &arm.guard {
                        self.expr(guard, AccessMode::Read);
                    }
                    self.bind_pattern(&arm.pattern);
                    self.expr(&arm.body, AccessMode::Read);
                }
            }
            HirExprKind::For {
                binders,
                iter,
                body,
                ..
            } => {
                self.expr(iter, AccessMode::Read);
                for (_, pattern) in binders {
                    self.bind_pattern(pattern);
                }
                self.block(body);
            }
            HirExprKind::While { cond, body, .. } => {
                self.expr(cond, AccessMode::Read);
                self.block(body);
            }
            HirExprKind::Loop { body, .. } => self.block(body),
            HirExprKind::Break { value, .. } => {
                if let Some(value) = value {
                    self.expr(value, AccessMode::Read);
                }
            }
            HirExprKind::Continue { .. } => {}
            HirExprKind::Yield(value) => self.expr(value, AccessMode::Read),
            HirExprKind::Return(value) => {
                if let Some(value) = value {
                    let non_copy = self
                        .check
                        .expr_types
                        .get(&value.id)
                        .is_some_and(|ty| !ty.is_copy(self.hir));
                    self.expr(
                        value,
                        if non_copy {
                            AccessMode::Consume
                        } else {
                            AccessMode::Read
                        },
                    );
                }
            }
            HirExprKind::Assert { cond, message } => {
                self.expr(cond, AccessMode::Read);
                if let Some(message) = message {
                    self.expr(message, AccessMode::Read);
                }
                push_fact(
                    &mut self.contract.trap_behavior,
                    "AssertFailed".to_owned(),
                    expr.span,
                    Certainty::Proven,
                    FactOrigin::Body,
                );
            }
            HirExprKind::Closure { body, .. } => self.expr(body, AccessMode::Read),
            HirExprKind::Provide { providers, body } => {
                for provider in providers {
                    self.expr(provider, AccessMode::Read);
                }
                self.block(body);
            }
            HirExprKind::FormatString { parts } => {
                let mut has_expr = false;
                for part in parts {
                    if let slime_hir::HirFormatPart::Expr { expr, .. } = part {
                        has_expr = true;
                        self.expr(expr, AccessMode::Read);
                    }
                }
                if has_expr {
                    if !matches!(self.contract.allocation.value, AllocationFact::MayAlloc) {
                        self.contract.allocation = Fact::proven(
                            AllocationFact::MayAlloc,
                            contract_span(expr.span),
                            FactOrigin::Body,
                        );
                    }
                    push_fact(
                        &mut self.contract.trap_behavior,
                        "IntegerOverflow".to_owned(),
                        expr.span,
                        Certainty::Proven,
                        FactOrigin::Body,
                    );
                }
            }
            HirExprKind::ComptimeFor { body, .. } => self.block(body),
            HirExprKind::When { then_branch, else_branch, .. } => {
                self.block(then_branch);
                if let Some(other) = else_branch {
                    self.expr(other, AccessMode::Read);
                }
            }
        }
    }
}
