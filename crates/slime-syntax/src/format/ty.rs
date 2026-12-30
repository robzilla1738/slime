//! Formatting for paths, generic arguments and type expressions.

use super::*;

impl Formatter {
    pub(super) fn fmt_path(&mut self, path: &Path) {
        for (i, seg) in path.segments.iter().enumerate() {
            if i > 0 {
                self.out.push('.');
            }
            self.out.push_str(&seg.ident.name);
            if !seg.generics.is_empty() {
                self.fmt_generic_args(&seg.generics);
            }
        }
    }

    pub(super) fn fmt_generic_args(&mut self, args: &[GenericArg]) {
        self.out.push('<');
        for (i, arg) in args.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            match arg {
                GenericArg::Type(t) => self.fmt_type(t),
                GenericArg::Const(e) => self.fmt_expr(e, ExprCtx::NoStruct),
            }
        }
        self.out.push('>');
    }

    pub(super) fn fmt_type(&mut self, ty: &TypeExpr) {
        match &ty.kind {
            TypeKind::Path(p)
                if p.segments.len() == 1
                    && p.segments[0].ident.name == "impl"
                    && !p.segments[0].generics.is_empty() =>
            {
                self.out.push_str("impl ");
                for (i, arg) in p.segments[0].generics.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(" + ");
                    }
                    match arg {
                        GenericArg::Type(t) => self.fmt_type(t),
                        GenericArg::Const(e) => self.fmt_expr(e, ExprCtx::NoStruct),
                    }
                }
            }
            TypeKind::Path(p)
                if p.segments.len() == 1
                    && matches!(p.segments[0].ident.name.as_str(), "view" | "mut" | "dyn" | "stored")
                    && p.segments[0].generics.len() == 1 =>
            {
                if let GenericArg::Type(inner) = &p.segments[0].generics[0] {
                    self.out.push_str(&p.segments[0].ident.name);
                    self.out.push(' ');
                    self.fmt_type(inner);
                } else {
                    self.fmt_path(p);
                }
            }
            TypeKind::Path(p)
                if p.segments.len() == 1
                    && matches!(p.segments[0].ident.name.as_str(), "Fn" | "FnMut" | "FnOnce")
                    && p.segments[0].generics.len() == 1 =>
            {
                if let GenericArg::Type(TypeExpr { kind: TypeKind::Fn { params, ret, needs }, .. }) =
                    &p.segments[0].generics[0]
                {
                    self.out.push_str(&p.segments[0].ident.name);
                    self.out.push('(');
                    for (i, param) in params.iter().enumerate() {
                        if i > 0 {
                            self.out.push_str(", ");
                        }
                        match param.mode {
                            ParamMode::Read => {}
                            ParamMode::Mut => self.out.push_str("mut "),
                            ParamMode::Take => self.out.push_str("take "),
                        }
                        self.fmt_type(&param.ty);
                    }
                    self.out.push(')');
                    if let Some(r) = ret {
                        self.out.push_str(" -> ");
                        self.fmt_type(r);
                    }
                    if let Some(n) = needs {
                        self.out.push(' ');
                        self.fmt_needs(n);
                    }
                } else {
                    self.fmt_path(p);
                }
            }
            TypeKind::Path(p) => self.fmt_path(p),
            TypeKind::Tuple(elems) => {
                self.out.push('(');
                for (i, el) in elems.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.fmt_type(el);
                }
                if elems.len() == 1 {
                    self.out.push(',');
                }
                self.out.push(')');
            }
            TypeKind::Array { elem, len } => {
                self.out.push('[');
                self.fmt_type(elem);
                self.out.push_str("; ");
                self.fmt_expr(len, ExprCtx::NoStruct);
                self.out.push(']');
            }
            TypeKind::Slice(elem) => {
                self.out.push('[');
                self.fmt_type(elem);
                self.out.push(']');
            }
            TypeKind::Fn { params, ret, needs } => {
                self.out.push_str("fn(");
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    match p.mode {
                        ParamMode::Read => {}
                        ParamMode::Mut => self.out.push_str("mut "),
                        ParamMode::Take => self.out.push_str("take "),
                    }
                    self.fmt_type(&p.ty);
                }
                self.out.push(')');
                if let Some(r) = ret {
                    self.out.push_str(" -> ");
                    self.fmt_type(r);
                }
                if let Some(n) = needs {
                    self.out.push(' ');
                    self.fmt_needs(n);
                }
            }
            TypeKind::Refined { base, predicate } => {
                self.fmt_type(base);
                self.out.push_str(" where ");
                self.fmt_expr(predicate, ExprCtx::NoStruct);
            }
            TypeKind::Attributed { attrs, inner } => {
                for attr in attrs {
                    self.fmt_attr(attr, false);
                    self.out.push(' ');
                }
                self.fmt_type(inner);
            }
            TypeKind::Infer => self.out.push('_'),
            TypeKind::Error => self.out.push_str("/* error type */"),
        }
    }

}
