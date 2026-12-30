//! Collect method-call names syntactically for transitive standard-library ownership.

use std::collections::BTreeSet;

use slime_syntax::ast::*;

/// Syntactically collects method-call names inside `item` (including non-body
/// expressions in attributes, defaults, refinements, `where` clauses, types,
/// and turbofish arguments) for `std` pruning and incremental fallback checks.
pub fn collect_method_names_in_item(item: &Item, out: &mut BTreeSet<String>) {
    collect_in_attrs(&item.attrs, out);
    match &item.kind {
        ItemKind::Mod(m) => {
            if let Some(items) = &m.body {
                for sub in items {
                    collect_method_names_in_item(sub, out);
                }
            }
        }
        ItemKind::Fn(f) => {
            collect_in_generics(&f.generics, out);
            for param in &f.params {
                collect_in_attrs(&param.attrs, out);
                if let Some(ty) = &param.ty {
                    collect_in_type(ty, out);
                }
                if let Some(refinement) = &param.refinement {
                    collect_method_names_in_expr(refinement, out);
                }
                if let Some(default) = &param.default {
                    collect_method_names_in_expr(default, out);
                }
            }
            if let Some(ret) = &f.ret {
                collect_in_type(ret, out);
            }
            collect_in_where_clause(f.where_clause.as_ref(), out);
            if let Some(body) = &f.body {
                collect_method_names_in_block(body, out);
            }
        }
        ItemKind::Struct(s) => {
            collect_in_generics(&s.generics, out);
            collect_in_where_clause(s.where_clause.as_ref(), out);
            match &s.body {
                StructBody::Named(fields) => {
                    for field in fields {
                        collect_in_struct_field(field, out);
                    }
                }
                StructBody::Tuple(fields) => {
                    for field in fields {
                        collect_in_attrs(&field.attrs, out);
                        collect_in_type(&field.ty, out);
                    }
                }
                StructBody::Unit => {}
            }
        }
        ItemKind::Enum(e) => {
            collect_in_generics(&e.generics, out);
            collect_in_where_clause(e.where_clause.as_ref(), out);
            for variant in &e.variants {
                collect_in_attrs(&variant.attrs, out);
                match &variant.kind {
                    EnumVariantKind::Unit => {}
                    EnumVariantKind::Tuple(fields) => {
                        for field in fields {
                            collect_in_attrs(&field.attrs, out);
                            collect_in_type(&field.ty, out);
                        }
                    }
                    EnumVariantKind::Struct(fields) => {
                        for field in fields {
                            collect_in_struct_field(field, out);
                        }
                    }
                }
                if let Some(disc) = &variant.discriminant {
                    collect_method_names_in_expr(disc, out);
                }
            }
        }
        ItemKind::Impl(imp) => {
            collect_in_generics(&imp.generics, out);
            if let Some(tr) = &imp.trait_ref {
                collect_in_type(tr, out);
            }
            collect_in_type(&imp.target, out);
            collect_in_where_clause(imp.where_clause.as_ref(), out);
            for sub in &imp.items {
                collect_method_names_in_item(sub, out);
            }
        }
        ItemKind::Trait(tr) => {
            collect_in_generics(&tr.generics, out);
            for st in &tr.supertraits {
                collect_in_type(st, out);
            }
            collect_in_where_clause(tr.where_clause.as_ref(), out);
            for sub in &tr.items {
                collect_method_names_in_item(sub, out);
            }
        }
        ItemKind::Capability(cap) => {
            for sub in &cap.items {
                collect_method_names_in_item(sub, out);
            }
        }
        ItemKind::TypeAlias(alias) => {
            collect_in_generics(&alias.generics, out);
            for bound in &alias.bounds {
                collect_in_type(bound, out);
            }
            collect_in_where_clause(alias.where_clause.as_ref(), out);
            if let Some(ty) = &alias.ty {
                collect_in_type(ty, out);
            }
        }
        ItemKind::Const(c) => {
            collect_in_type(&c.ty, out);
            if let Some(val) = &c.value {
                collect_method_names_in_expr(val, out);
            }
        }
        ItemKind::Extern(ext) => {
            for sub in &ext.items {
                collect_method_names_in_item(sub, out);
            }
        }
        ItemKind::Test(t) => {
            for param in &t.params {
                collect_in_type(&param.ty, out);
            }
            collect_method_names_in_block(&t.body, out);
        }
        ItemKind::Use(_) | ItemKind::Error(_) => {}
    }
}

fn collect_in_attrs(attrs: &[Attribute], out: &mut BTreeSet<String>) {
    for attr in attrs {
        for arg in &attr.args {
            collect_method_names_in_expr(&arg.value, out);
        }
    }
}

fn collect_in_struct_field(field: &StructField, out: &mut BTreeSet<String>) {
    collect_in_attrs(&field.attrs, out);
    collect_in_type(&field.ty, out);
    if let Some(refinement) = &field.refinement {
        collect_method_names_in_expr(refinement, out);
    }
    if let Some(default) = &field.default {
        collect_method_names_in_expr(default, out);
    }
}

fn collect_in_generics(generics: &[GenericParam], out: &mut BTreeSet<String>) {
    for gp in generics {
        match gp {
            GenericParam::Type {
                bounds, default, ..
            } => {
                for bound in bounds {
                    collect_in_type(bound, out);
                }
                if let Some(default) = default {
                    collect_in_type(default, out);
                }
            }
            GenericParam::Const { ty, default, .. } => {
                collect_in_type(ty, out);
                if let Some(default) = default {
                    collect_method_names_in_expr(default, out);
                }
            }
        }
    }
}

fn collect_in_where_clause(wc: Option<&WhereClause>, out: &mut BTreeSet<String>) {
    let Some(wc) = wc else { return };
    for pred in &wc.predicates {
        match pred {
            WherePredicate::TypeBound { ty, bounds, .. } => {
                collect_in_type(ty, out);
                for bound in bounds {
                    collect_in_type(bound, out);
                }
            }
            WherePredicate::Refinement { expr, .. } => collect_method_names_in_expr(expr, out),
        }
    }
}

fn collect_in_path(path: &Path, out: &mut BTreeSet<String>) {
    for seg in &path.segments {
        collect_in_generic_args(&seg.generics, out);
    }
}

fn collect_in_generic_args(args: &[GenericArg], out: &mut BTreeSet<String>) {
    for arg in args {
        match arg {
            GenericArg::Type(ty) => collect_in_type(ty, out),
            GenericArg::Const(expr) => collect_method_names_in_expr(expr, out),
        }
    }
}

fn collect_in_type(ty: &TypeExpr, out: &mut BTreeSet<String>) {
    match &ty.kind {
        TypeKind::Path(path) => collect_in_path(path, out),
        TypeKind::Tuple(tys) => {
            for t in tys {
                collect_in_type(t, out);
            }
        }
        TypeKind::Array { elem, len } => {
            collect_in_type(elem, out);
            collect_method_names_in_expr(len, out);
        }
        TypeKind::Slice(elem) => collect_in_type(elem, out),
        TypeKind::Fn { params, ret, .. } => {
            for param in params {
                collect_in_type(&param.ty, out);
            }
            if let Some(ret) = ret {
                collect_in_type(ret, out);
            }
        }
        TypeKind::Refined { base, predicate } => {
            collect_in_type(base, out);
            collect_method_names_in_expr(predicate, out);
        }
        TypeKind::Attributed { attrs, inner } => {
            collect_in_attrs(attrs, out);
            collect_in_type(inner, out);
        }
        TypeKind::Infer | TypeKind::Error => {}
    }
}

fn collect_in_pattern(pat: &Pattern, out: &mut BTreeSet<String>) {
    match &pat.kind {
        PatternKind::Ident { subpattern, .. } => {
            if let Some(sub) = subpattern {
                collect_in_pattern(sub, out);
            }
        }
        PatternKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_in_pattern(s, out);
            }
            if let Some(e) = end {
                collect_in_pattern(e, out);
            }
        }
        PatternKind::Path(path) => collect_in_path(path, out),
        PatternKind::EnumShorthand { payload, .. } => match payload {
            EnumPatPayload::Unit => {}
            EnumPatPayload::Tuple(fields) => {
                for f in fields {
                    collect_in_pattern(f, out);
                }
            }
            EnumPatPayload::Struct { fields, .. } => {
                for f in fields {
                    if let Some(p) = &f.pattern {
                        collect_in_pattern(p, out);
                    }
                }
            }
        },
        PatternKind::TupleStruct { path, fields } => {
            collect_in_path(path, out);
            for f in fields {
                collect_in_pattern(f, out);
            }
        }
        PatternKind::Struct { path, fields, .. } => {
            collect_in_path(path, out);
            for f in fields {
                if let Some(p) = &f.pattern {
                    collect_in_pattern(p, out);
                }
            }
        }
        PatternKind::Tuple(ps) | PatternKind::Slice(ps) | PatternKind::Or(ps) => {
            for p in ps {
                collect_in_pattern(p, out);
            }
        }
        PatternKind::Wildcard | PatternKind::Literal { .. } | PatternKind::Error => {}
    }
}

pub(crate) fn collect_method_names_in_block(block: &Block, out: &mut BTreeSet<String>) {
    for stmt in &block.stmts {
        match &stmt.kind {
            StmtKind::Let {
                pattern,
                ty,
                init,
                else_branch,
                ..
            } => {
                collect_in_pattern(pattern, out);
                if let Some(ty) = ty {
                    collect_in_type(ty, out);
                }
                collect_method_names_in_expr(init, out);
                if let Some(eb) = else_branch {
                    collect_method_names_in_block(eb, out);
                }
            }
            StmtKind::Assign { target, value, .. } => {
                collect_method_names_in_expr(target, out);
                collect_method_names_in_expr(value, out);
            }
            StmtKind::Expr { expr, .. } => collect_method_names_in_expr(expr, out),
            StmtKind::Defer { body } | StmtKind::ErrDefer { body } => {
                collect_method_names_in_expr(body, out);
            }
            StmtKind::WorkgroupVar { ty, .. } => collect_in_type(ty, out),
            StmtKind::Item(item) => collect_method_names_in_item(item, out),
            StmtKind::Empty => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_method_names_in_expr(tail, out);
    }
}

pub(crate) fn collect_method_names_in_expr(expr: &Expr, out: &mut BTreeSet<String>) {
    match &expr.kind {
        ExprKind::Path(path) => collect_in_path(path, out),
        ExprKind::MethodCall {
            base,
            method,
            turbofish,
            args,
        } => {
            out.insert(method.name.clone());
            collect_method_names_in_expr(base, out);
            collect_in_generic_args(turbofish, out);
            for a in args {
                collect_method_names_in_expr(&a.value, out);
            }
        }
        ExprKind::Call {
            callee,
            turbofish,
            args,
        } => {
            collect_method_names_in_expr(callee, out);
            collect_in_generic_args(turbofish, out);
            for a in args {
                collect_method_names_in_expr(&a.value, out);
            }
        }
        ExprKind::EnumShorthand {
            args: Some(args), ..
        } => {
            for a in args {
                collect_method_names_in_expr(&a.value, out);
            }
        }
        ExprKind::Tuple(es) | ExprKind::Array(es) => {
            for e in es {
                collect_method_names_in_expr(e, out);
            }
        }
        ExprKind::ArrayRepeat { value, count } => {
            collect_method_names_in_expr(value, out);
            collect_method_names_in_expr(count, out);
        }
        ExprKind::MapLit(entries) => {
            for e in entries {
                collect_method_names_in_expr(&e.key, out);
                collect_method_names_in_expr(&e.value, out);
            }
        }
        ExprKind::StructLit { path, fields, rest } => {
            collect_in_path(path, out);
            for f in fields {
                if let Some(v) = &f.value {
                    collect_method_names_in_expr(v, out);
                }
            }
            if let Some(r) = rest {
                collect_method_names_in_expr(r, out);
            }
        }
        ExprKind::Unary { expr: inner, .. }
        | ExprKind::Try { expr: inner }
        | ExprKind::Field { base: inner, .. }
        | ExprKind::FieldProject { base: inner, .. } => collect_method_names_in_expr(inner, out),
        ExprKind::TypeApply { expr: inner, args } => {
            collect_method_names_in_expr(inner, out);
            collect_in_generic_args(args, out);
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            collect_method_names_in_expr(lhs, out);
            collect_method_names_in_expr(rhs, out);
        }
        ExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_method_names_in_expr(s, out);
            }
            if let Some(e) = end {
                collect_method_names_in_expr(e, out);
            }
        }
        ExprKind::Index { base, index } => {
            collect_method_names_in_expr(base, out);
            collect_method_names_in_expr(index, out);
        }
        ExprKind::Block(b) | ExprKind::Loop { body: b, .. } => collect_method_names_in_block(b, out),
        ExprKind::ComptimeFor { target, body, .. } => {
            collect_in_type(target, out);
            collect_method_names_in_block(body, out);
        }
        ExprKind::When {
            then_branch,
            else_branch,
            ..
        } => {
            collect_method_names_in_block(then_branch, out);
            if let Some(other) = else_branch {
                collect_method_names_in_expr(other, out);
            }
        }
        ExprKind::If {
            pattern,
            cond,
            then_branch,
            else_branch,
        } => {
            if let Some(pat) = pattern {
                collect_in_pattern(pat, out);
            }
            collect_method_names_in_expr(cond, out);
            collect_method_names_in_block(then_branch, out);
            match else_branch {
                Some(ElseBranch::Block(b)) => collect_method_names_in_block(b, out),
                Some(ElseBranch::If(e)) => collect_method_names_in_expr(e, out),
                None => {}
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_method_names_in_expr(scrutinee, out);
            for arm in arms {
                collect_in_pattern(&arm.pattern, out);
                if let Some(g) = &arm.guard {
                    collect_method_names_in_expr(g, out);
                }
                collect_method_names_in_expr(&arm.body, out);
            }
        }
        ExprKind::For {
            binders,
            iter,
            body,
            ..
        } => {
            for binder in binders {
                collect_in_pattern(&binder.pattern, out);
            }
            collect_method_names_in_expr(iter, out);
            collect_method_names_in_block(body, out);
        }
        ExprKind::While {
            pattern,
            cond,
            body,
            ..
        } => {
            if let Some(pat) = pattern {
                collect_in_pattern(pat, out);
            }
            collect_method_names_in_expr(cond, out);
            collect_method_names_in_block(body, out);
        }
        ExprKind::Break { value, .. } | ExprKind::Return { value } => {
            if let Some(v) = value {
                collect_method_names_in_expr(v, out);
            }
        }
        ExprKind::Yield { value } => collect_method_names_in_expr(value, out),
        ExprKind::Assert { cond, message } => {
            collect_method_names_in_expr(cond, out);
            if let Some(m) = message {
                collect_method_names_in_expr(m, out);
            }
        }
        ExprKind::Closure { params, ret, body } => {
            for param in params {
                collect_in_pattern(&param.pattern, out);
                if let Some(ty) = &param.ty {
                    collect_in_type(ty, out);
                }
            }
            if let Some(ret) = ret {
                collect_in_type(ret, out);
            }
            collect_method_names_in_expr(body, out);
        }
        ExprKind::Provide { providers, body } => {
            for p in providers {
                collect_method_names_in_expr(p, out);
            }
            collect_method_names_in_block(body, out);
        }
        ExprKind::FormatString { parts } => {
            for p in parts {
                if let FormatPart::Expr { expr, .. } = p {
                    collect_method_names_in_expr(expr, out);
                }
            }
        }
        ExprKind::Literal(_)
        | ExprKind::EnumShorthand { args: None, .. }
        | ExprKind::Continue { .. }
        | ExprKind::Error => {}
    }
}
