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

    pub(super) fn declare_pull(&mut self) {
        self.declare_json();
        self.required
            .insert("std.io.parse_ieee_f64_slice".into(), "_blood_parse_f64_tok".into());
        self.declare("decimal_digits", include_str!("decimal_digits.slime"));
        let text = if self.compact_text {
            "_BloodText"
        } else {
            "String"
        };
        self.declare(
            "json_keys",
            &include_str!("json_keys.slime").replace("_KeyText", text),
        );
        self.declare(
            "json_pull",
            &include_str!("json_pull.slime")
                .replace(
                    "_PullText.from_str(",
                    if self.compact_text {
                        "_BloodText.from_str("
                    } else {
                        "String.from("
                    },
                )
                .replace("_PullText", text),
        );
        if self.compact_text {
            self.declare(
                "opt_text_json",
                "impl _BloodOptionalText {
    fn to_json(self, mut out: [u8], mut at: u64) {
        if self.present { _blood_json_string(mut out, mut at, self.text.as_str()) }
        else { _blood_json_raw(mut out, mut at, \"null\") }
    }
    fn from_json(bytes: [u8], mut at: u64) -> Result<_BloodOptionalText, _BloodJsonBad> {
        let ws = _blood_json_skip_ws(bytes, at)
        if ws < bytes.len().to_u64() && bytes[ws.to_usize()] == 110u8 {
            let tok = _blood_json_lex(bytes, mut at)
            if tok != .Null { return Err(_blood_bad(ws, tok)) }
            return Ok(_BloodOptionalText.none())
        }
        let s = _blood_json_get_str(bytes, mut at)?
        Ok(_BloodOptionalText.some(take _BloodText.from_str(s.as_str())))
    }
}",
            );
        }
        self.declare(
            "vec_u64_json",
            "impl Json for Vec<u64> {
    fn json_size(self) -> u64 {
        let mut n = 2u64
        for i in 0usize..self.len() {
            if i > 0usize { n += 1u64 }
            n += _blood_decimal_len(self[i])
        }
        n
    }
    fn to_json(self, mut out: [u8], mut at: u64) {
        _blood_json_put(mut out, mut at, 91u8)
        for i in 0usize..self.len() {
            if i > 0usize { _blood_json_put(mut out, mut at, 44u8) }
            _blood_json_put_u64(mut out, mut at, self[i])
        }
        _blood_json_put(mut out, mut at, 93u8)
    }
}",
        );
    }

    pub(super) fn json_call(
        &mut self,
        callee: &Expr,
        types: &[TypeExpr],
        args: &[(bool, bool, Expr)],
    ) -> Option<String> {
        self.json_call_with_expected(callee, types, args, None)
    }

    pub(super) fn json_call_with_expected(
        &mut self,
        callee: &Expr,
        types: &[TypeExpr],
        args: &[(bool, bool, Expr)],
        expected_ty: Option<&str>,
    ) -> Option<String> {
        let full = path(callee)?;
        let method = full
            .strip_prefix("std.json.")
            .or_else(|| full.strip_prefix("std.Json."))?;
        let is_trait = full.starts_with("std.Json.");
        self.declare_json();
        if is_trait {
            self.declare_pull();
            return match (method, args) {
                ("to_json", [v, out, at]) => {
                    let ty = self.infer_expr_type(&v.2).unwrap_or_default();
                    let val = self.render_expr(&v.2, (!ty.is_empty()).then_some(ty.as_str()));
                    let out_s = self.render_expr(&out.2, None);
                    let at_s = self.render_expr(&at.2, Some("u64"));
                    match ty.as_str() {
                        "bool" => Some(format!("_blood_json_put_bool(mut {out_s}, mut {at_s}, {val})")),
                        "u64" | "u32" | "u16" | "u8" => Some(format!(
                            "_blood_json_put_u64(mut {out_s}, mut {at_s}, {val}{})",
                            if ty == "u64" { "" } else { ".to_u64()" }
                        )),
                        "i64" | "i32" | "i16" | "i8" => Some(format!(
                            "_blood_json_put_i64(mut {out_s}, mut {at_s}, {val}{})",
                            if ty == "i64" { "" } else { ".to_i64()" }
                        )),
                        "str" => Some(format!("_blood_json_string(mut {out_s}, mut {at_s}, {val})")),
                        "String" | "_BloodText" => Some(format!("_blood_json_string(mut {out_s}, mut {at_s}, {val}.as_str())")),
                        _ => Some(format!("{val}.to_json(mut {out_s}, mut {at_s})")),
                    }
                }
                ("from_json_at", [bytes, at, depth]) => {
                    let bytes_s = self.render_expr(&bytes.2, Some("[u8]"));
                    let at_s = self.render_expr(&at.2, Some("u64"));
                    let target = expected_ty
                        .or(self.current_impl_target.as_deref())
                        .unwrap_or("i64")
                        .to_owned();
                    match target.as_str() {
                        "i64" | "i32" | "u64" | "bool" => Some(format!(
                            "_blood_json_from_{target}({bytes_s}, mut {at_s})"
                        )),
                        owner => Some({
                            if let Some(elem) = owner.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')) {
                                if matches!(elem, "_BloodText" | "String") {
                                    let wrap = if elem == "_BloodText" {
                                        format!("_BloodText.from_str(_blood_json_get_str({bytes_s}, mut {at_s})?.as_str())")
                                    } else {
                                        format!("_blood_json_get_str({bytes_s}, mut {at_s})?")
                                    };
                                    format!(
                                        "{{ if _blood_json_lex({bytes_s}, mut {at_s}) != .OpenList {{ return Err(_blood_bad({at_s}, .Other)) }}\n    let mut _arr: {owner} = Vec.with_capacity(0usize)\n    {at_s} = _blood_json_skip_ws({bytes_s}, {at_s})\n    if {at_s} < {bytes_s}.len().to_u64() && {bytes_s}[{at_s}.to_usize()] == 93u8 {{ {at_s} += 1u64 }} else {{ loop {{ _arr.push({wrap})\n        let _nx = _blood_json_lex({bytes_s}, mut {at_s})\n        if _nx == .CloseList {{ break }}\n        if _nx != .Comma {{ return Err(_blood_bad({at_s}, _nx)) }} }} }}\n    Ok(_arr) }}"
                                    )
                                } else {
                                    format!(
                                        "{owner}.from_json_at({bytes_s}, mut {at_s}, {})",
                                        self.render_expr(&depth.2, Some("u64"))
                                    )
                                }
                            } else {
                                format!(
                                    "{owner}.from_json_at({bytes_s}, mut {at_s}, {})",
                                    self.render_expr(&depth.2, Some("u64"))
                                )
                            }
                        }),
                    }
                }
                _ => None,
            };
        }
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
        if matches!(
            method,
            "Pull.with_surrogates" | "Writer.from_bytes" | "put_raw_or_null" | "decode_bytes"
        ) {
            self.declare_pull();
        }
        if matches!(method, "push_str_bytes" | "push_escape_byte_with") {
            self.declare_json();
        }
        match (method, types, args) {
            ("Pull.with_surrogates", [], [bytes, policy]) => Some(format!(
                "_BloodJsonPull.with_surrogates({}, {})",
                self.render_expr(&bytes.2, Some("[u8]")),
                self.render_expr(&policy.2, Some("_BloodJsonSurrogate"))
            )),
            ("Writer.from_bytes", [], [buf]) => Some(format!(
                "_BloodJsonWriter.from_bytes(take {})",
                self.render_expr(&buf.2, Some("Vec<u8>"))
            )),
            ("put_raw_or_null", [], [out, at, raw]) => Some(format!(
                "_blood_json_raw_or_null(mut {}, mut {}, {})",
                self.render_expr(&out.2, None),
                self.render_expr(&at.2, Some("u64")),
                self.render_expr(&raw.2, Some("str"))
            )),
            ("str_encoded_len", [], [s]) => Some(format!(
                "_blood_json_str_encoded_len({})",
                self.render_expr(&s.2, Some("str"))
            )),
            ("push_str", [], [out, s]) => Some(format!(
                "_blood_json_push_str(mut {}, {})",
                self.render_expr(&out.2, None),
                self.render_expr(&s.2, Some("str"))
            )),
            ("push_str_bytes", [], [out, bytes]) => Some(format!(
                "_blood_json_push_str_bytes(mut {}, {})",
                self.render_expr(&out.2, None),
                self.render_expr(&bytes.2, Some("[u8]"))
            )),
            ("push_escape_byte_with", [], [out, b, lower]) => Some(format!(
                "_blood_json_push_escape_byte_with(mut {}, {}, {})",
                self.render_expr(&out.2, None),
                self.render_expr(&b.2, Some("u8")),
                self.render_expr(&lower.2, Some("bool"))
            )),
            ("put_str" | "put", [], [out, at, s]) => {
                let op = if method == "put_str" { "string" } else { "raw" };
                Some(format!(
                    "_blood_json_{op}(mut {}, mut {}, {})",
                    self.render_expr(&out.2, None),
                    self.render_expr(&at.2, Some("u64")),
                    self.render_expr(&s.2, Some("str"))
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
                self.declare_json_f64();
                Some(format!(
                    "_blood_json_f64(mut {}, mut {}, {})",
                    self.render_expr(&out.2, None),
                    self.render_expr(&at.2, None),
                    self.render_expr(&v.2, Some("f64"))
                ))
            }
            ("encode" | "decode" | "decode_bytes", [t], [v])
                if {
                    let ty = self.fmt_type(t);
                    ty.len() == 1 && ty.as_bytes()[0].is_ascii_uppercase()
                } =>
            {
                self.declare_pull();
                let ty = self.fmt_type(t);
                if method == "encode" {
                    Some(format!(
                        "_blood_json_encode_generic.<{ty}>({})",
                        self.render_expr(&v.2, Some(&ty))
                    ))
                } else if method == "decode_bytes" {
                    Some(format!(
                        "_blood_json_decode_bytes_generic.<{ty}>({})",
                        self.render_expr(&v.2, Some("[u8]"))
                    ))
                } else {
                    Some(format!(
                        "_blood_json_decode_generic.<{ty}>({})",
                        self.render_expr(&v.2, Some("str"))
                    ))
                }
            }
            ("encode" | "decode" | "decode_bytes", [t], [v]) => {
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
                } else if method == "decode_bytes" {
                    self.declare_pull();
                    let body = if matches!(ty.as_str(), "i64" | "i32" | "u64" | "bool") {
                        format!("_blood_json_from_{ty}(bytes, mut at)?")
                    } else {
                        format!("{ty}.from_json(bytes, mut at)?")
                    };
                    self.declare(&name,&format!("fn {name}(bytes: [u8]) -> Result<{ty}, _BloodJsonBad> {{
    let mut at = 0u64
    let value = {body}
    if _blood_json_skip_ws(bytes, at) != bytes.len().to_u64() {{ return Err(_blood_bad(at, .Other)) }}
    Ok(value)
}}"));
                    self.render_expr(&v.2, Some("[u8]"))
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

    fn declare_json_f64(&mut self) {
        self.declare_pull();
        self.required
            .insert("std.io.fmt_f64_shortest".into(), "_blood_shortest".into());
        self.required
            .insert("std.io.parse_ieee_f64_slice".into(), "_blood_parse_f64_tok".into());
        self.declare(
            "json_f64",
            "fn _blood_json_f64(mut dst: [u8], mut at: u64, value: f64) {
    let mut tmp = [0u8; 40]
    match _blood_shortest(value, mut tmp, 0usize) {
        Ok(n) => { for i in 0usize..n { _blood_json_put(mut dst, mut at, tmp[i]) } },
        Err(.NonFinite) => { for b in [110u8,117u8,108u8,108u8] { _blood_json_put(mut dst, mut at, b) } },
        Err(_) => { assert false },
    }
}
fn _blood_json_from_f64(bytes: [u8], mut at: u64) -> Result<f64, _BloodJsonBad> {
    let i = _blood_json_skip_ws_usize(bytes, at.to_usize())
    let end = _blood_json_scan_num(bytes, i)?
    let Ok(v) = _blood_parse_f64_tok(bytes[i..end], 0usize, end - i) else {
        return Err(_blood_bad(i.to_u64(), .Number))
    }
    at = end.to_u64()
    Ok(v)
}",
        );
    }

    fn json_codec_exprs(&mut self, ty: &str, var: &str) -> (String, String) {
        match ty {
            "String" => (
                format!("_blood_json_string(mut out, mut at, {var}.as_str())"),
                "_blood_json_get_str(bytes, mut at)?".into(),
            ),
            "_BloodText" => (
                format!("_blood_json_string(mut out, mut at, {var}.as_str())"),
                "_BloodText.from_str(_blood_json_get_str(bytes, mut at)?.as_str())".into(),
            ),
            "bool" => {
                self.declare_pull();
                (
                    format!("_blood_json_put_bool(mut out, mut at, {var})"),
                    "_blood_json_from_bool(bytes, mut at)?".into(),
                )
            }
            "i64" | "i32" | "u64" => {
                self.declare_pull();
                let helper = if ty == "u64" { "u64" } else { "i64" };
                let conv = if ty == "i32" { ".to_i64()" } else { "" };
                (
                    format!("_blood_json_put_{helper}(mut out, mut at, {var}{conv})"),
                    format!("_blood_json_from_{ty}(bytes, mut at)?"),
                )
            }
            "f64" => {
                self.declare_json_f64();
                (
                    format!("_blood_json_f64(mut out, mut at, {var})"),
                    "_blood_json_from_f64(bytes, mut at)?".into(),
                )
            }
            _ => (
                format!("{var}.to_json(mut out, mut at)"),
                format!("{ty}.from_json(bytes, mut at)?"),
            ),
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
            put.push_str(&format!("_blood_json_string(mut out, mut at, \"{key}\")\n_blood_json_put(mut out, mut at, 58u8)\n"));
            let get = if str_field {
                put.push_str(&format!(
                    "_blood_json_string(mut out, mut at, self.{id}.as_str())\n"
                ));
                eq.push(format!("self.{id}.as_str() == rhs.{id}.as_str()"));
                if ft == "String" {
                    "_blood_json_get_str(bytes, mut at)?".to_string()
                } else {
                    "_BloodText.from_str(_blood_json_get_str(bytes, mut at)?.as_str())".to_string()
                }
            } else {
                match ft.as_str() {
                    "bool" => {
                        self.declare_pull();
                        put.push_str(&format!("_blood_json_put_bool(mut out, mut at, self.{id})\n"));
                        eq.push(format!("self.{id} == rhs.{id}"));
                        "_blood_json_from_bool(bytes, mut at)?".to_string()
                    }
                    "i64" | "i32" | "u64" => {
                        self.declare_pull();
                        let helper = if ft == "u64" { "u64" } else { "i64" };
                        let conv = if ft == "i32" { ".to_i64()" } else { "" };
                        put.push_str(&format!("_blood_json_put_{helper}(mut out, mut at, self.{id}{conv})\n"));
                        eq.push(format!("self.{id} == rhs.{id}"));
                        format!("_blood_json_from_{ft}(bytes, mut at)?")
                    }
                    "f64" => {
                        self.declare_json_f64();
                        put.push_str(&format!("_blood_json_f64(mut out, mut at, self.{id})\n"));
                        eq.push(format!("self.{id} == rhs.{id}"));
                        "_blood_json_from_f64(bytes, mut at)?".to_string()
                    }
                    t if t.starts_with("Option<") && t.ends_with('>') => {
                        let inner = &t[7..t.len() - 1];
                        let (encode_inner, decode_inner) = self.json_codec_exprs(inner, "_v");
                        put.push_str(&format!(
                            "match self.{id} {{ Some(_v) => {{ {encode_inner} }}, None => _blood_json_raw(mut out, mut at, \"null\") }}\n"
                        ));
                        eq.push(if self.equality.contains(inner) {
                            format!("match (self.{id}, rhs.{id}) {{ (Some(_a), Some(_b)) => _a.eq(_b), (None, None) => true, _ => false }}")
                        } else {
                            format!("self.{id} == rhs.{id}")
                        });
                        format!(
                            "{{ let _ws = _blood_json_skip_ws(bytes, at)\n    if _ws < bytes.len().to_u64() && bytes[_ws.to_usize()] == 110u8 {{ let _tok = _blood_json_lex(bytes, mut at)\n        if _tok != .Null {{ return Err(_blood_bad(_ws, _tok)) }}\n        None }} else {{ Some({decode_inner}) }} }}"
                        )
                    }
                    "Vec<String>" | "Vec<_BloodText>" => {
                        let elem = if ft == "Vec<_BloodText>" { "_BloodText" } else { "String" };
                        let wrap = if elem == "_BloodText" {
                            "_BloodText.from_str(_blood_json_get_str(bytes, mut at)?.as_str())"
                        } else {
                            "_blood_json_get_str(bytes, mut at)?"
                        };
                        self.declare_pull();
                        put.push_str(&format!(
                            "_blood_json_put(mut out, mut at, 91u8)\nfor _i in 0usize..self.{id}.len() {{ if _i > 0usize {{ _blood_json_put(mut out, mut at, 44u8) }}\n_blood_json_string(mut out, mut at, self.{id}[_i].as_str()) }}\n_blood_json_put(mut out, mut at, 93u8)\n"
                        ));
                        eq.push(self.eq_field_expr(&ft, &format!("self.{id}"), &format!("rhs.{id}")));
                        format!(
                            "{{ if _blood_json_lex(bytes, mut at) != .OpenList {{ return Err(_blood_bad(at, .Other)) }}\n    let mut _arr: {ft} = Vec.with_capacity(0usize)\n    at = _blood_json_skip_ws(bytes, at)\n    if at < bytes.len().to_u64() && bytes[at.to_usize()] == 93u8 {{ at += 1u64 }} else {{ loop {{ _arr.push({wrap})\n        let _nx = _blood_json_lex(bytes, mut at)\n        if _nx == .CloseList {{ break }}\n        if _nx != .Comma {{ return Err(_blood_bad(at, _nx)) }} }} }}\n    _arr }}"
                        )
                    }
                    _ => {
                        put.push_str(&format!("self.{id}.to_json(mut out, mut at)\n"));
                        eq.push(if self.equality.contains(&ft) {
                            format!("self.{id}.eq(rhs.{id})")
                        } else {
                            format!("self.{id} == rhs.{id}")
                        });
                        format!("{ft}.from_json(bytes, mut at)?")
                    }
                }
            };
            slots.push_str(&format!("let mut slot_{id}: Option<{ft}> = None\n"));
            parse.push_str(&format!("if _blood_json_key_eq_raw(bytes, key_start, key_end, \"{key}\") {{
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
        let size_bytes = self.packed_sizes.get(&ty).copied().unwrap_or_else(|| {
            st.fields
                .iter()
                .map(|f| match self.owned_type(&f.ty).as_str() {
                    "bool" | "u8" | "i8" => 1u64,
                    "u16" | "i16" => 2u64,
                    "u32" | "i32" | "f32" => 4u64,
                    "u64" | "i64" | "f64" | "usize" | "isize" => 8u64,
                    "String" => 24u64,
                    "_BloodText" => 48u64,
                    "_BloodOptionalText" => 56u64,
                    t if t.starts_with("Vec<") => 24u64,
                    _ => 24u64,
                })
                .sum()
        });
        let eq_block = if equal.is_empty() {
            String::new()
        } else {
            format!("impl {ty} {{\n    {equal}\n}}")
        };
        self.declare_pull();
        self.declare(
            &format!("json_record_{ty}"),
            &format!(
                "{eq_block}
impl Json for {ty} {{
    fn json_size(self) -> u64 {{ {size_bytes}u64 }}
    fn to_json(self, mut out: [u8], mut at: u64) {{
        _blood_json_put(mut out, mut at, 123u8)
        {put}
        _blood_json_put(mut out, mut at, 125u8)
    }}
}}
impl FromJson for {ty} {{
    fn from_json(bytes: [u8], mut at: u64) -> Result<{ty}, _BloodJsonBad> {{
        if _blood_json_lex(bytes, mut at) != .Open {{ return Err(_blood_bad(at, .Other)) }}
        {slots}
        at = _blood_json_skip_ws(bytes, at)
        if at < bytes.len().to_u64() && bytes[at.to_usize()] == 125u8 {{ at += 1u64 }} else {{
            loop {{
                let key_start = _blood_json_skip_ws(bytes, at)
                if _blood_json_lex(bytes, mut at) != .Str {{ return Err(_blood_bad(key_start, .Other)) }}
                let key_end = at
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
