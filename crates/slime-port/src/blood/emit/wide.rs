//! Convert standard arithmetic through exact limb operations. Error structs
//! must be declared even in modules which only propagate them with '?'.
use super::{intrinsics::path, safe_ident, BloodCtx, Expr, Pattern};

impl BloodCtx<'_> {
    pub(super) fn call_errors(&self, target: &Expr) -> Option<Vec<String>> {
        let Expr::Call { callee, .. } = target else {
            return None;
        };
        let Expr::Field(base, name, _) = callee.as_ref() else {
            return self.multi_errors.get(&safe_ident(&path(callee)?)).cloned();
        };
        if path(callee).as_deref() == Some("std.u64.div_rem_wide") {
            return Some(vec!["DivByZero".into(), "Overflow".into()]);
        }
        let owner = self.infer_expr_type(base).or_else(|| path(base))?;
        let leaf = owner.rsplit('.').next()?;
        self.multi_errors
            .get(&safe_ident(&format!("{leaf}.{name}")))
            .cloned()
    }
    pub(super) fn catch_pattern(&self, pat: &Pattern, multi: Option<&[String]>) -> String {
        let p = self.render_pattern(pat);
        let name = match pat {
            Pattern::Record { path, .. } => path.last(),
            Pattern::Variant { name, .. } | Pattern::Ident(name) => Some(name),
            _ => None,
        };
        let Some(name) = name else {
            return p;
        };
        if multi.is_none() && matches!(pat, Pattern::Ident(_)) && self.defaults.contains_key(name) {
            return "_".into();
        }
        if multi.is_none() && (name == "Malformed" || name == "std.Malformed") {
            let is_std_malformed = matches!(pat, Pattern::Ident(s) if s == "std.Malformed")
                || matches!(pat, Pattern::Record { path, fields, .. } if path.len() == 2 && path[0] == "std" && fields.is_empty())
                || matches!(pat, Pattern::Variant { name, args, .. } if name == "std.Malformed" && args.is_empty())
                || p == "std.Malformed";
            if is_std_malformed {
                return "_".into();
            }
        }
        let nested = if p.contains('{') {
            p.strip_prefix("std.").unwrap_or(&p)
        } else {
            "_"
        };
        if multi.is_some_and(|list| list.contains(name)) {
            return format!(".From_{name}({nested})");
        }
        if matches!(name.as_str(), "Bad" | "std.json.Bad")
            && multi.is_some_and(|list| list.iter().any(|e| e == "_BloodJsonBad"))
        {
            return format!(".From__BloodJsonBad({nested})");
        }
        p
    }

    pub(super) fn declare_bigint(&mut self) {
        for err in ["std.Malformed", "std.Overflow", "std.DivByZero"] {
            self.standard_error(err);
        }
        self.equality.insert("BigInt".into());
        self.declare("wide", include_str!("wide.slime"));
        self.declare(
            "ordering",
            "@copy\npub enum Ordering { Less, Equal, Greater }",
        );
        self.declare("bigint", include_str!("bigint.slime"));
    }

    pub(super) fn standard_error(&mut self, ty: &str) {
        match ty {
            "std.json.Bad" => self.declare_json(),
            "std.DivByZero" => self.declare("div_by_zero", "@copy\npub struct DivByZero {}"),
            "std.Malformed" => {
                self.declare("malformed", "@copy\npub struct Malformed { pub at: u64 }")
            }
            "std.NotFound" | "NotFound" if !self.defaults.contains_key("NotFound") => {
                self.declare("not_found", "@copy\npub struct NotFound {}")
            }
            "std.Overflow" => self.declare("overflow", "@copy\npub struct Overflow {}"),
            "std.sys.IoError" => self.declare_log_support(),
            "crypto.Error" => self.declare_crypto_support(),
            _ => (),
        }
    }

    pub(super) fn error_sum(&mut self, errors: &[String]) -> String {
        let base_id = format!("_BloodErrors_{}", errors.join("_"));
        let generic_params: Vec<&str> = errors
            .iter()
            .filter(|e| e.len() == 1 && e.as_bytes()[0].is_ascii_uppercase())
            .map(String::as_str)
            .collect();
        let variants = errors
            .iter()
            .map(|e| format!("From_{e}({e})"))
            .collect::<Vec<_>>();
        let tparams = if generic_params.is_empty() {
            String::new()
        } else {
            format!("<{}>", generic_params.join(", "))
        };
        let mut union = format!("pub enum {base_id}{tparams} {{ {} }}", variants.join(", "));
        if generic_params.is_empty() {
            self.declare("From", "trait From<T> { fn from(take value: T) -> Self }");
            for e in errors {
                union.push_str(&format!(
                    "\nimpl From<{e}> for {base_id} {{ fn from(take e: {e}) -> {base_id} {{ .From_{e}(e) }} }}"
                ));
            }
        }
        self.declare(&base_id, &union);
        format!("{base_id}{tparams}")
    }

    /// Blood keeps low bits in all signed integer conversions. Go through a
    /// representable mathematical value on each side of the signed boundary.
    pub(super) fn wrapping_cast(&mut self, arg: &Expr, src: &str, dst: &str) -> Option<String> {
        let name = self.cast_helper(src, dst)?;
        Some(format!("{name}({})", self.render_expr(arg, None)))
    }

    pub(super) fn cast_helper(&mut self, src: &str, dst: &str) -> Option<String> {
        let width = |ty: &str| match ty {
            "i8" | "u8" => Some(8),
            "i16" | "u16" => Some(16),
            "i32" | "u32" => Some(32),
            "i64" | "u64" => Some(64),
            _ => None,
        };
        let from = width(src)?;
        let to = width(dst)?;
        let signed = src.starts_with('i');
        if !signed && dst.starts_with('u') || from < to && dst.starts_with('i') || src == dst {
            return None;
        }
        let name = format!("_blood_cast_{src}_{dst}");
        let raw = if signed {
            "if x < 0 { 0u64.wrapping_sub((-(x.to_i64() + 1i64)).to_u64() + 1u64) } else { x.to_u64() }"
        } else {
            "x.to_u64()"
        };
        let mask = u64::MAX >> (64 - to);
        let cast = if dst.starts_with('i') {
            let max = mask >> 1;
            format!("if bits > {max}u64 {{ (-1i64 - ({mask}u64 - bits).to_i64()).to_{dst}() }} else {{ bits.to_{dst}() }}")
        } else {
            format!("bits.to_{dst}()")
        };
        self.declare(
            &name,
            &format!(
                "fn {name}(x: {src}) -> {dst} {{
    let raw = {raw}
    let bits = raw & {mask}u64
    {cast}
}}"
            ),
        );
        Some(name)
    }

    pub(super) fn wide_call(
        &mut self,
        owner: &str,
        op: &str,
        args: &[(bool, bool, Expr)],
    ) -> Option<String> {
        let args_ty: &[&str] = match (owner, op) {
            ("std.u64", "add_carry" | "sub_borrow") => {
                let source = if op == "add_carry" {
                    "carrying_add"
                } else {
                    "borrowing_sub"
                };
                self.declare(
                    op,
                    &format!(
                        "fn _blood_{op}(a: u64, b: u64, carry: u64) -> (u64, u64) {{
    let (low, out) = _blood_{source}(a, b, carry != 0u64)
    (low, if out {{ 1u64 }} else {{ 0u64 }})
}}"
                    ),
                );
                &["u64", "u64", "u64"]
            }
            ("std.u64", "mul_hi") => {
                self.declare(
                    op,
                    "fn _blood_mul_hi(a: u64, b: u64) -> u64 { _blood_mul_wide(a, b).hi }",
                );
                &["u64", "u64"]
            }
            ("std.hash", "mix64") => {
                self.declare(
                    op,
                    "fn _blood_mix64(x: u64) -> u64 {
    let a = (x ^ (x >> 33u32)).wrapping_mul(18397679294719823053u64)
    let b = (a ^ (a >> 33u32)).wrapping_mul(14181476777654086739u64)
    b ^ (b >> 33u32)
}",
                );
                &["u64"]
            }
            ("std.rand", "splitmix_mix" | "splitmix_word") => {
                self.declare(
                    "splitmix_mix",
                    "fn _blood_splitmix_mix(x: u64) -> u64 {
    let a = (x ^ (x >> 30u32)).wrapping_mul(13787848793156543929u64)
    let b = (a ^ (a >> 27u32)).wrapping_mul(10723151780598845931u64)
    b ^ (b >> 31u32)
}",
                );
                if op == "splitmix_word" {
                    self.declare(
                        op,
                        "fn _blood_splitmix_word(seed:u64, index:u64) -> u64 {
    let pos = index.wrapping_add(1u64).wrapping_mul(11400714819323198485u64)
    _blood_splitmix_mix(seed.wrapping_add(pos))
}",
                    );
                    &["u64", "u64"]
                } else {
                    &["u64"]
                }
            }
            ("std.u64", "mul_wide") => &["u64", "u64"],
            ("std.u64", "carrying_add" | "borrowing_sub") => &["u64", "u64", "bool"],
            ("std.i64", "unsigned_abs") => &["i64"],
            ("std.u64", "div_rem_wide") => {
                self.standard_error("std.DivByZero");
                self.standard_error("std.Overflow");
                let sum = self.error_sum(&["DivByZero".into(), "Overflow".into()]);
                self.declare("div_rem_wide",&format!("fn _blood_div_rem_wide(n: _BloodWide, d: u64) -> Result<(u64, u64), {sum}> {{
    if d == 0u64 {{ return Err(.From_DivByZero(DivByZero {{}})) }}
    if n.hi >= d {{ return Err(.From_Overflow(Overflow {{}})) }}
    Ok(_blood_div_pair(n.hi, n.lo, d))
}}"));
                &["_BloodWide", "u64"]
            }
            (
                "std.u32" | "std.u64",
                "wrapping_sub" | "wrapping_add" | "wrapping_mul" | "saturating_add"
                | "saturating_sub" | "saturating_mul",
            ) => {
                let [a, b] = args else { return None };
                let ty = Some(&owner[4..]);
                return Some(format!(
                    "({}).{op}({})",
                    self.render_expr(&a.2, ty),
                    self.render_expr(&b.2, ty)
                ));
            }
            _ => return None,
        };
        if args.len() != args_ty.len() {
            return None;
        }
        self.declare("wide", include_str!("wide.slime"));
        let values = args
            .iter()
            .zip(args_ty)
            .map(|(arg, ty)| self.render_expr(&arg.2, Some(ty)))
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!("_blood_{op}({values})"))
    }
}

impl BloodCtx<'_> {
    /// Blood permits an entire checked error set to flow into a larger
    /// one. Slime's conversion is direct, so keep the tag and payload.
    pub(super) fn propagate_errors(&mut self, inner: &Expr) {
        let Some((outer, allowed)) = self.error_union.clone() else {
            return;
        };
        if self
            .infer_expr_type(inner)
            .is_some_and(|t| t.ends_with(", _BloodNumError>"))
            && allowed.iter().any(|e| e == "Overflow")
            && allowed.iter().any(|e| e == "Malformed")
        {
            self.declare(
                &format!("from_num_{outer}"),
                &format!(
                    "impl From<_BloodNumError> for {outer} {{
    fn from(take e: _BloodNumError) -> {outer} {{
        if e.kind == .Overflow {{ .From_Overflow(Overflow {{}}) }}
        else {{ .From_Malformed(Malformed {{ at: e.offset.to_u64() }}) }}
    }}
}}"
                ),
            );
        }
        let Some(source) = self.call_errors(inner) else {
            return;
        };
        if source == allowed || !source.iter().all(|e| allowed.contains(e)) {
            return;
        }
        let from = format!("_BloodErrors_{}", source.join("_"));
        let arms = source
            .iter()
            .map(|e| format!(".From_{e}(v) => {outer}.From_{e}(v)"))
            .collect::<Vec<_>>()
            .join(", ");
        self.declare(
            &format!("from_{from}_{outer}"),
            &format!(
                "impl From<{from}> for {outer} {{
    fn from(take e: {from}) -> {outer} {{ match e {{ {arms} }} }}
}}"
            ),
        );
    }
}
