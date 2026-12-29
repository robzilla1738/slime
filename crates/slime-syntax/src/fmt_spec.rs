//! Shared Edition 0.5 format specifier parser (`[[fill]align][sign][0][width][.precision][type]`).

/// Horizontal alignment inside a padded format field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatAlign {
    /// Left-aligned (`<`).
    Left,
    /// Right-aligned (`>`).
    Right,
    /// Centered (`^`).
    Center,
}

/// Integer display radix requested by a format specifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatRadix {
    /// Decimal (default).
    Dec,
    /// Lowercase hexadecimal (`x`).
    HexLower,
    /// Uppercase hexadecimal (`X`).
    HexUpper,
    /// Binary (`b`).
    Bin,
}

/// Parsed Edition 0.5 format specifier following `:` in `{expr:spec}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormatSpec {
    /// Fill character used for alignment padding (default `' '`).
    pub fill: char,
    /// Optional explicit alignment (`<`, `>`, `^`).
    pub align: Option<FormatAlign>,
    /// Explicit `+` sign for non-negative signed integers and floats.
    pub plus: bool,
    /// Leading `0` flag placing zeros after sign and before digits.
    pub zero_pad: bool,
    /// Optional minimum field width in Unicode scalar characters (`1..=1024`).
    pub width: Option<u32>,
    /// Optional fractional precision for floats (`0..=12`).
    pub precision: Option<u32>,
    /// Integer display radix (`Dec`, `x`, `X`, `b`).
    pub radix: FormatRadix,
}

impl Default for FormatSpec {
    fn default() -> Self {
        Self {
            fill: ' ',
            align: None,
            plus: false,
            zero_pad: false,
            width: None,
            precision: None,
            radix: FormatRadix::Dec,
        }
    }
}

impl FormatSpec {
    /// Returns `true` when alignment, width, sign, or zero-padding layout is requested.
    pub const fn has_layout(self) -> bool {
        self.width.is_some() || self.align.is_some() || self.plus || self.zero_pad
    }

    /// Returns `true` when any numeric-only specifier component is present.
    pub const fn has_numeric_only(self) -> bool {
        self.plus
            || self.zero_pad
            || self.precision.is_some()
            || !matches!(self.radix, FormatRadix::Dec)
    }

    /// Parses a format specifier matching `[[fill]align][sign][0][width][.precision][type]`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw.is_empty() {
            return Err("empty format specifier after `:`".to_owned());
        }
        let mut out = Self::default();
        let mut rest = raw;

        let mut chars = rest.chars();
        if let Some(c0) = chars.next() {
            if let Some(c1) = chars.next() {
                if let Some(align) = parse_align(c1) {
                    if c0 == '{' || c0 == '}' {
                        return Err(format!("invalid fill character `{c0}` in format specifier `{raw}`"));
                    }
                    out.fill = c0;
                    out.align = Some(align);
                    rest = &rest[c0.len_utf8() + c1.len_utf8()..];
                } else if let Some(align) = parse_align(c0) {
                    out.align = Some(align);
                    rest = &rest[c0.len_utf8()..];
                }
            } else if let Some(align) = parse_align(c0) {
                out.align = Some(align);
                rest = &rest[c0.len_utf8()..];
            }
        }

        if let Some(after) = rest.strip_prefix('+') {
            out.plus = true;
            rest = after;
        }

        if let Some(after) = rest.strip_prefix('0') {
            if matches!(out.align, Some(FormatAlign::Left | FormatAlign::Center)) {
                return Err(format!(
                    "zero-pad flag `0` cannot be combined with `<` or `^` alignment in `{raw}`"
                ));
            }
            if !after.starts_with(|c: char| c.is_ascii_digit()) {
                return Err(format!("zero-pad flag `0` requires a positive width in `{raw}`"));
            }
            out.zero_pad = true;
            rest = after;
        }

        let w_len = rest
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
        if w_len > 0 {
            let w_str = &rest[..w_len];
            let w = w_str
                .parse::<u32>()
                .map_err(|_| format!("width `{w_str}` is out of range in format specifier `{raw}`"))?;
            if w == 0 || w > 1024 {
                return Err(format!(
                    "width `{w}` must be between 1 and 1024 in format specifier `{raw}`"
                ));
            }
            out.width = Some(w);
            rest = &rest[w_len..];
        }

        if let Some(after_dot) = rest.strip_prefix('.') {
            let p_len = after_dot
                .bytes()
                .take_while(u8::is_ascii_digit)
                .count();
            if p_len == 0 {
                return Err(format!("expected digits after `.` in format specifier `{raw}`"));
            }
            let p_str = &after_dot[..p_len];
            let p = p_str
                .parse::<u32>()
                .map_err(|_| format!("precision `{p_str}` is out of range in format specifier `{raw}`"))?;
            if p > 12 {
                return Err(format!(
                    "precision `{p}` must be between 0 and 12 in format specifier `{raw}`"
                ));
            }
            out.precision = Some(p);
            rest = &after_dot[p_len..];
        }

        if !rest.is_empty() {
            match rest {
                "x" => out.radix = FormatRadix::HexLower,
                "X" => out.radix = FormatRadix::HexUpper,
                "b" => out.radix = FormatRadix::Bin,
                _ => {
                    return Err(format!(
                        "invalid format specifier `{raw}` (expected `[[fill]align][+][0][width][.precision][x|X|b]`)"
                    ));
                }
            }
        }

        Ok(out)
    }
}

const fn parse_align(ch: char) -> Option<FormatAlign> {
    match ch {
        '<' => Some(FormatAlign::Left),
        '>' => Some(FormatAlign::Right),
        '^' => Some(FormatAlign::Center),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_layout_and_numeric_specs() {
        let s = FormatSpec::parse(">8").expect("parse valid format");
        assert_eq!((s.fill, s.align, s.width, s.zero_pad), (' ', Some(FormatAlign::Right), Some(8), false));

        let s = FormatSpec::parse("05").expect("parse valid format");
        assert_eq!((s.zero_pad, s.width, s.plus), (true, Some(5), false));

        let s = FormatSpec::parse("+08x").expect("parse valid format");
        assert_eq!((s.plus, s.zero_pad, s.width, s.radix), (true, true, Some(8), FormatRadix::HexLower));

        let s = FormatSpec::parse("*>8.2").expect("parse valid format");
        assert_eq!((s.fill, s.align, s.width, s.precision), ('*', Some(FormatAlign::Right), Some(8), Some(2)));

        let s = FormatSpec::parse("<12").expect("parse valid format");
        assert_eq!((s.align, s.width), (Some(FormatAlign::Left), Some(12)));

        let s = FormatSpec::parse("^9").expect("parse valid format");
        assert_eq!((s.align, s.width), (Some(FormatAlign::Center), Some(9)));

        let s = FormatSpec::parse("08X").expect("parse valid format");
        assert_eq!((s.zero_pad, s.width, s.radix), (true, Some(8), FormatRadix::HexUpper));
    }

    #[test]
    fn rejects_malformed_and_json_specs() {
        for bad in [
            "",
            "z",
            "0",
            "00",
            "1025",
            "<05",
            "^05",
            ".",
            ".13",
            "42,\"name\":\"Ada\"",
            ">8extra",
            "{>8",
        ] {
            assert!(FormatSpec::parse(bad).is_err(), "expected error for `{bad}`");
        }
    }
}
