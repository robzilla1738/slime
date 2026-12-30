//! Formatting for module items, attributes and item bodies.

use super::*;

impl Formatter {
    pub(super) fn fmt_module(&mut self, module: &Module) {
        for doc in &module.inner_docs {
            let _ = writeln!(self.out, "//! {doc}");
        }
        if !module.inner_docs.is_empty() && (!module.attrs.is_empty() || !module.items.is_empty()) {
            self.out.push('\n');
        }
        for attr in &module.attrs {
            self.fmt_attr(attr, true);
            self.out.push('\n');
        }
        if !module.attrs.is_empty() && !module.items.is_empty() {
            self.out.push('\n');
        }
        for (i, item) in module.items.iter().enumerate() {
            if i > 0 {
                self.out.push('\n');
            }
            self.fmt_item(item);
        }
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.out.push('\n');
        }
    }

    pub(super) fn fmt_attr(&mut self, attr: &Attribute, is_module: bool) {
        self.out.push_str(if is_module { "@!" } else { "@" });
        self.out.push_str(&attr.name.name);
        if attr.has_parens || !attr.args.is_empty() {
            self.out.push('(');
            for (i, arg) in attr.args.iter().enumerate() {
                if i > 0 {
                    self.out.push_str(", ");
                }
                self.fmt_attr_arg(arg);
            }
            self.out.push(')');
        }
    }

    pub(super) fn fmt_attr_arg(&mut self, arg: &AttrArg) {
        if let (Some(name), Some(op)) = (&arg.name, arg.op) {
            let _ = write!(self.out, "{} {} ", name.name, op.as_str());
        }
        self.fmt_expr(&arg.value, ExprCtx::Normal);
    }

    pub(super) fn fmt_docs(&mut self, docs: &[String]) {
        for doc in docs {
            self.write_indent();
            if doc.is_empty() {
                self.out.push_str("///\n");
            } else {
                let _ = writeln!(self.out, "/// {doc}");
            }
        }
    }

    pub(super) fn fmt_vis(&mut self, vis: Visibility) {
        if vis.is_pub() {
            self.out.push_str("pub ");
        }
    }

    pub(super) fn fmt_item(&mut self, item: &Item) {
        self.fmt_docs(&item.docs);
        for attr in &item.attrs {
            self.write_indent();
            self.fmt_attr(attr, false);
            self.out.push('\n');
        }
        self.write_indent();
        self.fmt_vis(item.vis);
        match &item.kind {
            ItemKind::Mod(m) => self.fmt_mod(m),
            ItemKind::Use(u) => self.fmt_use(u, item.span),
            ItemKind::Fn(f) => self.fmt_fn(f),
            ItemKind::Struct(s) => self.fmt_struct(s),
            ItemKind::Enum(e) => self.fmt_enum(e),
            ItemKind::Trait(t) => self.fmt_trait(t),
            ItemKind::Impl(i) => self.fmt_impl(i),
            ItemKind::Capability(c) => self.fmt_capability(c),
            ItemKind::TypeAlias(t) => self.fmt_type_alias(t),
            ItemKind::Const(c) => self.fmt_const(c),
            ItemKind::Extern(e) => self.fmt_extern(e),
            ItemKind::Test(t) => self.fmt_test(t),
            ItemKind::Error(_) => self.out.push_str("/* syntax error */\n"),
        }
    }

    pub(super) fn fmt_mod(&mut self, m: &ModItem) {
        let _ = write!(self.out, "mod {}", m.name.name);
        if let Some(body) = &m.body {
            self.out.push_str(" {\n");
            self.indent += 1;
            for (i, item) in body.iter().enumerate() {
                if i > 0 {
                    self.out.push('\n');
                }
                self.fmt_item(item);
            }
            self.indent -= 1;
            self.write_indent();
            self.out.push_str("}\n");
        } else {
            self.out.push('\n');
        }
    }

    pub(super) fn fmt_use(&mut self, u: &UseItem, span: Span) {
        self.out.push_str("use ");
        self.fmt_path(&u.path);
        if let Some(suffix) = &u.suffix {
            self.out.push('.');
            self.fmt_use_suffix(suffix, span);
        } else if let Some(alias) = &u.alias {
            self.out.push_str(" as ");
            self.out.push_str(&alias.name);
        }
        self.out.push('\n');
    }

    pub(super) fn fmt_use_suffix(&mut self, suffix: &UseSuffix, span: Span) {
        match suffix {
            UseSuffix::Glob(_) => self.out.push('*'),
            UseSuffix::Group(trees) => {
                self.fmt_braced_list(trees.len(), false, span, |f, i| f.fmt_use_tree(&trees[i]));
            }
        }
    }

    // Render each element once, including nested lists. Keep its final
    // indentation if any element spans lines or the compact form is too wide.
    pub(super) fn fmt_braced_list(&mut self, count: usize, padded: bool, span: Span, mut item: impl FnMut(&mut Self, usize)) {
        const WIDTH: usize = 100;
        self.out.push('{');
        if count == 0 {
            self.out.push('}');
            return;
        }
        let start = self.out.len();
        let column = self.out.rsplit('\n').next().unwrap_or_default().chars().count();
        let mut width = column + 1 + 2 * usize::from(padded);
        self.indent += 1;
        for i in 0..count {
            self.out.push('\n');
            self.write_indent();
            let begin = self.out.len();
            item(self, i);
            let text = &self.out[begin..];
            if text.contains('\n') {
                width = WIDTH + 1;
            } else if width <= WIDTH {
                width += text.chars().count() + 2 * usize::from(i > 0);
            }
            self.out.push(',');
        }
        self.indent -= 1;
        let i = self.comment_offsets.partition_point(|&start| start < span.start);
        if width <= WIDTH && !self.comment_offsets.get(i).is_some_and(|&start| start < span.end) {
            let compact = self.out[start..].lines().skip(1)
                .map(|s| s.strip_suffix(',').unwrap_or(s).trim_start()).collect::<Vec<_>>().join(", ");
            self.out.truncate(start);
            if padded { self.out.push(' '); }
            self.out.push_str(&compact);
            if padded { self.out.push(' '); }
        } else {
            self.out.push('\n');
            self.write_indent();
        }
        self.out.push('}');
    }

    pub(super) fn fmt_use_tree(&mut self, tree: &UseTree) {
        for (i, seg) in tree.segments.iter().enumerate() {
            if i > 0 {
                self.out.push('.');
            }
            self.out.push_str(&seg.name);
        }
        if let Some(suffix) = &tree.suffix {
            self.out.push('.');
            self.fmt_use_suffix(suffix, tree.span);
        } else if let Some(alias) = &tree.alias {
            self.out.push_str(" as ");
            self.out.push_str(&alias.name);
        }
    }

    pub(super) fn fmt_fn(&mut self, f: &FnItem) {
        let _ = write!(self.out, "fn {}", f.name.name);
        self.fmt_generic_params(&f.generics);
        self.out.push('(');
        for (i, param) in f.params.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            self.fmt_param(param);
        }
        self.out.push(')');
        if let Some(ret) = &f.ret {
            self.out.push_str(" -> ");
            self.fmt_type(ret);
        }
        if let Some(from) = &f.from_clause {
            self.out.push(' ');
            self.fmt_from_clause(from);
        }
        if let Some(needs) = &f.needs {
            self.out.push(' ');
            self.fmt_needs(needs);
        }
        if let Some(wc) = &f.where_clause {
            self.out.push(' ');
            self.fmt_where_clause(wc);
        }
        if !f.contracts.is_empty() {
            self.indent += 1;
            for clause in &f.contracts {
                self.out.push('\n');
                self.write_indent();
                self.out.push_str(clause.kind.as_str());
                self.out.push(' ');
                if let Some(binder) = &clause.binder {
                    let _ = write!(self.out, "|{}| ", binder.name);
                }
                self.fmt_expr(&clause.expr, ExprCtx::Normal);
            }
            self.indent -= 1;
            if let Some(body) = &f.body {
                self.out.push('\n');
                self.write_indent();
                self.fmt_block(body);
                self.out.push('\n');
            } else {
                self.out.push('\n');
            }
        } else if let Some(body) = &f.body {
            self.out.push(' ');
            self.fmt_block(body);
            self.out.push('\n');
        } else {
            self.out.push('\n');
        }
    }

    pub(super) fn fmt_generic_params(&mut self, params: &[GenericParam]) {
        if params.is_empty() {
            return;
        }
        self.out.push('<');
        for (i, gp) in params.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            match gp {
                GenericParam::Type {
                    name,
                    bounds,
                    default,
                    ..
                } => {
                    self.out.push_str(&name.name);
                    if !bounds.is_empty() {
                        self.out.push_str(": ");
                        self.fmt_bounds(bounds);
                    }
                    if let Some(def) = default {
                        self.out.push_str(" = ");
                        self.fmt_type(def);
                    }
                }
                GenericParam::Const {
                    name, ty, default, ..
                } => {
                    let _ = write!(self.out, "const {}: ", name.name);
                    self.fmt_type(ty);
                    if let Some(def) = default {
                        self.out.push_str(" = ");
                        self.fmt_expr(def, ExprCtx::NoStruct);
                    }
                }
            }
        }
        self.out.push('>');
    }

    pub(super) fn fmt_bounds(&mut self, bounds: &[TypeExpr]) {
        for (i, b) in bounds.iter().enumerate() {
            if i > 0 {
                self.out.push_str(" + ");
            }
            self.fmt_type(b);
        }
    }

    pub(super) fn fmt_param(&mut self, p: &Param) {
        for attr in &p.attrs {
            self.fmt_attr(attr, false);
            self.out.push(' ');
        }
        match p.mode {
            ParamMode::Read => {}
            ParamMode::Mut => self.out.push_str("mut "),
            ParamMode::Take => self.out.push_str("take "),
        }
        self.out.push_str(&p.name.name);
        if let Some(ty) = &p.ty {
            self.out.push_str(": ");
            self.fmt_type(ty);
        }
        if let Some(from) = &p.from_clause {
            self.out.push(' ');
            self.fmt_from_clause(from);
        }
        if let Some(r) = &p.refinement {
            self.out.push_str(" where ");
            self.fmt_expr(r, ExprCtx::NoStruct);
        }
        if let Some(def) = &p.default {
            self.out.push_str(" = ");
            self.fmt_expr(def, ExprCtx::Normal);
        }
    }

    pub(super) fn fmt_from_clause(&mut self, from: &FromClause) {
        self.out.push_str("from ");
        for (i, src) in from.sources.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            self.out.push_str(&src.name);
        }
    }

    pub(super) fn fmt_needs(&mut self, needs: &NeedsClause) {
        self.out.push_str("uses { ");
        for (i, cap) in needs.capabilities.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            self.fmt_path(cap);
        }
        self.out.push_str(" }");
    }

    pub(super) fn fmt_where_clause(&mut self, wc: &WhereClause) {
        self.out.push_str("where ");
        for (i, pred) in wc.predicates.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            match pred {
                WherePredicate::TypeBound { ty, bounds, .. } => {
                    self.fmt_type(ty);
                    self.out.push_str(": ");
                    self.fmt_bounds(bounds);
                }
                WherePredicate::Refinement { expr, .. } => {
                    self.fmt_expr(expr, ExprCtx::NoStruct);
                }
            }
        }
    }

    pub(super) fn fmt_struct(&mut self, s: &StructItem) {
        if s.is_view {
            self.out.push_str("view ");
        }
        let _ = write!(self.out, "struct {}", s.name.name);
        self.fmt_generic_params(&s.generics);
        if let Some(wc) = &s.where_clause {
            self.out.push(' ');
            self.fmt_where_clause(wc);
        }
        match &s.body {
            StructBody::Named(fields) => {
                if fields.is_empty() {
                    self.out.push_str(" {}\n");
                } else {
                    self.out.push_str(" {\n");
                    self.indent += 1;
                    for field in fields {
                        self.fmt_struct_field(field);
                    }
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                }
            }
            StructBody::Tuple(fields) => {
                self.out.push('(');
                self.fmt_tuple_fields(fields);
                self.out.push_str(")\n");
            }
            StructBody::Unit => self.out.push('\n'),
        }
    }

    pub(super) fn fmt_struct_field(&mut self, field: &StructField) {
        self.fmt_docs(&field.docs);
        for attr in &field.attrs {
            self.write_indent();
            self.fmt_attr(attr, false);
            self.out.push('\n');
        }
        self.write_indent();
        self.fmt_vis(field.vis);
        let _ = write!(self.out, "{}: ", field.name.name);
        self.fmt_type(&field.ty);
        if let Some(r) = &field.refinement {
            self.out.push_str(" where ");
            self.fmt_expr(r, ExprCtx::NoStruct);
        }
        if let Some(def) = &field.default {
            self.out.push_str(" = ");
            self.fmt_expr(def, ExprCtx::Normal);
        }
        self.out.push_str(",\n");
    }

    pub(super) fn fmt_tuple_fields(&mut self, fields: &[TupleField]) {
        for (i, f) in fields.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            for attr in &f.attrs {
                self.fmt_attr(attr, false);
                self.out.push(' ');
            }
            self.fmt_vis(f.vis);
            self.fmt_type(&f.ty);
        }
    }

    pub(super) fn fmt_enum(&mut self, e: &EnumItem) {
        let _ = write!(self.out, "enum {}", e.name.name);
        self.fmt_generic_params(&e.generics);
        if let Some(wc) = &e.where_clause {
            self.out.push(' ');
            self.fmt_where_clause(wc);
        }
        if e.variants.is_empty() {
            self.out.push_str(" {}\n");
            return;
        }
        self.out.push_str(" {\n");
        self.indent += 1;
        for v in &e.variants {
            self.fmt_enum_variant(v);
        }
        self.indent -= 1;
        self.write_indent();
        self.out.push_str("}\n");
    }

    pub(super) fn fmt_enum_variant(&mut self, v: &EnumVariant) {
        self.fmt_docs(&v.docs);
        for attr in &v.attrs {
            self.write_indent();
            self.fmt_attr(attr, false);
            self.out.push('\n');
        }
        self.write_indent();
        self.out.push_str(&v.name.name);
        match &v.kind {
            EnumVariantKind::Unit => {}
            EnumVariantKind::Tuple(fields) => {
                self.out.push('(');
                self.fmt_tuple_fields(fields);
                self.out.push(')');
            }
            EnumVariantKind::Struct(fields) => {
                if fields.is_empty() {
                    self.out.push_str(" {}");
                } else {
                    self.out.push_str(" {\n");
                    self.indent += 1;
                    for field in fields {
                        self.fmt_struct_field(field);
                    }
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push('}');
                }
            }
        }
        if let Some(disc) = &v.discriminant {
            self.out.push_str(" = ");
            self.fmt_expr(disc, ExprCtx::Normal);
        }
        self.out.push_str(",\n");
    }

    pub(super) fn fmt_trait(&mut self, t: &TraitItem) {
        let _ = write!(self.out, "trait {}", t.name.name);
        self.fmt_generic_params(&t.generics);
        if !t.supertraits.is_empty() {
            self.out.push_str(": ");
            self.fmt_bounds(&t.supertraits);
        }
        if let Some(wc) = &t.where_clause {
            self.out.push(' ');
            self.fmt_where_clause(wc);
        }
        if t.items.is_empty() {
            self.out.push_str(" {}\n");
            return;
        }
        self.out.push_str(" {\n");
        self.indent += 1;
        for (i, item) in t.items.iter().enumerate() {
            if i > 0 {
                self.out.push('\n');
            }
            self.fmt_item(item);
        }
        self.indent -= 1;
        self.write_indent();
        self.out.push_str("}\n");
    }

    pub(super) fn fmt_impl(&mut self, imp: &ImplItem) {
        self.out.push_str("impl");
        self.fmt_generic_params(&imp.generics);
        self.out.push(' ');
        if let Some(tr) = &imp.trait_ref {
            self.fmt_type(tr);
            self.out.push_str(" for ");
        }
        self.fmt_type(&imp.target);
        if let Some(wc) = &imp.where_clause {
            self.out.push(' ');
            self.fmt_where_clause(wc);
        }
        if imp.items.is_empty() {
            self.out.push_str(" {}\n");
            return;
        }
        self.out.push_str(" {\n");
        self.indent += 1;
        for (i, item) in imp.items.iter().enumerate() {
            if i > 0 {
                self.out.push('\n');
            }
            self.fmt_item(item);
        }
        self.indent -= 1;
        self.write_indent();
        self.out.push_str("}\n");
    }

    pub(super) fn fmt_capability(&mut self, c: &CapabilityItem) {
        let _ = write!(self.out, "capability {}", c.name.name);
        if c.items.is_empty() {
            self.out.push_str(" {}\n");
            return;
        }
        self.out.push_str(" {\n");
        self.indent += 1;
        for item in &c.items {
            self.fmt_item(item);
        }
        self.indent -= 1;
        self.write_indent();
        self.out.push_str("}\n");
    }

    pub(super) fn fmt_type_alias(&mut self, t: &TypeAliasItem) {
        let _ = write!(self.out, "type {}", t.name.name);
        self.fmt_generic_params(&t.generics);
        if !t.bounds.is_empty() {
            self.out.push_str(": ");
            self.fmt_bounds(&t.bounds);
        }
        if let Some(wc) = &t.where_clause {
            self.out.push(' ');
            self.fmt_where_clause(wc);
        }
        if let Some(ty) = &t.ty {
            self.out.push_str(" = ");
            self.fmt_type(ty);
        }
        self.out.push('\n');
    }

    pub(super) fn fmt_const(&mut self, c: &ConstItem) {
        let _ = write!(self.out, "const {}: ", c.name.name);
        self.fmt_type(&c.ty);
        if let Some(val) = &c.value {
            self.out.push_str(" = ");
            self.fmt_expr(val, ExprCtx::Normal);
        }
        self.out.push('\n');
    }

    pub(super) fn fmt_extern(&mut self, e: &ExternItem) {
        self.out.push_str("extern");
        if let Some(abi) = &e.abi {
            self.out.push(' ');
            write_escaped_string(&mut self.out, abi);
        }
        if e.is_block {
            self.out.push_str(" {\n");
            self.indent += 1;
            for item in &e.items {
                self.fmt_item(item);
            }
            self.indent -= 1;
            self.write_indent();
            self.out.push_str("}\n");
        } else if let Some(first) = e.items.first() {
            self.out.push(' ');
            if let ItemKind::Fn(f) = &first.kind {
                self.fmt_fn(f);
            }
        } else {
            self.out.push('\n');
        }
    }

    pub(super) fn fmt_test(&mut self, t: &TestItem) {
        self.out.push_str("test ");
        write_escaped_string(&mut self.out, &t.name);
        if !t.params.is_empty() {
            self.out.push_str(" (forall ");
            for (i, p) in t.params.iter().enumerate() {
                if i > 0 {
                    self.out.push_str(", ");
                }
                self.out.push_str(&p.name.name);
                self.out.push_str(": ");
                self.fmt_type(&p.ty);
            }
            self.out.push(')');
        }
        if let Some(needs) = &t.needs {
            self.out.push(' ');
            self.fmt_needs(needs);
        }
        if let Some(fixture) = &t.replay {
            self.out.push_str(" replay ");
            write_escaped_string(&mut self.out, fixture);
        }
        if let Some(expected) = &t.releases {
            self.out.push_str(" releases ");
            write_escaped_string(&mut self.out, expected);
        }
        self.out.push(' ');
        self.fmt_block(&t.body);
        self.out.push('\n');
    }

}
