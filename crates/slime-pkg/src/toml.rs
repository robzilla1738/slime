//! Minimal strict zero-dependency TOML parser supporting Slime manifests and lockfiles.

use std::collections::BTreeMap;

/// Parsed TOML value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TomlValue {
    /// UTF-8 string value.
    Str(String),
    /// Signed 64-bit integer value.
    Int(i64),
    /// Boolean value.
    Bool(bool),
    /// Homogeneous or mixed array.
    Array(Vec<TomlValue>),
    /// Inline or header table.
    Table(BTreeMap<String, TomlValue>),
}

impl TomlValue {
    /// Extracts a string reference if this value is [`TomlValue::Str`].
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }
    /// Extracts an integer if this value is [`TomlValue::Int`].
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(i) => Some(*i),
            _ => None,
        }
    }
    /// Extracts a boolean if this value is [`TomlValue::Bool`].
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }
    /// Extracts a slice if this value is [`TomlValue::Array`].
    pub fn as_array(&self) -> Option<&[TomlValue]> {
        match self {
            Self::Array(a) => Some(a.as_slice()),
            _ => None,
        }
    }
    /// Extracts a table map if this value is [`TomlValue::Table`].
    pub fn as_table(&self) -> Option<&BTreeMap<String, TomlValue>> {
        match self {
            Self::Table(t) => Some(t),
            _ => None,
        }
    }
}

/// Parses a TOML document into a root [`TomlValue::Table`].
pub fn parse_toml(input: &str) -> Result<BTreeMap<String, TomlValue>, String> {
    let mut root: BTreeMap<String, TomlValue> = BTreeMap::new();
    let mut cur_path: Vec<String> = Vec::new();
    let mut cur_is_array_elem = false;

    for (line_idx, raw_line) in input.lines().enumerate() {
        let lineno = line_idx + 1;
        let line = strip_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("[[") {
            let Some(inner) = rest.strip_suffix("]]") else {
                return Err(format!("line {lineno}: unclosed array-of-tables header"));
            };
            let path = parse_key_path(inner.trim(), lineno)?;
            ensure_array_table(&mut root, &path, lineno)?;
            cur_path = path;
            cur_is_array_elem = true;
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            let Some(inner) = rest.strip_suffix(']') else {
                return Err(format!("line {lineno}: unclosed table header"));
            };
            let path = parse_key_path(inner.trim(), lineno)?;
            ensure_table(&mut root, &path, lineno)?;
            cur_path = path;
            cur_is_array_elem = false;
            continue;
        }

        let Some((lhs, rhs)) = split_kv(line) else {
            return Err(format!("line {lineno}: expected `key = value`"));
        };
        let key_path = parse_key_path(lhs.trim(), lineno)?;
        let val = parse_value(rhs.trim(), lineno)?;

        let target = if cur_is_array_elem {
            get_last_array_table_mut(&mut root, &cur_path, lineno)?
        } else {
            ensure_table(&mut root, &cur_path, lineno)?
        };
        insert_nested(target, &key_path, val, lineno)?;
    }

    Ok(root)
}

fn strip_comment(line: &str) -> &str {
    let mut in_str = false;
    let mut escape = false;
    for (i, ch) in line.char_indices() {
        if in_str {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_str = false;
            }
        } else if ch == '"' {
            in_str = true;
        } else if ch == '#' {
            return &line[..i];
        }
    }
    line
}

fn split_kv(line: &str) -> Option<(&str, &str)> {
    let mut in_str = false;
    let mut escape = false;
    for (i, ch) in line.char_indices() {
        if in_str {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_str = false;
            }
        } else if ch == '"' {
            in_str = true;
        } else if ch == '=' {
            return Some((&line[..i], &line[i + 1..]));
        }
    }
    None
}

fn parse_key_path(s: &str, lineno: usize) -> Result<Vec<String>, String> {
    if s.is_empty() {
        return Err(format!("line {lineno}: empty key"));
    }
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quote {
            if ch == '"' {
                in_quote = false;
            } else if ch == '\\' {
                let next = chars.next().ok_or_else(|| format!("line {lineno}: bad escape in key"))?;
                cur.push(next);
            } else {
                cur.push(ch);
            }
        } else if ch == '"' {
            in_quote = true;
        } else if ch == '.' {
            let trimmed = cur.trim().to_owned();
            if trimmed.is_empty() {
                return Err(format!("line {lineno}: empty segment in key `{s}`"));
            }
            parts.push(trimmed);
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    if in_quote {
        return Err(format!("line {lineno}: unclosed quote in key"));
    }
    let trimmed = cur.trim().to_owned();
    if trimmed.is_empty() {
        return Err(format!("line {lineno}: empty trailing key segment"));
    }
    parts.push(trimmed);
    Ok(parts)
}

fn parse_value(s: &str, lineno: usize) -> Result<TomlValue, String> {
    if s.is_empty() {
        return Err(format!("line {lineno}: empty value"));
    }
    if s.starts_with('"') {
        let (st, rest) = parse_string(s, lineno)?;
        if !rest.trim().is_empty() {
            return Err(format!("line {lineno}: trailing characters after string"));
        }
        return Ok(TomlValue::Str(st));
    }
    if s == "true" {
        return Ok(TomlValue::Bool(true));
    }
    if s == "false" {
        return Ok(TomlValue::Bool(false));
    }
    if s.starts_with('[') {
        let (arr, rest) = parse_array(s, lineno)?;
        if !rest.trim().is_empty() {
            return Err(format!("line {lineno}: trailing characters after array"));
        }
        return Ok(TomlValue::Array(arr));
    }
    if s.starts_with('{') {
        let (tbl, rest) = parse_inline_table(s, lineno)?;
        if !rest.trim().is_empty() {
            return Err(format!("line {lineno}: trailing characters after inline table"));
        }
        return Ok(TomlValue::Table(tbl));
    }
    let clean = s.replace('_', "");
    if let Ok(i) = clean.parse::<i64>() {
        return Ok(TomlValue::Int(i));
    }
    Err(format!("line {lineno}: invalid TOML value `{s}`"))
}

fn parse_string(s: &str, lineno: usize) -> Result<(String, &str), String> {
    let inner = s
        .strip_prefix('"')
        .ok_or_else(|| format!("line {lineno}: expected `\"`"))?;
    let mut out = String::new();
    let mut chars = inner.char_indices();
    while let Some((i, ch)) = chars.next() {
        match ch {
            '"' => return Ok((out, &inner[i + 1..])),
            '\\' => match chars.next() {
                Some((_, 'n')) => out.push('\n'),
                Some((_, 'r')) => out.push('\r'),
                Some((_, 't')) => out.push('\t'),
                Some((_, '"')) => out.push('"'),
                Some((_, '\\')) => out.push('\\'),
                _ => return Err(format!("line {lineno}: invalid string escape")),
            },
            c => out.push(c),
        }
    }
    Err(format!("line {lineno}: unterminated string literal"))
}

fn parse_array(s: &str, lineno: usize) -> Result<(Vec<TomlValue>, &str), String> {
    let mut rest = s
        .strip_prefix('[')
        .ok_or_else(|| format!("line {lineno}: expected `[`"))?;
    let mut items = Vec::new();
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix(']') {
            return Ok((items, after));
        }
        let (val, after) = parse_value_prefix(rest, lineno)?;
        items.push(val);
        rest = after.trim_start();
        if let Some(after_comma) = rest.strip_prefix(',') {
            rest = after_comma;
        } else if let Some(after_end) = rest.strip_prefix(']') {
            return Ok((items, after_end));
        } else {
            return Err(format!("line {lineno}: expected `,` or `]` in array"));
        }
    }
}

fn parse_inline_table(s: &str, lineno: usize) -> Result<(BTreeMap<String, TomlValue>, &str), String> {
    let mut rest = s
        .strip_prefix('{')
        .ok_or_else(|| format!("line {lineno}: expected `{{`"))?;
    let mut map = BTreeMap::new();
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix('}') {
            return Ok((map, after));
        }
        let eq_pos = rest
            .find('=')
            .ok_or_else(|| format!("line {lineno}: expected `=` in inline table"))?;
        let key = parse_key_path(rest[..eq_pos].trim(), lineno)?;
        let (val, after) = parse_value_prefix(rest[eq_pos + 1..].trim_start(), lineno)?;
        insert_nested(&mut map, &key, val, lineno)?;
        rest = after.trim_start();
        if let Some(after_comma) = rest.strip_prefix(',') {
            rest = after_comma;
        } else if let Some(after_end) = rest.strip_prefix('}') {
            return Ok((map, after_end));
        } else {
            return Err(format!("line {lineno}: expected `,` or `}}` in inline table"));
        }
    }
}

fn parse_value_prefix(s: &str, lineno: usize) -> Result<(TomlValue, &str), String> {
    if s.starts_with('"') {
        let (st, rest) = parse_string(s, lineno)?;
        return Ok((TomlValue::Str(st), rest));
    }
    if s.starts_with('[') {
        let (arr, rest) = parse_array(s, lineno)?;
        return Ok((TomlValue::Array(arr), rest));
    }
    if s.starts_with('{') {
        let (tbl, rest) = parse_inline_table(s, lineno)?;
        return Ok((TomlValue::Table(tbl), rest));
    }
    let end = s.find([',', ']', '}']).unwrap_or(s.len());
    let tok = s[..end].trim();
    let val = parse_value(tok, lineno)?;
    Ok((val, &s[end..]))
}

fn ensure_table<'a>(
    root: &'a mut BTreeMap<String, TomlValue>,
    path: &[String],
    lineno: usize,
) -> Result<&'a mut BTreeMap<String, TomlValue>, String> {
    let mut cur = root;
    for seg in path {
        let entry = cur
            .entry(seg.clone())
            .or_insert_with(|| TomlValue::Table(BTreeMap::new()));
        match entry {
            TomlValue::Table(t) => cur = t,
            TomlValue::Array(arr) => {
                let last = arr
                    .last_mut()
                    .and_then(|v| match v {
                        TomlValue::Table(t) => Some(t),
                        _ => None,
                    })
                    .ok_or_else(|| format!("line {lineno}: `{seg}` is not a table"))?;
                cur = last;
            }
            _ => return Err(format!("line {lineno}: `{seg}` conflicts with non-table value")),
        }
    }
    Ok(cur)
}

fn ensure_array_table(
    root: &mut BTreeMap<String, TomlValue>,
    path: &[String],
    lineno: usize,
) -> Result<(), String> {
    let (last, prefix) = path
        .split_last()
        .ok_or_else(|| format!("line {lineno}: empty table array path"))?;
    let parent = ensure_table(root, prefix, lineno)?;
    let entry = parent
        .entry(last.clone())
        .or_insert_with(|| TomlValue::Array(Vec::new()));
    match entry {
        TomlValue::Array(arr) => {
            arr.push(TomlValue::Table(BTreeMap::new()));
            Ok(())
        }
        _ => Err(format!("line {lineno}: `{last}` is not an array of tables")),
    }
}

fn get_last_array_table_mut<'a>(
    root: &'a mut BTreeMap<String, TomlValue>,
    path: &[String],
    lineno: usize,
) -> Result<&'a mut BTreeMap<String, TomlValue>, String> {
    let (last, prefix) = path
        .split_last()
        .ok_or_else(|| format!("line {lineno}: empty table array path"))?;
    let parent = ensure_table(root, prefix, lineno)?;
    match parent.get_mut(last) {
        Some(TomlValue::Array(arr)) => arr
            .last_mut()
            .and_then(|v| match v {
                TomlValue::Table(t) => Some(t),
                _ => None,
            })
            .ok_or_else(|| format!("line {lineno}: empty table array `{last}`")),
        _ => Err(format!("line {lineno}: `{last}` is not an array of tables")),
    }
}

fn insert_nested(
    target: &mut BTreeMap<String, TomlValue>,
    path: &[String],
    val: TomlValue,
    lineno: usize,
) -> Result<(), String> {
    let (last, prefix) = path
        .split_last()
        .ok_or_else(|| format!("line {lineno}: empty key"))?;
    let table = ensure_table(target, prefix, lineno)?;
    if table.contains_key(last) {
        return Err(format!("line {lineno}: duplicate key `{last}`"));
    }
    table.insert(last.clone(), val);
    Ok(())
}
