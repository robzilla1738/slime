//! Typed lowering of Blood standard operations. Byte lanes use fixed arrays
//! and bit i in a comparison mask always corresponds to lane i.
use super::{BloodCtx, Expr};

fn path(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Ident(name, _) => Some(name.clone()),
        Expr::Field(base, name, _) => Some(format!("{}.{name}", path(base)?)),
        _ => None,
    }
}

fn lanes(t: &str) -> Option<usize> {
    match t {
        "_Blood_u8x16" => Some(16),
        "_Blood_u8x32" => Some(32),
        _ => None,
    }
}

impl BloodCtx<'_> {
    fn declare(&mut self, name: &str, body: &str) {
        self.helpers
            .entry(name.to_owned())
            .or_insert_with(|| body.to_owned());
    }

    pub(super) fn declare_type(&mut self, name: &str) {
        if let Some(n) = lanes(name) {
            self.declare(name, &format!("type {name} = [u8; {n}]"));
        } else if matches!(name, "_Blood_boolx16" | "_Blood_boolx32") {
            self.declare(name, &format!("type {name} = u32"));
        } else if name == "_BloodRng" {
            self.declare(name, "struct _BloodRng { state: u64 }");
        }
    }

    pub(super) fn builtin_type(&self, callee: &Expr) -> Option<String> {
        let Expr::Field(owner, method, _) = callee else {
            return None;
        };
        let class = path(owner);
        let class = class.as_deref().unwrap_or_default();
        match (class, method.as_str()) {
            ("std.bytes.Bytes", "with_capacity" | "zeroed" | "new") => Some("Vec<u8>".into()),
            ("std.simd.u8x16" | "std.simd.u8x32", "load" | "splat") => {
                Some(format!("_Blood_{}", class.strip_prefix("std.simd.")?))
            }
            ("std.rand", "seeded") => Some("_BloodRng".into()),
            ("std.bytes", "load_u16_le") => Some("u16".into()),
            ("std.bytes", "load_u32_le") => Some("u32".into()),
            ("std.bytes", "load_u64_le" | "find_byte3") | ("std.slice", "copy_bytes") => {
                Some("u64".into())
            }
            (_, "view_of" | "view_of_mut")
                if self.infer_expr_type(owner).as_deref() == Some("Vec<u8>") =>
            {
                Some("[u8]".into())
            }
            (_, "next") if self.infer_expr_type(owner).as_deref() == Some("_BloodRng") => {
                Some("u64".into())
            }
            (_, "trailing_zeros" | "leading_zeros" | "count_ones") => self.infer_expr_type(owner),
            (_, "bitmask") => Some("u32".into()),
            _ => None,
        }
    }

    pub(super) fn lane_result(&self, op: &str, lhs: &Expr, rhs: &Expr) -> Option<String> {
        if !matches!(op, "==" | "!=" | "<" | ">" | "<=" | ">=") {
            return None;
        }
        let n = self
            .infer_expr_type(lhs)
            .as_deref()
            .and_then(lanes)
            .or_else(|| self.infer_expr_type(rhs).as_deref().and_then(lanes))?;
        Some(format!("_Blood_boolx{n}"))
    }

    pub(super) fn render_lanes(
        &mut self,
        op: &str,
        lhs: &Expr,
        rhs: &Expr,
        lt: Option<&str>,
        rt: Option<&str>,
    ) -> Option<String> {
        let n = lt.and_then(lanes).or_else(|| rt.and_then(lanes))?;
        let name = match op {
            "==" => "eq",
            "!=" => "ne",
            "<" => "lt",
            ">" => "gt",
            "<=" => "le",
            ">=" => "ge",
            "&" => "and",
            "|" => "or",
            "^" => "xor",
            _ => return None,
        };
        let name = format!("_blood_{name}{n}");
        let ty = format!("_Blood_u8x{n}");
        self.declare_type(&ty);
        let body = if matches!(op, "&" | "|" | "^") {
            format!(
                "fn {name}(a: {ty}, b: {ty}) -> {ty} {{
    let mut v = [0u8; {n}]
    for i in 0usize..{n}usize {{ v[i] = a[i] {op} b[i] }}
    v
}}"
            )
        } else {
            format!(
                "fn {name}(a: {ty}, b: {ty}) -> u32 {{
    let mut bits = 0u32
    for i in 0usize..{n}usize {{
        if a[i] {op} b[i] {{ bits = bits | 1u32.wrapping_shl(i.to_u32()) }}
    }}
    bits
}}"
            )
        };
        self.declare(&name, &body);
        let mut operand = |expr: &Expr, t: Option<&str>| {
            if t.and_then(lanes).is_some() {
                self.render_expr(expr, None)
            } else {
                format!("[{}; {n}]", self.render_expr(expr, Some("u8")))
            }
        };
        Some(format!(
            "{name}({}, {})",
            operand(lhs, lt),
            operand(rhs, rt)
        ))
    }

    pub(super) fn render_builtin(
        &mut self,
        callee: &Expr,
        args: &[(bool, bool, Expr)],
    ) -> Option<String> {
        let Expr::Field(owner, method, _) = callee else {
            return None;
        };
        let class = path(owner);
        let class = class.as_deref().unwrap_or_default();
        let method = method.as_str();
        if matches!(class, "std.simd.u8x16" | "std.simd.u8x32") {
            let n = class.strip_prefix("std.simd.u8x")?;
            let ty = format!("_Blood_u8x{n}");
            self.declare_type(&ty);
            let name = format!("_blood_{method}{n}");
            return match (method, args) {
                ("splat", [v]) => Some(format!("[{}; {n}]", self.render_expr(&v.2, Some("u8")))),
                ("load", [b, at]) => {
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(b: [u8], at: usize) -> {ty} {{
    let mut v = [0u8; {n}]
    for i in 0usize..{n}usize {{ v[i] = b[at+i] }}
    v
}}"
                        ),
                    );
                    Some(format!(
                        "{name}({}, {})",
                        self.render_expr(&b.2, Some("[u8]")),
                        self.render_as_usize(&at.2)
                    ))
                }
                ("store", [v, b, at]) => {
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(v: {ty}, mut b: [u8], at: usize) {{
    for i in 0usize..{n}usize {{ b[at+i] = v[i] }}
}}"
                        ),
                    );
                    Some(format!(
                        "{name}({}, mut {}, {})",
                        self.render_expr(&v.2, None),
                        self.render_expr(&b.2, None),
                        self.render_as_usize(&at.2)
                    ))
                }
                _ => None,
            };
        }
        match (class, method, args) {
            ("std.bytes.Bytes", "new", []) => return Some("Vec.<u8>.new()".into()),
            ("std.bytes.Bytes", "with_capacity", [n]) => {
                return Some(format!(
                    "Vec.<u8>.with_capacity({})",
                    self.render_as_usize(&n.2)
                ))
            }
            ("std.bytes.Bytes", "zeroed", [n]) => {
                self.declare(
                    "zeroed",
                    "fn _blood_zeroed(n: usize) -> Vec<u8> {
    let mut bytes = Vec.<u8>.with_capacity(n)
    for i in 0usize..n { bytes.push(0u8) }
    bytes
}",
                );
                return Some(format!("_blood_zeroed({})", self.render_as_usize(&n.2)));
            }
            ("std.bytes", "eq", [a, b]) => {
                self.declare(
                    "bytes_eq",
                    "fn _blood_bytes_eq(a: [u8], b: [u8]) -> bool {
    if a.len() != b.len() { return false }
    for i in 0usize..a.len() { if a[i] != b[i] { return false } }
    true
}",
                );
                return Some(format!(
                    "_blood_bytes_eq({}, {})",
                    self.render_expr(&a.2, Some("[u8]")),
                    self.render_expr(&b.2, Some("[u8]"))
                ));
            }
            ("std.bytes", "find_byte3", [b, start, end, x, y, z]) => {
                self.declare(method,"fn _blood_find_byte3(b: [u8], start: u64, end: u64, x: u8, y: u8, z: u8) -> u64 {
    for i in start..end {
        let c = b[i.to_usize()]
        if c == x || c == y || c == z { return i }
    }
    end
}");
                return Some(format!(
                    "_blood_find_byte3({}, {}, {}, {}, {}, {})",
                    self.render_expr(&b.2, Some("[u8]")),
                    self.render_expr(&start.2, Some("u64")),
                    self.render_expr(&end.2, Some("u64")),
                    self.render_expr(&x.2, Some("u8")),
                    self.render_expr(&y.2, Some("u8")),
                    self.render_expr(&z.2, Some("u8"))
                ));
            }
            ("std.bytes", "load_u16_le" | "load_u32_le" | "load_u64_le", [b, at]) => {
                let ty = &method[5..8];
                let count = ty[1..].parse::<usize>().ok()? / 8;
                self.declare(
                    method,
                    &format!(
                        "fn _blood_{method}(b: [u8], at: usize) -> {ty} {{
    let mut value = 0{ty}
    for i in 0usize..{count}usize {{
        value = value | b[at+i].to_{ty}().wrapping_shl(i.to_u32() * 8u32)
    }}
    value
}}"
                    ),
                );
                return Some(format!(
                    "_blood_{method}({}, {})",
                    self.render_expr(&b.2, Some("[u8]")),
                    self.render_as_usize(&at.2)
                ));
            }
            ("std.slice", "copy_bytes", [dst, src]) => {
                self.declare(
                    method,
                    "fn _blood_copy_bytes(mut dst: [u8], src: [u8]) -> u64 {
    let size = if dst.len() < src.len() { dst.len() } else { src.len() }
    for i in 0usize..size { dst[i] = src[i] }
    size.to_u64()
}",
                );
                return Some(format!(
                    "_blood_copy_bytes(mut {}, {})",
                    self.render_expr(&dst.2, None),
                    self.render_expr(&src.2, Some("[u8]"))
                ));
            }
            ("std.rand", "seeded", [seed]) => {
                self.declare_type("_BloodRng");
                return Some(format!(
                    "_BloodRng {{ state: {} }}",
                    self.render_expr(&seed.2, Some("u64"))
                ));
            }
            ("std.text", "from_utf8_lossy", [bytes]) => {
                self.declare(method, LOSSY);
                return Some(format!(
                    "_blood_utf8_lossy({}).as_str()",
                    self.render_expr(&bytes.2, Some("[u8]"))
                ));
            }
            _ => {}
        }
        let ty = self.infer_expr_type(owner)?;
        match (ty.as_str(), method, args) {
            ("u64", "trailing_zeros" | "leading_zeros" | "count_ones", []) => {
                Some(format!("{}.{method}().to_u64()", self.render_expr(owner, None)))
            }
            ("_Blood_boolx16" | "_Blood_boolx32", "bitmask", []) => {
                Some(self.render_expr(owner, None))
            }
            ("_BloodRng", "next", []) => {
                self.declare("next", NEXT);
                Some(format!(
                    "_blood_next(mut {})",
                    self.render_expr(owner, None)
                ))
            }
            ("Vec<u8>", _, _) => self.bytes_method(owner, method, args),
            _ => None,
        }
    }

    fn bytes_method(
        &mut self,
        owner: &Expr,
        method: &str,
        args: &[(bool, bool, Expr)],
    ) -> Option<String> {
        if !matches!(
            method,
            "view_of"
                | "view_of_mut"
                | "push_byte"
                | "push_bytes"
                | "set"
                | "reserve"
                | "resize"
                | "push_u16_le"
                | "push_u32_le"
                | "push_u64_le"
        ) {
            return None;
        }
        let recv = self.render_expr(owner, None);
        match (method, args) {
            ("view_of", []) => Some(format!("{recv}.as_slice()")),
            ("view_of_mut", []) => Some(format!("{recv}.as_mut_slice()")),
            ("push_byte", [v]) => Some(format!(
                "{recv}.push({})",
                self.render_expr(&v.2, Some("u8"))
            )),
            ("set", [at, v]) => Some(format!(
                "{recv}[{}] = {}",
                self.render_as_usize(&at.2),
                self.render_expr(&v.2, Some("u8"))
            )),
            ("reserve", [n]) => Some(format!("{recv}.reserve({})", self.render_as_usize(&n.2))),
            ("push_bytes", [b]) => {
                self.declare(
                    method,
                    "fn _blood_push_bytes(mut out: Vec<u8>, b: [u8]) {
    for i in 0usize..b.len() { out.push(b[i]) }
}",
                );
                Some(format!(
                    "_blood_push_bytes(mut {recv}, {})",
                    self.render_expr(&b.2, Some("[u8]"))
                ))
            }
            ("resize", [n, v]) => {
                self.declare(
                    method,
                    "fn _blood_resize(mut out: Vec<u8>, n: usize, v: u8) {
    if n < out.len() { out.truncate(n) }
    while out.len() < n { out.push(v) }
}",
                );
                Some(format!(
                    "_blood_resize(mut {recv}, {}, {})",
                    self.render_as_usize(&n.2),
                    self.render_expr(&v.2, Some("u8"))
                ))
            }
            ("push_u16_le" | "push_u32_le" | "push_u64_le", [v]) => {
                let t = &method[5..8];
                let count = t[1..].parse::<usize>().ok()? / 8;
                self.declare(
                    method,
                    &format!(
                        "fn _blood_{method}(mut out: Vec<u8>, value: {t}) {{
    for i in 0usize..{count}usize {{
        out.push((value.wrapping_shr(i.to_u32() * 8u32) & 255{t}).to_u8())
    }}
}}"
                    ),
                );
                Some(format!(
                    "_blood_{method}(mut {recv}, {})",
                    self.render_expr(&v.2, Some(t))
                ))
            }
            _ => None,
        }
    }
}

const NEXT: &str = "fn _blood_next(mut rng: _BloodRng) -> u64 {
    rng.state = rng.state.wrapping_add(11400714819323198485u64)
    let x = rng.state
    let y = (x ^ x.wrapping_shr(30u32)).wrapping_mul(13787848793156543929u64)
    let z = (y ^ y.wrapping_shr(27u32)).wrapping_mul(10723151780598845931u64)
    z ^ z.wrapping_shr(31u32)
}";

const LOSSY: &str = "fn _blood_utf8_lossy(b: [u8]) -> String {
    let mut out = String.with_capacity(b.len())
    let mut i = 0usize
    while i < b.len() {
        let first = b[i]
        i += 1usize
        if first < 128u8 {
            let _ = out.push_scalar(first.to_u32())
            continue
        }
        if first < 194u8 || first > 244u8 {
            let _ = out.push_scalar(65533u32)
            continue
        }
        let mut count = if first < 224u8 { 1usize } else if first < 240u8 { 2usize } else { 3usize }
        let mut cp = first.to_u32() & (63u32.wrapping_shr(count.to_u32()))
        let mut lo = if first == 224u8 { 160u8 } else if first == 240u8 { 144u8 } else { 128u8 }
        let mut hi = if first == 237u8 { 159u8 } else if first == 244u8 { 143u8 } else { 191u8 }
        while count != 0usize && i < b.len() && b[i] >= lo && b[i] <= hi {
            cp = cp * 64u32 + (b[i].to_u32() & 63u32)
            i += 1usize
            count -= 1usize
            lo = 128u8
            hi = 191u8
        }
        let _ = out.push_scalar(if count == 0usize { cp } else { 65533u32 })
    }
    out
}";
