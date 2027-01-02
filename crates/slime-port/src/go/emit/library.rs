//! Standard library calls with package- and file-scoped alias resolution.

use super::{escape_slime_string, utf8, Expr, GoCtx};

impl GoCtx {
    pub(super) fn library_type(&self, callee: &Expr, args: &[Expr]) -> Option<String> {
        match callee {
            Expr::Ident(n, _) if n == "string" && args.len() == 1 => {
                let raw = matches!(
                    self.infer_expr_type(&args[0]).as_deref(),
                    Some("Vec<u8>" | "[u8]" | "_GoString")
                );
                Some(if raw { "_GoString" } else { "String" }.into())
            }
            Expr::Selector(base, n, line)
                if self.imported(base, *line, "strings")
                    && matches!(
                        n.as_str(),
                        "Repeat" | "Replace" | "ReplaceAll" | "ToUpper" | "Join"
                    ) =>
            {
                Some("String".into())
            }
            Expr::Selector(base, n, line)
                if self.imported(base, *line, "bytes")
                    && matches!(n.as_str(), "TrimSpace" | "TrimPrefix" | "TrimSuffix") =>
            {
                Some("[u8]".into())
            }
            Expr::Selector(base, n, line)
                if self.imported(base, *line, "bytes")
                    && matches!(n.as_str(), "HasPrefix" | "HasSuffix" | "Contains" | "Equal") =>
            {
                Some("bool".into())
            }
            Expr::Selector(base, n, line)
                if self.imported(base, *line, "bytes") && n == "Index" =>
            {
                Some("i64".into())
            }
            Expr::Selector(base, n, line)
                if self.imported(base, *line, "strconv") && n == "Itoa" =>
            {
                Some("String".into())
            }
            Expr::Selector(base, n, line)
                if self.imported(base, *line, "strconv") && n == "ParseBool" =>
            {
                Some("Result<bool, str>".into())
            }
            Expr::Selector(base, n, line)
                if self.imported(base, *line, "strconv") && n == "ParseInt" =>
            {
                Some("Result<i64, str>".into())
            }
            Expr::Selector(base, n, line)
                if self.imported(base, *line, "strconv") && n == "ParseUint" =>
            {
                Some("Result<u64, str>".into())
            }
            Expr::Selector(base, n, line)
                if self.imported(base, *line, "strconv") && n == "ParseFloat" =>
            {
                Some("Result<f64, str>".into())
            }
            Expr::Selector(base, n, line)
                if self.imported(base, *line, "strconv") && n == "Unquote" =>
            {
                Some("Result<String, str>".into())
            }
            Expr::Selector(base, n, line)
                if self.imported(base, *line, "math/bits")
                    && matches!(n.as_str(), "Len" | "Len64" | "Len32" | "OnesCount" | "OnesCount64" | "OnesCount32") =>
            {
                Some("i64".into())
            }
            Expr::Selector(base, n, line)
                if self.imported(base, *line, "strings")
                    && matches!(n.as_str(), "TrimSpace" | "TrimPrefix" | "TrimSuffix") =>
            {
                Some("str".into())
            }
            Expr::Selector(base, n, line)
                if self.imported(base, *line, "strings")
                    && matches!(n.as_str(), "HasPrefix" | "HasSuffix" | "Contains") =>
            {
                Some("bool".into())
            }
            Expr::Selector(base, n, line)
                if self.imported(base, *line, "strings") && n == "Index" =>
            {
                Some("i64".into())
            }
            Expr::Selector(base, n, line)
                if self.imported(base, *line, "strings") && n == "Split" =>
            {
                Some("Vec<str>".into())
            }
            Expr::Selector(base, n, line)
                if self.imported(base, *line, "math")
                    && matches!(
                        n.as_str(),
                        "Abs" | "Floor" | "Ceil" | "Round" | "Trunc" | "Sqrt" | "Pow"
                        | "Min" | "Max" | "Sin" | "Cos" | "Tan" | "Exp" | "Log" | "Log2" | "Hypot"
                    ) =>
            {
                Some("f64".into())
            }
            Expr::Selector(base, n, line)
                if self.imported(base, *line, "strconv") && n == "Itoa" =>
            {
                Some("String".into())
            }
            Expr::Selector(base, n, line)
                if self.imported(base, *line, "time") && matches!(n.as_str(), "Since" | "Now") =>
            {
                Some("u64".into())
            }
            _ => None,
        }
    }

    pub(super) fn library_call(&mut self, callee: &Expr, args: &[Expr]) -> Option<String> {
        if let (Expr::Ident(name, _), [arg]) = (callee, args) {
            if name == "string" {
                let ty = self.infer_expr_type(arg);
                if matches!(ty.as_deref(), Some("Vec<u8>" | "[u8]" | "_GoString")) {
                    self.helpers.insert(super::buffers::COPY);
                    return Some(format!("_go_copy_bytes({})", self.arg_bytes(arg)));
                }
                if matches!(ty.as_deref(), Some("str" | "String")) {
                    return Some(self.render_expr(arg, Some("String")));
                }
                self.helpers.insert(utf8::ENCODE);
                return Some(format!("_go_rune({})", self.render_expr(arg, Some("i32"))));
            }
        }
        let Expr::Selector(base, name, line) = callee else {
            return None;
        };
        if self.imported(base, *line, "time") {
            self.clock = true;
            return match (name.as_str(), args) {
                ("Now", []) => Some("Clock.now_ns()".into()),
                ("Since", [start]) => Some(format!(
                    "Clock.now_ns() - {}",
                    self.render_expr(start, Some("u64"))
                )),
                _ => None,
            };
        }
        if self.imported(base, *line, "strings") {
            return match (name.as_str(), args) {
                ("Cut", [s, sep]) => {
                    self.helpers.insert(STR_CUT);
                    Some(format!(
                        "_go_str_cut({}, {})",
                        self.render_expr(s, Some("str")),
                        self.render_expr(sep, Some("str"))
                    ))
                }
                ("CutPrefix", [s, p]) => Some(format!(
                    "{{ let _go_s = {}; let _go_p = {}; if _go_s.starts_with(_go_p) {{ (_go_s[_go_p.len().._go_s.len()], true) }} else {{ (_go_s, false) }} }}",
                    self.render_expr(s, Some("str")),
                    self.render_expr(p, Some("str"))
                )),
                ("CutSuffix", [s, p]) => Some(format!(
                    "{{ let _go_s = {}; let _go_p = {}; if _go_s.ends_with(_go_p) {{ (_go_s[0usize..(_go_s.len() - _go_p.len())], true) }} else {{ (_go_s, false) }} }}",
                    self.render_expr(s, Some("str")),
                    self.render_expr(p, Some("str"))
                )),
                ("Repeat", [s, n]) => Some(format!(
                    "({}).repeat({})",
                    self.render_expr(s, Some("str")),
                    self.index_bound(n)
                )),
                ("HasPrefix", [s, p]) => Some(format!(
                    "({}).starts_with({})",
                    self.render_expr(s, Some("str")),
                    self.render_expr(p, Some("str"))
                )),
                ("HasSuffix", [s, p]) => Some(format!(
                    "({}).ends_with({})",
                    self.render_expr(s, Some("str")),
                    self.render_expr(p, Some("str"))
                )),
                ("Contains", [s, sub]) => Some(format!(
                    "({}).contains({})",
                    self.render_expr(s, Some("str")),
                    self.render_expr(sub, Some("str"))
                )),
                ("TrimSpace", [s]) => Some(format!("({}).trim()", self.render_expr(s, Some("str")))),
                ("ToUpper", [s]) => Some(format!("({}).to_uppercase()", self.render_expr(s, Some("str")))),
                ("Split", [s, sep]) => Some(format!(
                    "({}).split({})",
                    self.render_expr(s, Some("str")),
                    self.render_expr(sep, Some("str"))
                )),
                ("Index", [s, sub]) => Some(format!(
                    "match ({}).find({}) {{ Some(_go_idx) => _go_idx.to_i64(), None => -1i64 }}",
                    self.render_expr(s, Some("str")),
                    self.render_expr(sub, Some("str"))
                )),
                ("Join", [xs, sep]) => {
                    self.helpers.insert(JOIN);
                    Some(format!(
                        "_go_join({}, {})",
                        self.render_expr(xs, None),
                        self.render_expr(sep, Some("str"))
                    ))
                }
                ("TrimPrefix", [s, p]) => Some(format!(
                    "{{ let _go_s = {}; let _go_p = {}; if _go_s.starts_with(_go_p) {{ _go_s[_go_p.len().._go_s.len()] }} else {{ _go_s }} }}",
                    self.render_expr(s, Some("str")),
                    self.render_expr(p, Some("str"))
                )),
                ("TrimSuffix", [s, p]) => Some(format!(
                    "{{ let _go_s = {}; let _go_p = {}; if _go_s.ends_with(_go_p) {{ _go_s[0usize..(_go_s.len() - _go_p.len())] }} else {{ _go_s }} }}",
                    self.render_expr(s, Some("str")),
                    self.render_expr(p, Some("str"))
                )),
                ("ReplaceAll", [s, a, b]) | ("Replace", [s, a, b, _]) => {
                    self.helpers.insert(REPLACE);
                    let count = args
                        .get(3)
                        .map(|n| self.render_expr(n, Some("i64")))
                        .unwrap_or_else(|| "-1i64".into());
                    Some(format!(
                        "_go_replace({}, {}, {}, {count})",
                        self.render_expr(s, Some("str")),
                        self.render_expr(a, Some("str")),
                        self.render_expr(b, Some("str"))
                    ))
                }
                _ => None,
            };
        }
        if self.imported(base, *line, "math") {
            return match (name.as_str(), args) {
                ("Abs" | "Floor" | "Ceil" | "Round" | "Sqrt" | "Sin" | "Cos" | "Tan"
                | "Exp" | "Log" | "Log2", [x]) => {
                    let meth = name.to_ascii_lowercase();
                    Some(format!("({}).{meth}()", self.render_expr(x, Some("f64"))))
                }
                ("Trunc", [x]) => Some(format!(
                    "{{ let _go_tr = ({}); if _go_tr < 0.0 {{ _go_tr.ceil() }} else {{ _go_tr.floor() }} }}",
                    self.render_expr(x, Some("f64"))
                )),
                ("Pow" | "Min" | "Max" | "Hypot", [a, b]) => {
                    let meth = name.to_ascii_lowercase();
                    Some(format!(
                        "({}).{meth}({})",
                        self.render_expr(a, Some("f64")),
                        self.render_expr(b, Some("f64"))
                    ))
                }
                _ => None,
            };
        }
        if self.imported(base, *line, "bytes") {
            return match (name.as_str(), args) {
                ("Equal", [a, b]) => {
                    self.helpers.insert(super::byte_strings::EQUAL);
                    Some(format!(
                        "_go_equal({}, {})",
                        self.arg_bytes(a),
                        self.arg_bytes(b)
                    ))
                }
                ("Cut", [s, sep]) => {
                    self.helpers.insert(BYTES_CUT);
                    Some(format!(
                        "_go_bytes_cut({}, {})",
                        self.arg_bytes(s),
                        self.arg_bytes(sep)
                    ))
                }
                ("CutPrefix", [s, p]) => {
                    self.helpers.insert(BYTES_PREFIX);
                    Some(format!(
                        "_go_bytes_cut_prefix({}, {})",
                        self.arg_bytes(s),
                        self.arg_bytes(p)
                    ))
                }
                ("CutSuffix", [s, p]) => {
                    self.helpers.insert(BYTES_SUFFIX);
                    Some(format!(
                        "_go_bytes_cut_suffix({}, {})",
                        self.arg_bytes(s),
                        self.arg_bytes(p)
                    ))
                }
                _ => None,
            };
        }
        if self.imported(base, *line, "strconv") {
            return match (name.as_str(), args) {
                ("Itoa", [x]) => Some(format!(
                    "{{ let _go_n = {}; \"{{_go_n}}\" }}",
                    self.render_expr(x, Some("i64"))
                )),
                ("Atoi", [s]) => {
                    self.helpers.insert(ATOI);
                    Some(format!("_go_atoi({})", self.render_expr(s, Some("str"))))
                }
                ("ParseBool", [s]) => {
                    self.helpers.insert(PARSE_BOOL);
                    Some(format!("_go_parse_bool({})", self.render_expr(s, Some("str"))))
                }
                ("ParseInt", [s, b, bits]) => {
                    self.helpers.insert(PARSE_INT);
                    Some(format!(
                        "_go_parse_int({}, {}, {})",
                        self.render_expr(s, Some("str")),
                        self.render_expr(b, Some("i64")),
                        self.render_expr(bits, Some("i64"))
                    ))
                }
                ("ParseUint", [s, b, bits]) => {
                    self.helpers.insert(PARSE_UINT);
                    Some(format!(
                        "_go_parse_uint({}, {}, {})",
                        self.render_expr(s, Some("str")),
                        self.render_expr(b, Some("i64")),
                        self.render_expr(bits, Some("i64"))
                    ))
                }
                ("ParseFloat", [s, bits]) => {
                    self.helpers.insert(PARSE_FLOAT);
                    Some(format!(
                        "_go_parse_float({}, {})",
                        self.render_expr(s, Some("str")),
                        self.render_expr(bits, Some("i64"))
                    ))
                }
                ("Unquote", [s]) => {
                    self.helpers.insert(UNQUOTE);
                    Some(format!("_go_unquote({})", self.render_expr(s, Some("str"))))
                }
                _ => None,
            };
        }
        if self.imported(base, *line, "math/bits") {
            return match (name.as_str(), args) {
                ("Add32", [x, y, c]) => {
                    self.helpers.insert(BITS_MATH);
                    Some(format!(
                        "_go_bits_add32({}, {}, {})",
                        self.render_expr(x, Some("u32")),
                        self.render_expr(y, Some("u32")),
                        self.render_expr(c, Some("u32"))
                    ))
                }
                ("Add64" | "Add", [x, y, c]) => {
                    self.helpers.insert(BITS_MATH);
                    Some(format!(
                        "_go_bits_add64({}, {}, {})",
                        self.render_expr(x, Some("u64")),
                        self.render_expr(y, Some("u64")),
                        self.render_expr(c, Some("u64"))
                    ))
                }
                ("Sub32", [x, y, b]) => {
                    self.helpers.insert(BITS_MATH);
                    Some(format!(
                        "_go_bits_sub32({}, {}, {})",
                        self.render_expr(x, Some("u32")),
                        self.render_expr(y, Some("u32")),
                        self.render_expr(b, Some("u32"))
                    ))
                }
                ("Sub64" | "Sub", [x, y, b]) => {
                    self.helpers.insert(BITS_MATH);
                    Some(format!(
                        "_go_bits_sub64({}, {}, {})",
                        self.render_expr(x, Some("u64")),
                        self.render_expr(y, Some("u64")),
                        self.render_expr(b, Some("u64"))
                    ))
                }
                ("Mul32", [x, y]) => {
                    self.helpers.insert(BITS_MATH);
                    Some(format!(
                        "_go_bits_mul32({}, {})",
                        self.render_expr(x, Some("u32")),
                        self.render_expr(y, Some("u32"))
                    ))
                }
                ("Mul64" | "Mul", [x, y]) => {
                    self.helpers.insert(BITS_MATH);
                    Some(format!(
                        "_go_bits_mul64({}, {})",
                        self.render_expr(x, Some("u64")),
                        self.render_expr(y, Some("u64"))
                    ))
                }
                _ => None,
            };
        }
        if self.imported(base, *line, "fmt") && name == "Errorf" && self.raw_strings {
            return self.format_error(args);
        }
        if self.imported(base, *line, "math/rand") {
            return match (name.as_str(), args) {
                ("Seed", [seed]) if self.is_live_seed(seed) => {
                    self.clock = true;
                    self.imported_members
                        .insert("use std.rand.{Rng as _GoRng}\n".into());
                    Some("let mut _go_rng = _GoRng.seed(Clock.now_ns().wrapping_to_u32())".into())
                }
                ("Read", [buffer]) => {
                    self.helpers.insert(RANDOM);
                    Some(format!(
                        "_go_read(mut _go_rng, mut {}.as_mut_slice())",
                        self.render_expr(buffer, None)
                    ))
                }
                _ => None,
            };
        }
        None
    }

    // A wall-clock seed deliberately requests a fresh random sequence. A
    // fixed Go seed would require the Go generator, not a different stream.
    fn is_live_seed(&self, seed: &Expr) -> bool {
        let Expr::Call(method, args, _) = seed else {
            return false;
        };
        if !args.is_empty() {
            return false;
        }
        let Expr::Selector(recv, name, _) = method.as_ref() else {
            return false;
        };
        if name != "UnixNano" {
            return false;
        }
        let Expr::Call(now, args, _) = recv.as_ref() else {
            return false;
        };
        args.is_empty()
            && matches!(now.as_ref(),Expr::Selector(t,m,l) if m=="Now" && self.imported(t,*l,"time"))
    }

    fn format_error(&mut self, args: &[Expr]) -> Option<String> {
        let [Expr::Str(fmt, _), rest @ ..] = args else {
            return None;
        };
        let mut parts = fmt.split("%v");
        let mut out = format!(
            "{{ let mut msg = String.from({})\n",
            escape_slime_string(parts.next()?)
        );
        for arg in rest {
            let trailing = parts.next()?;
            let value = match self.infer_expr_type(arg)?.as_str() {
                "[u8]" | "Vec<u8>" | "_GoString" => {
                    self.helpers.insert(utf8::DECODE);
                    self.helpers.insert(DIAGNOSTIC);
                    format!("_go_diagnostic({}).as_str()", self.arg_bytes(arg))
                }
                "String" | "str" => self.render_expr(arg, Some("str")),
                _ => return None,
            };
            out.push_str(&format!(
                "msg.push_str({value})\nmsg.push_str({})\n",
                escape_slime_string(trailing)
            ));
        }
        (parts.next().is_none()).then(|| out + "msg }")
    }
}

pub(super) const BENCH: &str = "
@copy
pub struct _GoBenchmark {
    pub N: i64,
}
";

const RANDOM: &str = "
fn _go_read(mut rng: _GoRng, mut b: [u8]) -> (i64, Option<String>) {
    let mut i = 0usize
    while i < b.len() {
        let mut bits = rng.next_u32()
        for j in 0usize..4usize {
            if i == b.len() { break }
            b[i] = bits.wrapping_to_u8()
            bits = bits >> 8u32
            i += 1usize
        }
    }
    (b.len().to_i64(), None)
}
";

const REPLACE:&str="
fn _go_replace(s: str, old: str, new: str, n: i64) -> String {
    let mut out = String.with_capacity(s.len())
    let mut cursor = 0usize
    let mut hits = 0i64
    let mut start = 0usize
    while cursor <= s.len() && hits != n {
        if old.len() <= s.len() - cursor && (old.len() == 0usize || s.as_bytes()[cursor] == old.as_bytes()[0usize]) {
            let mut same = true
            for i in 0usize..old.len() {
                if old.as_bytes()[i] != s.as_bytes()[cursor + i] { same = false; break }
            }
            if same {
                out.push_str(s[start..cursor])
                out.push_str(new)
                hits += 1i64
                cursor += old.len()
                start = cursor
                if old.len() > 0usize { continue }
            }
        }
        cursor += 1usize
        while cursor < s.len() && (s.as_bytes()[cursor] & 192u8) == 128u8 { cursor += 1usize }
    }
    out.push_str(s[start..s.len()])
    out
}
";

// Error display is Unicode. Keep malformed bytes in the actual Go string,
// replacing only invalid diagnostic scalars at the text output boundary.
const DIAGNOSTIC: &str = "
fn _go_diagnostic(b: [u8]) -> String {
    let mut msg = String.with_capacity(b.len())
    let mut i = 0usize
    while i < b.len() {
        let (scalar, width) = _go_first(b[i..b.len()])
        let _ = msg.push_scalar(scalar.to_u32())
        i += width.to_usize()
    }
    msg
}
";

const JOIN: &str = "
fn _go_join(xs: Vec<str>, sep: str) -> String {
    let mut out = String.new()
    for i in 0usize..xs.len() {
        if i > 0usize { out.push_str(sep) }
        out.push_str(xs[i])
    }
    out
}
";

const ATOI: &str = "
fn _go_atoi(s: str) -> Result<i64, str> {
    let b = s.as_bytes()
    if b.len() == 0usize { return Err(\"strconv.Atoi: invalid syntax\") }
    let mut i = 0usize
    let neg = b[0usize] == 45u8
    if neg || b[0usize] == 43u8 { i = 1usize }
    if i >= b.len() { return Err(\"strconv.Atoi: invalid syntax\") }
    let mut acc = 0i64
    while i < b.len() {
        let d = b[i]
        if d < 48u8 || d > 57u8 { return Err(\"strconv.Atoi: invalid syntax\") }
        let dv = (d - 48u8).to_i64()
        if neg {
            if acc < -922337203685477580i64 || (acc == -922337203685477580i64 && dv > 8i64) {
                return Err(\"strconv.Atoi: value out of range\")
            }
            acc = acc.wrapping_mul(10i64).wrapping_sub(dv)
        } else {
            if acc > 922337203685477580i64 || (acc == 922337203685477580i64 && dv > 7i64) {
                return Err(\"strconv.Atoi: value out of range\")
            }
            acc = acc.wrapping_mul(10i64).wrapping_add(dv)
        }
        i += 1usize
    }
    Ok(acc)
}
";

const STR_CUT: &str = "
fn _go_str_cut(s: str, sep: str) -> (str, str, bool) from s {
    match s.find(sep) {
        Some(i) => (s[0usize..i], s[(i + sep.len())..s.len()], true),
        None => (s, \"\", false),
    }
}
";

const BYTES_CUT: &str = "
fn _go_bytes_cut(s: [u8], sep: [u8]) -> ([u8], [u8], bool) from s {
    if sep.len() == 0usize { return (s[0usize..0usize], s, true) }
    if sep.len() > s.len() { return (s, s[s.len()..s.len()], false) }
    let limit = s.len() - sep.len() + 1usize
    for i in 0usize..limit {
        let mut ok = true
        for j in 0usize..sep.len() {
            if s[i + j] != sep[j] { ok = false; break }
        }
        if ok { return (s[0usize..i], s[(i + sep.len())..s.len()], true) }
    }
    (s, s[s.len()..s.len()], false)
}
";

const BYTES_PREFIX: &str = "
fn _go_bytes_cut_prefix(s: [u8], prefix: [u8]) -> ([u8], bool) from s {
    if prefix.len() > s.len() { return (s, false) }
    for i in 0usize..prefix.len() {
        if s[i] != prefix[i] { return (s, false) }
    }
    (s[prefix.len()..s.len()], true)
}
";

const BYTES_SUFFIX: &str = "
fn _go_bytes_cut_suffix(s: [u8], suffix: [u8]) -> ([u8], bool) from s {
    if suffix.len() > s.len() { return (s, false) }
    let off = s.len() - suffix.len()
    for i in 0usize..suffix.len() {
        if s[off + i] != suffix[i] { return (s, false) }
    }
    (s[0usize..off], true)
}
";

const PARSE_BOOL: &str = "
fn _go_parse_bool(s: str) -> Result<bool, str> {
    match s {
        \"1\" | \"t\" | \"T\" | \"true\" | \"TRUE\" | \"True\" => Ok(true),
        \"0\" | \"f\" | \"F\" | \"false\" | \"FALSE\" | \"False\" => Ok(false),
        _ => Err(\"strconv.ParseBool: invalid syntax\"),
    }
}
";

const PARSE_INT: &str = "
fn _go_parse_int(s: str, base_in: i64, bit_size: i64) -> Result<i64, str> {
    let b = s.as_bytes()
    if b.len() == 0usize { return Err(\"strconv.ParseInt: invalid syntax\") }
    let mut i = 0usize
    let neg = b[0usize] == 45u8
    if neg || b[0usize] == 43u8 { i = 1usize }
    if i >= b.len() { return Err(\"strconv.ParseInt: invalid syntax\") }
    let mut base = base_in
    if base == 0i64 {
        base = 10i64
        if b[i] == 48u8 && i + 1usize < b.len() {
            let nxt = b[i + 1usize]
            if nxt == 120u8 || nxt == 88u8 { base = 16i64; i += 2usize }
            else if nxt == 111u8 || nxt == 79u8 { base = 8i64; i += 2usize }
            else if nxt == 98u8 || nxt == 66u8 { base = 2i64; i += 2usize }
            else { base = 8i64 }
        }
    }
    if base < 2i64 || base > 36i64 || i >= b.len() { return Err(\"strconv.ParseInt: invalid syntax\") }
    let bits = if bit_size == 0i64 { 64i64 } else { bit_size }
    if bits < 1i64 || bits > 64i64 { return Err(\"strconv.ParseInt: invalid bit size\") }
    let max_u: u64 = if bits == 64i64 { 9223372036854775807u64 } else { (1u64.wrapping_shl((bits - 1i64).to_u32())).wrapping_sub(1u64) }
    let limit: u64 = if neg { max_u.wrapping_add(1u64) } else { max_u }
    let bu = base.to_u64()
    let mut acc: u64 = 0u64
    let mut ovf = false
    while i < b.len() {
        let ch = b[i]
        let dv: u64 = if ch >= 48u8 && ch <= 57u8 { (ch - 48u8).to_u64() }
            else if ch >= 97u8 && ch <= 122u8 { (ch - 87u8).to_u64() }
            else if ch >= 65u8 && ch <= 90u8 { (ch - 55u8).to_u64() }
            else { return Err(\"strconv.ParseInt: invalid syntax\") }
        if dv >= bu { return Err(\"strconv.ParseInt: invalid syntax\") }
        if dv > limit || acc > (limit.wrapping_sub(dv)) / bu { ovf = true }
        else { acc = acc.wrapping_mul(bu).wrapping_add(dv) }
        i += 1usize
    }
    if ovf { return Err(\"strconv.ParseInt: value out of range\") }
    if neg {
        if bits == 64i64 && acc == 9223372036854775808u64 { return Ok(-9223372036854775807i64 - 1i64) }
        return Ok(0i64.wrapping_sub(acc.wrapping_to_i64()))
    }
    Ok(acc.wrapping_to_i64())
}
";

const PARSE_UINT: &str = "
fn _go_parse_uint(s: str, base_in: i64, bit_size: i64) -> Result<u64, str> {
    let b = s.as_bytes()
    if b.len() == 0usize { return Err(\"strconv.ParseUint: invalid syntax\") }
    let mut i = 0usize
    let mut base = base_in
    if base == 0i64 {
        base = 10i64
        if b[0usize] == 48u8 && b.len() > 1usize {
            let nxt = b[1usize]
            if nxt == 120u8 || nxt == 88u8 { base = 16i64; i = 2usize }
            else if nxt == 111u8 || nxt == 79u8 { base = 8i64; i = 2usize }
            else if nxt == 98u8 || nxt == 66u8 { base = 2i64; i = 2usize }
            else { base = 8i64 }
        }
    }
    if base < 2i64 || base > 36i64 || i >= b.len() { return Err(\"strconv.ParseUint: invalid syntax\") }
    let bits = if bit_size == 0i64 { 64i64 } else { bit_size }
    if bits < 1i64 || bits > 64i64 { return Err(\"strconv.ParseUint: invalid bit size\") }
    let limit: u64 = if bits == 64i64 { 18446744073709551615u64 } else { (1u64.wrapping_shl(bits.to_u32())).wrapping_sub(1u64) }
    let bu = base.to_u64()
    let mut acc: u64 = 0u64
    let mut ovf = false
    while i < b.len() {
        let ch = b[i]
        let dv: u64 = if ch >= 48u8 && ch <= 57u8 { (ch - 48u8).to_u64() }
            else if ch >= 97u8 && ch <= 122u8 { (ch - 87u8).to_u64() }
            else if ch >= 65u8 && ch <= 90u8 { (ch - 55u8).to_u64() }
            else { return Err(\"strconv.ParseUint: invalid syntax\") }
        if dv >= bu { return Err(\"strconv.ParseUint: invalid syntax\") }
        if dv > limit || acc > (limit.wrapping_sub(dv)) / bu { ovf = true }
        else { acc = acc.wrapping_mul(bu).wrapping_add(dv) }
        i += 1usize
    }
    if ovf { return Err(\"strconv.ParseUint: value out of range\") }
    Ok(acc)
}
";

const PARSE_FLOAT: &str = "
fn _go_parse_float(s: str, bit_size: i64) -> Result<f64, str> {
    let b = s.as_bytes()
    if b.len() == 0usize { return Err(\"strconv.ParseFloat: invalid syntax\") }
    if s == \"NaN\" || s == \"nan\" || s == \"NAN\" { return Ok(0.0f64 / 0.0f64) }
    if s == \"Inf\" || s == \"+Inf\" || s == \"inf\" || s == \"+inf\" || s == \"Infinity\" || s == \"+Infinity\" { return Ok(1.0f64 / 0.0f64) }
    if s == \"-Inf\" || s == \"-inf\" || s == \"-Infinity\" { return Ok(-1.0f64 / 0.0f64) }
    let mut i = 0usize
    let neg = b[0usize] == 45u8
    if neg || b[0usize] == 43u8 { i = 1usize }
    if i >= b.len() { return Err(\"strconv.ParseFloat: invalid syntax\") }
    let mut mant: f64 = 0.0f64
    let mut seen_digit = false
    while i < b.len() && b[i] >= 48u8 && b[i] <= 57u8 {
        seen_digit = true
        mant = mant * 10.0f64 + (b[i] - 48u8).to_f64()
        i += 1usize
    }
    let mut frac_exp = 0i64
    if i < b.len() && b[i] == 46u8 {
        i += 1usize
        while i < b.len() && b[i] >= 48u8 && b[i] <= 57u8 {
            seen_digit = true
            mant = mant * 10.0f64 + (b[i] - 48u8).to_f64()
            frac_exp -= 1i64
            i += 1usize
        }
    }
    if !seen_digit { return Err(\"strconv.ParseFloat: invalid syntax\") }
    let mut exp = 0i64
    if i < b.len() && (b[i] == 101u8 || b[i] == 69u8) {
        i += 1usize
        let mut eneg = false
        if i < b.len() && (b[i] == 45u8 || b[i] == 43u8) { eneg = b[i] == 45u8; i += 1usize }
        let mut ed = false
        while i < b.len() && b[i] >= 48u8 && b[i] <= 57u8 {
            ed = true
            if exp < 10000i64 { exp = exp * 10i64 + (b[i] - 48u8).to_i64() }
            i += 1usize
        }
        if !ed { return Err(\"strconv.ParseFloat: invalid syntax\") }
        if eneg { exp = -exp }
    }
    if i != b.len() { return Err(\"strconv.ParseFloat: invalid syntax\") }
    let total_exp = exp + frac_exp
    let mut val = mant * (10.0f64).pow(total_exp.to_f64())
    if neg { val = -val }
    let _ = bit_size
    Ok(val)
}
";

const UNQUOTE: &str = "
fn _go_unquote(s: str) -> Result<String, str> {
    let b = s.as_bytes()
    if b.len() < 2usize { return Err(\"strconv.Unquote: invalid syntax\") }
    let q = b[0usize]
    if b[b.len() - 1usize] != q { return Err(\"strconv.Unquote: invalid syntax\") }
    if q == 96u8 { return Ok(String.from(s[1usize..(b.len() - 1usize)])) }
    if q != 34u8 { return Err(\"strconv.Unquote: invalid syntax\") }
    let mut out = String.with_capacity(b.len())
    let mut i = 1usize
    let mut start = 1usize
    let end = b.len() - 1usize
    while i < end {
        let ch = b[i]
        if ch == 92u8 {
            out.push_str(s[start..i])
            if i + 1usize >= end { return Err(\"strconv.Unquote: invalid syntax\") }
            let esc = b[i + 1usize]
            if esc == 110u8 { let _ = out.push_scalar(10u32); i += 2usize }
            else if esc == 114u8 { let _ = out.push_scalar(13u32); i += 2usize }
            else if esc == 116u8 { let _ = out.push_scalar(9u32); i += 2usize }
            else if esc == 97u8 { let _ = out.push_scalar(7u32); i += 2usize }
            else if esc == 98u8 { let _ = out.push_scalar(8u32); i += 2usize }
            else if esc == 102u8 { let _ = out.push_scalar(12u32); i += 2usize }
            else if esc == 118u8 { let _ = out.push_scalar(11u32); i += 2usize }
            else if esc == 92u8 { let _ = out.push_scalar(92u32); i += 2usize }
            else if esc == 34u8 { let _ = out.push_scalar(34u32); i += 2usize }
            else { return Err(\"strconv.Unquote: invalid syntax\") }
            start = i
        } else {
            i += 1usize
        }
    }
    out.push_str(s[start..end])
    Ok(out)
}
";

const BITS_MATH: &str = "
fn _go_bits_add32(x: u32, y: u32, carry: u32) -> (u32, u32) {
    let sum = x.wrapping_to_u64().wrapping_add(y.wrapping_to_u64()).wrapping_add(carry.wrapping_to_u64())
    (sum.wrapping_to_u32(), sum.wrapping_shr(32u32).wrapping_to_u32())
}
fn _go_bits_add64(x: u64, y: u64, carry: u64) -> (u64, u64) {
    let sum = x.wrapping_add(y).wrapping_add(carry)
    let c = if sum < x || (carry != 0u64 && sum == x) { 1u64 } else { 0u64 }
    (sum, c)
}
fn _go_bits_sub32(x: u32, y: u32, borrow: u32) -> (u32, u32) {
    let diff = x.wrapping_to_u64().wrapping_sub(y.wrapping_to_u64()).wrapping_sub(borrow.wrapping_to_u64())
    (diff.wrapping_to_u32(), diff.wrapping_shr(32u32).wrapping_to_u32() & 1u32)
}
fn _go_bits_sub64(x: u64, y: u64, borrow: u64) -> (u64, u64) {
    let diff = x.wrapping_sub(y).wrapping_sub(borrow)
    let b = if x < y || (borrow != 0u64 && x == y) { 1u64 } else { 0u64 }
    (diff, b)
}
fn _go_bits_mul32(x: u32, y: u32) -> (u32, u32) {
    let prod = x.wrapping_to_u64().wrapping_mul(y.wrapping_to_u64())
    (prod.wrapping_shr(32u32).wrapping_to_u32(), prod.wrapping_to_u32())
}
fn _go_bits_mul64(x: u64, y: u64) -> (u64, u64) {
    let xl = x & 4294967295u64
    let xh = x.wrapping_shr(32u32)
    let yl = y & 4294967295u64
    let yh = y.wrapping_shr(32u32)
    let p0 = xl.wrapping_mul(yl)
    let p1 = xh.wrapping_mul(yl)
    let p2 = xl.wrapping_mul(yh)
    let p3 = xh.wrapping_mul(yh)
    let mid = p0.wrapping_shr(32u32).wrapping_add(p1 & 4294967295u64).wrapping_add(p2 & 4294967295u64)
    let hi = p3.wrapping_add(p1.wrapping_shr(32u32)).wrapping_add(p2.wrapping_shr(32u32)).wrapping_add(mid.wrapping_shr(32u32))
    (hi, x.wrapping_mul(y))
}
";
