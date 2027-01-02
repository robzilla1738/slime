//! Deterministic definition content hashing.

use slime_syntax::ast::*;
use crate::ids::{DefHash, Hasher};

pub(crate) fn hash_attrs(h: &mut Hasher, attrs: &[Attribute]) {
    for a in attrs {
        h.write_str(&a.name.name);
        for arg in &a.args {
            if let Some(n) = &arg.name {
                h.write_str(&n.name);
            }
            if let Some(op) = arg.op {
                h.write_str(op.as_str());
            }
            hash_expr(h, &arg.value);
        }
    }
}

pub(crate) fn hash_item(item: &Item) -> DefHash {
    let mut h = Hasher::new();
    h.write_bool(item.vis.is_pub());
    hash_attrs(&mut h, &item.attrs);
    match &item.kind {
        ItemKind::Fn(f) => {
            h.write_str("fn");
            h.write_str(&f.name.name);
            for p in &f.params {
                h.write_str(&p.name.name);
                h.write_u64(p.mode as u64);
                hash_attrs(&mut h, &p.attrs);
                if let Some(ty) = &p.ty {
                    hash_type(&mut h, ty);
                }
            }
            if let Some(ret) = &f.ret {
                hash_type(&mut h, ret);
            }
            if let Some(b) = &f.body {
                hash_block(&mut h, b);
            }
        }
        ItemKind::Struct(s) => {
            h.write_str("struct");
            h.write_str(&s.name.name);
            match &s.body {
                StructBody::Named(fields) => {
                    for field in fields {
                        h.write_str(&field.name.name);
                        hash_type(&mut h, &field.ty);
                    }
                }
                StructBody::Tuple(fields) => {
                    h.write_str("tuple-struct");
                    h.write_u64(fields.len() as u64);
                    for field in fields {
                        h.write_bool(field.vis.is_pub());
                        hash_attrs(&mut h, &field.attrs);
                        hash_type(&mut h, &field.ty);
                    }
                }
                StructBody::Unit => {}
            }
        }
        ItemKind::Enum(e) => {
            h.write_str("enum");
            h.write_str(&e.name.name);
            for v in &e.variants {
                h.write_str(&v.name.name);
            }
        }
        ItemKind::Const(c) => {
            h.write_str("const");
            h.write_str(&c.name.name);
            hash_type(&mut h, &c.ty);
            if let Some(v) = &c.value {
                hash_expr(&mut h, v);
            }
        }
        ItemKind::TypeAlias(t) => {
            h.write_str("type");
            h.write_str(&t.name.name);
            if let Some(ty) = &t.ty {
                hash_type(&mut h, ty);
            }
        }
        ItemKind::Test(t) => {
            h.write_str("test");
            h.write_str(&t.name);
            if let Some(fixture) = &t.replay {
                h.write_str("replay");
                h.write_str(fixture);
            }
            if let Some(fixture) = &t.releases {
                h.write_str("releases");
                h.write_str(fixture);
            }
            hash_block(&mut h, &t.body);
        }
        _ => h.write_str("other"),
    }
    h.finish()
}

pub(crate) fn hash_type(h: &mut Hasher, ty: &TypeExpr) {
    match &ty.kind {
        TypeKind::Path(p) => {
            h.write_str("path");
            for s in &p.segments {
                h.write_str(&s.ident.name);
                if !s.generics.is_empty() {
                    h.write_str("type-arguments");
                    h.write_u64(s.generics.len() as u64);
                    for arg in &s.generics {
                        match arg {
                            GenericArg::Type(ty) => hash_type(h, ty),
                            GenericArg::Const(expr) => hash_expr(h, expr),
                        }
                    }
                }
            }
        }
        TypeKind::Tuple(ts) => {
            h.write_str("tuple");
            h.write_u64(ts.len() as u64);
            for t in ts {
                hash_type(h, t);
            }
        }
        TypeKind::Array { elem, len } => {
            h.write_str("array");
            hash_type(h, elem);
            hash_expr(h, len);
        }
        TypeKind::Slice(elem) => {
            h.write_str("slice");
            hash_type(h, elem);
        }
        TypeKind::Fn { params, ret, .. } => {
            h.write_str("fnty");
            for p in params {
                h.write_u64(p.mode as u64);
                hash_type(h, &p.ty);
            }
            if let Some(r) = ret {
                hash_type(h, r);
            }
        }
        _ => h.write_str("ty"),
    }
}

pub(crate) fn hash_block(h: &mut Hasher, b: &Block) {
    h.write_u64(b.stmts.len() as u64);
    for s in &b.stmts {
        match &s.kind {
            StmtKind::Let { is_mut, init, else_branch, .. } => {
                h.write_str("let");
                h.write_bool(*is_mut);
                hash_expr(h, init);
                if let Some(fallback) = else_branch {
                    h.write_str("else");
                    hash_block(h, fallback);
                }
            }
            StmtKind::Assign { target, op, value } => {
                h.write_str(op.as_str());
                hash_expr(h, target);
                hash_expr(h, value);
            }
            StmtKind::Item(item) => {
                h.write_str("item");
                h.write_u64(hash_item(item).0);
            }
            StmtKind::WorkgroupVar { name, .. } => {
                h.write_str("workgroup_var");
                h.write_str(&name.name);
            }
            StmtKind::Expr { expr, .. } => {
                h.write_str("expr");
                hash_expr(h, expr);
            }
            StmtKind::Defer { body } => {
                h.write_str("defer");
                hash_expr(h, body);
            }
            StmtKind::ErrDefer { body } => {
                h.write_str("errdefer");
                hash_expr(h, body);
            }
            _ => {}
        }
    }
    if let Some(t) = &b.tail {
        h.write_bool(true);
        hash_expr(h, t);
    }
}

pub(crate) fn hash_expr(h: &mut Hasher, e: &Expr) {
    match &e.kind {
        ExprKind::Literal(Literal::Int { text, suffix, base }) => {
            h.write_str("int");
            h.write_str(base.prefix());
            h.write_str(text);
            h.write_str(suffix.as_deref().unwrap_or(""));
        }
        ExprKind::Literal(Literal::Float { text, suffix }) => {
            h.write_str("flt");
            h.write_str(text);
            h.write_str(suffix.as_deref().unwrap_or(""));
        }
        ExprKind::Literal(Literal::String(s)) => {
            h.write_str("str");
            h.write_str(s);
        }
        ExprKind::Literal(Literal::Bool(b)) => {
            h.write_str("bool");
            h.write_bool(*b);
        }
        ExprKind::Path(p) => {
            h.write_str("id");
            for s in &p.segments {
                h.write_str(&s.ident.name);
            }
        }
        ExprKind::Binary { op, lhs, rhs } => {
            h.write_str(op.as_str());
            hash_expr(h, lhs);
            hash_expr(h, rhs);
        }
        ExprKind::Unary { op, expr } => {
            h.write_str(op.as_str());
            hash_expr(h, expr);
        }
        ExprKind::MethodCall { base, method, args, .. } => {
            h.write_str("method");
            hash_expr(h, base);
            h.write_str(&method.name);
            for a in args {
                h.write_str(a.label.as_ref().map(|l| l.name.as_str()).unwrap_or(""));
                h.write_u64(a.mode as u64);
                hash_expr(h, &a.value);
            }
        }
        ExprKind::Call { callee, args, .. } => {
            h.write_str("call");
            hash_expr(h, callee);
            for a in args {
                h.write_str(a.label.as_ref().map(|l| l.name.as_str()).unwrap_or(""));
                h.write_u64(a.mode as u64);
                hash_expr(h, &a.value);
            }
        }
        ExprKind::Block(b) => hash_block(h, b),
        _ => h.write_str("expr_node"),
    }
}
