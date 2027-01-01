//! Checked JSON dispatch retains raw number tokens and the two-pass
//! sizing convention of Blood's standard Json protocol.
use super::intrinsics::path;
use super::{safe_ident, BloodCtx, Expr, StructDecl, TypeExpr};

impl BloodCtx<'_> {
    pub(super) fn declare_json(&mut self) {
        self.struct_fields
            .insert(("_BloodJsonBad".into(), "expected".into()), "String".into());
        self.declare("json", include_str!("json.slime"));
        for (name, local) in [
            ("std.json.JsonSliceCursor", "_BloodJsonCursor"),
            ("std.utf8.unescape_json_bytes", "_blood_unescape"),
        ] {
            self.required.insert(name.into(), local.into());
        }
    }

    pub(super) fn json_call(
        &mut self,
        callee: &Expr,
        types: &[TypeExpr],
        args: &[(bool, bool, Expr)],
    ) -> Option<String> {
        let full = path(callee)?;
        let method = full.strip_prefix("std.json.")?;
        self.declare_json();
        if matches!(method, "key_eq" | "key_str") {
            let text = if self.compact_text {
                "_BloodText"
            } else {
                "String"
            };
            self.declare(
                "json_keys",
                &include_str!("json_keys.slime").replace("_KeyText", text),
            );
        }
        match (method, types, args) {
            ("str_encoded_len", [], [s]) => Some(format!(
                "_blood_json_str_encoded_len({})",
                self.render_expr(&s.2, Some("str"))
            )),
            ("push_str", [], [out, s]) => Some(format!(
                "_blood_json_push_str(mut {}, {})",
                self.render_expr(&out.2, None),
                self.render_expr(&s.2, Some("str"))
            )),
            ("put_str" | "put", [], [out, at, s]) => {
                let op = if method == "put_str" { "string" } else { "raw" };
                Some(format!(
                    "_blood_json_{op}({}, mut {}, mut {})",
                    self.render_expr(&s.2, Some("str")),
                    self.render_expr(&out.2, None),
                    self.render_expr(&at.2, Some("u64"))
                ))
            }
            ("skip_value_at", [], [src, at, depth]) => Some(format!(
                "_blood_json_skip_value({}, mut {}, {})",
                self.render_expr(&src.2, Some("[u8]")),
                self.render_expr(&at.2, Some("u64")),
                self.render_expr(&depth.2, Some("u64"))
            )),
            ("key_eq", [], [src, want]) => Some(format!(
                "_blood_json_key_eq({}, {})",
                self.render_expr(&src.2, Some("[u8]")),
                self.render_expr(&want.2, Some("str"))
            )),
            ("key_str", [], [src]) => Some(format!(
                "_blood_json_key_str({})",
                self.render_expr(&src.2, Some("[u8]"))
            )),
            ("skip_ws" | "find_escape" | "get_str" | "lex", [], [src, at]) => {
                let kind = if matches!(method, "get_str" | "lex") {
                    "mut "
                } else {
                    ""
                };
                Some(format!(
                    "_blood_json_{method}({}, {kind}{})",
                    self.render_expr(&src.2, Some("[u8]")),
                    self.render_expr(&at.2, Some("u64"))
                ))
            }
            ("put_f64", [], [out, at, v]) => {
                self.required
                    .insert("std.io.fmt_f64_shortest".into(), "_blood_shortest".into());
                self.declare("json_f64","fn _blood_json_f64(mut dst: [u8], mut at: u64, value: f64) {
    let mut tmp = [0u8; 40]
    match _blood_shortest(value, mut tmp, 0usize) {
        Ok(n) => { for i in 0usize..n { _blood_json_put(mut dst, mut at, tmp[i]) } },
        Err(.NonFinite) => { for b in [110u8,117u8,108u8,108u8] { _blood_json_put(mut dst, mut at, b) } },
        Err(_) => { assert false },
    }
}");
                Some(format!(
                    "_blood_json_f64(mut {}, mut {}, {})",
                    self.render_expr(&out.2, None),
                    self.render_expr(&at.2, None),
                    self.render_expr(&v.2, Some("f64"))
                ))
            }
            ("encode" | "decode", [t], [v]) => {
                let ty = self.fmt_type(t);
                let name = format!("_blood_json_{method}_{}", safe_ident(&ty));
                let input = if method == "encode" {
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(value: {ty}) -> String {{
    let mut empty = [0u8; 0]
    let mut n = 0u64
    value.to_json(mut empty, mut n)
    let mut out = _blood_json_buf(n.to_usize())
    let mut at = 0u64
    value.to_json(mut out.as_mut_slice(), mut at)
    assert at == n
    String.from(str.view_utf8(out.as_slice()).unwrap())
}}"
                        ),
                    );
                    self.render_expr(&v.2, Some(&ty))
                } else {
                    self.declare(&name,&format!("fn {name}(src: str) -> Result<{ty}, _BloodJsonBad> {{
    let bytes = src.as_bytes()
    let mut at = 0u64
    let value = {ty}.from_json(bytes, mut at)?
    if _blood_json_skip_ws(bytes, at) != bytes.len().to_u64() {{ return Err(_blood_bad(at, .Other)) }}
    Ok(value)
}}"));
                    self.render_expr(&v.2, Some("str"))
                };
                Some(format!("{name}({input})"))
            }
            _ => None,
        }
    }

    pub(super) fn derive_json(&mut self, st: &StructDecl) {
        let derives = |kind: &str| {
            st.attrs
                .iter()
                .any(|a| a.name == "derive" && a.args.iter().any(|s| s == kind))
        };
        if !derives("std.Json") {
            return;
        }
        self.declare_json();
        let ty = safe_ident(&st.name);
        let mut put = String::new();
        let mut slots = String::new();
        let mut parse = String::new();
        let mut result = Vec::new();
        let mut eq = Vec::new();
        for (i, field) in st.fields.iter().enumerate() {
            let key = &field.name;
            let id = safe_ident(key);
            let ft = self.owned_type(&field.ty);
            let str_field = ft == "String" || ft == "_BloodText";
            if i > 0 {
                put.push_str("_blood_json_put(mut out, mut at, 44u8)\n");
            }
            put.push_str(&format!("_blood_json_string(\"{key}\", mut out, mut at)\n_blood_json_put(mut out, mut at, 58u8)\n"));
            let get = if str_field {
                put.push_str(&format!(
                    "_blood_json_string(self.{id}.as_str(), mut out, mut at)\n"
                ));
                eq.push(format!("self.{id}.as_str() == rhs.{id}.as_str()"));
                if ft == "String" {
                    "_blood_json_get_str(bytes, mut at)?".to_string()
                } else {
                    "_BloodText.from_str(_blood_json_get_str(bytes, mut at)?.as_str())".to_string()
                }
            } else {
                put.push_str(&format!("self.{id}.to_json(mut out, mut at)\n"));
                eq.push(if self.equality.contains(&ft) {
                    format!("self.{id}.eq(rhs.{id})")
                } else {
                    format!("self.{id} == rhs.{id}")
                });
                format!("{ft}.from_json(bytes, mut at)?")
            };
            slots.push_str(&format!("let mut slot_{id}: Option<{ft}> = None\n"));
            parse.push_str(&format!("if key.as_str() == \"{key}\" {{
    if slot_{id}.is_some() {{ return Err(_blood_json_field_error(key_start, \"{key}\", \"a unique field\", .Str)) }}
    slot_{id} = Some({get})
}} else "));
            result.push(format!("{id}: value_{id}"));
        }
        let extract=st.fields.iter().map(|field|{
            let id=safe_ident(&field.name);
            let ty=self.owned_type(&field.ty);
            if let Some(default)=&field.default {
                let value=self.render_expr(default,Some(&ty));
                return format!("let value_{id}: {ty} = match slot_{id} {{ Some(x) => x, None => {value} }}")
            }
            let expected = self.fmt_type(&field.ty);
            format!("let Some(value_{id}) = slot_{id} else {{ return Err(_blood_json_field_error(at, \"{}\", \"{expected}\", .Missing)) }}",field.name)
        }).collect::<Vec<_>>().join("\n");
        let equal = if derives("std.Eq") {
            self.equality.insert(ty.clone());
            let cond = if eq.is_empty() {
                "true".into()
            } else {
                eq.join(" && ")
            };
            format!("fn eq(self, rhs: {ty}) -> bool {{ {cond} }}")
        } else {
            String::new()
        };
        let fields = result.join(", ");
        self.declare(
            &format!("json_record_{ty}"),
            &format!(
                "impl {ty} {{
    {equal}
    fn to_json(self, mut out: [u8], mut at: u64) {{
        _blood_json_put(mut out, mut at, 123u8)
        {put}
        _blood_json_put(mut out, mut at, 125u8)
    }}
    fn from_json(bytes: [u8], mut at: u64) -> Result<{ty}, _BloodJsonBad> {{
        if _blood_json_lex(bytes, mut at) != .Open {{ return Err(_blood_bad(at, .Other)) }}
        {slots}
        at = _blood_json_skip_ws(bytes, at)
        if at < bytes.len().to_u64() && bytes[at.to_usize()] == 125u8 {{ at += 1u64 }} else {{
            loop {{
                let key_start = _blood_json_skip_ws(bytes, at)
                let key = _blood_json_get_str(bytes, mut at)?
                if _blood_json_lex(bytes, mut at) != .Colon {{ return Err(_blood_bad(at, .Other)) }}
                {parse}{{ _blood_json_skip_value(bytes, mut at, 1u64)? }}
                let next = _blood_json_lex(bytes, mut at)
                if next == .Close {{ break }}
                if next != .Comma {{ return Err(_blood_bad(at, next)) }}
            }}
        }}
        {extract}
        Ok({ty} {{ {fields} }})
    }}
}}"
            ),
        );
    }
}
