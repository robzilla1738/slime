//! Ordered `BTreeMap<K, V>` and `BTreeSet<K>` helpers backed by sorted parallel
//! arrays so Blood's deterministic key ordering is preserved without external crates.
use super::{intrinsics::path, safe_ident, BloodCtx, Expr, TypeExpr};

impl BloodCtx<'_> {
    pub(super) fn btree_map_type(&mut self, key: &str, val: &str) -> String {
        let owned_key = match key {
            "str" | "String" if self.compact_text => "_BloodText",
            "str" => "String",
            other => other,
        };
        let is_text = matches!(owned_key, "_BloodText" | "String");
        let is_bytes = owned_key == "Vec<u8>";
        let name_key = if is_text { "String" } else { owned_key };
        let name = format!(
            "_BloodBTreeMap_{}_{}",
            safe_ident(name_key),
            safe_ident(val)
        );
        let key_cmp = if is_text {
            self.declare(
                "cmp_str",
                "fn _blood_cmp_str(a: str, b: str) -> i32 {
    let ab = a.as_bytes()
    let bb = b.as_bytes()
    let m = if ab.len() < bb.len() { ab.len() } else { bb.len() }
    for i in 0usize..m {
        if ab[i] < bb[i] { return -1 }
        if ab[i] > bb[i] { return 1 }
    }
    if ab.len() < bb.len() { -1 } else if ab.len() > bb.len() { 1 } else { 0 }
}",
            );
            "_blood_cmp_str(self.keys[mid].as_str(), key)"
        } else if is_bytes {
            self.declare(
                "cmp_bytes",
                "fn _blood_cmp_bytes(a: [u8], b: [u8]) -> i32 {
    let m = if a.len() < b.len() { a.len() } else { b.len() }
    for i in 0usize..m {
        if a[i] < b[i] { return -1 }
        if a[i] > b[i] { return 1 }
    }
    if a.len() < b.len() { -1 } else if a.len() > b.len() { 1 } else { 0 }
}",
            );
            "_blood_cmp_bytes(self.keys[mid].as_slice(), key)"
        } else {
            "if self.keys[mid] < key { -1 } else if self.keys[mid] > key { 1 } else { 0 }"
        };
        let lookup_key = if is_text {
            "str"
        } else if is_bytes {
            "[u8]"
        } else {
            owned_key
        };
        let val_copy = if val == "str" || super::is_int_type_name(val) || super::is_float_type_name(val) || val == "bool" || self.copy_records.contains(val) {
            "Some(self.values[idx])".to_string()
        } else {
            let cloned = self.clone_value(val, "self.values[idx]");
            format!("Some({cloned})")
        };
        let get_view = if val.contains("str") || val.contains('[') {
            format!(
                "    fn get_view(self, key: {lookup_key}) -> Option<{val}> from self {{
        let (found, idx) = self.search(key)
        if found {{ Some(self.values[idx]) }} else {{ None }}
    }}\n"
            )
        } else {
            format!(
                "    fn get_view(self, key: {lookup_key}) -> Option<{val}> {{
        self.get(key)
    }}\n"
            )
        };
        let val_clone_fn = if val == "_BloodText" {
            "self.values[idx].duplicate()".to_owned()
        } else {
            self.clone_value(val, "self.values[idx]")
        };
        let get_body = if val_clone_fn == "self.values[idx]" {
            val_copy
        } else {
            format!("Some({val_clone_fn})")
        };
        let key_dup = if owned_key == "_BloodText" {
            "_BloodText.from_str(key)".to_owned()
        } else if owned_key == "String" {
            "String.from(key)".to_owned()
        } else if is_bytes {
            "let mut _bk: Vec<u8> = Vec.with_capacity(key.len()); for _i in 0usize..key.len() { _bk.push(key[_i]) }; _bk".to_owned()
        } else {
            "key".to_owned()
        };
        let insert_key_param = if is_text {
            "key: _BloodText".to_owned()
        } else {
            format!("take key: {owned_key}")
        };
        let insert_key_param = if owned_key == "String" {
            "take key: String".to_owned()
        } else if owned_key == "_BloodText" {
            "take key: _BloodText".to_owned()
        } else {
            insert_key_param
        };
        let insert_search_arg = if is_text {
            "key.as_str()"
        } else if is_bytes {
            "key.as_slice()"
        } else {
            "key"
        };
        let insert_key_push = if owned_key == "_BloodText" || owned_key == "String" || is_bytes {
            "take key"
        } else {
            "key"
        };
        let val_is_noncopy = matches!(val, "_BloodText" | "String")
            || val.starts_with("Vec<")
            || (!super::is_int_type_name(val)
                && !super::is_float_type_name(val)
                && val != "bool"
                && val != "str"
                && !self.copy_records.contains(val));
        let val_param = if val_is_noncopy {
            format!("take value: {val}")
        } else {
            format!("value: {val}")
        };
        let val_push = if val_is_noncopy { "take value" } else { "value" };
        let empty_val = if val == "u64" { "0u64" } else { "" };
        let _ = (key_dup, empty_val);
        let shift_insert = format!(
            "        self.keys.push({insert_key_push})
        self.values.push({val_push})
        let mut i = self.keys.len() - 1usize
        while i > idx {{
            self.keys.swap(i, i - 1usize)
            self.values.swap(i, i - 1usize)
            i -= 1usize
        }}"
        );
        self.declare(
            &name,
            &format!(
                "struct {name} {{
    keys: Vec<{owned_key}>,
    values: Vec<{val}>,
}}
impl {name} {{
    fn new() -> {name} {{
        {name} {{ keys: Vec.with_capacity(0usize), values: Vec.with_capacity(0usize) }}
    }}
    fn len(self) -> usize {{ self.keys.len() }}
    fn is_empty(self) -> bool {{ self.keys.len() == 0usize }}
    fn search(self, key: {lookup_key}) -> (bool, usize) {{
        let mut lo = 0usize
        let mut hi = self.keys.len()
        while lo < hi {{
            let mid = lo + ((hi - lo) >> 1u32)
            let c = {key_cmp}
            if c == 0 {{ return (true, mid) }}
            if c < 0 {{ lo = mid + 1usize }} else {{ hi = mid }}
        }}
        (false, lo)
    }}
    fn get(self, key: {lookup_key}) -> Option<{val}> {{
        let (found, idx) = self.search(key)
        if found {{ {get_body} }} else {{ None }}
    }}
{get_view}    fn contains(self, key: {lookup_key}) -> bool {{
        let (found, _) = self.search(key)
        found
    }}
    fn insert(mut self, {insert_key_param}, {val_param}) {{
        let (found, idx) = self.search({insert_search_arg})
        if found {{ self.values[idx] = value; return }}
{shift_insert}
    }}
    fn remove(mut self, key: {lookup_key}) -> Option<{val}> {{
        let (found, idx) = self.search(key)
        if !found {{ return None }}
        let _ = self.keys.remove(idx)
        self.values.remove(idx)
    }}
}}"
            ),
        );
        name
    }

    pub(super) fn btree_set_type(&mut self, key: &str) -> String {
        let owned_key = match key {
            "str" | "String" if self.compact_text => "_BloodText",
            "str" => "String",
            other => other,
        };
        let is_text = matches!(owned_key, "_BloodText" | "String");
        let name_key = if is_text { "String" } else { owned_key };
        let name = format!("_BloodBTreeSet_{}", safe_ident(name_key));
        let key_cmp = if is_text {
            self.declare(
                "cmp_str",
                "fn _blood_cmp_str(a: str, b: str) -> i32 {
    let ab = a.as_bytes()
    let bb = b.as_bytes()
    let m = if ab.len() < bb.len() { ab.len() } else { bb.len() }
    for i in 0usize..m {
        if ab[i] < bb[i] { return -1 }
        if ab[i] > bb[i] { return 1 }
    }
    if ab.len() < bb.len() { -1 } else if ab.len() > bb.len() { 1 } else { 0 }
}",
            );
            "_blood_cmp_str(self.items[mid].as_str(), key)"
        } else {
            "if self.items[mid] < key { -1 } else if self.items[mid] > key { 1 } else { 0 }"
        };
        let lookup_key = if is_text { "str" } else { owned_key };
        let insert_body = if owned_key == "_BloodText" {
            "let (found, idx) = self.search(key)\n        if found { return false }\n        self.items.push(_BloodText.from_str(key))"
        } else if owned_key == "String" {
            "let (found, idx) = self.search(key)\n        if found { return false }\n        self.items.push(String.from(key))"
        } else {
            "let (found, idx) = self.search(key)\n        if found { return false }\n        self.items.push(key)"
        };
        self.declare(
            &name,
            &format!(
                "struct {name} {{
    items: Vec<{owned_key}>,
}}
impl {name} {{
    fn new() -> {name} {{
        {name} {{ items: Vec.with_capacity(0usize) }}
    }}
    fn len(self) -> usize {{ self.items.len() }}
    fn is_empty(self) -> bool {{ self.items.len() == 0usize }}
    fn search(self, key: {lookup_key}) -> (bool, usize) {{
        let mut lo = 0usize
        let mut hi = self.items.len()
        while lo < hi {{
            let mid = lo + ((hi - lo) >> 1u32)
            let c = {key_cmp}
            if c == 0 {{ return (true, mid) }}
            if c < 0 {{ lo = mid + 1usize }} else {{ hi = mid }}
        }}
        (false, lo)
    }}
    fn contains(self, key: {lookup_key}) -> bool {{
        let (found, _) = self.search(key)
        found
    }}
    fn insert(mut self, key: {lookup_key}) -> bool {{
        {insert_body}
        let mut i = self.items.len() - 1usize
        while i > idx {{
            self.items.swap(i, i - 1usize)
            i -= 1usize
        }}
        true
    }}
    fn remove(mut self, key: {lookup_key}) -> bool {{
        let (found, idx) = self.search(key)
        if !found {{ return false }}
        let _ = self.items.remove(idx)
        true
    }}
    fn clear(mut self) {{ self.items.clear() }}
}}"
            ),
        );
        name
    }

    pub(super) fn btree_call(
        &mut self,
        callee: &Expr,
        type_args: &[TypeExpr],
        expected_ty: Option<&str>,
    ) -> Option<String> {
        let full = path(callee)?;
        if full == "std.BTreeMap.new" {
            if let [k, v] = type_args {
                let kt = self.fmt_type(k);
                let vt = self.owned_type(v);
                return Some(format!("{}.new()", self.btree_map_type(&kt, &vt)));
            }
            if let Some(rest) = expected_ty.and_then(|t| t.strip_prefix("_BloodBTreeMap_")) {
                if let Some((k, v)) = rest.split_once('_') {
                    let kt = if k == "Vec_u8" { "Vec<u8>" } else { k };
                    return Some(format!("{}.new()", self.btree_map_type(kt, v)));
                }
            }
        }
        if full == "std.BTreeSet.new" {
            if let [k] = type_args {
                let kt = self.fmt_type(k);
                return Some(format!("{}.new()", self.btree_set_type(&kt)));
            }
            if let Some(k) = expected_ty.and_then(|t| t.strip_prefix("_BloodBTreeSet_")) {
                return Some(format!("{}.new()", self.btree_set_type(k)));
            }
        }
        None
    }

    pub(super) fn btree_method_call(
        &mut self,
        callee: &Expr,
        args: &[(bool, bool, Expr)],
    ) -> Option<String> {
        let Expr::Field(owner, method, _) = callee else {
            return None;
        };
        let ty = self.infer_expr_type(owner)?;
        if method == "insert" && args.len() == 2 && ty.starts_with("_BloodBTreeMap_String_") {
            let recv = self.render_expr(owner, None);
            let k_ty = if self.compact_text { "_BloodText" } else { "String" };
            let key = self.render_expr(&args[0].2, Some(k_ty));
            let val_ty = ty.strip_prefix("_BloodBTreeMap_String_")?;
            let val_is_noncopy = matches!(val_ty, "_BloodText" | "String")
                || val_ty.starts_with("Vec<")
                || (!super::is_int_type_name(val_ty)
                    && !super::is_float_type_name(val_ty)
                    && val_ty != "bool"
                    && val_ty != "str"
                    && !self.copy_records.contains(val_ty));
            let val = self.render_expr(&args[1].2, Some(val_ty));
            let val_arg = if val_is_noncopy {
                format!("take {val}")
            } else {
                val
            };
            return Some(format!("{recv}.insert(take {key}, {val_arg})"));
        }
        if method == "insert" && args.len() == 1 && ty == "_BloodBTreeSet_String" {
            let recv = self.render_expr(owner, None);
            let arg = self.render_expr(&args[0].2, Some("str"));
            return Some(format!("{recv}.insert({arg})"));
        }
        if matches!(method.as_str(), "get" | "get_view" | "contains" | "remove")
            && args.len() == 1
            && (ty.starts_with("_BloodBTreeMap_String_") || ty == "_BloodBTreeSet_String")
        {
            let recv = self.render_expr(owner, None);
            let arg = self.render_expr(&args[0].2, Some("str"));
            let mut_kw = if method == "remove" { "mut " } else { "" };
            return Some(format!("{mut_kw}{recv}.{method}({arg})"));
        }
        None
    }
}
