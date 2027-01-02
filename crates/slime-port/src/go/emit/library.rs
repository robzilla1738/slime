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
