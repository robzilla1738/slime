//! Lower source trait bodies to Slime inherent methods. Dispatch still
//! evaluates the source receiver exactly once.
use super::{BloodCtx, TypeExpr};
use crate::blood::ast::ImplDecl;
impl BloodCtx<'_> {
    pub(super) fn standard_impl(&mut self, decl: &ImplDecl) -> bool {
        if !matches!(
            decl.trait_name.as_deref(),
            Some("std.Eq" | "std.Hash" | "std.Show" | "std.Default" | "std.Ord")
        ) {
            return false;
        }
        let name = self.fmt_type(&decl.target);
        if decl.trait_name.as_deref() == Some("std.Ord") {
            self.declare(
                "ordering",
                "@copy\npub enum Ordering { Less, Equal, Greater }",
            );
        }
        for method in &decl.methods {
            let mut f = method.clone();
            f.is_pub = true;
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
            self.index_item(&crate::blood::ast::Item::Fn(f.clone()), None);
            self.emit_fn(&f, false);
        }
        true
    }
}

use super::{intrinsics::path, Expr};
impl BloodCtx<'_> {
    pub(super) fn standard_call(
        &mut self,
        callee: &Expr,
        types: &[TypeExpr],
        args: &[(bool, bool, Expr)],
    ) -> Option<String> {
        let full = path(callee)?;
        match (full.as_str(), args) {
            ("std.Hash.hash", [key]) => Some(format!("{}.hash()", self.render_expr(&key.2, None))),
            ("std.Ord.cmp", [a, b]) => Some(format!(
                "{}.cmp({})",
                self.render_expr(&a.2, None),
                self.render_expr(&b.2, None)
            )),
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
            ("std.slice.sort" | "std.slice.sort_unstable", [data]) if types.len() == 1 => {
                let elem = self.fmt_type(&types[0]);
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
        let id = format!("_blood_clone_{}", safe_ident(ty));
        let call = format!("{id}({value})");
        if ty == "String" {
            return format!("{value}.clone()");
        }
        if self.helpers.contains_key(&id) || !self.cloning.insert(id.clone()) {
            return call;
        }
        let body = if let Some(elem) = ty.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')) {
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
                    .map(|(t, a)| self.clone_value(&self.fmt_type(t), a))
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
        {name} {{ heads: Map.new(), keys: Vec.new(), values: Vec.new(), next: Vec.new() }}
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
