//! C process boundaries. Keep argv separate from its cursor and expose the
//! translated entry to callers that need an explicit argument vector.
use super::{escape_slime_string, safe_ident, BTreeSet, CCtx, Expr, FnDecl};
use std::fmt::Write;

pub(crate) fn effects(caps: &BTreeSet<String>) -> String {
    if caps.is_empty() {
        String::new()
    } else {
        format!(
            " uses {{ {} }}",
            caps.iter().cloned().collect::<Vec<_>>().join(", ")
        )
    }
}

pub(super) fn has_argv(f: &FnDecl) -> bool {
    if f.name != "main" || f.params.len() != 2 {
        return false;
    }
    let n = &f.params[0].ty;
    let v = &f.params[1].ty;
    n.base == "int"
        && n.ptr_depth == 0
        && v.base == "char"
        && (v.ptr_depth == 2 || (v.ptr_depth == 1 && v.array_dims.len() == 1))
}

impl CCtx {
    pub(super) fn emit_process(&mut self, argv: bool, mut caps: BTreeSet<String>) {
        caps.insert("Process".into());
        let salt = if self.opaque_ids.is_empty() {
            ""
        } else {
            caps.insert("Clock".into());
            ", Clock.now_ns().to_u64() & 0x00007ffffffff000u64"
        };
        self.em.capabilities.extend(caps.iter().cloned());
        self.em
            .writeln(&format!("pub fn main(){} {{", effects(&caps)));
        if argv {
            self.em
                .writeln("    let mut c_args: Vec<String> = Vec.new()");
            self.em
                .writeln("    for i in 0u32..Process.arg_count() { c_args.push(Process.arg(i)) }");
            self.em.writeln(&format!(
                "    let status = c_entry(c_args.as_slice(){salt})"
            ));
        } else {
            self.em.writeln("    let status = c_entry()");
        }
        self.em
            .writeln("    if status != 0i32 { Process.exit(status) }");
        self.em.writeln("}");
    }

    pub(super) fn process_call(&mut self, name: &str, args: &[Expr]) -> Option<String> {
        if self.fn_param_types.contains_key(&safe_ident(name))
            || self.local_ctype(name).is_some()
        {
            return None;
        }
        match (name, args) {
            ("time", [Expr::Ident(null, _)]) if null == "NULL" => {
                Some("(Clock.unix_ms().to_i64() / 1000i64)".into())
            }
            ("atoi", [arg]) => {
                self.builtins.insert("atoi".into());
                Some(format!("c_atoi({})", self.render_expr(arg, None)))
            }
            ("strcmp", [a, b]) => {
                self.builtins.insert("strcmp".into());
                Some(format!(
                    "c_strcmp({}, {})",
                    self.render_expr(a, None),
                    self.render_expr(b, None)
                ))
            }
            ("strncmp", [a, b, n]) => {
                self.builtins.insert("strncmp".into());
                Some(format!(
                    "c_strncmp({}, {}, {})",
                    self.render_expr(a, None),
                    self.render_expr(b, None),
                    self.render_expr(n, Some("usize"))
                ))
            }
            ("strlen", [a]) => Some(format!("({}).len()", self.render_expr(a, None))),
            ("memcmp", [a, b, n]) => {
                self.builtins.insert("memcmp".into());
                let lhs = self.render_bytes_slice(a);
                let rhs = self.render_bytes_slice(b);
                Some(format!(
                    "c_memcmp({lhs}, {rhs}, {})",
                    self.render_expr(n, Some("usize"))
                ))
            }
            ("INT32_C", [x]) => Some(self.render_expr(x, Some("i32"))),
            ("UINT32_C", [x]) => Some(self.render_expr(x, Some("u32"))),
            ("INT64_C", [x]) => Some(self.render_expr(x, Some("i64"))),
            ("UINT64_C", [x]) => Some(self.render_expr(x, Some("u64"))),
            ("abs", [x]) => {
                let v = self.render_expr(x, Some("i32"));
                Some(format!("({v}).abs()"))
            }
            ("labs" | "llabs", [x]) => {
                let v = self.render_expr(x, Some("i64"));
                Some(format!("({v}).abs()"))
            }
            ("fabs" | "sqrt" | "floor" | "ceil" | "round" | "sin" | "cos" | "tan"
            | "asin" | "acos" | "atan" | "exp" | "log" | "log2", [x]) => {
                let meth = if name == "fabs" { "abs" } else { name };
                Some(format!("({}).{meth}()", self.render_expr(x, Some("f64"))))
            }
            ("fabsf" | "sqrtf" | "floorf" | "ceilf" | "roundf" | "sinf" | "cosf" | "tanf"
            | "asinf" | "acosf" | "atanf" | "expf" | "logf" | "log2f", [x]) => {
                let meth = match name {
                    "fabsf" => "abs",
                    other => other.strip_suffix('f').unwrap_or(other),
                };
                Some(format!("({}).{meth}()", self.render_expr(x, Some("f32"))))
            }
            ("trunc", [x]) => Some(format!(
                "{{ let _c_tr = ({}); if _c_tr < 0.0 {{ _c_tr.ceil() }} else {{ _c_tr.floor() }} }}",
                self.render_expr(x, Some("f64"))
            )),
            ("truncf", [x]) => Some(format!(
                "{{ let _c_tr = ({}); if _c_tr < 0.0f32 {{ _c_tr.ceil() }} else {{ _c_tr.floor() }} }}",
                self.render_expr(x, Some("f32"))
            )),
            ("pow" | "atan2" | "hypot", [a, b]) => Some(format!(
                "({}).{name}({})",
                self.render_expr(a, Some("f64")),
                self.render_expr(b, Some("f64"))
            )),
            ("powf" | "atan2f" | "hypotf", [a, b]) => {
                let meth = name.strip_suffix('f').unwrap_or(name);
                Some(format!(
                    "({}).{meth}({})",
                    self.render_expr(a, Some("f32")),
                    self.render_expr(b, Some("f32"))
                ))
            }
            ("fmin" | "fmax", [a, b]) => {
                let meth = if name == "fmin" { "min" } else { "max" };
                Some(format!(
                    "({}).{meth}({})",
                    self.render_expr(a, Some("f64")),
                    self.render_expr(b, Some("f64"))
                ))
            }
            ("fminf" | "fmaxf", [a, b]) => {
                let meth = if name == "fminf" { "min" } else { "max" };
                Some(format!(
                    "({}).{meth}({})",
                    self.render_expr(a, Some("f32")),
                    self.render_expr(b, Some("f32"))
                ))
            }
            ("isdigit" | "isalpha" | "isalnum" | "isspace" | "islower" | "isupper"
            | "isxdigit" | "tolower" | "toupper", [x]) => {
                self.builtins.insert(name.into());
                Some(format!("c_{name}({})", self.render_expr(x, Some("i32"))))
            }
            _ => None,
        }
    }

    fn render_bytes_slice(&mut self, expr: &Expr) -> String {
        let ty = self.infer_expr_type(expr);
        let rendered = self.render_expr(expr, None);
        if ty.as_deref() == Some("str") {
            format!("{rendered}.as_bytes()")
        } else if ty.as_deref().is_some_and(|t| t.starts_with("[u8;")) {
            format!("{rendered}.as_slice()")
        } else if let Expr::Ident(n, _) = expr {
            if let Some(off) = self.slice_cursor_params.get(&safe_ident(n)) {
                format!("{rendered}[{off}..{rendered}.len()]")
            } else {
                rendered
            }
        } else {
            rendered
        }
    }

    pub(super) fn emit_helpers(&mut self) {
        if self.builtins.contains("strcmp") {
            self.em.out.push_str(STRCMP);
        }
        if self.builtins.contains("strncmp") {
            self.em.out.push_str(STRNCMP);
        }
        if self.builtins.contains("memcmp") {
            self.em.out.push_str(MEMCMP);
        }
        if self.builtins.contains("atoi") {
            self.em.out.push_str(ATOI);
        }
        if self.builtins.contains("putchar") {
            self.em.out.push_str(PUTCHAR);
        }
        for (key, src) in CTYPE_HELPERS {
            if self.builtins.contains(*key) {
                self.em.out.push_str(src);
            }
        }
    }

    /// Lower only literal formats whose entire argument list we understand.
    /// Evaluate all arguments once before printing any of the pieces.
    pub(super) fn printf(&mut self, args: &[Expr]) -> Option<String> {
        let (Expr::Str(text, _), args) = args.split_first()? else {
            return None;
        };
        let mut tail = text.as_str();
        let mut literal = String::new();
        let mut output = String::new();
        let mut values = Vec::new();
        while let Some((prefix, after)) = tail.split_once('%') {
            literal.push_str(prefix);
            if let Some(next) = after.strip_prefix('%') {
                literal.push('%');
                tail = next;
                continue;
            }
            if !literal.is_empty() {
                let _ = writeln!(output, "print({})", escape_slime_string(&literal));
                literal.clear();
            }
            let (consumed, ty, fmt) = parse_printf_spec(after)?;
            tail = &after[consumed..];
            let id = format!("c_value_{}", values.len());
            values.push((ty, id.clone()));
            if ty == "u8" {
                let _ = writeln!(output, "c_putchar({id})");
            } else {
                let _ = writeln!(output, "print(\"{{{id}{fmt}}}\")");
            }
        }
        if values.len() != args.len() {
            return None;
        }
        literal.push_str(tail);
        if !literal.is_empty() {
            let _ = writeln!(output, "print({})", escape_slime_string(&literal));
        }
        if args.is_empty() {
            return Some(output);
        }
        let mut block = String::from("{\n");
        for (arg, (ty, id)) in args.iter().zip(values) {
            if ty == "u8" {
                self.builtins.insert("putchar".into());
            }
            let value = self.render_expr(arg, Some(ty));
            let _ = writeln!(block, "    let {id}: {ty} = {value}");
        }
        for line in output.lines() {
            let _ = writeln!(block, "    {line}");
        }
        block.push('}');
        Some(block)
    }
}

const STRCMP: &str = r#"
fn c_strcmp(lhs: str, rhs: str) -> i32 {
    let a = lhs.as_bytes()
    let b = rhs.as_bytes()
    let mut i = 0usize
    loop {
        let x = if i < a.len() { a[i] } else { 0u8 }
        let y = if i < b.len() { b[i] } else { 0u8 }
        if x != y || x == 0u8 { return x.to_i32() - y.to_i32() }
        i += 1usize
    }
}
"#;

const ATOI: &str = r#"
fn c_atoi(text: str) -> i32 {
    let b = text.as_bytes()
    let mut i = 0usize
    while i < b.len() && (b[i] == 32u8 || (b[i] >= 9u8 && b[i] <= 13u8)) { i += 1usize }
    let negative = i < b.len() && b[i] == 45u8
    if negative || (i < b.len() && b[i] == 43u8) { i += 1usize }
    let mut n = 0u32
    while i < b.len() && b[i] >= 48u8 && b[i] <= 57u8 {
        n = n.wrapping_mul(10u32).wrapping_add((b[i] - 48u8).to_u32())
        i += 1usize
    }
    if negative { n = 0u32.wrapping_sub(n) }
    n.wrapping_to_i32()
}
"#;

const PUTCHAR: &str = r#"
fn c_putchar(value: u8) uses { Console } {
    let bytes = [value]
    match str.from_utf8(bytes) {
        Ok(text) => print(text.as_str()),
        Err(_) => { assert false },
    }
}
"#;

const STRNCMP: &str = r#"
fn c_strncmp(lhs: str, rhs: str, n: usize) -> i32 {
    let a = lhs.as_bytes()
    let b = rhs.as_bytes()
    let mut i = 0usize
    while i < n {
        let x = if i < a.len() { a[i] } else { 0u8 }
        let y = if i < b.len() { b[i] } else { 0u8 }
        if x != y || x == 0u8 { return x.to_i32() - y.to_i32() }
        i += 1usize
    }
    0i32
}
"#;

const MEMCMP: &str = r#"
fn c_memcmp(lhs: [u8], rhs: [u8], n: usize) -> i32 {
    let mut i = 0usize
    while i < n {
        let x = lhs[i]
        let y = rhs[i]
        if x != y { return x.to_i32() - y.to_i32() }
        i += 1usize
    }
    0i32
}
"#;

const CTYPE_HELPERS: &[(&str, &str)] = &[
    ("isdigit", "\nfn c_isdigit(c: i32) -> i32 { if c >= 48i32 && c <= 57i32 { 1i32 } else { 0i32 } }\n"),
    ("isupper", "\nfn c_isupper(c: i32) -> i32 { if c >= 65i32 && c <= 90i32 { 1i32 } else { 0i32 } }\n"),
    ("islower", "\nfn c_islower(c: i32) -> i32 { if c >= 97i32 && c <= 122i32 { 1i32 } else { 0i32 } }\n"),
    ("isalpha", "\nfn c_isalpha(c: i32) -> i32 { if (c >= 65i32 && c <= 90i32) || (c >= 97i32 && c <= 122i32) { 1i32 } else { 0i32 } }\n"),
    ("isalnum", "\nfn c_isalnum(c: i32) -> i32 { if (c >= 48i32 && c <= 57i32) || (c >= 65i32 && c <= 90i32) || (c >= 97i32 && c <= 122i32) { 1i32 } else { 0i32 } }\n"),
    ("isspace", "\nfn c_isspace(c: i32) -> i32 { if c == 32i32 || (c >= 9i32 && c <= 13i32) { 1i32 } else { 0i32 } }\n"),
    ("isxdigit", "\nfn c_isxdigit(c: i32) -> i32 { if (c >= 48i32 && c <= 57i32) || (c >= 65i32 && c <= 70i32) || (c >= 97i32 && c <= 102i32) { 1i32 } else { 0i32 } }\n"),
    ("tolower", "\nfn c_tolower(c: i32) -> i32 { if c >= 65i32 && c <= 90i32 { c + 32i32 } else { c } }\n"),
    ("toupper", "\nfn c_toupper(c: i32) -> i32 { if c >= 97i32 && c <= 122i32 { c - 32i32 } else { c } }\n"),
];

pub(super) fn std_const(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "INT8_MAX" => ("i32", "127i32"),
        "INT8_MIN" => ("i32", "(-128i32)"),
        "UINT8_MAX" => ("i32", "255i32"),
        "INT16_MAX" => ("i32", "32767i32"),
        "INT16_MIN" => ("i32", "(-32768i32)"),
        "UINT16_MAX" => ("i32", "65535i32"),
        "INT32_MAX" => ("i32", "2147483647i32"),
        "INT32_MIN" => ("i32", "(-2147483648i32)"),
        "UINT32_MAX" => ("u32", "4294967295u32"),
        "INT64_MAX" => ("i64", "9223372036854775807i64"),
        "INT64_MIN" => ("i64", "(-9223372036854775808i64)"),
        "UINT64_MAX" => ("u64", "18446744073709551615u64"),
        "SIZE_MAX" => ("usize", "18446744073709551615usize"),
        "CHAR_BIT" => ("i32", "8i32"),
        "EXIT_SUCCESS" => ("i32", "0i32"),
        "EXIT_FAILURE" => ("i32", "1i32"),
        _ => return None,
    })
}

pub(super) fn std_fn_ret_type(name: &str) -> Option<&'static str> {
    Some(match name {
        "time" | "labs" | "llabs" => "i64",
        "strlen" => "usize",
        "atoi" | "strcmp" | "strncmp" | "memcmp" | "abs" | "INT32_C" | "isdigit" | "isalpha"
        | "isalnum" | "isspace" | "islower" | "isupper" | "isxdigit" | "tolower" | "toupper" => "i32",
        "UINT32_C" => "u32",
        "INT64_C" => "i64",
        "UINT64_C" => "u64",
        "fabs" | "sqrt" | "floor" | "ceil" | "round" | "trunc" | "sin" | "cos" | "tan"
        | "asin" | "acos" | "atan" | "atan2" | "exp" | "log" | "log2" | "pow" | "hypot"
        | "fmin" | "fmax" => "f64",
        "fabsf" | "sqrtf" | "floorf" | "ceilf" | "roundf" | "truncf" | "sinf" | "cosf" | "tanf"
        | "asinf" | "acosf" | "atanf" | "atan2f" | "expf" | "logf" | "log2f" | "powf" | "hypotf"
        | "fminf" | "fmaxf" => "f32",
        _ => return None,
    })
}

/// Parses a C `printf` conversion spec after `%` and maps it to a Slime type and format string.
/// Returns `None` for dynamic widths/precisions, `%p`/`%n`/`%o`, or specs outside Slime's `FormatSpec`.
fn parse_printf_spec(after: &str) -> Option<(usize, &'static str, String)> {
    let bytes = after.as_bytes();
    let mut i = 0usize;
    let left_align = if bytes.get(i) == Some(&b'-') {
        i += 1;
        true
    } else {
        false
    };
    let plus = if bytes.get(i) == Some(&b'+') {
        i += 1;
        true
    } else {
        false
    };
    let zero_pad = if !left_align && bytes.get(i) == Some(&b'0') {
        i += 1;
        true
    } else {
        false
    };
    let w_start = i;
    while bytes.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    let width = if i > w_start {
        let w = after[w_start..i].parse::<u32>().ok()?;
        if w == 0 || w > 1024 {
            return None;
        }
        Some(w)
    } else {
        None
    };
    if zero_pad && width.is_none() {
        return None;
    }
    let precision = if bytes.get(i) == Some(&b'.') {
        i += 1;
        let p_start = i;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == p_start {
            return None;
        }
        let p = after[p_start..i].parse::<u32>().ok()?;
        if p > 12 {
            return None;
        }
        Some(p)
    } else {
        None
    };
    let len = if after[i..].starts_with("ll") {
        i += 2;
        "ll"
    } else if after[i..].starts_with("hh") {
        i += 2;
        "hh"
    } else if bytes.get(i) == Some(&b'h') {
        i += 1;
        "h"
    } else if bytes.get(i) == Some(&b'l') {
        i += 1;
        "l"
    } else if bytes.get(i) == Some(&b'z') {
        i += 1;
        "z"
    } else {
        ""
    };
    let conv = *bytes.get(i)? as char;
    i += 1;
    let (ty, radix, is_signed_dec, is_float) = match conv {
        'd' | 'i' => (
            match len {
                "ll" | "l" => "i64",
                "z" => "isize",
                "" | "h" | "hh" => "i32",
                _ => return None,
            },
            "",
            true,
            false,
        ),
        'u' => (
            match len {
                "ll" | "l" => "u64",
                "z" => "usize",
                "" | "h" | "hh" => "u32",
                _ => return None,
            },
            "",
            false,
            false,
        ),
        'x' => (
            match len {
                "ll" | "l" => "u64",
                "z" => "usize",
                "" | "h" | "hh" => "u32",
                _ => return None,
            },
            "x",
            false,
            false,
        ),
        'X' => (
            match len {
                "ll" | "l" => "u64",
                "z" => "usize",
                "" | "h" | "hh" => "u32",
                _ => return None,
            },
            "X",
            false,
            false,
        ),
        'f' if len.is_empty() || len == "l" => ("f64", "", false, true),
        's' if len.is_empty() && !plus && !zero_pad && precision.is_none() => {
            let align = if left_align { '<' } else { '>' };
            let fmt = width.map(|w| format!("{align}{w}")).unwrap_or_default();
            return Some((i, "str", if fmt.is_empty() { fmt } else { format!(":{fmt}") }));
        }
        'c' if len.is_empty() && !plus && !zero_pad && !left_align && width.is_none() && precision.is_none() => {
            return Some((i, "u8", String::new()));
        }
        _ => return None,
    };
    if plus && !(is_signed_dec || is_float) {
        return None;
    }
    if precision.is_some() && !is_float {
        return None;
    }
    let mut spec = String::new();
    if width.is_some() && !zero_pad {
        spec.push(if left_align { '<' } else { '>' });
    }
    if plus {
        spec.push('+');
    }
    if zero_pad {
        spec.push('0');
    }
    if let Some(w) = width {
        let _ = write!(spec, "{w}");
    }
    if is_float {
        let p = precision.unwrap_or(6);
        let _ = write!(spec, ".{p}");
    }
    spec.push_str(radix);
    let fmt = if spec.is_empty() {
        String::new()
    } else {
        format!(":{spec}")
    };
    Some((i, ty, fmt))
}
