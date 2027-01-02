//! Lower source trait bodies to Slime inherent methods. Dispatch still
//! evaluates the source receiver exactly once.
use super::{BloodCtx, TypeExpr};
use crate::blood::ast::ImplDecl;
impl BloodCtx<'_> {
    pub(super) fn standard_impl(&mut self, decl: &ImplDecl) -> bool {
        if !matches!(
            decl.trait_name.as_deref(),
            Some("std.Json" | "std.Eq" | "std.Hash" | "std.Show" | "std.Default" | "std.Ord" | "std.crypto.Wipe")
        ) {
            return false;
        }
        let name = self.fmt_type(&decl.target);
        if decl.trait_name.as_deref() == Some("std.Eq") {
            self.equality.insert(name.clone());
        }
        if decl.trait_name.as_deref() == Some("std.Ord") {
            self.declare(
                "ordering",
                "@copy\npub enum Ordering { Less, Equal, Greater }",
            );
        }
        if decl.trait_name.as_deref() == Some("std.Eq") {
            self.equality.insert(name.clone());
        }
        if decl.trait_name.as_deref() == Some("std.Ord") {
            self.declare("ordering_reverse","impl Ordering { pub fn reverse(self) -> Ordering { match self { .Less => .Greater, .Greater => .Less, .Equal => .Equal } } }");
        }
        if decl.trait_name.as_deref() == Some("std.Json") {
            self.declare_pull();
            let size = self.packed_sizes.get(&name).copied().unwrap_or(24);
            let gens = super::type_args(&decl.generics);
            let prev = self.current_impl_target.replace(name.clone());
            self.em.writeln(&format!("impl{gens} Json for {name} {{"));
            self.em.indent += 1;
            self.em.writeln(&format!("fn json_size(self) -> u64 {{ {size}u64 }}"));
            let mut from_method = None;
            let mut extras = Vec::new();
            for method in &decl.methods {
                let mut f = method.clone();
                f.is_pub = true;
                for ty in f
                    .params
                    .iter_mut()
                    .filter_map(|p| p.ty.as_mut())
                    .chain(f.ret_ty.iter_mut())
                {
                    if matches!(ty, TypeExpr::Path { segments, .. } if segments.len() == 1 && segments[0] == "Self") {
                        *ty = decl.target.clone();
                    }
                }
                if method.name == "to_json" {
                    self.emit_fn(&f, Some(&name));
                } else if method.name == "from_json" {
                    from_method = Some(f);
                } else {
                    extras.push(f);
                }
            }
            self.em.indent -= 1;
            self.em.writeln("}");
            if let Some(f) = from_method {
                self.em.writeln(&format!("impl{gens} FromJson for {name} {{"));
                self.em.indent += 1;
                self.emit_fn(&f, Some(&name));
                self.em.indent -= 1;
                self.em.writeln("}");
            }
            for mut f in extras {
                f.name = format!("{name}.{}", f.name);
                self.index_item(&crate::blood::ast::Item::Fn(f.clone()), None);
                self.emit_fn(&f, None);
            }
            self.current_impl_target = prev;
            return true;
        }
        for method in &decl.methods {
            let mut f = method.clone();
            f.is_pub = true;
            if decl.trait_name.as_deref() == Some("std.Ord")
                && f.name == "cmp"
                && self.own.contains(&format!("{name}.cmp"))
            {
                f.name = "_blood_order_cmp".into();
            }
            f.name = format!("{name}.{}", f.name);
            for ty in f
                .params
                .iter_mut()
                .filter_map(|p| p.ty.as_mut())
                .chain(f.ret_ty.iter_mut())
            {
                if matches!(ty,TypeExpr::Path{segments,..} if segments.len()==1 && segments[0]=="Self")
                {
                    *ty = decl.target.clone();
                }
            }
            if decl.trait_name.as_deref() == Some("std.Show") && method.name == "show" {
                if let Some(p) = f.params.get_mut(1) {
                    if p.is_mut && matches!(&p.ty, Some(TypeExpr::Path { segments, .. }) if segments.len() == 1 && segments[0] == "str") {
                        p.ty = Some(TypeExpr::Path { segments: vec!["String".into()], args: vec![] });
                    }
                }
            }
            self.index_item(&crate::blood::ast::Item::Fn(f.clone()), None);
            self.emit_fn(&f, None);
        }
        true
    }
}

use super::{intrinsics::path, Expr};
impl BloodCtx<'_> {
    pub(super) fn vector_sort(&mut self, elem: &str) -> String {
        let name = format!("_blood_sort_{elem}");
        self.declare(
            &name,
            &format!(
                "fn {name}(mut items:Vec<{elem}>) {{
    for i in 1usize..items.len() {{
        let mut j=i
        while j > 0usize && items[j].cmp(items[j - 1usize]) == .Less {{
            items.swap(j, j - 1usize)
            j -= 1usize
        }}
    }}
}}"
            ),
        );
        name
    }
    pub(super) fn declare_slice_eq(&mut self) {
        self.declare(
            "eq_slice",
            "fn _blood_eq_slice<T: Copy + Eq>(a: [T], b: [T]) -> bool {
    if a.len() != b.len() { return false }
    for i in 0usize..a.len() { if a[i] != b[i] { return false } }
    true
}",
        );
    }

    pub(super) fn standard_call(
        &mut self,
        callee: &Expr,
        types: &[TypeExpr],
        args: &[(bool, bool, Expr)],
    ) -> Option<String> {
        let full = path(callee)?;
        match (full.as_str(), args) {
            ("std.mem.take", [(true, _, slot)]) => {
                let ty = self.infer_expr_type(slot)?;
                self.declare(
                    "take",
                    "fn _blood_take<T>(mut slot: T, take initial: T) -> T {
    let mut old = initial
    swap(mut slot, mut old)
    old
}",
                );
                Some(format!(
                    "_blood_take(mut {}, {ty}.default())",
                    self.render_expr(slot, None)
                ))
            }
            ("std.slice.copy_from", [(true, _, dst), (_, _, src)]) => {
                self.declare(
                    "copy_into",
                    "fn _blood_copy_into<T: Copy>(mut dst: [T], src: [T]) -> u64 {
    let n = if dst.len() < src.len() { dst.len() } else { src.len() }
    for i in 0usize..n { dst[i] = src[i] }
    n.to_u64()
}",
                );
                Some(format!(
                    "_blood_copy_into(mut {}, {})",
                    self.mutable_argument(dst, None),
                    self.render_expr(src, None)
                ))
            }
            ("std.slice.eq", [a, b]) => {
                self.declare_slice_eq();
                Some(format!(
                    "_blood_eq_slice({}, {})",
                    self.render_expr(&a.2, None),
                    self.render_expr(&b.2, None)
                ))
            }
            ("std.mem.size_of", []) if types.len() == 1 => {
                let ty = self.fmt_type(&types[0]);
                let width = self.type_layout(&types[0]).map(|(w, _)| w);
                if width.is_none() && self.json_params.contains(&ty) {
                    if let Some(var) = self.local_types.iter().rev().find_map(|scope| {
                        scope.iter().find_map(|(k, v)| (v == &ty).then(|| k.clone()))
                    }) {
                        return Some(format!("{var}.json_size()"));
                    }
                }
                if width.is_none() {
                    self.em.diag(
                        "M_BLOOD_LAYOUT",
                        callee.line(),
                        "unresolved or target-dependent layout",
                    );
                }
                width.map(|n| format!("{n}u64"))
            }
            ("std.Hash.hash", [key]) => Some(format!("{}.hash()", self.render_expr(&key.2, None))),
            ("std.Ord.unordered", [a]) => {
                Some(format!("{}.unordered()", self.render_expr(&a.2, None)))
            }
            ("std.Ord.cmp", [a, b]) => {
                let ty = self
                    .infer_expr_type(&a.2)
                    .or_else(|| self.infer_expr_type(&b.2))
                    .unwrap_or_default();
                let lhs = self.render_expr(&a.2, None);
                let rhs = self.render_expr(&b.2, None);
                if super::is_int_type_name(&ty) {
                    let name = format!("_blood_order_{ty}");
                    self.declare(&name,&format!("fn {name}(a: {ty}, b: {ty}) -> Ordering {{ if a < b {{ .Less }} else if a > b {{ .Greater }} else {{ .Equal }} }}"));
                    return Some(format!("{name}({lhs}, {rhs})"));
                }
                let method = if self.own.contains(&format!("{ty}.cmp")) {
                    "_blood_order_cmp"
                } else {
                    "cmp"
                };
                Some(format!("{lhs}.{method}({rhs})"))
            }
            ("std.Show.show", [value, dst]) => Some(format!(
                "{}.show(mut {})",
                self.render_expr(&value.2, None),
                self.render_expr(&dst.2, None)
            )),
            ("std.hash.fnv1a", [bytes]) => {
                self.declare(
                    "fnv1a",
                    "fn _blood_fnv1a(bytes: [u8]) -> u64 {
    let mut h = 14695981039346656037u64
    for i in 0usize..bytes.len() {
        h = (h ^ bytes[i].to_u64()).wrapping_mul(1099511628211u64)
    }
    h
}",
                );
                Some(format!(
                    "_blood_fnv1a({})",
                    self.render_expr(&bytes.2, Some("[u8]"))
                ))
            }
            ("std.slice.sort_by" | "std.slice.sort_unstable_by", [data, cmp]) if data.0 => {
                let Expr::Closure { params, body, .. } = &cmp.2 else {
                    return None;
                };
                let ty = self.infer_expr_type(&data.2)?;
                let elem = ty.strip_prefix('[')?.strip_suffix(']')?;
                let mut scope = std::collections::BTreeMap::new();
                let args = params
                    .iter()
                    .map(|p| {
                        super::bind_match_pat_type(p, Some(elem), &mut scope);
                        self.render_pattern(p)
                    })
                    .collect::<Vec<_>>();
                self.declare(
                    "ordering",
                    "@copy\npub enum Ordering { Less, Equal, Greater }",
                );
                self.local_types.push(scope);
                let comparison = self.render_inline_block(body);
                self.local_types.pop();
                let recv = self.render_expr(&data.2, None);
                Some(format!("{{ let mut _blood_window: mut [{elem}] = {recv}\n_blood_window.sort_by(|{}| {{ ({{ {comparison} }}) == Ordering.Less }}) }}",args.join(", ")))
            }
            ("std.slice.sort" | "std.slice.sort_unstable", [data]) if types.len() == 1 => {
                let elem = self.fmt_type(&types[0]);
                let name = self.vector_sort(&elem);
                Some(format!("{name}(mut {})", self.render_expr(&data.2, None)))
            }
            _ => None,
        }
    }
}

use super::safe_ident;
use crate::blood::ast::EnumDecl;

impl BloodCtx<'_> {
    pub(super) fn unit_hash(&mut self, en: &EnumDecl) {
        if !en.attrs.iter().any(|a| {
            a.name == "derive"
                && a.args
                    .iter()
                    .any(|s| matches!(s.as_str(), "Hash" | "std.Hash"))
        }) || !en
            .variants
            .iter()
            .all(|v| v.tuple_fields.is_empty() && v.struct_fields.is_empty())
        {
            return;
        }
        let name = safe_ident(&en.name);
        let arms = en
            .variants
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let h = (14695981039346656037u64 ^ i as u64).wrapping_mul(1099511628211);
                format!(".{} => {h}u64", safe_ident(&v.name))
            })
            .collect::<Vec<_>>()
            .join(", ");
        self.declare(
            &format!("unit_hash_{name}"),
            &format!("impl {name} {{ pub fn hash(self) -> u64 {{ match self {{ {arms} }} }} }}"),
        );
    }

    pub(super) fn clone_value(&mut self, ty: &str, value: &str) -> String {
        if matches!(ty, "_BloodOptionalText" | "_BloodText") {
            return format!("{value}.duplicate()");
        }
        if let Some(elem) = ty.strip_prefix("Box<").and_then(|s| s.strip_suffix('>')) {
            let child = self.clone_value(elem, &format!("{value}.get()"));
            return format!("Box.new({child})");
        }
        let id = format!("_blood_clone_{}", safe_ident(ty));
        let call = format!("{id}({value})");
        if ty == "String" || ty == "BigInt" {
            return format!("{value}.clone()");
        }
        if self.helpers.contains_key(&id) || !self.cloning.insert(id.clone()) {
            return call;
        }
        let body = if let Some(elem) = ty.strip_prefix("Option<").and_then(|s| s.strip_suffix('>')) {
            let clone = self.clone_value(elem, "value");
            format!("match input {{ Some(value) => Some({clone}), None => None }}")
        } else if let Some(elem) = ty.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')) {
            let clone = self.clone_value(elem, "input[i]");
            format!("let mut output: {ty} = Vec.with_capacity(input.len())\nfor i in 0usize..input.len() {{ output.push({clone}) }}\noutput")
        } else if self.defaults.contains_key(ty) {
            let fields = self
                .struct_fields
                .iter()
                .filter(|((owner, _), _)| owner == ty)
                .map(|((_, field), t)| (field.clone(), t.clone()))
                .collect::<Vec<_>>();
            let values = fields
                .into_iter()
                .map(|(name, t)| {
                    format!("{name}: {}", self.clone_value(&t, &format!("input.{name}")))
                })
                .collect::<Vec<_>>();
            format!("{ty} {{ {} }}", values.join(", "))
        } else if let Some(en) = self.aggregates.get(ty).cloned() {
            let mut arms = vec![];
            for v in en.variants {
                let tag = safe_ident(&v.name);
                if !v.struct_fields.is_empty() {
                    let ids = v
                        .struct_fields
                        .iter()
                        .map(|f| safe_ident(&f.name))
                        .collect::<Vec<_>>();
                    let vals = v
                        .struct_fields
                        .iter()
                        .zip(&ids)
                        .map(|(f, n)| {
                            let clone = self.clone_value(&self.owned_type(&f.ty), n);
                            format!("{n}: {clone}")
                        })
                        .collect::<Vec<_>>();
                    arms.push(format!(
                        "{ty}.{tag} {{ {} }} => {ty}.{tag} {{ {} }}",
                        ids.join(", "),
                        vals.join(", ")
                    ));
                    continue;
                }
                if v.tuple_fields.is_empty() {
                    arms.push(format!(".{tag} => .{tag}"));
                    continue;
                }
                let vars = (0..v.tuple_fields.len())
                    .map(|i| format!("a{i}"))
                    .collect::<Vec<_>>();
                let vals = v
                    .tuple_fields
                    .iter()
                    .zip(&vars)
                    .map(|(t, a)| self.clone_value(&self.owned_type(t), a))
                    .collect::<Vec<_>>();
                arms.push(format!(
                    ".{tag}({}) => .{tag}({})",
                    vars.join(", "),
                    vals.join(", ")
                ));
            }
            format!("match input {{ {} }}", arms.join(", "))
        } else {
            self.cloning.remove(&id);
            return value.to_owned();
        };
        self.cloning.remove(&id);
        self.declare(&id, &format!("fn {id}(input: {ty}) -> {ty} {{ {body} }}"));
        call
    }

    pub(super) fn record_map(&mut self, ty: &str) -> Option<String> {
        let args = ty.strip_prefix("Map<")?.strip_suffix('>')?;
        let (key, val) = args.split_once(", ")?;
        if !self.equality.contains(key) || !super::is_int_type_name(val) {
            return None;
        }
        let name = format!("_BloodRecordMap_{key}_{val}");
        self.declare(
            &name,
            &format!(
                "struct {name} {{
    heads: Map<u64, usize>,
    keys: Vec<{key}>,
    values: Vec<{val}>,
    next: Vec<Option<usize>>,
}}
impl {name} {{
    fn new() -> {name} {{
        {name} {{ heads: Map.new(), keys: Vec.with_capacity(0usize), values: Vec.with_capacity(0usize), next: Vec.with_capacity(0usize) }}
    }}
    fn find(self, key: {key}, hash: u64) -> Option<usize> {{
        let mut at = self.heads.get(hash)
        loop {{
            let Some(i) = at else {{ return None }}
            if self.keys[i].eq(key) {{ return Some(i) }}
            at = self.next[i]
        }}
    }}
    fn get_cloned(self, key: {key}) -> Option<{val}> {{
        let Some(i) = self.find(key, key.hash()) else {{ return None }}
        Some(self.values[i])
    }}
    fn insert(mut self, take key: {key}, value: {val}) {{
        let hash = key.hash()
        if let Some(i) = self.find(key, hash) {{
            self.values[i] = value
            return
        }}
        let pos = self.keys.len()
        let old = self.heads.get(hash)
        self.heads.insert(hash, pos)
        self.keys.push(take key)
        self.values.push(value)
        self.next.push(old)
    }}
    fn len(self) -> usize {{ self.keys.len() }}
}}"
            ),
        );
        Some(name)
    }
}

fn scalar_width(ty: &str) -> Option<u64> {
    Some(match ty {
        "bool" | "u8" | "i8" => 1,
        "u16" | "i16" => 2,
        "u32" | "i32" | "f32" => 4,
        "u64" | "i64" | "f64" => 8,
        _ => return None,
    })
}
impl BloodCtx<'_> {
    /// Blood's codegen layout fixes slices at 16 bytes, aligned to 8 on
    /// both pointer widths. Default structs order these fields by decreasing
    /// alignment, while C representation retains declaration order.
    pub(super) fn index_layout(&mut self, st: &super::StructDecl, alias: Option<&str>) {
        if st.fields.is_empty()
            || st.attrs.iter().any(|a| {
                matches!(a.name.as_str(), "packed" | "align") || a.name == "repr" && a.args != ["C"]
            })
        {
            return;
        }
        self.pending_layouts.push((st.clone(), alias.map(str::to_owned)));
    }

    pub(super) fn index_enum_layout(&mut self, en: &EnumDecl, alias: Option<&str>) {
        if en.variants.is_empty()
            || en.attrs.iter().any(|a| {
                matches!(a.name.as_str(), "packed" | "align") || a.name == "repr" && a.args != ["C"]
            })
        {
            return;
        }
        self.pending_enum_layouts.push((en.clone(), alias.map(str::to_owned)));
    }

    pub(super) fn resolve_layouts(&mut self) {
        let pending = std::mem::take(&mut self.pending_layouts);
        let pending_enums = std::mem::take(&mut self.pending_enum_layouts);
        let aggregate_layout = |mut fields: Vec<(u64, u64)>, repr_c: bool| -> (u64, u64) {
            if !repr_c {
                fields.sort_by_key(|(_, alignment)| std::cmp::Reverse(*alignment));
            }
            let mut size = 0u64;
            let mut alignment = 1u64;
            for (width, align) in fields {
                size = size.next_multiple_of(align) + width;
                alignment = alignment.max(align);
            }
            (size.next_multiple_of(alignment), alignment)
        };
        loop {
            let before = self.packed_layouts.len();
            for (st, alias) in &pending {
                let key = safe_ident(alias.as_deref().unwrap_or(&st.name));
                if self.packed_layouts.contains_key(&key) {
                    continue;
                }
                let mut fields = Vec::with_capacity(st.fields.len());
                let mut resolved = true;
                for field in &st.fields {
                    let Some(layout) = self.type_layout(&field.ty) else {
                        resolved = false;
                        break;
                    };
                    fields.push(layout);
                }
                if !resolved {
                    continue;
                }
                let repr_c = st.attrs.iter().any(|a| a.name == "repr");
                let (total, alignment) = aggregate_layout(fields, repr_c);
                self.packed_layouts.insert(key.clone(), (total, alignment));
                self.packed_sizes.insert(key, total);
            }
            // Verified against Blood v0.0.27: unit enums use smallest 1/2/4-byte tag;
            // tagged enums place the tag before the max-aligned variant payload.
            for (en, alias) in &pending_enums {
                let key = safe_ident(alias.as_deref().unwrap_or(&en.name));
                if self.packed_layouts.contains_key(&key) {
                    continue;
                }
                let tag: u64 = if en.variants.len() <= 256 {
                    1
                } else if en.variants.len() <= 65536 {
                    2
                } else {
                    4
                };
                if en
                    .variants
                    .iter()
                    .all(|v| v.tuple_fields.is_empty() && v.struct_fields.is_empty())
                {
                    self.packed_layouts.insert(key.clone(), (tag, tag));
                    self.packed_sizes.insert(key, tag);
                    continue;
                }
                let repr_c = en.attrs.iter().any(|a| a.name == "repr");
                let mut max_payload = 0u64;
                let mut max_align = tag;
                let mut resolved = true;
                for variant in &en.variants {
                    let mut fields = Vec::new();
                    for ty in variant
                        .tuple_fields
                        .iter()
                        .chain(variant.struct_fields.iter().map(|f| &f.ty))
                    {
                        let Some(layout) = self.type_layout(ty) else {
                            resolved = false;
                            break;
                        };
                        fields.push(layout);
                    }
                    if !resolved {
                        break;
                    }
                    if !fields.is_empty() {
                        let (w, a) = aggregate_layout(fields, repr_c);
                        max_payload = max_payload.max(w);
                        max_align = max_align.max(a);
                    }
                }
                if !resolved {
                    continue;
                }
                let total = (tag.next_multiple_of(max_align) + max_payload).next_multiple_of(max_align);
                self.packed_layouts.insert(key.clone(), (total, max_align));
                self.packed_sizes.insert(key, total);
            }
            if self.packed_layouts.len() == before {
                break;
            }
        }
    }

    fn type_layout(&self, ty: &TypeExpr) -> Option<(u64, u64)> {
        match ty {
            TypeExpr::Slice(_) => Some((16, 8)),
            TypeExpr::Array(elem, len) => {
                let (w, a) = self.type_layout(elem)?;
                let n = len.parse::<u64>().ok()?;
                Some((w.next_multiple_of(a) * n, a))
            }
            TypeExpr::Path { segments, args }
                if segments.len() == 1 && segments[0] == "Option" && args.len() == 1 =>
            {
                let inner = self.fmt_type(&args[0]);
                // Verified against Blood v0.0.27: Option<bool> niche-packs into 1 byte,
                // Option<std.log.SpanId> niche-packs into 8 bytes (Meta = 56).
                if inner == "bool" {
                    return Some((1, 1));
                }
                if inner == "std.log.SpanId" || inner == "_BloodSpanId" {
                    return Some((8, 8));
                }
                let (w, a) = self.type_layout(&args[0])?;
                let align = a.max(1);
                Some(((1u64.next_multiple_of(align) + w).next_multiple_of(align), align))
            }
            _ => {
                let name = self.fmt_type(ty);
                match name.as_str() {
                    "_BloodTraceId" | "std.log.TraceId" => return Some((16, 8)),
                    "_BloodSpanId" | "std.log.SpanId" => return Some((8, 8)),
                    "_BloodSpanContext" | "std.log.SpanContext" => return Some((32, 8)),
                    _ => {}
                }
                if let Some(w) = scalar_width(&name) {
                    Some((w, w))
                } else {
                    self.packed_layouts.get(&safe_ident(&name)).copied()
                }
            }
        }
    }
}
