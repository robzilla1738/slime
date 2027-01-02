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
                    && matches!(n.as_str(), "Repeat" | "Replace" | "ReplaceAll") =>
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
