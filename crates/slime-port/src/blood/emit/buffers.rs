//! Blood Vec.slice copies, whereas buf.slice_u8 and Vec.slice_mut are views.
//! Keep those operations distinct even though both containers lower to Vec.
use super::intrinsics::path;
use super::{safe_ident, BloodCtx, Expr, Pattern, Stmt, TypeExpr};

type Arg = (bool, bool, Expr);

#[derive(Clone)]
pub(super) enum View {
    Alias(String),
    Range(String),
    Choice {
        flag: String,
        yes: String,
        no: String,
    },
}

impl View {
    pub(super) fn value(&self) -> String {
        match self {
            Self::Alias(name) => name.clone(),
            Self::Choice { flag, yes, no } => format!(
                "(if {flag} {{ {} }} else {{ {} }})",
                Self::Range(yes.clone()).value(),
                Self::Range(no.clone()).value()
            ),
            Self::Range(name) => format!("{name}[{name}_lo..{name}_hi]"),
        }
    }
}

// Values may read a receiver that Blood reserves for mutation at call
// entry. Nested calls must finish in source order before Slime borrows it.
pub(super) fn reads_owner(expr: &Expr, owner: &str) -> bool {
    match expr {
        Expr::Ident(name, _) => name == owner,
        Expr::Field(base, ..) | Expr::Paren(base, _) | Expr::Unary(_, base, _) => {
            reads_owner(base, owner)
        }
        Expr::Binary(_, a, b, _) | Expr::Index(a, b, _) => {
            reads_owner(a, owner) || reads_owner(b, owner)
        }
        Expr::StructLit { fields, .. } => fields.iter().any(|(_, v)| reads_owner(v, owner)),
        Expr::Call { callee, args, .. } => {
            reads_owner(callee, owner) || args.iter().any(|(m, _, e)| !*m && reads_owner(e, owner))
        }
        _ => false,
    }
}

impl BloodCtx<'_> {
    pub(super) fn buffer_size_call(
        &mut self,
        receiver: &Expr,
        method: &str,
        count: &Expr,
    ) -> String {
        let target = self.render_expr(receiver, None);
        let size = self.render_as_usize(count);
        // A plain receiver path has no observable evaluation effects.
        // Stage computed sizes unconditionally, including reads hidden in
        // branch bodies or an alias. Leave effectful receivers in place.
        if path(receiver).is_some() && !matches!(count, Expr::Int(..) | Expr::Ident(..)) {
            let mut local = "_blood_size".to_owned();
            while self.lookup_type(&local).is_some() {
                local.push('_');
            }
            format!("{{ let {local} = {size}\n{target}.{method}({local}) }}")
        } else {
            format!("{target}.{method}({size})")
        }
    }

    // A fixed array of views needs independent backing storage for each
    // literal, including empty literals and rows of different lengths.
    pub(super) fn bind_slice_row(
        &mut self,
        id: &str,
        annotation: &TypeExpr,
        elem: &TypeExpr,
        values: &[Expr],
    ) -> bool {
        let TypeExpr::Slice(item) = elem else {
            return false;
        };
        let item_ty = self.fmt_type(item);
        let ty = self.fmt_type(annotation);
        let mut rows = Vec::new();
        for (i, v) in values.iter().enumerate() {
            let mut temp = format!("_blood_row_{id}_{i}");
            while self.lookup_type(&temp).is_some() {
                temp.push('_')
            }
            let value = match v {
                Expr::Array(elements, _) => {
                    let storage = format!("[{item_ty}; {}]", elements.len());
                    let init = self.render_expr(v, Some(&storage));
                    self.em.writeln(&format!("let {temp}: {storage} = {init}"));
                    format!("{temp}.as_slice()")
                }
                _ if self
                    .infer_expr_type(v)
                    .as_deref()
                    .is_some_and(|t| t.starts_with("Vec<") || t.contains(';')) =>
                {
                    let owner = self.render_expr(v, None);
                    if path(v).is_some() {
                        format!("{owner}.as_slice()")
                    } else {
                        self.em.writeln(&format!("let {temp} = {owner}"));
                        format!("{temp}.as_slice()")
                    }
                }
                _ => self.render_expr(v, Some(&self.fmt_type(elem))),
            };
            let view = format!("{temp}_view");
            self.em.writeln(&format!("let {view} = {value}"));
            rows.push(view)
        }
        let kw = if self.mut_locals.contains(id) {
            "mut "
        } else {
            ""
        };
        self.em
            .writeln(&format!("let {kw}{id}: {ty} = [{}]", rows.join(", ")));
        self.bind_local(id, ty);
        true
    }

    /// Keep every interpolated string alive for as long as the row of views.
    /// Existing named text is borrowed in place, never moved into a new array.
    pub(super) fn text_row(&mut self, id: &str, values: &[Expr]) -> Option<(Vec<String>, String)> {
        if !values.iter().any(|e| {
            self.infer_expr_type(e).as_deref() == Some("String")
                || self.infer_expr_type(e).as_deref() == Some("_BloodText")
        }) || values.iter().any(|e| {
            !matches!(
                self.infer_expr_type(e).as_deref(),
                Some("String" | "_BloodText" | "str")
            )
        }) {
            return None;
        }
        let mut bindings = Vec::new();
        let mut refs = Vec::new();
        for (i, item) in values.iter().enumerate() {
            let storage = format!("_blood_row_{id}_{i}");
            if matches!(item, Expr::Ident(..) | Expr::Field(..) | Expr::Str(..)) {
                refs.push(self.render_expr(item, Some("str")));
            } else {
                bindings.push(format!("let {storage} = {}", self.render_expr(item, None)));
                refs.push(
                    if matches!(
                        self.infer_expr_type(item).as_deref(),
                        Some("String" | "_BloodText")
                    ) {
                        format!("{storage}.as_str()")
                    } else {
                        storage
                    },
                );
            }
        }
        Some((bindings, format!("[{}]", refs.join(", "))))
    }

    fn view_row(&mut self, idx: usize, expr: &Expr) -> Option<(Vec<String>, String)> {
        let mut storage = Vec::new();
        let mut source = self.render_expr(expr, None);
        if !matches!(expr, Expr::Ident(..)) {
            let owner = format!("_blood_owner_{idx}");
            let init = if path(expr).is_some() {
                format!("{source}.as_slice()")
            } else {
                source
            };
            storage.push(format!("let {owner} = {init}"));
            source = owner;
        }
        let view = format!("_blood_views_{idx}");
        storage.push(format!("let mut {view}: Vec<str> = Vec.with_capacity({source}.len())\nfor i in 0usize..{source}.len() {{ {view}.push({source}[i].as_str()) }}"));
        Some((storage, view))
    }

    /// A slice or row whose backing must live through the call needs a
    /// statement before it. Evaluate earlier values before that statement.
    pub(super) fn call_inputs(
        &mut self,
        callee: &Expr,
        args: &[Arg],
        ptypes: &[String],
        pmuts: &[bool],
    ) -> (Vec<String>, Vec<String>) {
        let mut reserved = Vec::new();
        if let Expr::Field(receiver, method, _) = callee {
            if let Expr::Ident(name, _) = receiver.as_ref() {
                if self.mutable_methods.contains(method)
                    || method == "push"
                        && self
                            .infer_expr_type(receiver)
                            .is_some_and(|ty| ty.starts_with("Vec<"))
                {
                    reserved.push(name.as_str());
                }
            }
        }
        let mut before = 0;
        let mut preambles = Vec::new();
        let mut out_args = Vec::with_capacity(args.len());
        for (idx, (is_mut, is_take, arg_expr)) in args.iter().enumerate() {
            let expected = ptypes.get(idx).map(String::as_str);
            let mut setup = vec![];
            let wants_mut = *is_mut || pmuts.get(idx).copied().unwrap_or(false);
            if wants_mut {
                if let Expr::Ident(name, _) = arg_expr {
                    reserved.push(name.as_str());
                    // An unsuffixed local such as a zero-initialized output
                    // acquires its exact signed width from a mutable slot.
                    if let Some(ty) = expected.filter(|ty| super::is_int_type_name(ty)) {
                        self.bind_local(&safe_ident(name), ty.to_owned());
                    }
                }
            } else if matches!(
                arg_expr,
                Expr::Call { .. }
                    | Expr::Binary(..)
                    | Expr::Unary(..)
                    | Expr::Paren(..)
                    | Expr::Field(..)
                    | Expr::Index(..)
                    | Expr::StructLit { .. }
            ) && reserved.iter().any(|name| reads_owner(arg_expr, name))
            {
                before = idx + 1;
            }
            let loan = wants_mut
                .then(|| self.mutable_range(&idx.to_string(), arg_expr))
                .flatten();
            let row = if expected == Some("[str]")
                && matches!(
                    self.infer_expr_type(arg_expr).as_deref(),
                    Some("Vec<String>" | "Vec<_BloodText>")
                )
            {
                self.view_row(idx, arg_expr)
            } else if let (Some("[str]"), Expr::Call { callee, args, .. }) = (expected, arg_expr) {
                match callee.as_ref() {
                    Expr::Field(owner, method, _)
                        if method == "view_of"
                            && args.is_empty()
                            && matches!(
                                self.infer_expr_type(owner).as_deref(),
                                Some("Vec<String>" | "Vec<_BloodText>")
                            ) =>
                    {
                        self.view_row(idx, owner)
                    }
                    _ => None,
                }
            } else if let (Some("[str]"), Expr::Array(values, _)) = (expected, arg_expr) {
                self.text_row(&idx.to_string(), values)
            } else {
                None
            };
            let mut arg_s = if let Some((storage, refs)) = row {
                setup.extend(storage);
                refs
            } else if let Some((binding, range, _)) = loan {
                setup.push(binding);
                range.value()
            } else if wants_mut {
                self.mutable_argument(arg_expr, expected)
            } else {
                self.render_expr(arg_expr, expected)
            };
            let map_key = idx == 0
                && matches!(callee,Expr::Field(owner,method,_) if method=="insert" && self.infer_expr_type(owner).is_some_and(|t|t.starts_with("_BloodRecordMap_")));
            if self.in_attempt
                && *is_take
                && matches!(arg_expr, Expr::Ident(..))
                && self.infer_expr_type(arg_expr).as_deref() == Some("Vec<u8>")
            {
                self.declare(
                    "_blood_replace_u8",
                    "fn _blood_replace_u8(mut target: Vec<u8>, take value: Vec<u8>) -> Vec<u8> {
    let mut previous = value
    swap(mut target, mut previous)
    previous
}",
                );
                arg_s = format!(
                    "take _blood_replace_u8(mut {arg_s}, take Vec.<u8>.with_capacity(0usize))"
                );
            } else if *is_take || map_key {
                arg_s = format!("take {arg_s}");
            } else if wants_mut && !arg_s.starts_with("mut ") {
                arg_s = format!("mut {arg_s}");
            }
            out_args.push(arg_s);
            preambles.push(setup);
        }

        let mut loans = Vec::new();
        let last = preambles
            .iter()
            .rposition(|p| !p.is_empty())
            .unwrap_or(0)
            .max(before);
        for (i, setup) in preambles.into_iter().enumerate() {
            loans.extend(setup);
            let value = &mut out_args[i];
            if i >= last || value.starts_with("mut ") || value.starts_with("take ") {
                continue;
            }
            let expr = &args[i].2;
            let ty = ptypes.get(i).map(String::as_str).unwrap_or_default();
            let scalar =
                super::is_int_type_name(ty) || super::is_float_type_name(ty) || ty == "bool";
            if scalar
                || matches!(
                    expr,
                    Expr::Call { .. }
                        | Expr::Index(..)
                        | Expr::StructLit { .. }
                        | Expr::Unary(..)
                        | Expr::Paren(..)
                        | Expr::Format(..)
                        | Expr::Binary(..)
                        | Expr::If { .. }
                        | Expr::Match { .. }
                        | Expr::Block(..)
                )
            {
                let mut id = format!("_blood_input_{i}");
                while self.lookup_type(&id).is_some() {
                    id.push('_');
                }
                let hint = if scalar {
                    format!(": {ty}")
                } else {
                    String::new()
                };
                loans.push(format!("let {id}{hint} = {value}"));
                *value = id;
            }
        }
        (loans, out_args)
    }

    // Project a mutable vector range from the writable place itself. The
    // ordinary expression path uses as_slice(), which creates a shared loan.
    pub(super) fn mutable_argument(&mut self, arg: &Expr, expected: Option<&str>) -> String {
        if let Expr::Index(owner, index, _) = arg {
            if let Expr::Binary(op @ (".." | "..="), lo, hi, _) = index.as_ref() {
                let base = self.render_expr(owner, None);
                let lo = self.render_as_usize(lo);
                let hi = self.render_as_usize(hi);
                return format!("{base}[{lo}{op}{hi}]");
            }
        }
        self.render_expr(arg, expected)
    }

    /// A conditional slice expression is a shared view in Slime. Capture its
    /// branch once, and project each write directly through the selected loan.
    pub(super) fn bind_range_choice(&mut self, id: &str, init: &Expr, line: usize) -> bool {
        let Expr::If {
            cond,
            then_body,
            else_body: Some(other),
            ..
        } = init
        else {
            return false;
        };
        let Expr::Block(else_body, _) = other.as_ref() else {
            return false;
        };
        let origin = |branch: &[Stmt]| {
            let [Stmt::Expr(Expr::Ident(name, _))] = branch else {
                return None;
            };
            let View::Range(prefix) = self.view_aliases.get(&safe_ident(name))? else {
                return None;
            };
            Some((prefix.clone(), self.lookup_type(&safe_ident(name))?))
        };
        let (Some((yes, ty)), Some((no, ty2))) = (origin(then_body), origin(else_body)) else {
            return false;
        };
        if ty != ty2 {
            return false;
        }
        let flag = format!("_blood_branch_{id}_{line}");
        let condition = self.render_expr(cond, Some("bool"));
        self.em.writeln(&format!("let {flag} = {condition}"));
        self.bind_local(id, ty);
        self.view_aliases
            .insert(id.into(), View::Choice { flag, yes, no });
        true
    }

    pub(super) fn emit_chosen_write(&mut self, stmt: &Stmt, target: &Expr) -> bool {
        let Expr::Index(base, ..) = target else {
            return false;
        };
        let Expr::Ident(name, _) = base.as_ref() else {
            return false;
        };
        let id = safe_ident(name);
        let Some(View::Choice { flag, yes, no }) = self.view_aliases.get(&id).cloned() else {
            return false;
        };
        self.em.writeln(&format!("if {flag} {{"));
        for (i, row) in [&yes, &no].iter().enumerate() {
            if i == 1 {
                self.em.writeln("} else {");
            }
            self.em.indent += 1;
            self.view_aliases
                .insert(id.clone(), View::Range((*row).clone()));
            self.emit_stmt(stmt, false);
            self.em.indent -= 1;
        }
        self.em.writeln("}");
        self.view_aliases.insert(id, View::Choice { flag, yes, no });
        true
    }

    /// Bind a non-copy indexed record as a short slice. Capture the index
    /// once and retain the original storage loan until the binding expires.
    pub(super) fn bind_index_loan(&mut self, id: &str, init: &Expr, line: usize) -> bool {
        let Expr::Index(owner, index, _) = init else {
            return false;
        };
        let shared_projection = matches!(owner.as_ref(),
            Expr::Call { callee, args, .. }
                if args.is_empty() && matches!(callee.as_ref(), Expr::Field(_, method, _) if method == "view_of")
        );
        if self.mut_locals.contains(id)
            || !(shared_projection || matches!(owner.as_ref(), Expr::Ident(..)))
        {
            return false;
        }
        let Some(ty) = self.infer_expr_type(init) else {
            return false;
        };
        if self.copy_records.contains(&ty) {
            return false;
        }
        let holds_record = self.struct_fields.iter().any(|((record, _), field)| {
            record == &ty
                && (matches!(field.as_str(), "String" | "_BloodText")
                    || field.starts_with("Vec<")
                    || self.equality.contains(field))
        });
        if !self.equality.contains(&ty) && !holds_record {
            return false;
        }
        let base = self.render_expr(owner, None);
        let slot = format!("_blood_slot_{id}_{line}");
        // Borrow before the index expression runs, preserving both the
        // source order and the original loan of the vector's storage.
        let base = if shared_projection {
            let slice = format!("{slot}_source");
            self.em.writeln(&format!("let {slice} = {base}"));
            slice
        } else {
            base
        };
        let at = self.render_as_usize(index);
        self.em.writeln(&format!("let {slot}_index = {at}"));
        self.em.writeln(&format!(
            "let {slot} = {base}[{slot}_index..{slot}_index + 1usize]"
        ));
        self.bind_local(id, ty);
        self.view_aliases
            .insert(id.into(), View::Alias(format!("{slot}[0usize]")));
        true
    }

    pub(super) fn loan_element(&mut self, base: &Expr, index: &Expr) -> Option<String> {
        let Expr::Ident(id, _) = base else {
            return None;
        };
        let View::Range(name) = self.view_aliases.get(&safe_ident(id))?.clone() else {
            return None;
        };
        self.declare(
            "loan_index",
            "fn _blood_loan_index(lo: usize, hi: usize, at: usize) -> usize {
    assert at < hi - lo
    lo + at
}",
        );
        Some(format!(
            "{name}[_blood_loan_index({name}_lo, {name}_hi, {})]",
            self.render_as_usize(index)
        ))
    }

    // If both arms select a slice of the same owner, compute only the
    // chosen arm's bounds and setup. Open the mutable view afterwards.
    fn selected_range(
        &mut self,
        name: &str,
        cond: &Expr,
        yes: &[Stmt],
        no: &[Stmt],
    ) -> Option<(String, View, String)> {
        fn bounds(branch: &[Stmt]) -> Option<(&Expr, Vec<Stmt>)> {
            let (
                Stmt::Expr(Expr::Call {
                    callee, args, line, ..
                }),
                prefix,
            ) = branch.split_last()?
            else {
                return None;
            };
            let Expr::Field(owner, method, _) = callee.as_ref() else {
                return None;
            };
            let [lo, hi] = args.as_slice() else {
                return None;
            };
            if !matches!(method.as_str(), "slice_mut" | "slice_u8_mut")
                || prefix.iter().any(|s| matches!(s, Stmt::Let { .. }))
            {
                return None;
            }
            let typed = |value: &Expr| Expr::Call {
                callee: Box::new(Expr::Field(
                    Box::new(value.clone()),
                    "to_usize".into(),
                    *line,
                )),
                args: Vec::new(),
                type_args: Vec::new(),
                line: *line,
            };
            let mut stmts = prefix.to_vec();
            stmts.push(Stmt::Expr(Expr::Tuple(
                vec![typed(&lo.2), typed(&hi.2)],
                *line,
            )));
            Some((owner, stmts))
        }
        let (owner, left) = bounds(yes)?;
        let (other, right) = bounds(no)?;
        if path(owner)? != path(other)? {
            return None;
        }
        let ty = self.infer_expr_type(owner)?;
        let item = ty.strip_prefix("Vec<")?.strip_suffix('>')?;
        let source = self.render_expr(owner, None);
        let test = self.render_expr(cond, Some("bool"));
        let a = self.render_block_with_type(&left, Some("(usize, usize)"));
        let b = self.render_block_with_type(&right, Some("(usize, usize)"));
        let prefix = format!("_blood_loan_{name}");
        let setup=format!("let ({prefix}_lo, {prefix}_hi) = if {test} {{ {a} }} else {{ {b} }}\nlet mut {prefix} = {source}.as_mut_slice()\nassert {prefix}_lo <= {prefix}_hi && {prefix}_hi <= {prefix}.len()");
        Some((setup, View::Range(prefix), format!("[{item}]")))
    }

    // A named range is shared in Slime. Capture a writable whole view and
    // evaluate the endpoints once, then reborrow the range at the call.
    pub(super) fn mutable_range(
        &mut self,
        name: &str,
        init: &Expr,
    ) -> Option<(String, View, String)> {
        if let Expr::If {
            cond,
            then_body,
            else_body: Some(other),
            ..
        } = init
        {
            if let Expr::Block(no, _) = other.as_ref() {
                return self.selected_range(name, cond, then_body, no);
            }
        }
        let Expr::Call {
            callee,
            args,
            type_args,
            ..
        } = init
        else {
            return None;
        };
        let Expr::Field(base, method, _) = callee.as_ref() else {
            return None;
        };
        if !matches!(method.as_str(), "slice_mut" | "slice_u8_mut") {
            return None;
        }
        let ty = self.buffer_type(callee, type_args, args, None)?;
        let (source, lo, hi) = match args.as_slice() {
            [lo, hi] => (self.render_expr(base, None), lo, hi),
            [owner, lo, hi] if matches!(path(base).as_deref(), Some("std.buf" | "Vec" | "std.Vec")) => {
                (self.render_expr(&owner.2, None), lo, hi)
            }
            _ => return None,
        };
        let l = self.render_as_usize(&lo.2);
        let h = self.render_as_usize(&hi.2);
        let prefix = format!("_blood_loan_{name}");
        let setup=format!("let {prefix}_lo = {l}\nlet {prefix}_hi = {h}\nlet mut {prefix} = {source}.as_mut_slice()\nassert {prefix}_lo <= {prefix}_hi && {prefix}_hi <= {prefix}.len()");
        Some((setup, View::Range(prefix), ty))
    }

    pub(super) fn buffer_type(
        &self,
        callee: &Expr,
        types: &[TypeExpr],
        args: &[Arg],
        expected: Option<&str>,
    ) -> Option<String> {
        let Expr::Field(receiver, method, _) = callee else {
            return None;
        };
        if matches!(
            path(receiver).as_deref(),
            Some("std.buf" | "Vec" | "std.Vec")
        ) {
            return match method.as_str() {
                "slice_mut" if args.len() == 3 => {
                    Some(format!("[{}]", self.fmt_type(types.first()?)))
                }
                "zeroed_u8" | "with_capacity_u8" => Some("Vec<u8>".into()),
                "new" | "from_fn" | "filled" | "with_capacity" => {
                    let elem = types
                        .first()
                        .map(|t| self.type_argument(t))
                        .or_else(|| matches!(args.get(1),Some((_,_,Expr::Tuple(values,_))) if values.is_empty())
                            .then(|| "_BloodUnit".to_string()))
                        .or_else(|| {
                            expected?
                                .strip_prefix("Vec<")?
                                .strip_suffix('>')
                                .map(str::to_owned)
                        })
                        .or_else(|| self.infer_expr_type(&args.get(1)?.2))?;
                    Some(if elem == "str" {
                        "Vec<String>".into()
                    } else {
                        format!("Vec<{elem}>")
                    })
                }
                _ => None,
            };
        }
        if matches!(
            method.as_str(),
            "find_index" | "any" | "view_of" | "view_of_mut" | "eq"
        ) {
            let ty = self.infer_expr_type(receiver)?;
            if ty.starts_with('[') || ty.starts_with("Vec<") {
                return match method.as_str() {
                    "find_index" => Some("Option<u64>".into()),
                    "any" | "eq" => Some("bool".into()),
                    _ => ty
                        .strip_prefix("Vec<")?
                        .strip_suffix('>')
                        .map(|e| format!("[{e}]")),
                };
            }
        }
        if !matches!(
            method.as_str(),
            "slice"
                | "slice_mut"
                | "view_range"
                | "slice_u8"
                | "slice_u8_mut"
                | "cap"
                | "get_view"
                | "get_cloned"
        ) {
            return None;
        }
        let ty = self.infer_expr_type(receiver)?;
        let elem = ty.strip_prefix("Vec<")?.strip_suffix('>')?;
        match method.as_str() {
            "slice" => Some(ty),
            "get_view" => Some(format!("Option<view {elem}>")),
            "get_cloned" => Some(format!("Option<{elem}>")),
            "cap" => Some("u64".into()),
            _ => Some(format!("[{elem}]")),
        }
    }

    fn declare_slice_copy(&mut self) {
        self.declare(
            "slice_copy",
            "fn _blood_slice_copy<T: Copy>(v: [T]) -> Vec<T> {
    let mut out: Vec<T> = Vec.with_capacity(v.len())
    for i in 0usize..v.len() { out.push(v[i]) }
    out
}",
        );
    }

    pub(super) fn buffer_call(
        &mut self,
        callee: &Expr,
        types: &[TypeExpr],
        args: &[Arg],
        expected: Option<&str>,
    ) -> Option<String> {
        let Expr::Field(receiver, method, _) = callee else {
            return None;
        };
        let class = path(receiver);
        if let (Some("std.slice"), "to_vec", [source]) = (class.as_deref(), method.as_str(), args) {
            self.declare_slice_copy();
            return Some(format!(
                "_blood_slice_copy({})",
                self.render_expr(&source.2, None)
            ));
        }
        let method = method.as_str();
        if let ("view_range", [lo, hi]) = (method, args) {
            if self.infer_expr_type(receiver).as_deref() == Some("Vec<u8>") {
                return Some(format!(
                    "{}[{}..{}]",
                    self.render_expr(receiver, None),
                    self.render_as_usize(&lo.2),
                    self.render_as_usize(&hi.2)
                ));
            }
        }
        if let ("byte", [index]) = (method, args) {
            if self.infer_expr_type(receiver).as_deref() == Some("Vec<u8>") {
                return Some(format!(
                    "{}[{}]",
                    self.render_expr(receiver, None),
                    self.render_as_usize(&index.2)
                ));
            }
        }
        if let ("push", [arg]) = (method, args) {
            if self.infer_expr_type(receiver).as_deref() == Some("Vec<String>") {
                return Some(format!(
                    "{}.push({})",
                    self.render_expr(receiver, None),
                    self.render_expr(&arg.2, Some("String"))
                ));
            }
        }
        if matches!(
            method,
            "swap_remove"
                | "find_index"
                | "any"
                | "to_vec"
                | "eq"
                | "remove_copy"
                | "insert_copy"
                | "append_copy"
        ) {
            let ty = self.infer_expr_type(receiver)?;
            let vector = ty.starts_with("Vec<");
            if vector || ty.starts_with('[') {
                let base = self.render_expr(receiver, None);
                match (method, args) {
                    ("eq", [other]) => {
                        let element = if vector {
                            ty.strip_prefix("Vec<")?.strip_suffix('>')?
                        } else {
                            ty.strip_prefix('[')?.strip_suffix(']')?.split(';').next()?
                        };
                        let slice = format!("[{element}]");
                        let rhs = self.render_expr(&other.2, Some(&slice));
                        let lhs = if vector {
                            format!("{base}.as_slice()")
                        } else {
                            base
                        };
                        if element == "u8" {
                            self.declare_bytes_eq();
                            return Some(format!("_blood_bytes_eq({lhs}, {rhs})"));
                        }
                        self.declare_slice_eq();
                        return Some(format!("_blood_eq_slice({lhs}, {rhs})"));
                    }
                    ("append_copy", [other]) if vector => {
                        self.declare(
                            "append_copy",
                            "fn _blood_append_copy<T: Copy>(mut dst: Vec<T>, src: Vec<T>) {
    if src.len() == 0usize { return }
    dst.reserve(src.len())
    for i in 0usize..src.len() { dst.push(src[i]) }
}",
                        );
                        return Some(format!(
                            "_blood_append_copy(mut {base}, {})",
                            self.render_expr(&other.2, Some(&ty))
                        ));
                    }
                    ("remove_copy", [at]) if vector => {
                        self.standard_error("std.NotFound");
                        self.declare("remove_copy","fn _blood_remove_copy<T: Copy>(mut v: Vec<T>, i: u64) -> Result<T,NotFound> {
    if i >= v.len().to_u64() { return Err(NotFound {}) }
    let mut pos = i.to_usize()
    while pos + 1usize < v.len() {
        v.swap(pos, pos + 1usize)
        pos += 1usize
    }
    Ok(v.pop().unwrap())
}");
                        return Some(format!(
                            "_blood_remove_copy(mut {base}, {})",
                            self.render_expr(&at.2, Some("u64"))
                        ));
                    }
                    ("insert_copy", [at, value]) if vector => {
                        self.standard_error("std.NotFound");
                        self.declare("insert_copy","fn _blood_insert_copy<T: Copy>(mut v: Vec<T>, i: u64, x: T) -> Result<(),NotFound> {
    if i > v.len().to_u64() { return Err(NotFound {}) }
    v.insert(i.to_usize(), x)
    Ok(())
}");
                        let elem = ty.strip_prefix("Vec<")?.strip_suffix('>')?;
                        return Some(format!(
                            "_blood_insert_copy(mut {base}, {}, {})",
                            self.render_expr(&at.2, Some("u64")),
                            self.render_expr(&value.2, Some(elem))
                        ));
                    }
                    ("swap_remove", [at]) if vector => {
                        self.standard_error("std.NotFound");
                        self.declare("swap_remove","fn _blood_swap_remove<T>(mut v: Vec<T>, i: u64) -> Result<T,NotFound> {
    match v.swap_remove(i.to_usize()) { .Some(x) => Ok(x), .None => Err(NotFound {}) }
}");
                        return Some(format!(
                            "_blood_swap_remove(mut {base}, {})",
                            self.render_expr(&at.2, Some("u64"))
                        ));
                    }
                    ("find_index" | "any", [pred]) => {
                        self.declare("find_index","fn _blood_find_index<T>(v: [T], predicate: fn(T) -> bool) -> Option<u64> {
    for i in 0usize..v.len() { if predicate(v[i]) { return Some(i.to_u64()) } }
    None
}");
                        let v = if vector {
                            format!("{base}.as_slice()")
                        } else {
                            base
                        };
                        let find = format!(
                            "_blood_find_index({v}, {})",
                            self.render_expr(&pred.2, None)
                        );
                        return Some(if method == "any" {
                            format!("{find}.is_some()")
                        } else {
                            find
                        });
                    }
                    ("to_vec", []) if !vector && !ty.starts_with("[u8") => {
                        self.declare_slice_copy();
                        return Some(format!("_blood_slice_copy({base})"));
                    }
                    _ => (),
                }
            }
        }
        if let ("get_cloned", [at]) = (method, args) {
            if self
                .infer_expr_type(receiver)
                .is_some_and(|t| t.starts_with("Vec<"))
            {
                self.declare(
                    "get_cloned",
                    "fn _blood_get_cloned<T:Clone>(src:Vec<T>, i:u64)->Option<T>{
    if i >= src.len().to_u64() {return None}
    Some(src[i.to_usize()].clone())
}",
                );
                return Some(format!(
                    "_blood_get_cloned({}, {})",
                    self.render_expr(receiver, None),
                    self.render_expr(&at.2, Some("u64"))
                ));
            }
        }
        if let ("get_view", [at]) = (method, args) {
            if self
                .infer_expr_type(receiver)
                .is_some_and(|t| t.starts_with("Vec<"))
            {
                self.declare(
                    "get_view",
                    "fn _blood_get_view<T>(src: Vec<T>, i: u64) -> Option<view T> from src {
    if i < src.len().to_u64() { return Some(src[i.to_usize()]) }
    None
}",
                );
                return Some(format!(
                    "_blood_get_view({}, {})",
                    self.render_expr(receiver, None),
                    self.render_expr(&at.2, Some("u64"))
                ));
            }
        }
        if let ("get", [at]) = (method, args) {
            if self
                .infer_expr_type(receiver)
                .is_some_and(|t| t.starts_with("Vec<"))
            {
                return Some(format!(
                    "{}[{}]",
                    self.render_expr(receiver, None),
                    self.render_as_usize(&at.2)
                ));
            }
        }
        if let ("push_bytes", [src]) = (method, args) {
            if self.infer_expr_type(receiver).as_deref() == Some("_BloodSpareWriter") {
                return Some(format!(
                    "{}.push_bytes({})",
                    self.render_expr(receiver, None),
                    self.render_expr(&src.2, Some("[u8]"))
                ));
            }
        }
        if matches!(method, "write_spare" | "write_spare_u8" | "write_zeroed_u8")
            && self.infer_expr_type(receiver).as_deref() == Some("Vec<u8>")
        {
            return if matches!(method, "write_spare" | "write_spare_u8") {
                self.write_spare(receiver, args)
            } else {
                self.write_zeroed(receiver, args, false)
            };
        }
        if class.as_deref() == Some("std.mem") && method == "replace" {
            let [(true, _, target), (_, _, value)] = args else {
                return None;
            };
            let ty = types
                .first()
                .map(|t| self.fmt_type(t))
                .or_else(|| self.infer_expr_type(target))?;
            if !ty.starts_with("Vec<") {
                return None;
            }
            let name = format!(
                "_blood_replace_{}",
                ty.strip_prefix("Vec<")?.strip_suffix('>')?
            );
            self.declare(
                &name,
                &format!(
                    "fn {name}(mut target: {ty}, take value: {ty}) -> {ty} {{
    let mut previous = value
    swap(mut target, mut previous)
    previous
}}"
                ),
            );
            return Some(format!(
                "{name}(mut {}, take {})",
                self.render_expr(target, None),
                self.render_expr(value, Some(&ty))
            ));
        }
        let ty = self.buffer_type(callee, types, args, expected)?;
        if !matches!(class.as_deref(), Some("std.buf" | "Vec" | "std.Vec")) {
            let source = self.render_expr(receiver, None);
            if method == "cap" && args.is_empty() {
                return Some(format!("{source}.capacity().to_u64()"));
            }
            let [lo, hi] = args else { return None };
            let l = self.render_as_usize(&lo.2);
            let h = self.render_as_usize(&hi.2);
            let view = if method.ends_with("_mut") {
                "as_mut_slice"
            } else {
                "as_slice"
            };
            let range = format!("{source}.{view}()[{l}..{h}]");
            if method == "slice" {
                let elem = ty.strip_prefix("Vec<")?.strip_suffix('>')?;
                let name = format!("_blood_slice_{elem}");
                self.declare(
                    &name,
                    &format!(
                        "fn {name}(src: [{elem}]) -> {ty} {{
    let mut out: {ty} = Vec.with_capacity(src.len())
    for i in 0usize..src.len() {{ out.push(src[i]) }}
    out
}}"
                    ),
                );
                return Some(format!("{name}({range})"));
            }
            return Some(range);
        }
        let elem = ty.strip_prefix("Vec<")?.strip_suffix('>')?;
        match (method, args) {
            ("new", []) => Some(format!("Vec.<{elem}>.with_capacity(0usize)")),
            ("with_capacity_u8" | "with_capacity", [n]) => Some(format!(
                "Vec.<{elem}>.with_capacity({})",
                self.render_as_usize(&n.2)
            )),
            ("filled", [n, value]) if elem == "String" => {
                self.declare(
                    "filled_string",
                    "fn _blood_filled_string(count: usize, value: str) -> Vec<String> {
    let mut out: Vec<String> = Vec.with_capacity(count)
    for _ in 0usize..count { out.push(String.from(value)) }
    out
}",
                );
                Some(format!(
                    "_blood_filled_string({}, {})",
                    self.render_as_usize(&n.2),
                    self.render_expr(&value.2, Some("str"))
                ))
            }
            ("filled", [n, _]) | ("zeroed_u8", [n]) => {
                let value = args
                    .get(1)
                    .map_or_else(|| "0u8".to_owned(), |v| self.render_expr(&v.2, Some(elem)));
                if self.borrowed_methods.has_bound(elem, "Copy") {
                    self.declare(
                        "filled_copy",
                        "fn _blood_filled_copy<T: Copy>(count: usize, value: T) -> Vec<T> {
    let mut out: Vec<T> = Vec.with_capacity(count)
    for _ in 0usize..count { out.push(value) }
    out
}",
                    );
                    return Some(format!(
                        "_blood_filled_copy({}, {value})",
                        self.render_as_usize(&n.2)
                    ));
                }
                let name = format!("_blood_filled_{}", safe_ident(elem));
                if value == ".None" && elem.starts_with("Option<") {
                    let helper = format!("{name}_empty");
                    self.declare(
                        &helper,
                        &format!(
                            "fn {helper}(count: usize) -> {ty} {{
    let mut out: {ty} = Vec.with_capacity(count)
    for _ in 0usize..count {{ out.push(.None) }}
    out
}}"
                        ),
                    );
                    return Some(format!("{helper}({})", self.render_as_usize(&n.2)));
                }
                self.declare(
                    &name,
                    &format!(
                        "fn {name}(count: usize, value: {elem}) -> {ty} {{
    let mut out: {ty} = Vec.with_capacity(count)
    for i in 0usize..count {{ out.push(value) }}
    out
}}"
                    ),
                );
                Some(format!("{name}({}, {value})", self.render_as_usize(&n.2)))
            }
            ("from_fn", [n, (_, _, Expr::Closure { params, body, .. })]) => {
                let [Pattern::Ident(param)] = params.as_slice() else {
                    return None;
                };
                let [Stmt::Expr(expr)] = body.as_slice() else {
                    return None;
                };
                let index = safe_ident(param);
                let length = self.render_expr(&n.2, Some("u64"));
                self.local_types.push(Default::default());
                self.bind_local(&index, "u64".into());
                let value = self.render_expr(expr, Some(elem));
                self.local_types.pop();
                Some(format!(
                    "{{
    let _blood_count = {length}
    let mut _blood_values: {ty} = Vec.with_capacity(_blood_count.to_usize())
    for {index} in 0u64.._blood_count {{ _blood_values.push({value}) }}
    _blood_values
}}"
                ))
            }
            _ => None,
        }
    }
}

// Keep the whole prefix available for a distance copy. As in Blood's spare
// writer, an overlapping read can see bytes written earlier in the same copy.
const SPARE_WRITER: &str = "struct _BloodSpareWriter { data: Vec<u8>, limit: usize, start: usize }
impl _BloodSpareWriter {
    fn total_len(self) -> u64 { self.data.len().to_u64() }
    fn capacity(self) -> u64 { (self.limit - self.start).to_u64() }
    fn push(mut self, byte: u8) {
        assert self.data.len() < self.limit
        self.data.push(byte)
    }
    fn remaining(self) -> u64 { (self.limit - self.data.len()).to_u64() }
    fn written_len(self) -> u64 { (self.data.len() - self.start).to_u64() }
    fn push_bytes(mut self, bytes: [u8]) {
        assert bytes.len() <= self.limit - self.data.len()
        for i in 0usize..bytes.len() { self.data.push(bytes[i]) }
    }
    fn copy_within(mut self, distance: u64, count: u64) {
        let d = distance.to_usize()
        let n = count.to_usize()
        assert d > 0usize && d <= self.data.len() && n <= self.limit - self.data.len()
        for i in 0usize..n {
            let byte = self.data[self.data.len() - d]
            self.data.push(byte)
        }
    }
}";

impl BloodCtx<'_> {
    fn write_spare(&mut self, receiver: &Expr, args: &[Arg]) -> Option<String> {
        let [count, (_, _, Expr::Closure { params, body, .. })] = args else {
            return None;
        };
        let [Pattern::Ident(id)] = params.as_slice() else {
            return None;
        };
        let dst = self.render_expr(receiver, None);
        let n = self.render_as_usize(&count.2);
        let writer = safe_ident(id);
        self.declare("spare_writer", SPARE_WRITER);
        self.local_types.push(Default::default());
        self.bind_local(&writer, "_BloodSpareWriter".into());
        let content = self.render_inline_block(body);
        self.local_types.pop();
        Some(format!("{{
    let _blood_more = {n}
    let _blood_base = {dst}.len()
    {dst}.reserve(_blood_more)
    let mut {writer} = _BloodSpareWriter {{ data: Vec.with_capacity(0usize), limit: _blood_base + _blood_more, start: _blood_base }}
    swap(mut {writer}.data, mut {dst})
    let mut _blood_commit = false
    defer {{
        swap(mut {writer}.data, mut {dst})
        if !_blood_commit {{ {dst}.truncate(_blood_base) }}
    }}
    {content}
    _blood_commit = true
    {writer}.written_len()
}}"))
    }

    // Keep a fallible callback's Result intact so an enclosing catch can
    // transform its error after the vector has been restored.
    fn write_zeroed(&mut self, receiver: &Expr, args: &[Arg], as_result: bool) -> Option<String> {
        let [count, (_, _, Expr::Closure { params, body, .. })] = args else {
            return None;
        };
        let [Pattern::Ident(id)] = params.as_slice() else {
            return None;
        };
        let callback = match body.as_slice() {
            [Stmt::Expr(Expr::TryQ(call, _))] if as_result => Some(call),
            _ if as_result => return None,
            _ => None,
        };
        let dst = self.render_expr(receiver, None);
        let n = self.render_as_usize(&count.2);
        let id = safe_ident(id);
        let prev = self
            .view_aliases
            .insert(id.clone(), View::Range("_blood_all".into()));
        self.local_types.push(Default::default());
        self.bind_local(&id, "[u8]".into());
        let run = if let Some(call) = callback {
            self.render_expr(call, None)
        } else {
            format!("{{ {} }}", self.render_inline_block(body))
        };
        self.local_types.pop();
        if let Some(s) = prev {
            self.view_aliases.insert(id, s);
        } else {
            self.view_aliases.remove(&id);
        }
        let (annot, keep) = if as_result {
            (
                "",
                "match _blood_result { Ok(size) => size.to_usize(), Err(_) => 0usize }",
            )
        } else {
            (": u64", "_blood_result.to_usize()")
        };
        Some(format!(
            "{{
    let _blood_more = {n}
    let _blood_all_lo = {dst}.len()
    let _blood_all_hi = _blood_all_lo + _blood_more
    let mut _blood_commit = _blood_all_lo
    defer {{ {dst}.truncate(_blood_commit) }}
    {dst}.reserve(_blood_more)
    while {dst}.len() < _blood_all_hi {{ {dst}.push(0u8) }}
    let mut _blood_all = {dst}.as_mut_slice()
    let _blood_result{annot} = {run}
    let _blood_keep = {keep}
    if _blood_keep > _blood_more {{ {dst}.truncate(_blood_all_lo); assert false }}
    _blood_commit = _blood_all_lo + _blood_keep
    _blood_result
}}"
        ))
    }

    fn branch_result(&mut self, stmts: &[Stmt]) -> Option<String> {
        match stmts {
            [Stmt::Expr(Expr::TryQ(inner, _))] => Some(self.render_expr(inner, None)),
            [Stmt::Expr(Expr::Call { callee, args, .. })] => {
                let Expr::Field(receiver, method, _) = callee.as_ref() else {
                    return None;
                };
                if method != "write_zeroed_u8"
                    || self.infer_expr_type(receiver).as_deref() != Some("Vec<u8>")
                {
                    return None;
                }
                self.write_zeroed(receiver, args, true)
            }
            _ => None,
        }
    }

    pub(super) fn conditional_result(&mut self, expr: &Expr) -> Option<String> {
        let Expr::Unary("try", body, _) = expr else {
            return None;
        };
        let Expr::Block(stmts, _) = body.as_ref() else {
            return None;
        };
        let [Stmt::Expr(Expr::If {
            cond,
            then_body,
            else_body: Some(no),
            ..
        })] = stmts.as_slice()
        else {
            return None;
        };
        let Expr::Block(other, _) = no.as_ref() else {
            return None;
        };
        let test = self.render_expr(cond, Some("bool"));
        let a = self.branch_result(then_body)?;
        let b = self.branch_result(other)?;
        Some(format!("if {test} {{ {a} }} else {{ {b} }}"))
    }
}
