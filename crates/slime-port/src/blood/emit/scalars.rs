//! Checked scalar conversions and byte scans over immutable UTF-8 or raw data.
use super::{BloodCtx, Expr};

impl BloodCtx<'_> {
    pub(super) fn scalar_call(
        &mut self,
        owner: &Expr,
        class: &str,
        op: &str,
        args: &[(bool, bool, Expr)],
    ) -> Option<String> {
        let (function, types): (&str, &[&str]) = match (class, op) {
            ("std.bytes", "is_ascii") => ("is_ascii", &["[u8]"]),
            ("std.bytes", "find_non_ascii") => ("find_non_ascii", &["[u8]", "u64", "u64"]),
            ("std.bytes", "mask64") => ("mask64", &["[u8]", "u64", "u8"]),
            ("std.bytes", "find") => ("find_bytes", &["[u8]", "u64", "u64", "[u8]"]),
            ("std.bytes", "decode_utf8_at") => ("decode_at", &["[u8]", "u64"]),
            ("std.bytes", "is_valid_utf8") => {
                return Some(format!(
                    "str.view_utf8({}).is_some()",
                    self.render_expr(&args.first()?.2, Some("[u8]"))
                ))
            }
            ("std.bytes", "to_str") => {
                self.declare_utf8_decode();
                return Some(format!(
                    "_blood_decode({})",
                    self.render_expr(&args.first()?.2, Some("[u8]"))
                ));
            }
            ("std.bytes", "is_space") => {
                self.declare(
                    "is_space",
                    "fn _blood_is_space(c: u8) -> bool { c == 32u8 || (c >= 9u8 && c <= 13u8) }",
                );
                return Some(format!(
                    "_blood_is_space({})",
                    self.render_expr(&args.first()?.2, Some("u8"))
                ));
            }
            ("std.text", "Char") => {
                return Some(format!(
                    "_blood_scalar_check({}).unwrap()",
                    self.scalar_arg(&args.first()?.2)
                ))
            }
            ("std.text.Char", "check") => ("scalar_check", &["u32"]),
            ("std.text", "is_whitespace") => ("whitespace", &["u32"]),
            ("std.text", "from_scalar") => ("from_scalar", &["u32"]),
            ("std.text", "is_char_boundary") => ("boundary", &["str", "u64"]),
            ("std.text", "fold_char" | "lower_char" | "upper_char") => (op, &["u32"]),
            ("std.text", "next_grapheme_bytes") => (op, &["[u8]", "u64"]),
            ("std.text", "grapheme_width") => (op, &["str"]),
            ("std.text", "unicode_version") => (op, &[]),
            (_, "push_scalar") if self.infer_expr_type(owner).as_deref() == Some("Vec<u8>") => {
                self.declare_scalars();
                return Some(format!(
                    "_blood_push_scalar(mut {}, {})",
                    self.render_expr(owner, None),
                    self.render_expr(&args.first()?.2, Some("u32"))
                ));
            }
            _ => return None,
        };
        if types.len() != args.len() {
            return None;
        }
        match function {
            "is_ascii" | "find_non_ascii" | "mask64" | "find_bytes" => {
                self.declare("scan", include_str!("scan.slime"))
            }
            "fold_char" | "lower_char" | "upper_char" | "unicode_version" => {
                self.declare("ucd18", include_str!("ucd18.slime"))
            }
            "next_grapheme_bytes" | "grapheme_width" => {
                self.declare("grapheme18", include_str!("grapheme18.slime"));
                self.declare("grapheme", include_str!("grapheme.slime"));
                self.required
                    .insert("std.utf8.Utf8SliceIter".into(), "_BloodUtf8Iter".into());
            }
            _ => self.declare_scalars(),
        }
        let values = args
            .iter()
            .zip(types)
            .map(|(arg, t)| self.render_expr(&arg.2, Some(t)))
            .collect::<Vec<_>>();
        Some(format!("_blood_{function}({})", values.join(", ")))
    }
    fn scalar_arg(&mut self, expr: &Expr) -> String {
        self.declare_scalars();
        self.render_expr(expr, Some("u32"))
    }
    fn declare_scalars(&mut self) {
        self.declare_malformed_utf8();
        self.required
            .insert("std.utf8.Utf8SliceIter".into(), "_BloodUtf8Iter".into());
        self.required.insert(
            "std.utf8.encode_utf8_scalar".into(),
            "_blood_encode_scalar".into(),
        );
        self.declare("scalars", include_str!("scalars.slime"));
    }
}
