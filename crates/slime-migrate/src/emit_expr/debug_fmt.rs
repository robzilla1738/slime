//! Exact Rust `Debug` (`{:?}`) helpers for primitive types and text values.
//! Emitted on demand per module so untouched modules pay zero code-size cost.

use super::Emitter;

#[derive(Default)]
pub(crate) struct DebugFmt {
    str_helper: bool,
    char_helper: bool,
    vec_prefix: String,
    need_i_vec: Vec<String>,
}

impl Emitter {
    /// Returns a Slime expression matching Rust's `{:?}` output when `ty` is
    /// proven to format identically without custom `Debug` impls.
    pub(crate) fn render_debug_expr(&mut self, value: &str, ty: &str) -> Option<String> {
        let mut stack = Vec::new();
        let mut counter = 0usize;
        self.render_debug_expr_rec(value, ty, &mut stack, &mut counter)
    }

    fn render_debug_expr_rec(
        &mut self,
        value: &str,
        ty: &str,
        stack: &mut Vec<String>,
        counter: &mut usize,
    ) -> Option<String> {
        let resolved = self.index.resolve_type_alias(ty).trim().to_owned();
        if matches!(
            resolved.as_str(),
            "bool"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "isize"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
        ) {
            return Some(value.to_owned());
        }
        if resolved == "str" && !self.custom_string() {
            self.debug_fmt.str_helper = true;
            return Some(format!("{}__dbg_str({value})", self.text_prefix));
        }
        if resolved == "String" && !self.custom_string() {
            self.debug_fmt.str_helper = true;
            return Some(format!("{}__dbg_str(({value}).as_str())", self.text_prefix));
        }
        if resolved == "char" && !self.custom_string() {
            self.debug_fmt.char_helper = true;
            return Some(format!("{}__dbg_char({value})", self.text_prefix));
        }
        if let Some(inner) = resolved.strip_prefix("Option<").and_then(|s| s.strip_suffix('>')) {
            if !self.file_local_names.contains("Option") && !self.custom_string() {
                let bind = format!("__dbg_v{}", *counter);
                *counter += 1;
                let inner_expr =
                    self.render_debug_expr_rec(&bind, inner.trim(), stack, counter)?;
                return Some(format!(
                    "(match ({value}) {{ Some({bind}) => \"Some({{{inner_expr}}})\", None => \"None\".to_string() }})"
                ));
            }
        }
        if let Some(inner) = resolved.strip_prefix("Result<").and_then(|s| s.strip_suffix('>')) {
            if !self.file_local_names.contains("Result") && !self.custom_string() {
                let parts = super::split_top_level_commas(inner);
                if parts.len() == 2 && parts[0] != "unknown" && parts[1] != "unknown" {
                    let ok_b = format!("__dbg_ok{}", *counter);
                    *counter += 1;
                    let err_b = format!("__dbg_err{}", *counter);
                    *counter += 1;
                    let ok_expr = self.render_debug_expr_rec(&ok_b, parts[0], stack, counter)?;
                    let err_expr = self.render_debug_expr_rec(&err_b, parts[1], stack, counter)?;
                    return Some(format!(
                        "(match ({value}) {{ Ok({ok_b}) => \"Ok({{{ok_expr}}})\", Err({err_b}) => \"Err({{{err_expr}}})\" }})"
                    ));
                }
            }
        }
        if let Some(parts) = super::split_tuple_types(&resolved) {
            if !self.custom_string() && parts.len() <= 8 && !parts.is_empty() {
                let bind = format!("__dbg_t{}", *counter);
                *counter += 1;
                let mut rendered = Vec::with_capacity(parts.len());
                for (i, pty) in parts.iter().enumerate() {
                    let expr = self.render_debug_expr_rec(
                        &format!("{bind}.{i}"),
                        pty,
                        stack,
                        counter,
                    )?;
                    rendered.push(format!("{{{expr}}}"));
                }
                let comma = if parts.len() == 1 { "," } else { "" };
                return Some(format!(
                    "(match ({value}) {{ {bind} => \"({}{comma})\" }})",
                    rendered.join(", ")
                ));
            }
        }
        if let Some(elem) = super::extract_elem_type(&resolved) {
            let elem = self.index.resolve_type_alias(elem).trim().to_owned();
            if !self.custom_string()
                && matches!(
                    elem.as_str(),
                    "bool"
                        | "i8"
                        | "i16"
                        | "i32"
                        | "i64"
                        | "i128"
                        | "isize"
                        | "u8"
                        | "u16"
                        | "u32"
                        | "u64"
                        | "u128"
                        | "usize"
                        | "str"
                        | "String"
                        | "char"
                )
            {
                if elem == "str" || elem == "String" {
                    self.debug_fmt.str_helper = true;
                } else if elem == "char" {
                    self.debug_fmt.char_helper = true;
                }
                if self.debug_fmt.vec_prefix.is_empty() {
                    self.debug_fmt.vec_prefix = self.text_prefix.clone();
                }
                if !self.debug_fmt.need_i_vec.contains(&elem) {
                    self.debug_fmt.need_i_vec.push(elem.clone());
                }
                let tag = elem_helper_tag(&elem);
                let slice_expr = if resolved.starts_with("Vec<") {
                    format!("({value}).as_slice()")
                } else {
                    value.to_owned()
                };
                return Some(format!("{}{tag}({slice_expr})", self.debug_fmt.vec_prefix));
            }
        }
        // Unambiguous `#[derive(Debug)]` types with no manual `impl Debug`.
        if !self.custom_string()
            && !resolved.contains('<')
            && !resolved.contains('.')
            && !resolved.contains('(')
            && !resolved.contains('[')
            && !self.index.custom_debug_types.contains(&resolved)
            && !stack.contains(&resolved)
            && stack.len() < 4
        {
            if let Some(Some(def)) = self.index.debug_types.get(&resolved).cloned() {
                stack.push(resolved.clone());
                let helper = self.build_debug_type_expr(&resolved, &def, value, stack, counter);
                stack.pop();
                return helper;
            }
        }
        None
    }

    fn build_debug_type_expr(
        &mut self,
        ty_name: &str,
        def: &crate::index::DebugTypeDef,
        value: &str,
        stack: &mut Vec<String>,
        counter: &mut usize,
    ) -> Option<String> {
        use crate::index::{DebugTypeDef, DebugVariantKind};
        match def {
            DebugTypeDef::UnitStruct => {
                Some(format!("(match ({value}) {{ _ => \"{ty_name}\" }})"))
            }
            DebugTypeDef::TupleStruct(fields) => {
                let bind = format!("__dbg_t{}", *counter);
                *counter += 1;
                let mut parts = Vec::with_capacity(fields.len());
                for (i, fty) in fields.iter().enumerate() {
                    let expr =
                        self.render_debug_expr_rec(&format!("{bind}.{i}"), fty, stack, counter)?;
                    parts.push(format!("{{{expr}}}"));
                }
                Some(format!(
                    "(match ({value}) {{ {bind} => \"{ty_name}({})\" }})",
                    parts.join(", ")
                ))
            }
            DebugTypeDef::NamedStruct(fields) => {
                if fields.is_empty() {
                    return Some(format!("(match ({value}) {{ _ => \"{ty_name}\" }})"));
                }
                let bind = format!("__dbg_t{}", *counter);
                *counter += 1;
                let mut parts = Vec::with_capacity(fields.len());
                for (fname, fty) in fields {
                    let expr = self.render_debug_expr_rec(
                        &format!("{bind}.{fname}"),
                        fty,
                        stack,
                        counter,
                    )?;
                    parts.push(format!("{fname}: {{{expr}}}"));
                }
                Some(format!(
                    "(match ({value}) {{ {bind} => \"{ty_name} {{{{ {} }}}}\" }})",
                    parts.join(", ")
                ))
            }
            DebugTypeDef::Enum(variants) => {
                if variants.is_empty() || variants.len() > 64 {
                    return None;
                }
                let mut arms = Vec::with_capacity(variants.len());
                for (vname, kind) in variants {
                    match kind {
                        DebugVariantKind::Unit => {
                            arms.push(format!("{ty_name}.{vname} => \"{vname}\".to_string()"));
                        }
                        DebugVariantKind::Tuple(fields) => {
                            let mut binds = Vec::new();
                            let mut parts = Vec::new();
                            for fty in fields {
                                let b = format!("__df{}", *counter);
                                *counter += 1;
                                let expr = self.render_debug_expr_rec(&b, fty, stack, counter)?;
                                binds.push(b);
                                parts.push(format!("{{{expr}}}"));
                            }
                            arms.push(format!(
                                "{ty_name}.{vname}({}) => \"{vname}({})\"",
                                binds.join(", "),
                                parts.join(", ")
                            ));
                        }
                        DebugVariantKind::Struct(fields) => {
                            let mut binds = Vec::new();
                            let mut parts = Vec::new();
                            for (fname, fty) in fields {
                                let expr =
                                    self.render_debug_expr_rec(fname, fty, stack, counter)?;
                                binds.push(fname.clone());
                                parts.push(format!("{fname}: {{{expr}}}"));
                            }
                            if parts.is_empty() {
                                arms.push(format!(
                                    "{ty_name}.{vname} {{}} => \"{vname}\".to_string()"
                                ));
                            } else {
                                arms.push(format!(
                                    "{ty_name}.{vname} {{ {} }} => \"{vname} {{{{ {} }}}}\"",
                                    binds.join(", "),
                                    parts.join(", ")
                                ));
                            }
                        }
                    }
                }
                Some(format!("(match ({value}) {{ {} }})", arms.join(", ")))
            }
        }
    }

    pub(crate) fn emit_debug_fmt_helpers(&mut self) {
        let used = std::mem::take(&mut self.debug_fmt);
        if !used.str_helper && !used.char_helper && used.need_i_vec.is_empty() {
            return;
        }
        let prefix = self.text_prefix.clone();
        if used.str_helper || used.char_helper {
            let pat = super::debug_fmt_unicode::non_printable_match_pattern();
            self.out.push_str(&format!(
                r#"
fn {prefix}__dbg_non_printable(code: u32) -> bool {{
    match code {{
        {pat} => true,
        _ => false,
    }}
}}
"#
            ));
        }
        if used.str_helper {
            self.out.push_str(&format!(
                r#"
fn {prefix}__dbg_str(s: str) -> String {{
    let mut out = String.new()
    out.push('"')
    for c in s.chars() {{
        match c {{
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            _ => {{
                let code = c.to_u32()
                if code < 32u32 || code == 127u32 || (code >= 0x80u32 && {prefix}__dbg_non_printable(code)) {{
                    out.push_str("\\u{{{{{{code:x}}}}}}")
                }} else {{
                    out.push(c)
                }}
            }},
        }}
    }}
    out.push('"')
    out
}}
"#
            ));
        }
        if used.char_helper {
            self.out.push_str(&format!(
                r#"
fn {prefix}__dbg_char(c: char) -> String {{
    let mut out = String.new()
    out.push('\'')
    match c {{
        '\\' => out.push_str("\\\\"),
        '\'' => out.push_str("\\'"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        '\0' => out.push_str("\\0"),
        _ => {{
            let code = c.to_u32()
            if code < 32u32 || code == 127u32 || (code >= 0x80u32 && {prefix}__dbg_non_printable(code)) {{
                out.push_str("\\u{{{{{{code:x}}}}}}")
            }} else {{
                out.push(c)
            }}
        }},
    }}
    out.push('\'')
    out
}}
"#
            ));
        }
        for elem in used.need_i_vec {
            let tag = elem_helper_tag(&elem);
            let item_fmt = match elem.as_str() {
                "str" => format!("{prefix}__dbg_str(x)"),
                "String" => format!("{prefix}__dbg_str(x.as_str())"),
                "char" => format!("{prefix}__dbg_char(x)"),
                _ => "x".to_owned(),
            };
            self.out.push_str(&format!(
                r#"
fn {prefix}{tag}(xs: [{elem}]) -> String {{
    let mut out = String.new()
    out.push('[')
    let mut i = 0usize
    while i < xs.len() {{
        if i > 0usize {{ out.push_str(", ") }}
        let x = xs[i]
        out.push_str("{{{item_fmt}}}")
        i += 1usize
    }}
    out.push(']')
    out
}}
"#
            ));
        }
    }
}

fn elem_helper_tag(elem: &str) -> String {
    format!("__dbg_vec_{elem}")
}
