//! Typed lowering of Blood standard operations. Byte lanes use fixed arrays
//! and bit i in a comparison mask always corresponds to lane i.
use super::{BloodCtx, Expr};

pub(super) fn path(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Ident(name, _) => Some(name.clone()),
        Expr::Field(base, name, _) => Some(format!("{}.{name}", path(base)?)),
        _ => None,
    }
}

pub(super) fn lanes(t: &str) -> Option<(usize, &'static str)> {
    match t {
        "_Blood_u8x16" => Some((16, "u8")),
        "_Blood_u8x32" => Some((32, "u8")),
        "_Blood_u8x64" => Some((64, "u8")),
        "_Blood_i8x32" => Some((32, "i8")),
        "_Blood_i32x8" => Some((8, "i32")),
        "_Blood_u32x4" => Some((4, "u32")),
        "_Blood_u16x16" => Some((16, "u16")),
        "_Blood_i16x16" => Some((16, "i16")),
        "_Blood_f32x8" => Some((8, "f32")),
        "_Blood_f64x2" => Some((2, "f64")),
        "_Blood_f32x4" => Some((4, "f32")),
        "_Blood_f64x4" => Some((4, "f64")),
        _ => None,
    }
}

impl BloodCtx<'_> {
    pub(super) fn declare(&mut self, name: &str, body: &str) {
        self.helpers
            .entry(name.to_owned())
            .or_insert_with(|| body.to_owned());
    }

    pub(super) fn declare_bytes_eq(&mut self) {
        self.declare(
            "bytes_eq",
            "fn _blood_bytes_eq(a: [u8], b: [u8]) -> bool {
    if a.len() != b.len() { return false }
    for i in 0usize..a.len() { if a[i] != b[i] { return false } }
    true
}",
        );
    }

    pub(super) fn declare_type(&mut self, name: &str) {
        for (ty, source) in [
            ("_BloodSha256", "std.crypto.Sha256"),
            ("_BloodBlake3", "std.hash.Blake3"),
        ] {
            if name.contains(ty) {
                self.required.insert(source.into(), ty.into());
            }
        }
        if name == "_BloodTape" {
            self.declare_type("_BloodRng");
            self.declare("next", NEXT);
            self.declare("below", BELOW);
            self.declare("tape", include_str!("tape.slime"));
        }
        if name.contains("_BloodLog")
            || name.contains("_BloodSpan")
            || name.contains("_BloodTraceId")
            || name.contains("_BloodOwnedField")
            || name.contains("_BloodIo")
            || name.contains("_BloodFileKind")
            || name.contains("_BloodOpenHow")
            || name.contains("_BloodStat")
            || name.contains("_BloodFd")
            || name.contains("_BloodTimestamp")
            || name.contains("_BloodCase")
        {
            self.declare_log_support();
        }
        if name.contains("_BloodXxh64") {
            self.declare("xxh64", include_str!("xxh64.slime"));
        }
        if name.contains("_BloodBitSet") {
            self.declare("bitset", include_str!("bitset.slime"));
        }
        if name.contains("BigInt") {
            self.declare_bigint();
        }
        if let Some((n, elem)) = lanes(name) {
            self.declare(name, &format!("type {name} = [{elem}; {n}]"));
        } else if name == "_Blood_boolx64" {
            self.declare(name, &format!("type {name} = u64"));
        } else if matches!(
            name,
            "_Blood_boolx8" | "_Blood_boolx4" | "_Blood_boolx16" | "_Blood_boolx32"
        ) {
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
        if method == "isqrt" && !class.starts_with("std.") {
            return self.infer_expr_type(owner);
        }
        if class == "std.bigint.BigInt" {
            return Some("BigInt".into());
        }
        match (class, method.as_str()) {
            ("std.crypto.Sha256", "new") => Some("_BloodSha256".into()),
            ("std.hash.Blake3", "new") => Some("_BloodBlake3".into()),
            ("std.hash.Xxh64", "new") => Some("_BloodXxh64".into()),
            ("std.hash", "xxh64") => Some("u64".into()),
            ("std.time", "format_rfc3339") => Some("String".into()),
            ("std.time", "nanos" | "seconds") => Some("i64".into()),
            ("std.text", "into_bytes") => Some("Vec<u8>".into()),
            ("std.text", "eq_ignore_ascii_case") => Some("bool".into()),
            ("std.hash", "blake3_chunk_cv" | "blake3_subtree_cv" | "blake3_parent_cv") => {
                Some("[u32; 8]".into())
            }
            ("std.hash", "blake3" | "blake3_parent_root") | ("std.crypto", "sha256") => {
                Some("[u8; 32]".into())
            }
            ("std.crypto", "ct_eq_fixed") => Some("bool".into()),
            ("std.crypto", "hmac_sha256") => Some("[u8; 32]".into()),
            ("std.crypto", "hmac_sha384") => Some("[u8; 48]".into()),
            ("std.crypto", "hmac_sha512") => Some("[u8; 64]".into()),
            ("crypto.Crypto", "hmac_sha256") => Some("Result<[u8; 32], _BloodCryptoError>".into()),
            ("crypto.Crypto", "hmac_sha384") => Some("Result<[u8; 48], _BloodCryptoError>".into()),
            ("crypto.Crypto", "hmac_sha512") => Some("Result<[u8; 64], _BloodCryptoError>".into()),
            ("crypto.Crypto", "ed25519_public_key") => Some("Result<[u8; 32], _BloodCryptoError>".into()),
            ("crypto.Crypto", "ed25519_sign") => Some("Result<[u8; 64], _BloodCryptoError>".into()),
            ("crypto.Crypto", "ed25519_verify") => Some("bool".into()),
            ("std.sys", "io" | "io_of") => Some("_BloodIoError".into()),
            ("std.enc", "base64_encoded_len") => Some("u64".into()),
            ("std.enc", "base64_str") => Some(if self.compact_text { "_BloodText" } else { "String" }.into()),
            ("std.enc", "base64_encode_into" | "base64_decode_into" | "base64_decode") => Some("Result<u64, Malformed>".into()),
            (_, "finish")
                if matches!(
                    self.infer_expr_type(owner).as_deref(),
                    Some("_BloodSha256" | "_BloodBlake3")
                ) =>
            {
                Some("[u8; 32]".into())
            }
            (
                "std.u64" | "std.u32",
                "wrapping_sub" | "wrapping_mul" | "wrapping_add" | "saturating_add"
                | "saturating_sub" | "saturating_mul",
            ) => Some(class[4..].into()),
            ("std.u8" | "std.u16" | "std.u32" | "std.u64", "isqrt") => Some(class[4..].into()),
            (_, "mask_below")
                if class == "std.u64" || self.infer_expr_type(owner).as_deref() == Some("u64") =>
            {
                Some("u64".into())
            }
            (_, "bit")
                if class == "std.u64" || self.infer_expr_type(owner).as_deref() == Some("u64") =>
            {
                Some("bool".into())
            }
            ("std.u64", "trailing_zeros") | ("std.rand", "splitmix_word") => Some("u64".into()),
            ("std.u64", "mul_hi") | ("std.hash", "mix64") | ("std.rand", "splitmix_mix") => {
                Some("u64".into())
            }
            ("std.u64", "add_carry" | "sub_borrow") => Some("(u64, u64)".into()),
            ("std.u64", "mul_wide") => Some("_BloodWide".into()),
            ("std.u64", "carrying_add" | "borrowing_sub") => Some("(u64, bool)".into()),
            ("std.u64", "div_rem_wide") => Some("(u64, u64)".into()),
            ("std.i64", "unsigned_abs") | ("std.f64", "to_bits") => Some("u64".into()),
            ("std.f32" | "std.f64", "is_finite" | "is_nan") => Some("bool".into()),
            ("std.f32" | "std.f64", "sin_cos") => {
                let ty = &class[4..];
                Some(format!("({ty}, {ty})"))
            }
            (
                "std.f32" | "std.f64",
                "pow" | "ln" | "exp" | "exp2" | "log2" | "sin" | "cos" | "abs" | "round" | "sqrt"
                | "cbrt" | "min" | "max" | "clamp" | "copysign" | "from_bits" | "fma"
                | "rem_euclid"
                | "ceil"
                | "floor"
                | "fract"
                | "black_box"
                | "acos"
                | "atan2"
                | "hypot"
                | "lerp",
            ) => Some(class[4..].into()),
            (
                "std.BitSet",
                "new"
                | "with_capacity"
                | "union"
                | "intersection"
                | "difference"
                | "symmetric_difference",
            ) => Some("_BloodBitSet".into()),
            ("std.BitSet", "from_words") => Some("Option<_BloodBitSet>".into()),
            ("std.perf", "heap_allocs" | "heap_bytes" | "steps" | "buffer_copies") => {
                Some("u64".into())
            }
            ("std.num", "parse_f64" | "parse_f64_bytes") => {
                Some("Result<f64, _BloodNumError>".into())
            }
            ("std.num", "parse_f32" | "parse_f32_bytes") => {
                Some("Result<f32, _BloodNumError>".into())
            }
            ("std.num", "parse_u64") => Some("Result<u64, _BloodNumError>".into()),
            ("std.text", "get_view") => Some("Option<str>".into()),
            ("std.text", "scalar_len") => Some("u64".into()),
            ("std.text", "next_grapheme_bytes" | "grapheme_width") => Some("u64".into()),
            ("std.bytes", "trim_ascii") => Some("[u8]".into()),
            ("color", "parse_hex" | "parse_rgb" | "lookup_named") => Some("Option<u32>".into()),
            ("std.text", "cmp") => Some("Ordering".into()),
            ("std.text", "with_capacity") if self.compact_text => Some("_BloodText".into()),
            ("std.text", "with_capacity") => Some("String".into()),
            (_, "to_str" | "into_str")
                if self.infer_expr_type(owner).as_deref() == Some("Vec<u8>") =>
            {
                Some(self.decoded_result())
            }
            ("std.text", "from_utf8_slice") => Some(self.decoded_result()),
            ("std.text", "show") => Some(
                if self.compact_text {
                    "_BloodText"
                } else {
                    "String"
                }
                .into(),
            ),
            ("std.text", "fold_char" | "lower_char" | "upper_char" | "Char") => Some("u32".into()),
            ("std.text", "from_scalar") => Some("String".into()),
            ("std.text.Char", "check") => Some("Option<u32>".into()),
            ("std.bytes", "decode_utf8_at") => Some("Result<_BloodDecoded, Malformed>".into()),
            ("std.bytes", "of_str") => Some("Vec<u8>".into()),
            (_, "concat")
                if class == "std.text"
                    || matches!(
                        self.infer_expr_type(owner).as_deref(),
                        Some("str" | "String" | "_BloodText")
                    ) =>
            {
                Some(
                    if self.compact_text {
                        "_BloodText"
                    } else {
                        "String"
                    }
                    .into(),
                )
            }
            ("std.bytes", "to_str") => Some(self.decoded_result()),
            ("std.bytes", "mask64" | "find" | "find_non_ascii") => Some("u64".into()),
            ("std.text", "repeat" | "from_utf8_lossy") => Some(
                if self.compact_text {
                    "_BloodText"
                } else {
                    "String"
                }
                .into(),
            ),
            (
                "std.simd.f32x4" | "std.simd.f64x4" | "std.simd.f64x2" | "std.simd.f32x8",
                "splat" | "from_array" | "load_slice" | "select" | "max" | "fma",
            ) => Some(format!("_Blood_{}", &class[9..])),
            ("std.bytes.Bytes", "with_capacity" | "zeroed" | "new" | "from_vec") => {
                Some("Vec<u8>".into())
            }
            ("std.simd.u8x16" | "std.simd.u8x32" | "std.simd.u8x64", "in_range") => Some(format!(
                "_Blood_boolx{}",
                class.strip_prefix("std.simd.u8x")?
            )),
            ("std.simd.u8x16", "udot") => Some("_Blood_u32x4".into()),
            ("std.simd.u8x32", "usdot") => Some("_Blood_i32x8".into()),
            ("std.simd.boolx16", "splat") => Some("_Blood_boolx16".into()),
            (class, "reduce_add") if class.starts_with("std.simd.") => {
                lanes(&format!("_Blood_{}", &class[9..])).map(|(_, ty)| ty.into())
            }
            ("std.simd.i16x16", "lane") => Some("i16".into()),
            (
                "std.simd.u8x16" | "std.simd.u8x32" | "std.simd.u8x64" | "std.simd.i16x16"
                | "std.simd.u16x16" | "std.simd.i8x32" | "std.simd.u32x4" | "std.simd.i32x8",
                "popcount" | "alignr" | "load" | "splat" | "swizzle" | "load_slice" | "widen_u8"
                | "max" | "select" | "from_array" | "to_ascii_lower",
            ) => Some(format!("_Blood_{}", class.strip_prefix("std.simd.")?)),
            ("std.bytes", "count_byte") => Some("u64".into()),
            ("std.bytes", "find_any2" | "rfind_byte") => Some("Option<u64>".into()),
            ("std.tape", "fresh" | "fresh_biased") => Some("_BloodTape".into()),
            (_, "pick" | "uint_span" | "bool")
                if self.infer_expr_type(owner).as_deref() == Some("_BloodTape") =>
            {
                Some(if method == "bool" { "bool" } else { "u64" }.into())
            }
            ("std.Gen", "below" | "range" | "cursor") => Some("u64".into()),
            ("std.Gen", "bool" | "is_rejected") => Some("bool".into()),
            ("std.rand", "stream_bytes") => Some("Vec<u8>".into()),
            ("std.rand", "seeded") => Some("_BloodRng".into()),
            ("std.enc", "hex_decode") => Some("Result<u64, Malformed>".into()),
            ("std.enc", "hex_32" | "hex_str") => Some("String".into()),
            ("std.json", "str_encoded_len") => Some("u64".into()),
            (_, "into_str_lossy") if self.infer_expr_type(owner).as_deref() == Some("Vec<u8>") => {
                Some(
                    if self.compact_text {
                        "_BloodText"
                    } else {
                        "String"
                    }
                    .into(),
                )
            }
            ("std.json.Pull", "with_surrogates") => Some("_BloodJsonPull".into()),
            ("std.json", "key_eq") => Some("bool".into()),
            ("std.json", "key_str") => Some(format!(
                "Result<{}, _BloodJsonBad>",
                if self.compact_text {
                    "_BloodText"
                } else {
                    "String"
                }
            )),
            (_, "next_field_key") if self.infer_expr_type(owner).as_deref() == Some("_BloodJsonPull") => {
                Some("Result<Option<[u8]>, _BloodJsonBad>".into())
            }
            (_, "read_str_bytes") if self.infer_expr_type(owner).as_deref() == Some("_BloodJsonPull") => {
                Some("Result<[u8], _BloodJsonBad>".into())
            }
            ("crypto.hmac", "sha256") => Some("Result<[u8; 32], _BloodCryptoError>".into()),
            ("crypto.hmac", "sha384") => Some("Result<[u8; 48], _BloodCryptoError>".into()),
            ("crypto.hmac", "sha512") => Some("Result<[u8; 64], _BloodCryptoError>".into()),
            (_, "read_str") if self.infer_expr_type(owner).as_deref() == Some("_BloodJsonPull") => {
                Some(format!(
                    "Result<{}, _BloodJsonBad>",
                    if self.compact_text {
                        "_BloodText"
                    } else {
                        "String"
                    }
                ))
            }
            (_, "view") if self.infer_expr_type(owner).as_deref() == Some("_BloodOptionalText") => {
                Some("Option<str>".into())
            }
            ("std.text", "from_hex") => Some("Result<Vec<u8>, Malformed>".into()),
            ("std.bytes", "utf8_safe_prefix_len") => Some("u64".into()),
            ("std.bytes", "load_i16_be" | "load_i16_le") => Some("i16".into()),
            ("std.bytes", "load_i32_be" | "load_i32_le") => Some("i32".into()),
            ("std.bytes", "load_i64_be" | "load_i64_le") => Some("i64".into()),
            ("std.bytes", "load_u16_le" | "load_u16_be") => Some("u16".into()),
            ("std.bytes", "load_u32_le" | "load_u32_be") => Some("u32".into()),
            (
                "std.bytes",
                "load_u64_le" | "load_u64_be" | "find_byte3" | "find_byte2" | "find_byte",
            )
            | ("std.slice", "copy_bytes") => Some("u64".into()),
            (_, "view") => {
                let value = self.infer_expr_type(owner)?;
                Some(value.strip_prefix("Box<")?.strip_suffix('>')?.to_owned())
            }
            (_, "try_pop" | "pop") => {
                let value = self.infer_expr_type(owner)?;
                let elem = value.strip_prefix("Vec<")?.strip_suffix('>')?;
                Some(format!("Option<{elem}>"))
            }
            (_, "view_of" | "view_of_mut") => {
                let value = self.infer_expr_type(owner)?;
                let elem = value.strip_prefix("Vec<")?.strip_suffix('>')?;
                Some(format!("[{elem}]"))
            }
            (_, "next" | "below")
                if self.infer_expr_type(owner).as_deref() == Some("_BloodRng") =>
            {
                Some("u64".into())
            }
            (_, "trailing_zeros" | "leading_zeros" | "count_ones") => self.infer_expr_type(owner),
            (_, "bitmask") => Some(
                if self.infer_expr_type(owner).as_deref() == Some("_Blood_boolx64") {
                    "u64"
                } else {
                    "u32"
                }
                .into(),
            ),
            (_, "reduce_add" | "fma" | "max" | "to_array") => {
                let ty = self.infer_expr_type(owner)?;
                let (n, elem) = lanes(&ty)?;
                Some(match method.as_str() {
                    "reduce_add" => elem.to_owned(),
                    "to_array" => format!("[{elem}; {n}]"),
                    _ => ty,
                })
            }
            (_, "popcount" | "clear_lowest") => self.infer_expr_type(owner),
            _ => None,
        }
    }

    pub(super) fn lane_result(&self, op: &str, lhs: &Expr, rhs: &Expr) -> Option<String> {
        if !matches!(op, "==" | "!=" | "<" | ">" | "<=" | ">=") {
            return None;
        }
        let (n, _) = self
            .infer_expr_type(lhs)
            .as_deref()
            .and_then(lanes)
            .or_else(|| self.infer_expr_type(rhs).as_deref().and_then(lanes))?;
        Some(format!("_Blood_boolx{n}"))
    }

    pub(super) fn unary_lanes(&mut self, value: &Expr, op: &str) -> Option<String> {
        let ty = self.infer_expr_type(value)?;
        let (n, elem) = lanes(&ty)?;
        let method = if op == "-" { "neg" } else { "not" };
        let name = format!("_blood_{method}_{elem}x{n}");
        self.declare_type(&ty);
        self.declare(
            &name,
            &format!(
                "fn {name}(input: {ty}) -> {ty} {{
    let mut out = input
    for i in 0usize..{n}usize {{ out[i] = {op}input[i] }}
    out
}}"
            ),
        );
        Some(format!("{name}({})", self.render_expr(value, None)))
    }

    pub(super) fn render_lanes(
        &mut self,
        op: &str,
        lhs: &Expr,
        rhs: &Expr,
        lt: Option<&str>,
        rt: Option<&str>,
    ) -> Option<String> {
        let (n, elem) = lt.and_then(lanes).or_else(|| rt.and_then(lanes))?;
        let name = match op {
            "==" => "eq",
            "!=" => "ne",
            "<" => "lt",
            ">" => "gt",
            "<=" => "le",
            ">=" => "ge",
            "+" => "add",
            "-" => "sub",
            "*" => "mul",
            "/" if elem != "u8" => "div",
            "&" => "and",
            "|" => "or",
            "^" => "xor",
            "<<" => "shl",
            ">>" => "shr",
            _ => return None,
        };
        let expr = if matches!(op, "<<" | ">>") {
            format!("a[i].wrapping_{name}(b[i].to_u32())")
        } else if !elem.starts_with('f') && matches!(op, "+" | "-" | "*") {
            format!("a[i].wrapping_{name}(b[i])")
        } else {
            format!("a[i] {op} b[i]")
        };
        let name = format!("_blood_{elem}_{name}{n}");
        let ty = format!("_Blood_{elem}x{n}");
        self.declare_type(&ty);
        let mask = if n > 32 { "u64" } else { "u32" };
        let body = if matches!(op, "<<" | ">>" | "&" | "|" | "^" | "+" | "-" | "*" | "/") {
            let zero = if !elem.starts_with('f') { "0" } else { "0.0" };
            format!(
                "fn {name}(a: {ty}, b: {ty}) -> {ty} {{
    let mut v = [{zero}{elem}; {n}]
    for i in 0usize..{n}usize {{ v[i] = {expr} }}
    v
}}"
            )
        } else {
            format!(
                "fn {name}(a: {ty}, b: {ty}) -> {mask} {{
    let mut bits = 0{mask}
    for i in 0usize..{n}usize {{
        if a[i] {op} b[i] {{ bits = bits | 1{mask}.wrapping_shl(i.to_u32()) }}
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
                format!("[{}; {n}]", self.render_expr(expr, Some(elem)))
            }
        };
        Some(format!(
            "{name}({}, {})",
            operand(lhs, lt),
            operand(rhs, rt)
        ))
    }

    fn ascending_sort(&mut self, elem: &str, window: &Expr) -> String {
        let name = format!("_blood_sort_{elem}_window");
        self.declare(
            &name,
            &format!("fn {name}(mut data: [{elem}]) {{ data.sort_by(|a, b| {{ a < b }}) }}"),
        );
        format!("{name}(mut {})", self.mutable_argument(window, None))
    }

    pub(super) fn declare_bytes_to_vec(&mut self) {
        self.declare(
            "to_vec",
            "fn _blood_bytes_to_vec(bytes: [u8]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec.with_capacity(bytes.len())
    for i in 0usize..bytes.len() { out.push(bytes[i]) }
    out
}",
        );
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
        if class == "std.enc" && matches!(method, "base64_encoded_len" | "push_base64" | "base64_str" | "base64_encode_into" | "base64_decode_into" | "base64_decode") {
            self.declare_base64_support();
            return match (method, args) {
                ("base64_encoded_len", [len, var]) => Some(format!(
                    "_blood_b64_encoded_len({}, {})",
                    self.render_expr(&len.2, Some("u64")),
                    self.render_expr(&var.2, Some("_BloodBase64Variant"))
                )),
                ("push_base64", [out, src, len, var]) => {
                    let helper = match self.infer_expr_type(&out.2).as_deref() {
                        Some("_BloodText") => "_blood_b64_push_text",
                        Some("String") => "_blood_b64_push_str",
                        _ => "_blood_b64_push",
                    };
                    Some(format!(
                        "{helper}(mut {}, {}, {}, {})",
                        self.render_expr(&out.2, None),
                        self.render_expr(&src.2, Some("[u8]")),
                        self.render_expr(&len.2, Some("u64")),
                        self.render_expr(&var.2, Some("_BloodBase64Variant"))
                    ))
                }
                ("base64_str", [src, var]) => {
                    let s = format!(
                        "_blood_b64_str_owned({}, {})",
                        self.render_expr(&src.2, Some("[u8]")),
                        self.render_expr(&var.2, Some("_BloodBase64Variant"))
                    );
                    Some(if self.compact_text {
                        format!("_BloodText.from_str({s}.as_str())")
                    } else {
                        s
                    })
                }
                ("base64_encode_into", [src, var, dst]) => Some(format!(
                    "_blood_b64_encode_into({}, {}, mut {})",
                    self.render_expr(&src.2, Some("[u8]")),
                    self.render_expr(&var.2, Some("_BloodBase64Variant")),
                    self.render_expr(&dst.2, None)
                )),
                ("base64_decode_into", [src, var, dst]) => Some(format!(
                    "_blood_b64_decode_into({}, {}, mut {})",
                    self.render_expr(&src.2, Some("[u8]")),
                    self.render_expr(&var.2, Some("_BloodBase64Variant")),
                    self.render_expr(&dst.2, None)
                )),
                ("base64_decode", [src, var, out]) => Some(format!(
                    "_blood_b64_decode({}, {}, mut {})",
                    self.render_expr(&src.2, Some("[u8]")),
                    self.render_expr(&var.2, Some("_BloodBase64Variant")),
                    self.render_expr(&out.2, None)
                )),
                _ => None,
            };
        }
        if class == "std.enc" && matches!(method, "push_hex" | "hex_decode" | "hex_32" | "hex_str")
        {
            self.standard_error("std.Malformed");
            self.declare("push_hex_decoded", include_str!("hex.slime"));
            return match (method, args) {
                ("hex_decode", [s, (true, _, out)]) => Some(format!(
                    "_blood_hex_decode({}, mut {})",
                    self.render_expr(&s.2, Some("str")),
                    self.render_expr(out, None)
                )),
                ("push_hex", [(true, _, out), raw, count]) => Some(format!(
                    "_blood_append_hex(mut {}, {}, {})",
                    self.render_expr(out, None),
                    self.render_expr(&raw.2, Some("[u8]")),
                    self.render_expr(&count.2, Some("u64"))
                )),
                ("hex_32" | "hex_str", [raw]) => Some(format!(
                    "_blood_hex_string({})",
                    self.render_expr(&raw.2, Some("[u8]"))
                )),
                _ => None,
            };
        }
        match (class, method, args) {
            ("std.crypto.Sha256" | "std.hash.Blake3", "new", []) => {
                let ty = self.builtin_type(callee)?;
                self.declare_type(&ty);
                return Some(format!("{ty}.new()"));
            }
            (_, "finish", []) if self.infer_expr_type(owner).as_deref() == Some("_BloodSha256") => {
                return Some(format!(
                    "{}.finish_wipe().bytes",
                    self.render_expr(owner, None)
                ))
            }
            (
                "std.hash",
                "blake3" | "blake3_parent_root" | "blake3_parent_cv" | "blake3_chunk_cv"
                | "blake3_subtree_cv",
                _,
            )
            | ("std.crypto", "sha256", _) => {
                let (actual, formals, suffix): (&str, &[&str], &str) = match method {
                    "sha256" => (method, &["[u8]"], ".bytes"),
                    "blake3" => (method, &["[u8]"], ""),
                    "blake3_chunk_cv" | "blake3_subtree_cv" => (method, &["[u8]", "u64"], ""),
                    _ => (method, &["[u32; 8]", "[u32; 8]"], ""),
                };
                if args.len() != formals.len() {
                    return None;
                }
                let local = format!("_blood_{actual}");
                self.required
                    .insert(format!("{class}.{actual}"), local.clone());
                let inputs = args
                    .iter()
                    .zip(formals)
                    .map(|(arg, ty)| self.render_expr(&arg.2, Some(ty)))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Some(format!("{local}({inputs}){suffix}"));
            }
            ("std.crypto", "hmac_sha256" | "hmac_sha384" | "hmac_sha512", [key, data]) => {
                self.declare_crypto_support();
                return Some(format!(
                    "_blood_{method}({}, {})",
                    self.render_expr(&key.2, Some("[u8]")),
                    self.render_expr(&data.2, Some("[u8]"))
                ));
            }
            ("std.log", "own_fields", [fields]) => {
                self.declare_log_support();
                return Some(format!(
                    "_blood_log_own_fields({})",
                    self.render_expr(&fields.2, None)
                ));
            }
            ("std.sys", "io", [kind, msg]) => {
                self.declare_log_support();
                return Some(format!(
                    "_blood_sys_io({}, {})",
                    self.render_expr(&kind.2, Some("_BloodIoKind")),
                    self.render_expr(&msg.2, Some("str"))
                ));
            }
            ("std.sys", "io_of", [code, msg]) => {
                self.declare_log_support();
                return Some(format!(
                    "_blood_sys_io_of({}, {})",
                    self.render_expr(&code.2, Some("i32")),
                    self.render_expr(&msg.2, Some("str"))
                ));
            }
            ("std.time", "format_rfc3339", [ts]) => {
                self.declare_log_support();
                return Some(format!(
                    "_blood_format_rfc3339({})",
                    self.render_expr(&ts.2, Some("_BloodTimestamp"))
                ));
            }
            ("std.time", "nanos", [n]) => {
                return Some(self.render_expr(&n.2, Some("i64")));
            }
            ("std.time", "seconds", [n]) => {
                return Some(format!(
                    "({} * 1_000_000_000i64)",
                    self.render_expr(&n.2, Some("i64"))
                ));
            }
            ("std.hash", "xxh64", [data, seed]) => {
                self.declare("xxh64", include_str!("xxh64.slime"));
                return Some(format!(
                    "_blood_xxh64({}, {})",
                    self.render_expr(&data.2, Some("[u8]")),
                    self.render_expr(&seed.2, Some("u64"))
                ));
            }
            ("std.hash.Xxh64", "new", [seed]) => {
                self.declare("xxh64", include_str!("xxh64.slime"));
                return Some(format!(
                    "_BloodXxh64.new({})",
                    self.render_expr(&seed.2, Some("u64"))
                ));
            }
            ("crypto.Crypto", "hmac_sha256" | "hmac_sha384" | "hmac_sha512", [key, data]) => {
                self.uses_crypto_provider = true;
                self.declare_crypto_support();
                let prov = self
                    .active_crypto_provider
                    .clone()
                    .unwrap_or_else(|| "_BloodCryptoProvider.Unaudited".into());
                return Some(format!(
                    "{prov}.{method}({}, {})",
                    self.render_expr(&key.2, Some("[u8]")),
                    self.render_expr(&data.2, Some("[u8]"))
                ));
            }
            ("crypto.hmac", "sha256" | "sha384" | "sha512", [key, data]) => {
                self.uses_crypto_provider = true;
                self.declare_crypto_support();
                let prov = self
                    .active_crypto_provider
                    .clone()
                    .unwrap_or_else(|| "_BloodCryptoProvider.Unaudited".into());
                return Some(format!(
                    "{prov}.hmac_{method}({}, {})",
                    self.render_expr(&key.2, Some("[u8]")),
                    self.render_expr(&data.2, Some("[u8]"))
                ));
            }
            ("crypto.Crypto", "ed25519_public_key", [seed]) => {
                self.uses_crypto_provider = true;
                self.declare_crypto_support();
                let prov = self
                    .active_crypto_provider
                    .clone()
                    .unwrap_or_else(|| "_BloodCryptoProvider.Unaudited".into());
                return Some(format!(
                    "{prov}.ed25519_public_key({})",
                    self.render_expr(&seed.2, Some("[u8]"))
                ));
            }
            ("crypto.Crypto", "ed25519_sign", [seed, msg]) => {
                self.uses_crypto_provider = true;
                self.declare_crypto_support();
                let prov = self
                    .active_crypto_provider
                    .clone()
                    .unwrap_or_else(|| "_BloodCryptoProvider.Unaudited".into());
                return Some(format!(
                    "{prov}.ed25519_sign({}, {})",
                    self.render_expr(&seed.2, Some("[u8]")),
                    self.render_expr(&msg.2, Some("[u8]"))
                ));
            }
            ("crypto.Crypto", "ed25519_verify", [pk, msg, sig]) => {
                self.uses_crypto_provider = true;
                self.declare_crypto_support();
                let prov = self
                    .active_crypto_provider
                    .clone()
                    .unwrap_or_else(|| "_BloodCryptoProvider.Unaudited".into());
                return Some(format!(
                    "{prov}.ed25519_verify({}, {}, {})",
                    self.render_expr(&pk.2, Some("[u8; 32]")),
                    self.render_expr(&msg.2, Some("[u8]")),
                    self.render_expr(&sig.2, Some("[u8; 64]"))
                ));
            }
            ("std.mem", "volatile_zero", [target]) => {
                self.declare_crypto_support();
                let ty = self.infer_expr_type(&target.2).unwrap_or_default();
                let dst = self.render_expr(&target.2, None);
                if ty == "Vec<u8>" {
                    return Some(format!("_blood_volatile_zero_vec(mut {dst})"));
                }
                if ty.starts_with("[u8;") {
                    return Some(format!("_blood_volatile_zero_slice(mut {dst}[..])"));
                }
                return Some(format!("_blood_volatile_zero_slice(mut {dst})"));
            }
            ("std.crypto.Wipe", "wipe_in_place", [target]) => {
                self.declare_crypto_support();
                let ty = self.infer_expr_type(&target.2).unwrap_or_default();
                let dst = self.render_expr(&target.2, None);
                if ty == "Vec<u8>" {
                    return Some(format!("_blood_volatile_zero_vec(mut {dst})"));
                }
                if ty.starts_with("[u8;") {
                    return Some(format!("_blood_volatile_zero_slice(mut {dst}[..])"));
                }
                if ty == "[u8]" {
                    return Some(format!("_blood_volatile_zero_slice(mut {dst})"));
                }
                return Some(format!("{dst}.wipe_in_place()"));
            }
            ("std.crypto.Wipe", "wipe_transfer", [src, dst]) => {
                self.declare_crypto_support();
                let ty = self.infer_expr_type(&src.2).unwrap_or_default();
                let s = self.render_expr(&src.2, None);
                let d = self.render_expr(&dst.2, None);
                if ty == "Vec<u8>" {
                    return Some(format!("_blood_wipe_transfer_vec(mut {s}, mut {d})"));
                }
                if ty == "[u8; 32]" {
                    return Some(format!("_blood_wipe_transfer_32(mut {s}, mut {d})"));
                }
                return Some(format!("{ty}.wipe_transfer(mut {s}, mut {d})"));
            }
            ("std.crypto.Secret", "from_mut", [target]) => {
                self.declare_crypto_support();
                let ty = self.infer_expr_type(&target.2).unwrap_or_default();
                let dst = self.render_expr(&target.2, None);
                if ty == "Vec<u8>" {
                    return Some(format!(
                        "{{ let mut _blood_sec: Vec<u8> = Vec.with_capacity(0usize)\n_blood_wipe_transfer_vec(mut {dst}, mut _blood_sec)\n_blood_sec }}"
                    ));
                }
                if ty == "[u8; 32]" {
                    return Some(format!(
                        "{{ let mut _blood_sec: [u8; 32] = [0u8; 32]\n_blood_wipe_transfer_32(mut {dst}, mut _blood_sec)\n_blood_sec }}"
                    ));
                }
                if !ty.is_empty() {
                    return Some(format!(
                        "{{ let mut _blood_sec: {ty} = {ty}.wipe_blank()\n{ty}.wipe_transfer(mut {dst}, mut _blood_sec)\n_blood_sec }}"
                    ));
                }
                return Some(dst);
            }
            ("std.crypto.Secret", "wipe_with", [secret, callback]) => {
                self.declare_crypto_support();
                let ty = self.infer_expr_type(&secret.2).unwrap_or_default();
                let Expr::Closure { params, body, .. } = &callback.2 else {
                    return None;
                };
                let [super::Pattern::Ident(pname)] = params.as_slice() else {
                    return None;
                };
                let pid = super::safe_ident(pname);
                let s = self.render_expr(&secret.2, None);
                let mut scope = std::collections::BTreeMap::new();
                if !ty.is_empty() {
                    scope.insert(pid.clone(), ty.clone());
                }
                self.local_types.push(scope);
                let inner = self.render_inline_block(body);
                self.local_types.pop();
                let wipe = if ty == "Vec<u8>" {
                    format!("_blood_volatile_zero_vec(mut {pid})")
                } else if ty.starts_with("[u8;") {
                    format!("_blood_volatile_zero_slice(mut {pid}[..])")
                } else {
                    format!("{pid}.wipe_in_place()")
                };
                return Some(format!("{{ let mut {pid} = {s}\nlet _blood_sec_res = {{ {inner} }}\n{wipe}\n_blood_sec_res }}"));
            }
            ("std.crypto", "ct_eq_fixed", [left, right]) => {
                self.required
                    .insert("std.crypto.ct_eq_bytes".into(), "_blood_ct_eq_bytes".into());
                self.declare(
                    "ct_eq_fixed",
                    "fn _blood_ct_eq_fixed(a:[u8], b:[u8])->bool {
    assert a.len() == b.len()
    _blood_ct_eq_bytes(a,b)
}",
                );
                return Some(format!(
                    "_blood_ct_eq_fixed({}, {})",
                    self.render_expr(&left.2, Some("[u8]")),
                    self.render_expr(&right.2, Some("[u8]"))
                ));
            }
            ("std.slice", "sort_u32", [(true, _, window)]) => {
                return Some(self.ascending_sort("u32", window))
            }
            (_, "sort_u32", []) => return Some(self.ascending_sort("u32", owner)),
            (_, "rotate_left" | "rotate_right", [n])
                if self
                    .infer_expr_type(owner)
                    .as_deref()
                    .is_some_and(super::is_int_type_name) =>
            {
                return Some(format!(
                    "{}.{method}({})",
                    self.render_expr(owner, None),
                    self.render_shift_count(&n.2)
                ));
            }
            _ => {}
        }
        if let ("std.mem", "swap", [(true, _, a), (true, _, b)]) = (class, method, args) {
            return Some(format!(
                "swap(mut {}, mut {})",
                self.render_expr(a, None),
                self.render_expr(b, None)
            ));
        }
        let integer_input = match (class, method, args) {
            (
                "std.u8" | "std.u16" | "std.u32" | "std.u64",
                "trailing_zeros" | "isqrt",
                [(_, _, value)],
            ) => Some((class[4..].to_string(), value)),
            (_, "isqrt", []) => self
                .infer_expr_type(owner)
                .filter(|ty| matches!(ty.as_str(), "u8" | "u16" | "u32" | "u64"))
                .map(|ty| (ty, owner.as_ref())),
            _ => None,
        };
        if let Some((ty, value)) = integer_input {
            let ty = ty.as_str();
            let operation = method;
            let input = self.render_expr(value, Some(ty));
            if operation == "trailing_zeros" && ty != "u64" {
                return Some(format!("({input}).trailing_zeros().to_{ty}()"));
            }
            let helper = format!("_blood_{operation}");
            let source = if operation == "isqrt" {
                "fn _blood_isqrt(n:u64) -> u64 {
    let mut lo = 0u64
    let mut hi = 4294967296u64
    while lo + 1u64 < hi {
        let mid = (lo + hi) >> 1u32
        if mid * mid <= n { lo = mid } else { hi = mid }
    }
    lo
}"
            } else {
                "fn _blood_trailing_zeros(n:u64) -> u64 {
    if n == 0u64 { return 64u64 }
    let mut value = n
    let mut count = 0u64
    while (value & 1u64) == 0u64 {
        value = value >> 1u32
        count += 1u64
    }
    count
}"
            };
            self.declare(&helper, source);
            return Some(if ty == "u64" {
                format!("{helper}({input})")
            } else {
                format!("{helper}(({input}).to_u64()).to_{ty}()")
            });
        }
        if matches!(method, "mask_below" | "bit") {
            let (value, rest) = match (class, args) {
                ("std.u64", [first, remaining @ ..]) => (&first.2, remaining),
                _ if self.infer_expr_type(owner).as_deref() == Some("u64") => {
                    (owner.as_ref(), args)
                }
                _ => return None,
            };
            let input = self.render_expr(value, Some("u64"));
            match (method, rest) {
                ("mask_below", []) => {
                    self.declare(
                        "low_mask",
                        "fn _blood_low_mask(n:u64) -> u64 {
    if n >= 64u64 { return 18446744073709551615u64 }
    (1u64 << n.to_u32()) - 1u64
}",
                    );
                    return Some(format!("_blood_low_mask({input})"));
                }
                ("bit", [index]) => {
                    self.declare(
                        "test_bit",
                        "fn _blood_test_bit(x:u64, index:u64) -> bool {
    assert index < 64u64
    (x & (1u64 << index.to_u32())) != 0u64
}",
                    );
                    return Some(format!(
                        "_blood_test_bit({input}, {})",
                        self.render_expr(&index.2, Some("u64"))
                    ));
                }
                _ => return None,
            }
        }
        if let Some(s) = self.scalar_call(owner, class, method, args) {
            return Some(s);
        }
        if let ("swap", [a, b]) = (method, args) {
            if self
                .infer_expr_type(owner)
                .is_some_and(|t| t.starts_with("Vec<") || t.starts_with('['))
            {
                return Some(format!(
                    "{}.swap({}, {})",
                    self.render_expr(owner, None),
                    self.render_as_usize(&a.2),
                    self.render_as_usize(&b.2)
                ));
            }
        }
        if class == "std.bigint.BigInt" {
            self.declare_bigint();
            let values = args
                .iter()
                .enumerate()
                .map(|(i, arg)| {
                    let ty = match (method, i) {
                        ("from_u64", 0) => Some("u64"),
                        ("from_i64", 0) => Some("i64"),
                        ("parse" | "parse_radix", 0) => Some("str"),
                        ("parse_radix", 1) => Some("u32"),
                        _ => None,
                    };
                    self.render_expr(&arg.2, ty)
                })
                .collect::<Vec<_>>();
            return Some(format!("BigInt.{method}({})", values.join(", ")));
        }
        if args.is_empty()
            && matches!(
                method,
                "is_finite" | "get" | "sort" | "sort_unstable" | "to_str"
            )
        {
            if let Some(ty) = self.infer_expr_type(owner) {
                if method == "is_finite" && matches!(ty.as_str(), "f32" | "f64") {
                    return self.float_call(&ty, method, &[(false, false, owner.as_ref().clone())]);
                }
                if method == "get" && ty.starts_with("Option<") {
                    return Some(self.render_expr(owner, None));
                }
                if method == "to_str" && ty == "Vec<u8>" {
                    self.declare_utf8_decode();
                    return Some(format!(
                        "_blood_decode({}.as_slice())",
                        self.render_expr(owner, None)
                    ));
                }
                if matches!(method, "sort" | "sort_unstable") {
                    if let Some(elem) = ty.strip_prefix("Vec<").and_then(|t| t.strip_suffix('>')) {
                        if elem == "u32" {
                            return Some(format!(
                                "{}.sort_by(|a,b| {{ a < b }})",
                                self.render_expr(owner, None)
                            ));
                        }
                        if !super::is_int_type_name(elem) {
                            let sort = self.vector_sort(elem);
                            return Some(format!("{sort}(mut {})", self.render_expr(owner, None)));
                        }
                    }
                }
            }
        }
        if let ("sort_by", [comparator]) = (method, args) {
            if let Expr::Closure { params, body, .. } = &comparator.2 {
                let ty = self.infer_expr_type(owner)?;
                let elem = ty.strip_prefix("Vec<")?.strip_suffix('>')?;
                let mut scope = std::collections::BTreeMap::new();
                let names = params
                    .iter()
                    .map(|p| {
                        super::bind_match_pat_type(p, Some(elem), &mut scope);
                        self.render_pattern(p)
                    })
                    .collect::<Vec<_>>();
                self.local_types.push(scope);
                let expr = self.render_inline_block(body);
                self.local_types.pop();
                let target = self.render_expr(owner, None);
                return Some(format!(
                    "{target}.sort_by(|{}| {{ ({{ {expr} }}) == Ordering.Less }})",
                    names.join(", ")
                ));
            }
        }
        if let ("then", [other]) = (method, args) {
            if self.infer_expr_type(owner).as_deref() == Some("Ordering") {
                self.declare("order_then","fn _blood_then(left: Ordering, right: Ordering) -> Ordering { if left == .Equal { right } else { left } }");
                return Some(format!(
                    "_blood_then({}, {})",
                    self.render_expr(owner, None),
                    self.render_expr(&other.2, None)
                ));
            }
        }
        if let ("std.text", "cmp", [a, b]) = (class, method, args) {
            self.declare(
                "ordering",
                "@copy
pub enum Ordering { Less, Equal, Greater }",
            );
            self.declare(
                "text_compare",
                "fn _blood_text_compare(a: str,b:str) -> Ordering {
    let order = a.cmp(b)
    if order < 0i32 { .Less } else if order > 0i32 { .Greater } else { .Equal }
}",
            );
            return Some(format!(
                "_blood_text_compare({}, {})",
                self.render_expr(&a.2, Some("str")),
                self.render_expr(&b.2, Some("str"))
            ));
        }
        if matches!(
            method,
            "insert" | "get" | "contains" | "contains_bytes" | "contains_str" | "remove"
        ) {
            if let Some(ty) = self
                .infer_expr_type(owner)
                .filter(|t| t.starts_with("Map<"))
            {
                let map = self.render_expr(owner, None);
                if !ty.starts_with("Map<String, ") {
                    if let ("contains", [key]) = (method, args) {
                        return Some(format!(
                            "{map}.contains_key({})",
                            self.render_expr(&key.2, None)
                        ));
                    }
                } else {
                    return match (method, args) {
                        ("contains_bytes", [key]) => {
                            let bytes = self.render_expr(&key.2, Some("[u8]"));
                            let mut local = "_blood_key".to_owned();
                            while self.lookup_type(&local).is_some() {
                                local.push('_');
                            }
                            Some(format!("(match str.view_utf8({bytes}) {{ .Some({local}) => {map}.contains_key({local}), .None => false }})"))
                        }
                        ("contains" | "contains_str" | "get" | "remove", [key]) => {
                            let op = if method.starts_with("contains") {
                                "contains_key"
                            } else {
                                method
                            };
                            Some(format!(
                                "{map}.{op}({})",
                                self.render_expr(&key.2, Some("str"))
                            ))
                        }
                        ("insert", [key, value]) => {
                            let element = ty.strip_prefix("Map<String, ")?.strip_suffix('>')?;
                            Some(format!(
                                "{map}.insert({}, {})",
                                self.render_expr(&key.2, Some("String")),
                                self.render_expr(&value.2, Some(element))
                            ))
                        }
                        _ => None,
                    };
                }
            }
        }
        if let ("insert" | "contains_str", [key]) = (method, args) {
            if self.infer_expr_type(owner).as_deref() == Some("Set<String>") {
                let op = if method == "insert" {
                    "insert"
                } else {
                    "contains"
                };
                let ty = if op == "insert" { "String" } else { "str" };
                return Some(format!(
                    "{}.{op}({})",
                    self.render_expr(owner, None),
                    self.render_expr(&key.2, Some(ty))
                ));
            }
        }
        if let ("cmp", [other]) = (method, args) {
            if let Some(ty) = self
                .infer_expr_type(owner)
                .filter(|t| super::is_int_type_name(t))
            {
                let name = format!("_blood_order_{ty}");
                self.declare(
                    "ordering",
                    "@copy\npub enum Ordering { Less, Equal, Greater }",
                );
                self.declare(&name,&format!("fn {name}(a: {ty}, b: {ty}) -> Ordering {{ if a < b {{ .Less }} else if a > b {{ .Greater }} else {{ .Equal }} }}"));
                return Some(format!(
                    "{name}({}, {})",
                    self.render_expr(owner, Some(&ty)),
                    self.render_expr(&other.2, Some(&ty))
                ));
            }
        }
        if let Some(v) = self.wide_call(class, method, args) {
            return Some(v);
        }
        if matches!(class, "std.f32" | "std.f64") && method == "to_bits" && args.len() == 1 {
            return Some(format!(
                "({}).to_bits()",
                self.render_expr(&args[0].2, class.strip_prefix("std."))
            ));
        }
        if class == "std.perf" && method == "steps" && args.is_empty() {
            return Some("vm_steps()".into());
        }
        if class == "std.perf"
            && matches!(method, "heap_allocs" | "heap_bytes" | "buffer_copies")
            && args.is_empty()
        {
            return Some(format!("{method}()"));
        }
        if class == "std.num" {
            if let Some(value) = self.numeric_call(method, args) {
                return Some(value);
            }
        }
        if let Some(text) = self.text_call(owner, class, method, args) {
            return Some(text);
        }
        if matches!(class, "std.f32" | "std.f64") {
            return self.float_call(&class[4..], method, args);
        }
        if let ("std.simd.boolx16", "splat", [v]) = (class, method, args) {
            return Some(format!(
                "(if {} {{ 65535u32 }} else {{ 0u32 }})",
                self.render_expr(&v.2, Some("bool"))
            ));
        }
        if matches!(
            class,
            "std.simd.u8x16"
                | "std.simd.u8x32"
                | "std.simd.u8x64"
                | "std.simd.i16x16"
                | "std.simd.u16x16"
                | "std.simd.i8x32"
                | "std.simd.i32x8"
                | "std.simd.u32x4"
                | "std.simd.f64x2"
                | "std.simd.f64x4"
                | "std.simd.f32x4"
                | "std.simd.f32x8"
        ) {
            let ty = format!("_Blood_{}", class.strip_prefix("std.simd.")?);
            let (n, elem) = lanes(&ty)?;
            self.declare_type(&ty);
            let name = format!("_blood_{elem}_{method}{n}");
            let slice = format!("[{elem}]");
            return match (method, args) {
                ("min", [a, b]) => {
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(a: {ty}, b: {ty}) -> {ty} {{
    let mut out = a
    for i in 0usize..{n}usize {{ if b[i] < out[i] {{ out[i] = b[i] }} }}
    out
}}"
                        ),
                    );
                    Some(format!(
                        "{name}({}, {})",
                        self.render_expr(&a.2, Some(&ty)),
                        self.render_expr(&b.2, Some(&ty))
                    ))
                }
                ("reduce_min" | "reduce_max", [v]) => {
                    let cmp = if method == "reduce_min" { "<" } else { ">" };
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(v: {ty}) -> {elem} {{
    let mut acc = v[0]
    for i in 1usize..{n}usize {{ if v[i] {cmp} acc {{ acc = v[i] }} }}
    acc
}}"
                        ),
                    );
                    Some(format!("{name}({})", self.render_expr(&v.2, Some(&ty))))
                }
                ("reduce_add", [v]) if elem.starts_with('f') => {
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(v:{ty}) -> {elem} {{
    let mut sum=0.0{elem}
    for i in 0usize..{n}usize {{ sum+=v[i] }}
    sum
}}"
                        ),
                    );
                    Some(format!("{name}({})", self.render_expr(&v.2, Some(&ty))))
                }
                ("fma", [a, b, c]) if elem.starts_with('f') => {
                    let operation = self.fused_function(elem);
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(a:{ty},b:{ty},c:{ty})->{ty} {{
    let mut out=a
    for i in 0usize..{n}usize {{ out[i]={operation}(a[i],b[i],c[i]) }}
    out
}}"
                        ),
                    );
                    Some(format!(
                        "{name}({}, {}, {})",
                        self.render_expr(&a.2, Some(&ty)),
                        self.render_expr(&b.2, Some(&ty)),
                        self.render_expr(&c.2, Some(&ty))
                    ))
                }
                ("reduce_add", [v]) => {
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(v: {ty}) -> {elem} {{
    let mut sum = 0{elem}
    for i in 0usize..{n}usize {{ sum = sum.wrapping_add(v[i]) }}
    sum
}}"
                        ),
                    );
                    Some(format!("{name}({})", self.render_expr(&v.2, None)))
                }
                ("to_ascii_lower", [v]) if elem == "u8" => {
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(v: {ty}) -> {ty} {{
    let mut out = v
    for i in 0usize..{n}usize {{
        if out[i] >= 65u8 && out[i] <= 90u8 {{ out[i] += 32u8 }}
    }}
    out
}}"
                        ),
                    );
                    Some(format!("{name}({})", self.render_expr(&v.2, Some(&ty))))
                }
                ("in_range", [v, lo, hi]) if elem == "u8" => {
                    let bits = if n == 64 { "u64" } else { "u32" };
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(v: {ty}, lo: u8, hi: u8) -> {bits} {{
    assert lo <= hi
    let mut mask = 0{bits}
    for i in 0usize..{n}usize {{
        if v[i] >= lo && v[i] <= hi {{ mask = mask | 1{bits}.wrapping_shl(i.to_u32()) }}
    }}
    mask
}}"
                        ),
                    );
                    Some(format!(
                        "{name}({}, {}, {})",
                        self.render_expr(&v.2, Some(&ty)),
                        self.render_expr(&lo.2, Some("u8")),
                        self.render_expr(&hi.2, Some("u8"))
                    ))
                }
                ("popcount", [v]) if elem == "u8" => {
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(v: {ty}) -> {ty} {{
    let mut out = [0u8; {n}]
    for i in 0usize..{n}usize {{ out[i] = v[i].to_u32().count_ones().to_u8() }}
    out
}}"
                        ),
                    );
                    Some(format!("{name}({})", self.render_expr(&v.2, None)))
                }
                ("alignr", [prev, curr, at]) if n == 16 && elem == "u8" => {
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(prev: {ty}, curr: {ty}, k: usize) -> {ty} {{
    assert k <= 16usize
    let mut out = [0u8; 16]
    for i in 0usize..16usize {{
        let j = i+k
        out[i] = if j < 16usize {{ prev[j] }} else {{ curr[j-16usize] }}
    }}
    out
}}"
                        ),
                    );
                    Some(format!(
                        "{name}({}, {}, {})",
                        self.render_expr(&prev.2, None),
                        self.render_expr(&curr.2, None),
                        self.render_as_usize(&at.2)
                    ))
                }
                ("udot" | "usdot", [acc, a, b]) if elem == "u8" => {
                    let signed = method == "usdot";
                    let wide = if signed { "i32" } else { "u32" };
                    let small = if signed { "i8" } else { "u8" };
                    let m = n / 4;
                    self.declare(&name,&format!("fn {name}(acc: [{wide}; {m}], a:{ty}, b:[{small}; {n}]) -> [{wide}; {m}] {{
    let mut sums = acc
    for i in 0usize..{n}usize {{
        let slot = i / 4usize
        let product = a[i].to_{wide}() * b[i].to_{wide}()
        sums[slot] = sums[slot].wrapping_add(product)
    }}
    sums
}}"));
                    Some(format!(
                        "{name}({}, {}, {})",
                        self.render_expr(&acc.2, None),
                        self.render_expr(&a.2, None),
                        self.render_expr(&b.2, None)
                    ))
                }
                ("load", [b, at]) if elem == "u16" => {
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(b: [u8], at: usize) -> {ty} {{
    let mut out = [0u16; {n}]
    for i in 0usize..{n}usize {{
        let pos = at + 2usize * i
        out[i] = b[pos].to_u16() | (b[pos+1usize].to_u16() << 8u32)
    }}
    out
}}"
                        ),
                    );
                    Some(format!(
                        "{name}({}, {})",
                        self.render_expr(&b.2, Some("[u8]")),
                        self.render_as_usize(&at.2)
                    ))
                }
                ("store", [v, b, at]) if elem == "u16" => {
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(v:{ty}, mut dst:[u8], at:usize) {{
    assert at <= dst.len() && dst.len()-at >= 32usize
    for i in 0usize..{n}usize {{
        let pos = at + 2usize * i
        dst[pos] = (v[i] & 255u16).to_u8()
        dst[pos+1usize] = (v[i] >> 8u32).to_u8()
    }}
}}"
                        ),
                    );
                    Some(format!(
                        "{name}({}, mut {}, {})",
                        self.render_expr(&v.2, None),
                        self.render_expr(&b.2, Some("[u8]")),
                        self.render_as_usize(&at.2)
                    ))
                }
                ("from_array" | "to_array", [v]) => {
                    Some(self.render_expr(&v.2, Some(&format!("[{elem}; {n}]"))))
                }
                ("lane", [v, at]) => Some(format!(
                    "{}[{}]",
                    self.render_expr(&v.2, None),
                    self.render_as_usize(&at.2)
                )),
                ("select", [mask, a, b]) => {
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(mask: u32, a: {ty}, b: {ty}) -> {ty} {{
    let mut result = b
    for i in 0usize..{n}usize {{
        if mask & 1u32.wrapping_shl(i.to_u32()) != 0u32 {{ result[i] = a[i] }}
    }}
    result
}}"
                        ),
                    );
                    Some(format!(
                        "{name}({}, {}, {})",
                        self.render_expr(&mask.2, None),
                        self.render_expr(&a.2, None),
                        self.render_expr(&b.2, None)
                    ))
                }
                ("max", [a, b]) => {
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(a: {ty}, b: {ty}) -> {ty} {{
    let mut result = b
    for i in 0usize..{n}usize {{ if a[i] > b[i] {{ result[i] = a[i] }} }}
    result
}}"
                        ),
                    );
                    Some(format!(
                        "{name}({}, {})",
                        self.render_expr(&a.2, None),
                        self.render_expr(&b.2, None)
                    ))
                }
                ("widen_u8", [v]) if elem == "i16" => {
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(bytes: [u8; {n}]) -> {ty} {{
    let mut result = [0i16; {n}]
    for i in 0usize..{n}usize {{ result[i] = bytes[i].to_i16() }}
    result
}}"
                        ),
                    );
                    Some(format!("{name}({})", self.render_expr(&v.2, None)))
                }
                ("splat", [v]) => Some(format!("[{}; {n}]", self.render_expr(&v.2, Some(elem)))),
                ("load" | "load_slice", [b, at]) => {
                    let zero = if elem.starts_with('f') { "0.0" } else { "0" };
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(b: {slice}, at: usize) -> {ty} {{
    let mut v = [{zero}{elem}; {n}]
    for i in 0usize..{n}usize {{ v[i] = b[at+i] }}
    v
}}"
                        ),
                    );
                    Some(format!(
                        "{name}({}, {})",
                        self.render_expr(&b.2, Some(&slice)),
                        self.render_as_usize(&at.2)
                    ))
                }
                ("swizzle", [v, indices]) => {
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(v: {ty}, indices: {ty}) -> {ty} {{
    let mut result = [0{elem}; {n}]
    for i in 0usize..{n}usize {{
        let index = indices[i].to_usize()
        if index < 16usize {{ result[i] = v[i / 16usize * 16usize + index] }}
    }}
    result
}}"
                        ),
                    );
                    Some(format!(
                        "{name}({}, {})",
                        self.render_expr(&v.2, None),
                        self.render_expr(&indices.2, None)
                    ))
                }
                ("store" | "store_slice", [v, b, at]) => {
                    self.declare(
                        &name,
                        &format!(
                            "fn {name}(v: {ty}, mut b: {slice}, at: usize) {{
    assert at <= b.len() && b.len()-at >= {n}usize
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
            ("std.bytes.Bytes", "from_vec", [v]) => return Some(self.render_expr(&v.2, None)),
            ("std.bytes.Bytes", "new", []) => return Some("Vec.<u8>.with_capacity(0usize)".into()),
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
            ("std.test", "assert_eq_str", [label, got, want]) => {
                self.declare(
                    "assert_eq_str",
                    "fn _blood_assert_eq_str(label: str, actual: str, expected: str) {
    assert actual == expected, label
}",
                );
                return Some(format!(
                    "_blood_assert_eq_str({}, {}, {})",
                    self.render_expr(&label.2, Some("str")),
                    self.render_expr(&got.2, Some("str")),
                    self.render_expr(&want.2, Some("str"))
                ));
            }
            ("std.test", "fail_msg", [msg]) => {
                return Some(format!(
                    "{{ assert false, {} }}",
                    self.render_expr(&msg.2, Some("str"))
                ));
            }
            ("std.test", "assert_msg", [cond, msg]) => {
                let value = self.render_expr(&cond.2, Some("bool"));
                let text = self.render_expr(&msg.2, Some("str"));
                return Some(format!("{{ assert {value}, {text} }}"));
            }
            ("std.num", "clamp", [value, lo, hi]) => {
                let ty = args.iter().find_map(|arg| self.infer_expr_type(&arg.2));
                return Some(format!(
                    "({}).max({}).min({})",
                    self.render_expr(&value.2, ty.as_deref()),
                    self.render_expr(&lo.2, ty.as_deref()),
                    self.render_expr(&hi.2, ty.as_deref())
                ));
            }
            ("std.bytes", "validate_utf8", [x]) => {
                self.declare_malformed_utf8();
                self.declare(
                    "checked_utf8",
                    "fn _blood_valid_utf8(bytes:[u8]) -> Result<(), Malformed> {
    if let Some(_) = str.view_utf8(bytes) { return Ok(()) }
    Err(_blood_malformed(bytes,0usize))
}",
                );
                return Some(format!(
                    "_blood_valid_utf8({})",
                    self.render_expr(&x.2, Some("[u8]"))
                ));
            }
            ("std.hash", "fnv1a_from", [seed, data]) => {
                self.declare(
                    method,
                    "fn _blood_fnv1a_from(seed:u64, bytes:[u8]) -> u64 {
    let mut h = seed
    for i in 0usize..bytes.len() { h=(h ^ bytes[i].to_u64()).wrapping_mul(1099511628211u64) }
    h
}",
                );
                return Some(format!(
                    "_blood_fnv1a_from({}, {})",
                    self.render_expr(&seed.2, Some("u64")),
                    self.render_expr(&data.2, Some("[u8]"))
                ));
            }
            ("std.bytes", "cmp", [a, b]) => {
                self.declare(
                    "ordering",
                    "@copy\npub enum Ordering { Less, Equal, Greater }",
                );
                self.declare(
                    "byte_cmp",
                    "fn _blood_bytes_cmp(a:[u8], b:[u8]) -> Ordering {
    let mut i=0usize
    while i < a.len() && i < b.len() {
        if a[i] < b[i] { return .Less }
        if a[i] > b[i] { return .Greater }
        i+=1usize
    }
    if a.len() < b.len() { .Less } else if a.len() > b.len() { .Greater } else { .Equal }
}",
                );
                return Some(format!(
                    "_blood_bytes_cmp({}, {})",
                    self.render_expr(&a.2, Some("[u8]")),
                    self.render_expr(&b.2, Some("[u8]"))
                ));
            }
            ("std.bytes", "common_prefix_len", [a, b]) => {
                self.declare(
                    method,
                    "fn _blood_common_prefix_len(a: [u8], b: [u8]) -> u64 {
    let n = a.len().min(b.len())
    for i in 0usize..n { if a[i] != b[i] { return i.to_u64() } }
    n.to_u64()
}",
                );
                return Some(format!(
                    "_blood_common_prefix_len({}, {})",
                    self.render_expr(&a.2, Some("[u8]")),
                    self.render_expr(&b.2, Some("[u8]"))
                ));
            }
            (
                "std.bytes",
                "store_u16_le_slice" | "store_u16_be_slice" | "store_u32_le_slice"
                | "store_u32_be_slice" | "store_u64_le_slice" | "store_u64_be_slice",
                [b, at, value],
            ) => {
                let ty = &method[6..9];
                let count = ty[1..].parse::<usize>().ok()? / 8;
                let slot = if method.contains("_be") {
                    format!("({count}usize - 1usize - i)")
                } else {
                    "i".to_string()
                };
                self.declare(
                    method,
                    &format!(
                        "fn _blood_{method}(at: usize, value: {ty}, mut data: [u8]) {{
    assert at <= data.len() && data.len() - at >= {count}usize
    for i in 0usize..{count}usize {{
        data[at+{slot}] = (value.wrapping_shr(i.to_u32() * 8u32) & 255{ty}).to_u8()
    }}
}}"
                    ),
                );
                return Some(format!(
                    "_blood_{method}({}, {}, mut {})",
                    self.render_as_usize(&at.2),
                    self.render_expr(&value.2, Some(ty)),
                    self.render_expr(&b.2, None)
                ));
            }
            ("std.bytes", "eq", [a, b]) => {
                self.declare_bytes_eq();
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
            (
                "std.bytes",
                "load_u16_le" | "load_u16_be" | "load_u32_le" | "load_u32_be" | "load_u64_le"
                | "load_u64_be" | "load_i16_le" | "load_i16_be" | "load_i32_le" | "load_i32_be"
                | "load_i64_le" | "load_i64_be",
                [b, at],
            ) => {
                let output = &method[5..8];
                let ty = output.replace('i', "u");
                let converted = if output == ty {
                    "value".to_owned()
                } else {
                    format!("{}(value)", self.cast_helper(&ty, output)?)
                };
                let count = ty[1..].parse::<usize>().ok()? / 8;
                let slot = if method.contains("_be") {
                    format!("({count}usize - 1usize - i)")
                } else {
                    "i".to_string()
                };
                self.declare(
                    method,
                    &format!(
                        "fn _blood_{method}(b: [u8], at: usize) -> {output} {{
    let mut value = 0{ty}
    for i in 0usize..{count}usize {{
        value = value | b[at+{slot}].to_{ty}().wrapping_shl(i.to_u32() * 8u32)
    }}
    {converted}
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
            ("std.tape", "fresh" | "fresh_biased", [seed]) => {
                self.declare_type("_BloodTape");
                return Some(format!(
                    "_blood_fresh({}, false, {})",
                    self.render_expr(&seed.2, Some("u64")),
                    method == "fresh_biased"
                ));
            }
            ("std.Gen", name, args) => return self.render_draw(name, args),
            ("std.rand", "stream_bytes", [seed, count]) => {
                self.declare_type("_BloodRng");
                self.declare("next", NEXT);
                self.declare("stream", STREAM);
                return Some(format!(
                    "_blood_stream({}, {})",
                    self.render_expr(&seed.2, Some("u64")),
                    self.render_expr(&count.2, Some("u64"))
                ));
            }
            ("std.rand", "seeded", [seed]) => {
                self.declare_type("_BloodRng");
                return Some(format!(
                    "_BloodRng {{ state: {} }}",
                    self.render_expr(&seed.2, Some("u64"))
                ));
            }
            ("std.text", "from_hex", [text]) => {
                self.standard_error("std.Malformed");
                self.declare("push_hex_decoded", include_str!("hex.slime"));
                self.declare(
                    method,
                    "fn _blood_from_hex(text:str) -> Result<Vec<u8>,Malformed> {
    let mut out:Vec<u8> = Vec.with_capacity(text.as_bytes().len()/2usize)
    _blood_push_hex(mut out,text)?
    Ok(take out)
}",
                );
                return Some(format!(
                    "_blood_from_hex({})",
                    self.render_expr(&text.2, Some("str"))
                ));
            }
            ("std.bytes", "utf8_safe_prefix_len", [input, limit]) => {
                self.declare(method, include_str!("safe_prefix.slime"));
                return Some(format!(
                    "_blood_utf8_prefix({}, {})",
                    self.render_expr(&input.2, Some("[u8]")),
                    self.render_expr(&limit.2, Some("u64"))
                ));
            }
            ("std.bytes", "trim_ascii", [input]) => {
                self.declare(
                    "bytes_trim_ascii",
                    "fn _blood_bytes_trim_ascii(bytes: [u8]) -> [u8] from bytes {
    let mut lo = 0usize
    let mut hi = bytes.len()
    while lo < hi && (bytes[lo] == 32u8 || bytes[lo] == 9u8 || bytes[lo] == 10u8 || bytes[lo] == 11u8 || bytes[lo] == 12u8 || bytes[lo] == 13u8) { lo += 1usize }
    while hi > lo && (bytes[hi - 1usize] == 32u8 || bytes[hi - 1usize] == 9u8 || bytes[hi - 1usize] == 10u8 || bytes[hi - 1usize] == 11u8 || bytes[hi - 1usize] == 12u8 || bytes[hi - 1usize] == 13u8) { hi -= 1usize }
    bytes[lo..hi]
}",
                );
                return Some(format!(
                    "_blood_bytes_trim_ascii({})",
                    self.render_expr(&input.2, Some("[u8]"))
                ));
            }
            ("std.text", "scalar_len", [byte]) => {
                self.declare(
                    "text_scalar_len",
                    "fn _blood_scalar_len(b: u8) -> u64 {
    if b < 0x80u8 { 1u64 }
    else if (b & 0xE0u8) == 0xC0u8 { 2u64 }
    else if (b & 0xF0u8) == 0xE0u8 { 3u64 }
    else if (b & 0xF8u8) == 0xF0u8 { 4u64 }
    else { 1u64 }
}",
                );
                return Some(format!(
                    "_blood_scalar_len({})",
                    self.render_expr(&byte.2, Some("u8"))
                ));
            }
            ("color", "parse_hex", [bytes]) => {
                self.required
                    .insert("std.io.parse_ieee_f64_slice".into(), "_blood_parse_f64_tok".into());
                self.declare("color_parser", include_str!("color.slime"));
                return Some(format!(
                    "_blood_color_parse_hex({})",
                    self.render_expr(&bytes.2, Some("[u8]"))
                ));
            }
            ("color", "parse_rgb", [bytes]) => {
                self.required
                    .insert("std.io.parse_ieee_f64_slice".into(), "_blood_parse_f64_tok".into());
                self.declare("color_parser", include_str!("color.slime"));
                return Some(format!(
                    "_blood_color_parse_rgb({})",
                    self.render_expr(&bytes.2, Some("[u8]"))
                ));
            }
            ("color", "lookup_named", [bytes]) => {
                self.required
                    .insert("std.io.parse_ieee_f64_slice".into(), "_blood_parse_f64_tok".into());
                self.declare("color_parser", include_str!("color.slime"));
                return Some(format!(
                    "_blood_color_lookup_named({})",
                    self.render_expr(&bytes.2, Some("[u8]"))
                ));
            }
            ("std.text", "from_utf8_lossy", [bytes]) => {
                self.declare(method, LOSSY);
                let value = format!(
                    "_blood_utf8_lossy({})",
                    self.render_expr(&bytes.2, Some("[u8]"))
                );
                return Some(if self.compact_text {
                    format!("_BloodText.from_str({value}.as_str())")
                } else {
                    value
                });
            }
            _ => {}
        }
        let ty = self.infer_expr_type(owner)?;
        if args.is_empty() {
            if let Some(dst) = method.strip_prefix("to_") {
                if let Some(call) = self.wrapping_cast(owner, &ty, dst) {
                    return Some(call);
                }
            }
        }
        if lanes(&ty).is_some()
            && matches!(
                method,
                "to_array" | "reduce_add" | "fma" | "max" | "lane" | "store_slice"
            )
        {
            let unit = Expr::Field(
                Box::new(Expr::Ident(
                    format!("std.simd.{}", ty.strip_prefix("_Blood_")?),
                    0,
                )),
                method.to_owned(),
                0,
            );
            let mut inputs = vec![(false, false, owner.as_ref().clone())];
            inputs.extend_from_slice(args);
            return self.render_builtin(&unit, &inputs);
        }
        match (ty.as_str(), method, args) {
            ("u64" | "u32" | "u16", "to_u32" | "to_u16" | "to_u8", []) => {
                // Blood unsigned narrowing retains the low bits. Slime's
                // checked cast needs an explicit mask before conversion.
                let bits = method.strip_prefix("to_u")?.parse::<u32>().ok()?;
                let source = ty.strip_prefix('u')?.parse::<u32>().ok()?;
                if bits >= source {
                    return None;
                }
                let mask = (1u64 << bits) - 1;
                Some(format!(
                    "(({}) & {mask}{ty}).{method}()",
                    self.render_expr(owner, None)
                ))
            }
            (ty, "try_pop", []) if ty.starts_with("Vec<") => {
                Some(format!("{}.pop()", self.render_expr(owner, None)))
            }
            (ty, "view", []) if ty.starts_with("Box<") => {
                Some(format!("{}.get()", self.render_expr(owner, None)))
            }
            ("f32" | "f64", "is_nan", []) => {
                let (mask, inf) = if ty == "f64" {
                    ("0x7fff_ffff_ffff_ffffu64", "0x7ff0_0000_0000_0000u64")
                } else {
                    ("0x7fff_ffffu32", "0x7f80_0000u32")
                };
                Some(format!(
                    "(({}.to_bits() & {mask}) > {inf})",
                    self.render_expr(owner, None)
                ))
            }
            ("u64", "trailing_zeros" | "leading_zeros" | "count_ones", []) => Some(format!(
                "{}.{method}().to_u64()",
                self.render_expr(owner, None)
            )),
            (ty @ ("u8" | "u16" | "u32" | "u64"), "popcount", []) => Some(format!(
                "{}.count_ones().to_{ty}()",
                self.render_expr(owner, None)
            )),
            (mask, "any", []) if mask.starts_with("_Blood_boolx") => {
                let width = if mask == "_Blood_boolx64" {
                    "u64"
                } else {
                    "u32"
                };
                Some(format!("({} != 0{width})", self.render_expr(owner, None)))
            }
            ("u64", "clear_lowest", []) => {
                self.declare(
                    "clear_lowest",
                    "fn _blood_clear_lowest(x:u64) -> u64 { x & x.wrapping_sub(1u64) }",
                );
                Some(format!(
                    "_blood_clear_lowest({})",
                    self.render_expr(owner, None)
                ))
            }
            (
                "_Blood_boolx2" | "_Blood_boolx4" | "_Blood_boolx8" | "_Blood_boolx16"
                | "_Blood_boolx32" | "_Blood_boolx64",
                "bitmask",
                [],
            ) => Some(self.render_expr(owner, None)),
            ("_BloodTape", "show", [label, value]) => {
                let ty = self.infer_expr_type(&value.2)?;
                let cast = match ty.as_str() {
                    "bool" => "bool",
                    "u64" => "u64",
                    _ => return None,
                };
                self.declare_proof();
                Some(format!(
                    "_blood_note_{cast}(mut {}, {}, {})",
                    self.render_expr(owner, None),
                    self.render_expr(&label.2, Some("str")),
                    self.render_expr(&value.2, Some(&ty))
                ))
            }
            ("_BloodTape", "pick" | "uint_span" | "bool", _) => {
                let name = self.render_expr(owner, None);
                self.draw_from(&name, method, args)
            }
            ("_BloodRng", "unit" | "unit_f32", []) => {
                self.declare("next", NEXT);
                let (shift, ty, scale) = if method == "unit" {
                    (11, "f64", "0.00000000000000011102230246251565")
                } else {
                    (40, "f32", "0.000000059604644775390625")
                };
                Some(format!(
                    "((_blood_next(mut {}) >> {shift}u32).to_{ty}() * {scale}{ty})",
                    self.render_expr(owner, None)
                ))
            }
            ("_BloodRng", "range_i64", [lo, hi]) => {
                self.declare("next", NEXT);
                self.declare("below", BELOW);
                let bits = self.cast_helper("i64", "u64")?;
                let signed = self.cast_helper("u64", "i64")?;
                self.declare(
                    method,
                    &format!(
                        "fn _blood_range_i64(mut r: _BloodRng, lo:i64, hi:i64) -> i64 {{
    if lo >= hi {{ return lo }}
    let start = {bits}(lo)
    let span = {bits}(hi).wrapping_sub(start)
    {signed}(start.wrapping_add(_blood_below(mut r,span)))
}}"
                    ),
                );
                Some(format!(
                    "_blood_range_i64(mut {}, {}, {})",
                    self.render_expr(owner, None),
                    self.render_expr(&lo.2, Some("i64")),
                    self.render_expr(&hi.2, Some("i64"))
                ))
            }
            (ty, "set", [at, v]) if ty.starts_with("Vec<") => {
                let elem = ty.strip_prefix("Vec<")?.strip_suffix('>')?;
                Some(format!(
                    "{}[{}] = {}",
                    self.render_expr(owner, None),
                    self.render_as_usize(&at.2),
                    self.render_expr(&v.2, Some(elem))
                ))
            }
            ("_BloodRng", "range_u64", [lo, hi]) => {
                self.declare("next", NEXT);
                self.declare("below", BELOW);
                self.declare(
                    method,
                    "fn _blood_range_u64(mut r: _BloodRng, lo:u64, hi:u64) -> u64 {
    if lo >= hi { return lo }
    lo + _blood_below(mut r, hi - lo)
}",
                );
                Some(format!(
                    "_blood_range_u64(mut {}, {}, {})",
                    self.render_expr(owner, None),
                    self.render_expr(&lo.2, Some("u64")),
                    self.render_expr(&hi.2, Some("u64"))
                ))
            }
            ("_BloodRng", "shuffle", [xs]) => {
                self.declare("next", NEXT);
                self.declare("below", BELOW);
                self.declare(
                    method,
                    "fn _blood_shuffle<T: Copy>(mut r: _BloodRng, mut xs: [T]) {
    let mut i = xs.len()
    while i > 1usize {
        let j = _blood_below(mut r, i.to_u64()).to_usize()
        i -= 1usize
        if j != i { xs.swap(i, j) }
    }
}",
                );
                if let Some((setup, super::View::Range(prefix), _)) =
                    self.mutable_range("shuffle", &xs.2)
                {
                    return Some(format!("{{ {setup}\n_blood_shuffle(mut {},mut {prefix}[{prefix}_lo..{prefix}_hi]) }}",self.render_expr(owner,None)));
                }
                Some(format!(
                    "_blood_shuffle(mut {}, mut {})",
                    self.render_expr(owner, None),
                    self.render_expr(&xs.2, None)
                ))
            }
            (ty, "to_vec", []) if ty.starts_with("[u8") => {
                self.declare_bytes_to_vec();
                Some(format!(
                    "_blood_bytes_to_vec({})",
                    self.render_expr(owner, None)
                ))
            }
            ("_BloodRng", "below", [limit]) => {
                self.declare("next", NEXT);
                self.declare("below", BELOW);
                Some(format!(
                    "_blood_below(mut {}, {})",
                    self.render_expr(owner, None),
                    self.render_expr(&limit.2, Some("u64"))
                ))
            }
            ("_BloodRng", "next", []) => {
                self.declare("next", NEXT);
                Some(format!(
                    "_blood_next(mut {})",
                    self.render_expr(owner, None)
                ))
            }
            (container, "view_of" | "view_of_mut", []) if container.starts_with("Vec<") => {
                let method = if method == "view_of" {
                    "as_slice"
                } else {
                    "as_mut_slice"
                };
                Some(format!("{}.{method}()", self.render_expr(owner, None)))
            }
            (ty, "copy_within", _) if ty.starts_with("Vec<") => {
                self.bytes_method(owner, method, args)
            }
            (ty, "append_move", [other]) if ty.starts_with("Vec<") => {
                let elem = ty.strip_prefix("Vec<")?.strip_suffix('>')?;
                let helper = format!("_blood_append_move_{}", super::safe_ident(elem));
                self.declare(
                    &helper,
                    &format!(
                        "fn {helper}(mut dst: Vec<{elem}>, take src: Vec<{elem}>) {{
    let mut rev = src
    let n = rev.len()
    dst.reserve(n)
    rev.reverse()
    for _ in 0usize..n {{ dst.push(rev.pop().unwrap()) }}
}}"
                    ),
                );
                Some(format!(
                    "{helper}(mut {}, take {})",
                    self.render_expr(owner, None),
                    self.render_expr(&other.2, Some(ty))
                ))
            }
            ("[u8]", "eq", [other]) => {
                self.declare_bytes_eq();
                Some(format!(
                    "_blood_bytes_eq({}, {})",
                    self.render_expr(owner, Some("[u8]")),
                    self.render_expr(&other.2, Some("[u8]"))
                ))
            }
            (ty, "find_byte_opt", [needle]) if ty == "[u8]" || ty == "Vec<u8>" => {
                self.declare(
                    "find_byte_opt",
                    "fn _blood_find_byte_opt(bytes: [u8], needle: u8) -> Option<u64> {
    for i in 0usize..bytes.len() {
        if bytes[i] == needle { return Some(i.to_u64()) }
    }
    None
}",
                );
                let recv = self.render_expr(owner, Some("[u8]"));
                Some(format!(
                    "_blood_find_byte_opt({recv}, {})",
                    self.render_expr(&needle.2, Some("u8"))
                ))
            }
            ("Option<str>", "cloned", []) => {
                let s = self.render_expr(owner, None);
                if self.compact_text {
                    Some(format!("(match {s} {{ Some(_s) => Some(_BloodText.from_str(_s)), None => None }})"))
                } else {
                    Some(s)
                }
            }
            ("Vec<u8>", "into_str_lossy", []) => {
                self.declare("from_utf8_lossy", LOSSY);
                if self.compact_text {
                    self.declare(
                        "bytes_text",
                        "fn _blood_bytes_text(take bytes: Vec<u8>) -> _BloodText {
    let n = bytes.len()
    if str.view_utf8(bytes.as_slice()).is_none() {
        return _BloodText.from_str(_blood_utf8_lossy(bytes.as_slice()).as_str())
    }
    if n > 23usize { return _BloodText { short: [0u8; 23], count: n, spill: bytes, static_id: 0u32 } }
    _BloodText.from_str(str.view_utf8(bytes.as_slice()).unwrap())
}",
                    );
                    Some(format!(
                        "_blood_bytes_text({})",
                        self.render_expr(owner, None)
                    ))
                } else {
                    Some(format!(
                        "_blood_utf8_lossy({}.as_slice())",
                        self.render_expr(owner, None)
                    ))
                }
            }
            ("Vec<u8>", "push_u64" | "push_i64", [value]) => {
                let ty = method.strip_prefix("push_")?;
                self.required
                    .insert(format!("std.io.fmt_{ty}"), format!("_blood_fmt_{ty}"));
                self.declare(
                    method,
                    &format!(
                        "fn _blood_{method}(mut dst: Vec<u8>, value: {ty}) {{
    let mut buf = [0u8; 20]
    let length = _blood_fmt_{ty}(value, mut buf, 0usize).unwrap()
    for i in 0usize..length {{ dst.push(buf[i]) }}
}}"
                    ),
                );
                Some(format!(
                    "_blood_{method}(mut {}, {})",
                    self.render_expr(owner, None),
                    self.render_expr(&value.2, Some(ty))
                ))
            }
            ("Vec<u8>", _, _) => {
                let operation = match method {
                    "resize_u8" => "resize",
                    "reserve_u8" => "reserve",
                    "push_str" => "push_bytes",
                    other => other,
                };
                self.bytes_method(owner, operation, args)
            }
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
            "push_byte"
                | "copy_within"
                | "copy_from_slice"
                | "push_bytes"
                | "set"
                | "reserve"
                | "resize"
                | "push_u16_le"
                | "push_u32_le"
                | "put_u16_le"
                | "put_u32_le"
                | "put_u64_le"
                | "push_u64_le"
                | "put_u16_be"
                | "put_u32_be"
                | "put_u64_be"
                | "push_u16_be"
                | "push_u24_be"
                | "push_u32_be"
                | "push_u64_be"
                | "push_hex"
                | "append_move"
                | "push_hex_decoded"
                | "consume"
                | "into_str"
                | "into_vec"
        ) {
            return None;
        }
        let recv = self.render_expr(owner, None);
        match (method, args) {
            ("copy_from_slice", [dst, src, start, n]) => {
                self.declare(method,"fn _blood_copy_from_slice(mut out: Vec<u8>, dst: usize, src: [u8], start: usize, n: usize) {
    assert dst <= out.len() && n <= out.len() - dst
    assert start <= src.len() && n <= src.len() - start
    for i in 0usize..n { out[dst+i] = src[start+i] }
}");
                Some(format!(
                    "_blood_copy_from_slice(mut {recv}, {}, {}, {}, {})",
                    self.render_as_usize(&dst.2),
                    self.render_expr(&src.2, Some("[u8]")),
                    self.render_as_usize(&start.2),
                    self.render_as_usize(&n.2)
                ))
            }
            ("put_u16_be", [idx, value]) => {
                self.declare(
                    method,
                    "fn _blood_put_u16_be(mut out: Vec<u8>, start: usize, value: u16) {
    assert start <= out.len() && 2usize <= out.len() - start
    out[start] = ((value >> 8u16) & 255u16).to_u8()
    out[start + 1usize] = (value & 255u16).to_u8()
}",
                );
                Some(format!(
                    "_blood_put_u16_be(mut {recv}, {}, {})",
                    self.render_as_usize(&idx.2),
                    self.render_expr(&value.2, Some("u16"))
                ))
            }
            ("put_u32_be", [idx, value]) => {
                self.declare(
                    method,
                    "fn _blood_put_u32_be(mut out: Vec<u8>, start: usize, value: u32) {
    assert start <= out.len() && 4usize <= out.len() - start
    out[start] = ((value >> 24u32) & 255u32).to_u8()
    out[start + 1usize] = ((value >> 16u32) & 255u32).to_u8()
    out[start + 2usize] = ((value >> 8u32) & 255u32).to_u8()
    out[start + 3usize] = (value & 255u32).to_u8()
}",
                );
                Some(format!(
                    "_blood_put_u32_be(mut {recv}, {}, {})",
                    self.render_as_usize(&idx.2),
                    self.render_expr(&value.2, Some("u32"))
                ))
            }
            ("put_u64_be", [idx, value]) => {
                self.declare(
                    method,
                    "fn _blood_put_u64_be(mut out: Vec<u8>, start: usize, value: u64) {
    assert start <= out.len() && 8usize <= out.len() - start
    for i in 0usize..8usize { out[start + i] = ((value >> ((7usize - i).to_u32() * 8u32)) & 255u64).to_u8() }
}",
                );
                Some(format!(
                    "_blood_put_u64_be(mut {recv}, {}, {})",
                    self.render_as_usize(&idx.2),
                    self.render_expr(&value.2, Some("u64"))
                ))
            }
            ("put_u16_le", [idx, value]) => {
                self.declare(
                    method,
                    "fn _blood_put_u16_le(mut out: Vec<u8>, start: usize, value: u16) {
    assert start <= out.len() && 2usize <= out.len() - start
    out[start] = (value & 255u16).to_u8()
    out[start + 1usize] = ((value >> 8u16) & 255u16).to_u8()
}",
                );
                Some(format!(
                    "_blood_put_u16_le(mut {recv}, {}, {})",
                    self.render_as_usize(&idx.2),
                    self.render_expr(&value.2, Some("u16"))
                ))
            }
            ("put_u32_le", [idx, value]) => {
                self.declare(
                    method,
                    "fn _blood_put_u32_le(mut out: Vec<u8>, start: usize, value: u32) {
    assert start <= out.len() && 4usize <= out.len() - start
    out[start] = (value & 255u32).to_u8()
    out[start + 1usize] = ((value >> 8u32) & 255u32).to_u8()
    out[start + 2usize] = ((value >> 16u32) & 255u32).to_u8()
    out[start + 3usize] = ((value >> 24u32) & 255u32).to_u8()
}",
                );
                Some(format!(
                    "_blood_put_u32_le(mut {recv}, {}, {})",
                    self.render_as_usize(&idx.2),
                    self.render_expr(&value.2, Some("u32"))
                ))
            }
            ("put_u64_le", [idx, value]) => {
                self.declare(
                    method,
                    "fn _blood_put_u64_le(mut out: Vec<u8>, start: usize, value: u64) {
    assert start <= out.len() && 8usize <= out.len() - start
    for i in 0usize..8usize { out[start+i] = ((value >> (i.to_u32() * 8u32)) & 255u64).to_u8() }
}",
                );
                Some(format!(
                    "_blood_put_u64_le(mut {recv}, {}, {})",
                    self.render_as_usize(&idx.2),
                    self.render_expr(&value.2, Some("u64"))
                ))
            }
            ("copy_within", [dst, src, n]) => {
                self.declare(
                    method,
                    "fn _blood_copy_within<T: Copy>(mut out: Vec<T>, dst: usize, src: usize, n: usize) {
    assert dst <= out.len() && n <= out.len() - dst
    assert src <= out.len() && n <= out.len() - src
    if dst > src {
        let mut i = n
        while i > 0usize { i -= 1usize; out[dst+i] = out[src+i] }
    } else {
        for i in 0usize..n { out[dst+i] = out[src+i] }
    }
}",
                );
                Some(format!(
                    "_blood_copy_within(mut {recv}, {}, {}, {})",
                    self.render_as_usize(&dst.2),
                    self.render_as_usize(&src.2),
                    self.render_as_usize(&n.2)
                ))
            }
            ("push_byte", [v]) => Some(format!(
                "{recv}.push({})",
                self.render_expr(&v.2, Some("u8"))
            )),
            ("set", [at, v]) => Some(format!(
                "{recv}[{}] = {}",
                self.render_as_usize(&at.2),
                self.render_expr(&v.2, Some("u8"))
            )),
            ("reserve", [n]) => Some(self.buffer_size_call(owner, method, &n.2)),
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
                    "fn _blood_resize(n: usize, v: u8, mut out: Vec<u8>) {
    if n < out.len() { out.truncate(n) }
    while out.len() < n { out.push(v) }
}",
                );
                Some(format!(
                    "_blood_resize({}, {}, mut {recv})",
                    self.render_as_usize(&n.2),
                    self.render_expr(&v.2, Some("u8"))
                ))
            }
            ("into_vec", []) => Some(recv),
            ("into_str", []) => {
                self.declare_utf8_decode();
                if self.compact_text {
                    self.declare(
                        "bytes_into_text",
                        "fn _blood_bytes_into_text(take bytes: Vec<u8>) -> Result<_BloodText, Malformed> {
    if str.view_utf8(bytes.as_slice()).is_none() {
        return Err(_blood_malformed(bytes.as_slice(), 0usize))
    }
    let n = bytes.len()
    if n > 23usize { return Ok(_BloodText { short: [0u8; 23], count: n, spill: bytes, static_id: 0u32 }) }
    Ok(_BloodText.from_str(str.view_utf8(bytes.as_slice()).unwrap()))
}",
                    );
                    Some(format!("_blood_bytes_into_text({recv})"))
                } else {
                    Some(format!("_blood_decode({recv}.as_slice())"))
                }
            }
            ("consume", [v]) => {
                self.declare(
                    method,
                    "fn _blood_consume(mut out: Vec<u8>, n: usize) {
    assert n <= out.len()
    let rem = out.len()-n
    for i in 0usize..rem { out[i] = out[n+i] }
    out.truncate(rem)
}",
                );
                Some(format!(
                    "_blood_consume(mut {recv}, {})",
                    self.render_as_usize(&v.2)
                ))
            }
            ("push_hex_decoded", [v]) => {
                self.standard_error("std.Malformed");
                self.declare(method, include_str!("hex.slime"));
                Some(format!(
                    "_blood_push_hex(mut {recv}, {})",
                    self.render_expr(&v.2, Some("str"))
                ))
            }
            ("push_hex", [val, width, case]) => {
                self.declare_log_support();
                Some(format!(
                    "_blood_push_hex_u64(mut {recv}, {}, {}, {})",
                    self.render_expr(&val.2, Some("u64")),
                    self.render_expr(&width.2, Some("u64")),
                    self.render_expr(&case.2, Some("_BloodCase"))
                ))
            }
            (
                "push_u16_le" | "push_u32_le" | "push_u64_le" | "push_u16_be" | "push_u24_be"
                | "push_u32_be" | "push_u64_be",
                [v],
            ) => {
                let t = &method[5..8];
                let count = t[1..].parse::<usize>().ok()? / 8;
                let t = if t == "u24" { "u32" } else { t };
                let pushes = (0..count)
                    .map(|i| {
                        if method.ends_with("_be") {
                            count - 1 - i
                        } else {
                            i
                        }
                    })
                    .map(|i| format!("    out.push(((value >> {}u32) & 255{t}).to_u8())", i * 8))
                    .collect::<Vec<_>>()
                    .join("\n");
                self.declare(
                    method,
                    &format!("fn _blood_{method}(mut out: Vec<u8>, value: {t}) {{\n{pushes}\n}}"),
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

const BELOW: &str = "fn _blood_below(mut rng: _BloodRng, n: u64) -> u64 {
    assert n > 0u64
    let skipped = 0u64.wrapping_sub(n) % n
    let mut word = _blood_next(mut rng)
    while word < skipped { word = _blood_next(mut rng) }
    word % n
}";

const STREAM: &str = "fn _blood_stream(seed: u64, length: u64) -> Vec<u8> {
    let mut rng = _BloodRng { state: seed }
    let mut bytes: Vec<u8> = Vec.with_capacity(length.to_usize())
    let mut remain = length
    while remain != 0u64 {
        let word = _blood_next(mut rng)
        let take = remain.min(8u64)
        for i in 0u32..take.to_u32() {
            bytes.push(((word >> (56u32 - 8u32 * i)) & 255u64).to_u8())
        }
        remain -= take
    }
    bytes
}";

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

impl BloodCtx<'_> {
    // Typed helper signatures preserve Blood's choice of precision for
    // unsuffixed literals and evaluate each argument exactly once.
    fn fused_function(&mut self, elem: &str) -> String {
        let id = format!("_blood_fused_mul_add_{elem}");
        if elem == "f64" {
            self.required
                .insert("std.math.fused_mul_add_f64".to_owned(), id.clone());
        } else {
            self.declare(&id, include_str!("fused.slime"));
        }
        id
    }

    fn float_call(
        &mut self,
        ty: &str,
        method: &str,
        args: &[(bool, bool, Expr)],
    ) -> Option<String> {
        let (bits, sign, exponent) = if ty == "f32" {
            ("u32", "0x80000000u32", "0x7f800000u32")
        } else {
            ("u64", "0x8000000000000000u64", "0x7ff0000000000000u64")
        };
        let mut ret = ty.to_owned();
        let body = match (method, args.len()) {
            ("is_nan", 1) => {
                ret = "bool".into();
                "x!=x".into()
            }
            ("fma", 3) if ty == "f32" => {
                let name = self.fused_function(ty);
                let inputs = args
                    .iter()
                    .map(|(_, _, a)| self.render_expr(a, Some(ty)))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Some(format!("{name}({inputs})"));
            }
            ("fma", 3) | ("cbrt", 1) if ty == "f64" => {
                let name = if method == "fma" {
                    "fused_mul_add_f64"
                } else {
                    "cbrt_f64"
                };
                let id = format!("_blood_{name}");
                self.required.insert(format!("std.math.{name}"), id.clone());
                let args = args
                    .iter()
                    .map(|(_, _, expr)| self.render_expr(expr, Some(ty)))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Some(format!("{id}({args})"));
            }
            ("from_bits", 1) => {
                let raw = self.render_expr(&args[0].2, Some(bits));
                return Some(format!("{ty}.from_bits({raw})"));
            }
            ("is_finite", 1) => {
                ret = "bool".into();
                format!("(x.to_bits() & {exponent}) != {exponent}")
            }
            ("copysign", 2) => {
                format!("{ty}.from_bits((x.to_bits() & ~{sign}) | (y.to_bits() & {sign}))")
            }
            ("sin_cos", 1) => {
                ret = format!("({ty}, {ty})");
                "(x.sin(), x.cos())".into()
            }
            ("rem_euclid", 2) => "let r = x % y\n    if r < 0.0 { r + y.abs() } else { r }".into(),
            ("ln", 1) => "x.log()".into(),
            ("exp2", 1) => "exp2(x)".into(),
            ("exp" | "log2" | "sin" | "cos" | "abs" | "round" | "sqrt" | "ceil" | "floor", 1) => {
                format!("x.{method}()")
            }
            ("fract", 1) => format!("if x >= 0.0{ty} {{ x - x.floor() }} else {{ x - x.ceil() }}"),
            ("black_box", 1) => "x".into(),
            ("acos", 1) => "acos(x)".into(),
            ("atan2", 2) => "atan2(x, y)".into(),
            ("hypot", 2) => format!(
                "let ax = x.abs()\n    let ay = y.abs()\n    let inf = {ty}.from_bits({exponent})\n    if ax == inf || ay == inf {{ return inf }}\n    if ax != ax || ay != ay {{ return ax + ay }}\n    let m = ax.max(ay)\n    if m == 0.0{ty} {{ 0.0{ty} }} else {{ let sx = ax / m\n        let sy = ay / m\n        m * (sx * sx + sy * sy).sqrt() }}"
            ),
            ("lerp", 3) => format!(
                "if x != x || y != y || z != z {{ return x + y + z }}\n    if (x <= 0.0{ty} && y >= 0.0{ty}) || (x >= 0.0{ty} && y <= 0.0{ty}) {{ return z * y + (1.0{ty} - z) * x }}\n    if z == 1.0{ty} {{ return y }}\n    let r = x + z * (y - x)\n    if r != r {{ return r }}\n    if (z > 1.0{ty}) == (y > x) {{ r.max(y) }} else {{ r.min(y) }}"
            ),
            ("pow" | "min" | "max", 2) => format!("x.{method}(y)"),
            ("clamp", 3) => "x.clamp(y, z)".into(),
            _ => return None,
        };
        let id = format!("_blood_{ty}_{method}");
        let params = ["x", "y", "z"][..args.len()]
            .iter()
            .map(|arg| format!("{arg}: {ty}"))
            .collect::<Vec<_>>()
            .join(", ");
        self.declare(
            &id,
            &format!("fn {id}({params}) -> {ret} {{\n    {body}\n}}"),
        );
        let values = args
            .iter()
            .map(|(_, _, arg)| self.render_expr(arg, Some(ty)))
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!("{id}({values})"))
    }
}

impl BloodCtx<'_> {
    fn numeric_call(&mut self, method: &str, args: &[(bool, bool, Expr)]) -> Option<String> {
        if let ("min" | "max", [lhs, rhs]) = (method, args) {
            return Some(format!(
                "({}).{method}({})",
                self.render_expr(&lhs.2, None),
                self.render_expr(&rhs.2, None)
            ));
        }
        let [arg] = args else { return None };
        let (input, ret, parser) = match method {
            "parse_u64" => ("str", "u64", "parse_u64_slice"),
            "parse_f32" => ("str", "f32", "parse_ieee_f32_slice"),
            "parse_f32_bytes" => ("[u8]", "f32", "parse_ieee_f32_slice"),
            "parse_f64" => ("str", "f64", "parse_ieee_f64_slice"),
            "parse_f64_bytes" => ("[u8]", "f64", "parse_ieee_f64_slice"),
            _ => return None,
        };
        let name = format!("_blood_{method}");
        let bytes = if input == "str" {
            "text.as_bytes()"
        } else {
            "text"
        };
        self.required
            .insert("std.io.NumParseError".into(), "_BloodNumError".into());
        self.required
            .insert(format!("std.io.{parser}"), format!("_blood_{parser}"));
        self.declare(
            &name,
            &format!(
                "fn {name}(text: {input}) -> Result<{ret}, _BloodNumError> {{
    _blood_{parser}({bytes}, 0usize, text.len())
}}"
            ),
        );
        Some(format!("{name}({})", self.render_expr(&arg.2, Some(input))))
    }
}
