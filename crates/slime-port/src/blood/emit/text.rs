//! Blood strings own their data. Slime text parameters and slices are views,
//! so make ownership explicit at record and return boundaries.
use super::{BloodCtx, Expr};

impl BloodCtx<'_> {
    // Array tuples can hold text views whose interpolation buffers
    // outlive a single element expression. Preserve column evaluation order.
    pub(super) fn bind_tuple_text(
        &mut self,
        id: &str,
        annotation: &super::TypeExpr,
        cols: &[super::TypeExpr],
        values: &[Expr],
    ) -> bool {
        let types = cols.iter().map(|t| self.fmt_type(t)).collect::<Vec<_>>();
        let owned = |value: &Expr, ty: &str| {
            ty == "str"
                && matches!(
                    self.infer_expr_type(value).as_deref(),
                    Some("String" | "_BloodText")
                )
        };
        if !values
            .iter()
            .all(|v| matches!(v,Expr::Tuple(row,_) if row.len()==cols.len()))
            || !values.iter().any(
                |v| matches!(v,Expr::Tuple(row,_) if row.iter().zip(&types).any(|(v,t)|owned(v,t))),
            )
        {
            return false;
        }
        let mut rows = Vec::new();
        for (i, row) in values.iter().enumerate() {
            let Expr::Tuple(values, _) = row else {
                unreachable!()
            };
            let mut fields = Vec::new();
            for (j, (value, ty)) in values.iter().zip(&types).enumerate() {
                let mut slot = format!("_blood_cell_{id}_{i}_{j}");
                while self.lookup_type(&slot).is_some() {
                    slot.push('_')
                }
                if ty == "str"
                    && matches!(
                        self.infer_expr_type(value).as_deref(),
                        Some("String" | "_BloodText")
                    )
                    && !matches!(value, Expr::Ident(..) | Expr::Field(..) | Expr::Index(..))
                {
                    let init = self.render_expr(value, None);
                    self.em.writeln(&format!("let {slot} = {init}"));
                    fields.push(format!("{slot}.as_str()"));
                } else {
                    let init = self.render_expr(value, Some(ty));
                    self.em.writeln(&format!("let {slot}: {ty} = {init}"));
                    fields.push(slot);
                }
            }
            rows.push(format!("({})", fields.join(", ")));
        }
        let declared = self.fmt_type(annotation);
        let kw = if self.mut_locals.contains(id) {
            "mut "
        } else {
            ""
        };
        self.em
            .writeln(&format!("let {kw}{id}: {declared} = [{}]", rows.join(", ")));
        self.bind_local(id, declared);
        true
    }

    pub(super) fn render_interpolation(&mut self, items: &[(String, Expr)], tail: &str) -> String {
        let mut text = String::from("\"");
        let mut values = Vec::new();
        for (i, (prefix, expr)) in items.iter().enumerate() {
            let raw = super::escape_slime_string(prefix);
            text.push_str(&raw[1..raw.len() - 1]);
            let mut name = format!("_blood_insert_{i}");
            while self.lookup_type(&name).is_some() {
                name.push('_');
            }
            if self
                .infer_expr_type(expr)
                .is_some_and(|t| self.display_types.contains(&t))
            {
                let ty = if self.compact_text {
                    "_BloodText"
                } else {
                    "String"
                };
                let value = self.render_expr(expr, None);
                values.push(format!(
                    "let mut {name} = {ty}.new()\n{value}.show(mut {name})"
                ));
                text.push_str(&format!("{{{name}.as_str()}}"));
                continue;
            }
            let owned = matches!(
                self.infer_expr_type(expr).as_deref(),
                Some("_BloodText" | "String")
            );
            let borrow =
                owned && matches!(expr, Expr::Ident(..) | Expr::Field(..) | Expr::Index(..));
            let value = self.render_expr(expr, borrow.then_some("str"));
            let suffix = if owned && !borrow { ".as_str()" } else { "" };
            values.push(format!("let {name} = {value}"));
            text.push_str(&format!("{{{name}{suffix}}}"));
        }
        text.push_str(&super::escape_slime_string(tail)[1..]);
        format!("{{ {}\n{text} }}", values.join("\n"))
    }

    pub(super) fn decoded_result(&self) -> String {
        let text = if self.compact_text {
            "_BloodText"
        } else {
            "String"
        };
        format!("Result<{text}, Malformed>")
    }

    pub(super) fn declare_malformed_utf8(&mut self) {
        self.standard_error("std.Malformed");
        self.required
            .insert("std.utf8.Utf8Decoder".into(), "_BloodUtf8Decoder".into());
        // Slime tracks the start of a bad sequence. Blood reports the
        // first rejected continuation byte or the EOF position.
        self.declare(
            "malformed_utf8",
            "fn _blood_malformed(bytes:[u8], start:usize) -> Malformed {
    let mut decoder = _BloodUtf8Decoder.new(.Strict)
    for i in start..bytes.len() {
        if let .Invalid(_) = decoder.feed_byte(bytes[i].to_u32()) {
            return Malformed { at:i.to_u64() }
        }
    }
    Malformed { at:bytes.len().to_u64() }
}",
        );
    }

    pub(super) fn declare_utf8_decode(&mut self) {
        self.declare_malformed_utf8();
        if self.compact_text {
            return;
        }
        self.declare(
            "decode",
            "fn _blood_decode(bytes: [u8]) -> Result<String, Malformed> {
    if let Some(text) = str.view_utf8(bytes) { return Ok(String.from(text)) }
    Err(_blood_malformed(bytes,0usize))
}",
        );
    }

    pub(super) fn text_call(
        &mut self,
        owner: &Expr,
        class: &str,
        method: &str,
        args: &[(bool, bool, Expr)],
    ) -> Option<String> {
        if let ("std.bytes", "of_str", [src]) = (class, method, args) {
            self.declare_bytes_to_vec();
            return Some(format!(
                "_blood_bytes_to_vec({}.as_bytes())",
                self.render_expr(&src.2, Some("str"))
            ));
        }
        if method == "concat" {
            let (a, b) = match (class, args) {
                ("std.text", [a, b]) => (&a.2, &b.2),
                (_, [b])
                    if matches!(
                        self.infer_expr_type(owner).as_deref(),
                        Some("str" | "String" | "_BloodText")
                    ) =>
                {
                    (owner, &b.2)
                }
                _ => return None,
            };
            let output = if self.compact_text {
                "_BloodText"
            } else {
                "String"
            };
            self.declare(
                "concat",
                &format!(
                    "fn _blood_concat(a: str, b: str) -> {output} {{
    let mut joined = {output}.with_capacity(a.as_bytes().len() + b.as_bytes().len())
    joined.push_str(a)
    joined.push_str(b)
    joined
}}"
                ),
            );
            return Some(format!(
                "_blood_concat({}, {})",
                self.render_expr(a, Some("str")),
                self.render_expr(b, Some("str"))
            ));
        }
        if let ("std.text", "show", [arg]) = (class, method, args) {
            if let Some(ty) = self.infer_expr_type(&arg.2) {
                if let Some(helper) = self.display_helper(&ty) {
                    return Some(format!("{helper}({})", self.render_expr(&arg.2, None)));
                }
            }
        }
        if class == "std.text" && matches!(method, "write_i64" | "i64_len") {
            self.declare("decimal_digits", include_str!("decimal_digits.slime"));
            self.declare("wide", include_str!("wide.slime"));
            self.declare("signed_decimal","fn _blood_i64_len(n:i64) -> u64 { _blood_decimal_len(_blood_unsigned_abs(n)) + if n < 0i64 {1u64} else {0u64} }
fn _blood_write_i64(mut buf:[u8], start:u64, n:i64) -> u64 {
    if n < 0i64 { buf[start.to_usize()] = 45u8; return _blood_write_decimal(mut buf,start+1u64,_blood_unsigned_abs(n)) }
    _blood_write_decimal(mut buf,start,n.to_u64())
}");
            match (method, args) {
                ("write_i64", [b, pos, n]) => {
                    return Some(format!(
                        "_blood_write_i64(mut {}, {}, {})",
                        self.render_expr(&b.2, None),
                        self.render_expr(&pos.2, Some("u64")),
                        self.render_expr(&n.2, Some("i64"))
                    ))
                }
                ("i64_len", [n]) => {
                    return Some(format!(
                        "_blood_i64_len({})",
                        self.render_expr(&n.2, Some("i64"))
                    ))
                }
                _ => {}
            }
        }
        if class == "std.text" && method == "contains" {
            if let [hay, needle] = args {
                return Some(format!(
                    "{}.contains({})",
                    self.render_expr(&hay.2, Some("str")),
                    self.render_expr(&needle.2, Some("str"))
                ));
            }
        }
        if class == "std.text" && method == "get_view" {
            if let [text, start, end] = args {
                self.declare(
                    "text_get_view",
                    "fn _blood_text_get_view(text: str, start: u64, end: u64) -> Option<str> from text {
    let bytes = text.as_bytes()
    if start > end || end > bytes.len().to_u64() { return None }
    str.view_utf8(bytes[start.to_usize()..end.to_usize()])
}",
                );
                return Some(format!(
                    "_blood_text_get_view({}, {}, {})",
                    self.render_expr(&text.2, Some("str")),
                    self.render_expr(&start.2, Some("u64")),
                    self.render_expr(&end.2, Some("u64"))
                ));
            }
        }
        if !self.compact_text && class == "std.text" {
            match (method, args) {
                ("with_capacity", [n]) => {
                    return Some(format!(
                        "String.with_capacity({})",
                        self.render_as_usize(&n.2)
                    ))
                }
                ("decimal_len", [_]) | ("write_decimal", [_, _, _]) => {
                    self.declare("decimal_digits", include_str!("decimal_digits.slime"));
                    if method == "decimal_len" {
                        return Some(format!(
                            "_blood_decimal_len({})",
                            self.render_expr(&args[0].2, Some("u64"))
                        ));
                    }
                    return Some(format!(
                        "_blood_write_decimal(mut {}, {}, {})",
                        self.render_expr(&args[0].2, None),
                        self.render_expr(&args[1].2, Some("u64")),
                        self.render_expr(&args[2].2, Some("u64"))
                    ));
                }
                _ => {}
            }
        }
        if matches!(method, "push" | "push_byte" | "push_u64" | "push_i64")
            && args.len() == 1
            && self.infer_expr_type(owner).as_deref() == Some("String")
        {
            let dest = self.render_expr(owner, None);
            let value = &args[0].2;
            match method {
                "push" => {
                    return Some(format!(
                        "{dest}.push_str({})",
                        self.render_expr(value, Some("str"))
                    ))
                }
                "push_byte" => {
                    self.declare("push_ascii","fn _blood_push_ascii(mut text: String, b: u8) { assert b <= 127u8; text.push(b.to_char()) }");
                    return Some(format!(
                        "_blood_push_ascii(mut {dest}, {})",
                        self.render_expr(value, Some("u8"))
                    ));
                }
                "push_u64" => {
                    return Some(format!(
                        "{dest}.push_u64_dec({})",
                        self.render_expr(value, Some("u64"))
                    ))
                }
                "push_i64" => {
                    self.declare("wide", include_str!("wide.slime"));
                    self.declare("push_signed","fn _blood_push_signed(mut text: String, i: i64) { if i < 0i64 { text.push('-') }; text.push_u64_dec(_blood_unsigned_abs(i)) }");
                    return Some(format!(
                        "_blood_push_signed(mut {dest}, {})",
                        self.render_expr(value, Some("i64"))
                    ));
                }
                _ => {}
            }
        }
        if self.compact_text {
            match (class,method,args) {
                ("std.text","from_utf8_slice",[src]) => return Some(format!("_blood_decode({})",self.render_expr(&src.2,Some("[u8]")))),
                ("std.text","with_capacity",[n])=> return Some(format!("_BloodText.with_capacity({})",self.render_as_usize(&n.2))),
                ("std.text","push",[s,v]) => return Some(format!("{}.push_str({})",self.render_expr(&s.2,None),self.render_expr(&v.2,Some("str")))),
                ("std.text","push_byte",[s,b]) => return Some(format!("{}.push_byte({})",self.render_expr(&s.2,None),self.render_expr(&b.2,Some("u8")))),
                ("std.text","push_scalar",[s,cp]) => {
                    self.declare("text_push_scalar", "fn _blood_text_push_scalar(mut dst: _BloodText, cp: u32) {
    assert cp <= 0x10FFFFu32 && !(cp >= 0xD800u32 && cp <= 0xDFFFu32)
    if cp < 0x80u32 { dst.push_byte(cp.to_u8()) }
    else if cp < 0x800u32 {
        dst.push_byte((0xC0u32 | (cp >> 6u32)).to_u8())
        dst.push_byte((0x80u32 | (cp & 0x3Fu32)).to_u8())
    } else if cp < 0x10000u32 {
        dst.push_byte((0xE0u32 | (cp >> 12u32)).to_u8())
        dst.push_byte((0x80u32 | ((cp >> 6u32) & 0x3Fu32)).to_u8())
        dst.push_byte((0x80u32 | (cp & 0x3Fu32)).to_u8())
    } else {
        dst.push_byte((0xF0u32 | (cp >> 18u32)).to_u8())
        dst.push_byte((0x80u32 | ((cp >> 12u32) & 0x3Fu32)).to_u8())
        dst.push_byte((0x80u32 | ((cp >> 6u32) & 0x3Fu32)).to_u8())
        dst.push_byte((0x80u32 | (cp & 0x3Fu32)).to_u8())
    }
}");
                    return Some(format!("_blood_text_push_scalar(mut {}, {})",self.render_expr(&s.2,None),self.render_expr(&cp.2,Some("u32"))));
                }
                ("std.text","push_utf8",[s,src]) => {
                    self.declare_malformed_utf8();
                    self.declare("text_push_utf8", "fn _blood_text_push_utf8(mut dst: _BloodText, bytes: [u8]) -> Result<(), Malformed> {
    match str.view_utf8(bytes) {
        Some(t) => { dst.push_str(t); Ok(()) },
        None => Err(_blood_malformed(bytes, 0usize)),
    }
}");
                    return Some(format!("_blood_text_push_utf8(mut {}, {})",self.render_expr(&s.2,None),self.render_expr(&src.2,Some("[u8]"))));
                }
                ("std.text","push_u64",[s,n]) => return Some(format!("{}.push_u64({})",self.render_expr(&s.2,None),self.render_expr(&n.2,Some("u64")))),
                ("std.text","reserve",[s,n]) => return Some(format!("{}.reserve({})",self.render_expr(&s.2,None),self.render_as_usize(&n.2))),
                ("std.text","decimal_len",[n]) => return Some(format!("_blood_decimal_len({})",self.render_expr(&n.2,Some("u64")))),
                ("std.text","write_decimal",[dst,pos,n]) => return Some(format!("_blood_write_decimal(mut {}, {}, {})",self.render_expr(&dst.2,None),self.render_expr(&pos.2,Some("u64")),self.render_expr(&n.2,Some("u64")))),
                ("std.text","show",[value]) => return Some(format!("{{ let mut _blood_display = _BloodText.new()\n{}.show(mut _blood_display)\n_blood_display }}",self.render_expr(&value.2,None))),
                (_,"push",[value]) if self.infer_expr_type(owner).as_deref()==Some("_BloodText") =>
                    return Some(format!("{}.push_str({})",self.render_expr(owner,None),self.render_expr(&value.2,Some("str")))),
                (_,"replace",[from,to]) if self.infer_expr_type(owner).as_deref()==Some("_BloodText") =>
                    return Some(format!("{}.replace({}, {})",self.render_expr(owner,Some("str")),self.render_expr(&from.2,Some("str")),self.render_expr(&to.2,Some("str")))),
                (_,"byte",[i]) if self.infer_expr_type(owner).as_deref()==Some("_BloodText") =>
                    return Some(format!("{}.as_bytes()[{}]",self.render_expr(owner,Some("str")),self.render_as_usize(&i.2))),
                (_,"clone",[]) if self.infer_expr_type(owner).as_deref()==Some("_BloodText") =>
                    return Some(format!("{}.duplicate()",self.render_expr(owner,None))),
                (_,"clone",[]) if self.infer_expr_type(owner).as_deref()==Some("str") => return Some(format!("_BloodText.from_str({})",self.render_expr(owner,None))),
                (_,"clone",[]) if self.infer_expr_type(owner).as_deref()==Some("Option<_BloodText>") => {
                    let s = self.render_expr(owner, None);
                    return Some(format!("(match {s} {{ Some(_s) => Some(_s.duplicate()), None => None }})"));
                }
                (_,"clone",[]) if self.infer_expr_type(owner).as_deref()==Some("Option<str>") => {
                    let s = self.render_expr(owner, None);
                    return Some(format!("(match {s} {{ Some(_s) => Some(_BloodText.from_str(_s)), None => None }})"));
                }
                _ => {}
            }
        }
        if !self.compact_text && class == "std.text" {
            match (method, args) {
                ("push", [s, v]) => {
                    return Some(format!(
                        "{}.push_str({})",
                        self.render_expr(&s.2, None),
                        self.render_expr(&v.2, Some("str"))
                    ))
                }
                ("push_byte", [s, b]) => {
                    self.declare("push_ascii","fn _blood_push_ascii(mut text: String, b: u8) { assert b <= 127u8; text.push(b.to_char()) }");
                    return Some(format!(
                        "_blood_push_ascii(mut {}, {})",
                        self.render_expr(&s.2, None),
                        self.render_expr(&b.2, Some("u8"))
                    ));
                }
                ("push_scalar", [s, cp]) => {
                    self.declare("str_push_scalar", "fn _blood_str_push_scalar(mut dst: String, cp: u32) {
    assert cp <= 0x10FFFFu32 && !(cp >= 0xD800u32 && cp <= 0xDFFFu32)
    let mut b = [0u8; 4]
    let n = if cp < 0x80u32 {
        b[0usize] = cp.to_u8()
        1usize
    } else if cp < 0x800u32 {
        b[0usize] = (0xC0u32 | (cp >> 6u32)).to_u8()
        b[1usize] = (0x80u32 | (cp & 0x3Fu32)).to_u8()
        2usize
    } else if cp < 0x10000u32 {
        b[0usize] = (0xE0u32 | (cp >> 12u32)).to_u8()
        b[1usize] = (0x80u32 | ((cp >> 6u32) & 0x3Fu32)).to_u8()
        b[2usize] = (0x80u32 | (cp & 0x3Fu32)).to_u8()
        3usize
    } else {
        b[0usize] = (0xF0u32 | (cp >> 18u32)).to_u8()
        b[1usize] = (0x80u32 | ((cp >> 12u32) & 0x3Fu32)).to_u8()
        b[2usize] = (0x80u32 | ((cp >> 6u32) & 0x3Fu32)).to_u8()
        b[3usize] = (0x80u32 | (cp & 0x3Fu32)).to_u8()
        4usize
    }
    dst.push_str(str.view_utf8(b[0usize..n]).unwrap())
}");
                    return Some(format!(
                        "_blood_str_push_scalar(mut {}, {})",
                        self.render_expr(&s.2, None),
                        self.render_expr(&cp.2, Some("u32"))
                    ));
                }
                ("push_utf8", [s, src]) => {
                    self.declare_malformed_utf8();
                    self.declare("str_push_utf8", "fn _blood_str_push_utf8(mut dst: String, bytes: [u8]) -> Result<(), Malformed> {
    match str.view_utf8(bytes) {
        Some(t) => { dst.push_str(t); Ok(()) },
        None => Err(_blood_malformed(bytes, 0usize)),
    }
}");
                    return Some(format!(
                        "_blood_str_push_utf8(mut {}, {})",
                        self.render_expr(&s.2, None),
                        self.render_expr(&src.2, Some("[u8]"))
                    ));
                }
                _ => {}
            }
        }
        if class == "std.text" {
            match (method, args) {
                ("from_utf8_slice", [src]) => {
                    self.declare_utf8_decode();
                    return Some(format!(
                        "_blood_decode({})",
                        self.render_expr(&src.2, Some("[u8]"))
                    ));
                }
                ("eq_ignore_ascii_case", [a, b]) => {
                    self.declare("ascii_eq", EQ);
                    return Some(format!(
                        "_blood_ascii_eq({}, {})",
                        self.render_expr(&a.2, Some("[u8]")),
                        self.render_expr(&b.2, Some("[u8]"))
                    ));
                }
                ("into_bytes", [s]) => {
                    self.declare_log_support();
                    return Some(format!(
                        "_blood_text_into_bytes({})",
                        self.render_expr(&s.2, Some("str"))
                    ));
                }
                ("repeat", [text, count]) => {
                    if self.compact_text {
                        self.declare(
                            "repeat",
                            "fn _blood_repeat(s: str, n: u64) -> _BloodText {
    let mut value = _BloodText.new()
    for i in 0u64..n { value.push_str(s) }
    value
}",
                        );
                    } else {
                        self.declare(
                            "repeat",
                            "fn _blood_repeat(s: str, n: u64) -> String {
    let mut value = String.from(\"\")
    for i in 0u64..n { value.push_str(s) }
    value
}",
                        );
                    }
                    return Some(format!(
                        "_blood_repeat({}, {})",
                        self.render_expr(&text.2, Some("str")),
                        self.render_expr(&count.2, Some("u64"))
                    ));
                }
                (op, [a]) => {
                    let (ret, value) = match op {
                        "is_ascii_lower" => ("bool", "x >= 97u8 && x <= 122u8"),
                        "is_ascii_upper" => ("bool", "x >= 65u8 && x <= 90u8"),
                        "is_ascii_alnum" => ("bool", "(x >= 48u8 && x <= 57u8) || ((x | 32u8) >= 97u8 && (x | 32u8) <= 122u8)"),
                        "is_ascii_space" => ("bool", "x == 32u8 || x == 9u8 || x == 10u8 || x == 12u8 || x == 13u8"),
                        "is_ascii_digit" => ("bool", "x >= 48u8 && x <= 57u8"),
                        "is_ascii_alpha" => ("bool", "(x | 32u8) >= 97u8 && (x | 32u8) <= 122u8"),
                        "ascii_lower" => {
                            ("u8", "if x >= 65u8 && x <= 90u8 { x + 32u8 } else { x }")
                        }
                        "ascii_upper" => {
                            ("u8", "if x >= 97u8 && x <= 122u8 { x - 32u8 } else { x }")
                        }
                        _ => return None,
                    };
                    let name = format!("_blood_{op}");
                    self.declare(&name, &format!("fn {name}(x: u8) -> {ret} {{ {value} }}"));
                    return Some(format!("{name}({})", self.render_expr(&a.2, Some("u8"))));
                }
                _ => return None,
            }
        }
        if class == "std.bytes" {
            match (method, args) {
                ("count_byte", [b, val]) => {
                    self.declare(
                        "count_byte",
                        "fn _blood_count_byte(b:[u8], byte:u8) -> u64 {
    let mut count = 0u64
    for i in 0usize..b.len() { if b[i] == byte { count += 1u64 } }
    count
}",
                    );
                    return Some(format!(
                        "_blood_count_byte({}, {})",
                        self.render_expr(&b.2, Some("[u8]")),
                        self.render_expr(&val.2, Some("u8"))
                    ));
                }
                ("rfind_byte", [b, val]) => {
                    self.declare(
                        "rfind_byte",
                        "fn _blood_rfind_byte(b:[u8], byte:u8) -> Option<u64> {
    let mut i = b.len()
    while i > 0usize {
        i -= 1usize
        if b[i] == byte { return Some(i.to_u64()) }
    }
    None
}",
                    );
                    return Some(format!(
                        "_blood_rfind_byte({}, {})",
                        self.render_expr(&b.2, Some("[u8]")),
                        self.render_expr(&val.2, Some("u8"))
                    ));
                }
                ("find_any2", [b, a, z]) => {
                    self.declare("find", FIND);
                    self.declare(
                        "find_any2",
                        "fn _blood_find_any2(b: [u8], x:u8, y:u8) -> Option<u64> {
    let at = _blood_find(b, 0u64, b.len().to_u64(), x, true, y)
    if at < b.len().to_u64() { Some(at) } else { None }
}",
                    );
                    return Some(format!(
                        "_blood_find_any2({}, {}, {})",
                        self.render_expr(&b.2, Some("[u8]")),
                        self.render_expr(&a.2, Some("u8")),
                        self.render_expr(&z.2, Some("u8"))
                    ));
                }
                ("find_byte", [b, start, end, val]) | ("find_byte2", [b, start, end, val, _]) => {
                    self.declare("find", FIND);
                    let extra = if args.len() == 5 {
                        self.render_expr(&args[4].2, Some("u8"))
                    } else {
                        "0u8".into()
                    };
                    return Some(format!(
                        "_blood_find({}, {}, {}, {}, {}, {})",
                        self.render_expr(&b.2, Some("[u8]")),
                        self.render_expr(&start.2, Some("u64")),
                        self.render_expr(&end.2, Some("u64")),
                        self.render_expr(&val.2, Some("u8")),
                        args.len() == 5,
                        extra
                    ));
                }
                ("eq_ignore_ascii_case", [b, start, end, other]) => {
                    self.declare("ascii_eq", EQ);
                    return Some(format!(
                        "_blood_ascii_eq({}[{}..{}], {})",
                        self.render_expr(&b.2, Some("[u8]")),
                        self.render_as_usize(&start.2),
                        self.render_as_usize(&end.2),
                        self.render_expr(&other.2, Some("[u8]"))
                    ));
                }
                _ => return None,
            }
        }
        if !matches!(
            method,
            "push"
                | "next_word"
                | "byte"
                | "trim_view"
                | "find_byte_in"
                | "eq_ignore_ascii_case"
                | "clone"
        ) || !matches!(
            self.infer_expr_type(owner).as_deref(),
            Some("str" | "String")
        ) {
            return None;
        }
        let text = self.render_expr(owner, Some("str"));
        match (method, args) {
            ("push", [s])
                if matches!(
                    self.infer_expr_type(&s.2).as_deref(),
                    Some("str" | "String")
                ) =>
            {
                Some(format!(
                    "{}.push_str({})",
                    self.render_expr(owner, None),
                    self.render_expr(&s.2, Some("str"))
                ))
            }
            ("byte", [i]) => Some(format!("{text}.as_bytes()[{}]", self.render_as_usize(&i.2))),
            ("clone", []) => Some(format!("String.from({text})")),
            ("next_word", [i]) => {
                self.declare("word", WORD);
                Some(format!(
                    "_blood_word({text}, {})",
                    self.render_expr(&i.2, Some("u64"))
                ))
            }
            ("trim_view", []) => {
                self.declare("trim", TRIM);
                Some(format!("_blood_trim({text})"))
            }
            ("find_byte_in", [start, end, val]) => {
                self.declare("find", FIND);
                Some(format!(
                    "_blood_find({text}.as_bytes(), {}, {}, {}, false, 0u8)",
                    self.render_expr(&start.2, Some("u64")),
                    self.render_expr(&end.2, Some("u64")),
                    self.render_expr(&val.2, Some("u8"))
                ))
            }
            ("eq_ignore_ascii_case", [other]) => {
                self.declare("ascii_eq", EQ);
                Some(format!(
                    "_blood_ascii_eq({text}.as_bytes(), {})",
                    self.render_expr(&other.2, Some("[u8]"))
                ))
            }
            _ => None,
        }
    }
}

const FIND: &str =
    "fn _blood_find(b: [u8], start: u64, end: u64, x: u8, pair: bool, y: u8) -> u64 {
    for i in start..end {
        let c = b[i.to_usize()]
        if c == x || (pair && c == y) { return i }
    }
    end
}";
const EQ: &str = "fn _blood_ascii_eq(a: [u8], b: [u8]) -> bool {
    if a.len() != b.len() { return false }
    for i in 0usize..a.len() {
        if a[i] != b[i] {
            let x = a[i] | 32u8
            if x < 97u8 || x > 122u8 || x != (b[i] | 32u8) { return false }
        }
    }
    true
}";
const WORD: &str = "fn _blood_word(s: str, offset: u64) -> (u64, u64) {
    let bytes = s.as_bytes()
    let mut at = offset.to_usize()
    while at < bytes.len() && (bytes[at] == 32u8 || (bytes[at] >= 9u8 && bytes[at] <= 13u8)) { at += 1usize }
    let start = at
    while at < bytes.len() && bytes[at] != 32u8 && (bytes[at] < 9u8 || bytes[at] > 13u8) { at += 1usize }
    (start.to_u64(), at.to_u64())
}";
const TRIM: &str = "fn _blood_trim(s: str) -> str from s {
    let b = s.as_bytes()
    let mut start = 0usize
    let mut end = b.len()
    while start < end && (b[start] == 32u8 || (b[start] >= 9u8 && b[start] <= 13u8)) { start += 1usize }
    while end > start && (b[end-1usize] == 32u8 || (b[end-1usize] >= 9u8 && b[end-1usize] <= 13u8)) { end -= 1usize }
    s[start..end]
}";
