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
        if self.fn_param_types.contains_key(&safe_ident(name)) {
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
            _ => None,
        }
    }

    pub(super) fn emit_helpers(&mut self) {
        if self.builtins.contains("strcmp") {
            self.em.out.push_str(STRCMP);
        }
        if self.builtins.contains("atoi") {
            self.em.out.push_str(ATOI);
        }
        if self.builtins.contains("putchar") {
            self.em.out.push_str(PUTCHAR);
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
            let spec = ["016llx", "08x", "x", "llx", "c", "d", "u", "zu", "s"]
                .into_iter()
                .find(|fmt| after.starts_with(fmt))?;
            tail = &after[spec.len()..];
            let id = format!("c_value_{}", values.len());
            let (ty, fmt) = match spec {
                "d" => ("i32", ""),
                "u" => ("u32", ""),
                "zu" => ("usize", ""),
                "08x" => ("u32", ":08x"),
                "016llx" => ("u64", ":016x"),
                "x" => ("u32", ":x"),
                "llx" => ("u64", ":x"),
                "s" => ("str", ""),
                "c" => ("u8", ""),
                _ => return None,
            };
            values.push((ty, id.clone()));
            if spec == "c" {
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
