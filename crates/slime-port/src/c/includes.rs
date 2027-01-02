//! Expand package-local includes and evaluate C11 preprocessor conditionals
//! and macros per translation unit. Uses the C lexer for directive boundaries
//! so strings and block comments cannot trigger directives or name files.

use super::lex;
use crate::PortError;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct Expanded {
    pub source: String,
    /// Generated line number (one-based) to the physical header.
    headers: BTreeMap<usize, PathBuf>,
}

impl Expanded {
    pub fn header(&self, line: usize) -> Option<&Path> {
        self.headers.get(&line).map(PathBuf::as_path)
    }
}

#[derive(Clone, Debug)]
struct Macro {
    params: Option<Vec<String>>,
    variadic: bool,
    body: String,
}

#[derive(Default)]
struct Processor {
    root: PathBuf,
    header_index: BTreeMap<String, Vec<PathBuf>>,
    once: BTreeSet<PathBuf>,
    active: BTreeSet<PathBuf>,
    macros: BTreeMap<String, Macro>,
    /// Platform LP64 macros consulted inside `#if`/`#elif`/`#ifdef` only.
    predefined: BTreeMap<String, String>,
    output: Expanded,
    output_lines: Vec<String>,
    define_lines: BTreeMap<String, usize>,
    lines: usize,
}

pub(super) fn expand(root: &Path, label: &str, src: &str) -> Result<Expanded, PortError> {
    let canonical = root.canonicalize()?;
    let mut header_index = BTreeMap::new();
    index_headers(&canonical, &canonical, &mut header_index);
    let mut state = Processor {
        root: canonical,
        header_index,
        predefined: lp64_predefined(),
        ..Processor::default()
    };
    state
        .include(Path::new(label), src)
        .map_err(|(line, message)| PortError::Parse {
            lang: crate::SourceLang::C,
            file: label.to_owned(),
            line,
            message,
        })?;
    if !state.output_lines.is_empty() {
        state.output.source = state.output_lines.join("\n");
        state.output.source.push('\n');
    }
    Ok(state.output)
}

fn lp64_predefined() -> BTreeMap<String, String> {
    [
        ("__STDC__", "1"),
        ("__STDC_VERSION__", "201112L"),
        ("__STDC_HOSTED__", "1"),
        ("__LP64__", "1"),
        ("_LP64", "1"),
        ("__SIZEOF_SHORT__", "2"),
        ("__SIZEOF_INT__", "4"),
        ("__SIZEOF_LONG__", "8"),
        ("__SIZEOF_LONG_LONG__", "8"),
        ("__SIZEOF_POINTER__", "8"),
        ("__SIZEOF_SIZE_T__", "8"),
        ("__BYTE_ORDER__", "1234"),
        ("__ORDER_LITTLE_ENDIAN__", "1234"),
        ("__ORDER_BIG_ENDIAN__", "4321"),
        ("__ORDER_PDP_ENDIAN__", "3412"),
        ("CHAR_BIT", "8"),
        ("SCHAR_MAX", "127"),
        ("SCHAR_MIN", "(-128)"),
        ("UCHAR_MAX", "255"),
        ("CHAR_MAX", "127"),
        ("CHAR_MIN", "(-128)"),
        ("SHRT_MAX", "32767"),
        ("SHRT_MIN", "(-32768)"),
        ("USHRT_MAX", "65535"),
        ("INT_MAX", "2147483647"),
        ("INT_MIN", "(-2147483647-1)"),
        ("UINT_MAX", "4294967295U"),
        ("LONG_MAX", "9223372036854775807L"),
        ("LONG_MIN", "(-9223372036854775807L-1)"),
        ("ULONG_MAX", "18446744073709551615UL"),
        ("LLONG_MAX", "9223372036854775807LL"),
        ("LLONG_MIN", "(-9223372036854775807LL-1)"),
        ("ULLONG_MAX", "18446744073709551615ULL"),
        ("INT8_MAX", "127"),
        ("UINT8_MAX", "255"),
        ("INT16_MAX", "32767"),
        ("UINT16_MAX", "65535"),
        ("INT32_MAX", "2147483647"),
        ("UINT32_MAX", "4294967295U"),
        ("INT64_MAX", "9223372036854775807LL"),
        ("UINT64_MAX", "18446744073709551615ULL"),
        ("INTPTR_MAX", "9223372036854775807LL"),
        ("UINTPTR_MAX", "18446744073709551615ULL"),
        ("SIZE_MAX", "18446744073709551615ULL"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect()
}

fn is_std_header(name: &str) -> bool {
    matches!(
        name,
        "assert.h"
            | "ctype.h"
            | "errno.h"
            | "float.h"
            | "inttypes.h"
            | "limits.h"
            | "locale.h"
            | "math.h"
            | "signal.h"
            | "stdarg.h"
            | "stdbool.h"
            | "stddef.h"
            | "stdint.h"
            | "stdio.h"
            | "stdlib.h"
            | "string.h"
            | "time.h"
            | "fcntl.h"
            | "unistd.h"
            | "sys/stat.h"
            | "sys/types.h"
    )
}

fn index_headers(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<PathBuf>>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|x| x.path())).collect();
    paths.sort();
    for path in paths {
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if matches!(
            name,
            ".git" | "node_modules" | "target" | "dist" | "build" | "vendor" | "testdata"
        ) {
            continue;
        }
        if path.is_dir() {
            index_headers(root, &path, out);
        } else if matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("h" | "inc" | "def")
        ) {
            if let Ok(rel) = path.strip_prefix(root) {
                out.entry(name.to_owned())
                    .or_default()
                    .push(rel.to_path_buf());
            }
        }
    }
}

type Error = (usize, String);

struct Directive {
    line: usize,
    end: usize,
    key: String,
    args: String,
}

impl Processor {
    fn is_defined(&self, name: &str) -> bool {
        self.macros.contains_key(name) || self.predefined.contains_key(name)
    }

    fn include(&mut self, path: &Path, src: &str) -> Result<(), Error> {
        if self.once.contains(path) {
            return Ok(());
        }
        let mut directives = Vec::new();
        lex::scan(src, |line, end, raw| {
            let pos = raw
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(raw.len());
            directives.push(Directive {
                line,
                end,
                key: raw[..pos].to_owned(),
                args: strip_comments(raw[pos..].trim()),
            });
        })?;
        // A guarded header may re-enter itself through a second header.
        if !self.active.insert(path.to_owned()) {
            if let [guard, def, ..] = directives.as_slice() {
                let def_name = def.args.split_whitespace().next().unwrap_or("");
                if guard.key == "ifndef"
                    && def.key == "define"
                    && def_name == guard.args
                    && self.is_defined(&guard.args)
                {
                    return Ok(());
                }
            }
            return Err((1, format!("unguarded include cycle at {}", path.display())));
        }
        let mut enabled = true;
        let mut stack = Vec::new();
        let mut source = src.lines();
        let mut next = 1;
        let mut in_block_comment = false;
        for directive in directives {
            let Directive {
                line,
                end,
                key,
                args,
            } = directive;
            let mut pending = String::new();
            for row in source.by_ref().take(line - next) {
                if enabled {
                    pending.push_str(row);
                    pending.push('\n');
                } else {
                    in_block_comment = update_block_comment(row, in_block_comment);
                }
            }
            if enabled && !pending.is_empty() {
                self.emit_chunk(path, &pending, &mut in_block_comment);
            }
            for _ in line..=end {
                source.next();
            }
            next = end + 1;
            match key.as_str() {
                "ifndef" | "ifdef" | "if" => {
                    let cond = enabled
                        && match key.as_str() {
                            "ifndef" => {
                                let name = first_ident(&args);
                                !self.is_defined(name)
                            }
                            "ifdef" => {
                                let name = first_ident(&args);
                                self.is_defined(name)
                            }
                            _ => self
                                .eval_if(&args)
                                .ok_or_else(|| (line, format!("unsupported or invalid #if condition: {args}")))?,
                        };
                    stack.push((enabled, cond));
                    enabled = cond;
                }
                "elif" | "else" => {
                    let Some((outer, taken)) = stack.last_mut() else {
                        return Err((line, format!("unexpected #{key}")));
                    };
                    enabled = if *outer && !*taken {
                        if key == "else" {
                            true
                        } else {
                            self.eval_if(&args)
                                .ok_or_else(|| (line, format!("unsupported or invalid #elif condition: {args}")))?
                        }
                    } else {
                        false
                    };
                    *taken |= enabled;
                }
                "endif" => {
                    enabled = stack.pop().ok_or((line, "unexpected #endif".into()))?.0;
                }
                _ if !enabled => {}
                "include" => {
                    let inc_args = if !args.starts_with('<') && !args.starts_with('"') {
                        self.expand_text(&args, false)
                    } else {
                        args.clone()
                    };
                    let inc_args = inc_args.trim();
                    if inc_args.starts_with('<') && inc_args.ends_with('>') {
                        // System includes use the reader's built-in C type mappings.
                        continue;
                    }
                    let name = inc_args
                        .strip_prefix('"')
                        .and_then(|s| s.strip_suffix('"'))
                        .ok_or((line, format!("unsupported #include {inc_args}")))?;
                    self.header(path, line, name)?;
                }
                "pragma" if args.trim() == "once" => {
                    self.once.insert(path.to_owned());
                }
                "define" => {
                    if let Some((name, mac)) = parse_macro_def(&args) {
                        if let Some(prev_line) = self.define_lines.remove(&name) {
                            if let Some(slot) = self.output_lines.get_mut(prev_line) {
                                slot.clear();
                            }
                        }
                        let keep_const = mac.params.is_none()
                            && !mac.body.is_empty()
                            && !matches!(
                                name.as_str(),
                                "stdin" | "stdout" | "stderr" | "NULL" | "EOF" | "true" | "false"
                            );
                        self.macros.insert(name.clone(), mac);
                        if keep_const {
                            let idx = self.output_lines.len();
                            self.emit(path, &format!("#define {args}"));
                            self.define_lines.insert(name, idx);
                        }
                    }
                }
                "undef" => {
                    let name = first_ident(&args);
                    if !name.is_empty() {
                        self.macros.remove(name);
                        self.predefined.remove(name);
                        if let Some(prev_line) = self.define_lines.remove(name) {
                            if let Some(slot) = self.output_lines.get_mut(prev_line) {
                                slot.clear();
                            }
                        }
                    }
                }
                "error" => return Err((line, format!("#error {args}"))),
                _ => {}
            }
        }
        if !stack.is_empty() {
            return Err((next, "missing #endif".into()));
        }
        let mut rest = String::new();
        for row in source {
            rest.push_str(row);
            rest.push('\n');
        }
        if !rest.is_empty() {
            self.emit_chunk(path, &rest, &mut in_block_comment);
        }
        self.active.remove(path);
        Ok(())
    }

    fn emit_chunk(&mut self, path: &Path, chunk: &str, in_block_comment: &mut bool) {
        let expanded = self.expand_chunk(path, chunk, in_block_comment);
        for line in expanded.lines() {
            self.emit(path, line);
        }
    }

    fn expand_chunk(&self, path: &Path, chunk: &str, in_block_comment: &mut bool) -> String {
        let mut blocked = BTreeSet::new();
        self.expand_impl(chunk, Some(path), &mut blocked, in_block_comment, false, 0)
    }

    fn expand_text(&self, text: &str, for_if: bool) -> String {
        let mut blocked = BTreeSet::new();
        let mut in_comment = false;
        self.expand_impl(text, None, &mut blocked, &mut in_comment, for_if, 0)
    }

    fn expand_impl(
        &self,
        src: &str,
        file_path: Option<&Path>,
        blocked: &mut BTreeSet<String>,
        in_block_comment: &mut bool,
        for_if: bool,
        depth: usize,
    ) -> String {
        if depth > 24 {
            return src.to_owned();
        }
        let bytes = src.as_bytes();
        let mut out = String::with_capacity(src.len());
        let mut i = 0usize;
        while i < bytes.len() {
            if *in_block_comment {
                if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    out.push_str("*/");
                    i += 2;
                    *in_block_comment = false;
                } else {
                    let ch = src[i..].chars().next().unwrap_or(' ');
                    out.push(ch);
                    i += ch.len_utf8();
                }
                continue;
            }
            let b = bytes[i];
            if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                let start = i;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                out.push_str(&src[start..i]);
                continue;
            }
            if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                out.push_str("/*");
                i += 2;
                *in_block_comment = true;
                continue;
            }
            if b == b'"' || b == b'\'' {
                let quote = b;
                let start = i;
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        i += 2;
                        continue;
                    }
                    let c = bytes[i];
                    i += 1;
                    if c == quote {
                        break;
                    }
                }
                out.push_str(&src[start..i]);
                continue;
            }
            if b.is_ascii_alphabetic() || b == b'_' {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let word = &src[start..i];
                if for_if && word == "defined" {
                    let (val, next_i) = self.eval_defined_op(src, i);
                    out.push_str(if val { "1" } else { "0" });
                    i = next_i;
                    continue;
                }
                if !blocked.contains(word) && !is_reserved_passthrough(word, for_if) {
                    if let Some(mac) = self.macros.get(word) {
                        if let Some(params) = &mac.params {
                            if let Some((args, after)) = parse_macro_args(src, i) {
                                let substituted = substitute_macro(params, mac.variadic, &mac.body, &args, self);
                                blocked.insert(word.to_owned());
                                let mut nested_comment = false;
                                let expanded = self.expand_impl(&substituted, file_path, blocked, &mut nested_comment, for_if, depth + 1);
                                blocked.remove(word);
                                push_token_safe(&mut out, &expanded);
                                i = after;
                                continue;
                            }
                        } else {
                            blocked.insert(word.to_owned());
                            let mut nested_comment = false;
                            let expanded = self.expand_impl(&mac.body, file_path, blocked, &mut nested_comment, for_if, depth + 1);
                            blocked.remove(word);
                            push_token_safe(&mut out, &expanded);
                            continue;
                        }
                    } else if for_if {
                        if let Some(val) = self.predefined.get(word) {
                            blocked.insert(word.to_owned());
                            let mut nested_comment = false;
                            let expanded = self.expand_impl(val, file_path, blocked, &mut nested_comment, true, depth + 1);
                            blocked.remove(word);
                            push_token_safe(&mut out, &expanded);
                            continue;
                        }
                    } else if let Some(lit) = std_format_macro(word, file_path) {
                        push_token_safe(&mut out, &lit);
                        continue;
                    }
                }
                out.push_str(word);
                continue;
            }
            let ch = src[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
        out
    }

    fn eval_defined_op(&self, src: &str, mut i: usize) -> (bool, usize) {
        let bytes = src.as_bytes();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let has_paren = bytes.get(i) == Some(&b'(');
        if has_paren {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
        }
        let start = i;
        while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
            i += 1;
        }
        let name = &src[start..i];
        if has_paren {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if bytes.get(i) == Some(&b')') {
                i += 1;
            }
        }
        (self.is_defined(name), i)
    }

    fn eval_if(&self, expr: &str) -> Option<bool> {
        let expanded = self.expand_text(expr, true);
        let toks = lex_pp_expr(&expanded)?;
        if toks.is_empty() {
            return None;
        }
        let mut p = PpParser { toks: &toks, pos: 0 };
        let val = p.parse_ternary()?;
        if p.pos != toks.len() {
            return None;
        }
        Some(val.0 != 0)
    }

    fn header(&mut self, path: &Path, line: usize, name: &str) -> Result<(), Error> {
        if Path::new(name).is_absolute() {
            return Err((line, format!("missing or non-local C header {name}")));
        }
        let direct = self
            .root
            .join(path)
            .parent()
            .map(|p| p.join(name))
            .and_then(|p| p.canonicalize().ok())
            .filter(|p| p.starts_with(&self.root) && p.is_file());
        let candidate = direct
            .or_else(|| {
                ["", "include", "src", "tests", "tests/unity/src"]
                    .into_iter()
                    .find_map(|dir| {
                        self.root
                            .join(dir)
                            .join(name)
                            .canonicalize()
                            .ok()
                            .filter(|p| p.starts_with(&self.root) && p.is_file())
                    })
            })
            .or_else(|| {
                let base = Path::new(name).file_name()?.to_str()?;
                let matches = self.header_index.get(base)?;
                let caller_parent = path.parent().unwrap_or(Path::new(""));
                let chosen = matches
                    .iter()
                    .find(|rel| {
                        rel.ends_with(name)
                            && rel.parent().is_some_and(|rp| {
                                caller_parent.starts_with(rp)
                                    || rp.parent() == caller_parent.parent()
                            })
                    })
                    .or_else(|| matches.iter().find(|rel| rel.ends_with(name)))
                    .or_else(|| (matches.len() == 1).then_some(&matches[0]))?;
                self.root
                    .join(chosen)
                    .canonicalize()
                    .ok()
                    .filter(|p| p.starts_with(&self.root) && p.is_file())
            });
        let Some(candidate) = candidate else {
            if is_std_header(name) {
                return Ok(());
            }
            return Err((line, format!("missing or non-local C header {name}")));
        };
        let input =
            fs::read_to_string(&candidate).map_err(|err| (line, format!("read {name}: {err}")))?;
        let relative = candidate
            .strip_prefix(&self.root)
            .expect("checked local header");
        self.include(relative, &input)
    }

    fn emit(&mut self, path: &Path, row: &str) {
        self.lines += 1;
        if self.active.len() > 1 {
            self.output.headers.insert(self.lines, path.to_owned());
        }
        self.output_lines.push(row.to_owned());
    }
}

fn is_reserved_passthrough(word: &str, for_if: bool) -> bool {
    !for_if && matches!(word, "NULL" | "true" | "false" | "stdin" | "stdout" | "stderr" | "EOF")
}

fn std_format_macro(word: &str, file_path: Option<&Path>) -> Option<String> {
    let lit = match word {
        "__FILE__" => {
            let label = file_path
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            return Some(format!("\"{label}\""));
        }
        "PRId8" | "PRId16" | "PRId32" => "\"d\"",
        "PRIi8" | "PRIi16" | "PRIi32" => "\"i\"",
        "PRIu8" | "PRIu16" | "PRIu32" => "\"u\"",
        "PRIx8" | "PRIx16" | "PRIx32" => "\"x\"",
        "PRIX8" | "PRIX16" | "PRIX32" => "\"X\"",
        "PRId64" | "PRIdMAX" => "\"lld\"",
        "PRIi64" | "PRIiMAX" => "\"lli\"",
        "PRIu64" | "PRIuMAX" => "\"llu\"",
        "PRIx64" | "PRIxMAX" => "\"llx\"",
        "PRIX64" | "PRIXMAX" => "\"llX\"",
        "PRIdPTR" => "\"ld\"",
        "PRIuPTR" => "\"lu\"",
        "PRIxPTR" => "\"lx\"",
        _ => return None,
    };
    Some(lit.to_owned())
}

fn push_token_safe(out: &mut String, piece: &str) {
    if piece.is_empty() {
        return;
    }
    if let (Some(prev), Some(next)) = (out.chars().last(), piece.chars().next()) {
        if (prev.is_ascii_alphanumeric() || prev == '_')
            && (next.is_ascii_alphanumeric() || next == '_')
        {
            out.push(' ');
        }
    }
    out.push_str(piece);
}

fn first_ident(s: &str) -> &str {
    let s = s.trim();
    let end = s
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(s.len());
    &s[..end]
}

fn strip_comments(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                let c = bytes[i];
                i += 1;
                if c == q {
                    break;
                }
            }
            out.push_str(&s[start..i]);
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            break;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push(' ');
            continue;
        }
        let ch = s[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out.trim().to_owned()
}

fn update_block_comment(s: &str, mut active: bool) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if active {
            if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                active = false;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                let c = bytes[i];
                i += 1;
                if c == q {
                    break;
                }
            }
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            active = true;
            i += 2;
            continue;
        }
        i += 1;
    }
    active
}

fn parse_macro_def(args: &str) -> Option<(String, Macro)> {
    let trimmed = args.trim();
    let name_end = trimmed
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(trimmed.len());
    if name_end == 0 {
        return None;
    }
    let name = trimmed[..name_end].to_owned();
    let rest = &trimmed[name_end..];
    if let Some(p_rest) = rest.strip_prefix('(') {
        let close = p_rest.find(')')?;
        let mut params = Vec::new();
        let mut variadic = false;
        for part in p_rest[..close].split(',') {
            let p = part.trim();
            if p.is_empty() {
                continue;
            }
            if p == "..." {
                variadic = true;
            } else if let Some(named) = p.strip_suffix("...") {
                params.push(named.trim().to_owned());
                variadic = true;
            } else {
                params.push(p.to_owned());
            }
        }
        let body = strip_comments(p_rest[close + 1..].trim());
        Some((
            name,
            Macro {
                params: Some(params),
                variadic,
                body,
            },
        ))
    } else {
        let body = strip_comments(rest.trim());
        Some((
            name,
            Macro {
                params: None,
                variadic: false,
                body,
            },
        ))
    }
}

fn parse_macro_args(src: &str, mut i: usize) -> Option<(Vec<String>, usize)> {
    let bytes = src.as_bytes();
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if bytes.get(i) != Some(&b'(') {
        return None;
    }
    i += 1;
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' || b == b'\'' {
            let q = b;
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                let c = bytes[i];
                i += 1;
                if c == q {
                    break;
                }
            }
            cur.push_str(&src[start..i]);
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            cur.push(' ');
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            cur.push(' ');
            continue;
        }
        match b {
            b'(' => {
                depth += 1;
                cur.push('(');
                i += 1;
            }
            b')' if depth == 0 => {
                let t = cur.trim().to_owned();
                if !args.is_empty() || !t.is_empty() {
                    args.push(t);
                }
                return Some((args, i + 1));
            }
            b')' => {
                depth -= 1;
                cur.push(')');
                i += 1;
            }
            b',' if depth == 0 => {
                args.push(cur.trim().to_owned());
                cur.clear();
                i += 1;
            }
            _ => {
                let ch = src[i..].chars().next().unwrap_or(' ');
                cur.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    None
}

fn substitute_macro(
    params: &[String],
    variadic: bool,
    body: &str,
    args: &[String],
    proc: &Processor,
) -> String {
    let va_args = if variadic && args.len() > params.len() {
        args[params.len()..].join(", ")
    } else {
        String::new()
    };
    let lookup = |ident: &str| -> Option<String> {
        if variadic && ident == "__VA_ARGS__" {
            return Some(va_args.clone());
        }
        params
            .iter()
            .position(|p| p == ident)
            .map(|idx| args.get(idx).cloned().unwrap_or_default())
    };

    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' || b == b'\'' {
            let q = b;
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                let c = bytes[i];
                i += 1;
                if c == q {
                    break;
                }
            }
            out.push_str(&body[start..i]);
            continue;
        }
        if b == b'#' && i + 1 < bytes.len() && bytes[i + 1] == b'#' {
            // Token pasting: strip trailing whitespace on out and leading whitespace after `##`.
            while out.ends_with(|c: char| c.is_ascii_whitespace()) {
                out.pop();
            }
            i += 2;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i].is_ascii_alphabetic() || bytes[i] == b'_') {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let word = &body[start..i];
                if let Some(val) = lookup(word) {
                    out.push_str(&val);
                } else {
                    out.push_str(word);
                }
            }
            continue;
        }
        if b == b'#' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &body[start..i];
            let raw = lookup(word).unwrap_or_else(|| word.to_owned());
            out.push('"');
            for ch in raw.chars() {
                match ch {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    c => out.push(c),
                }
            }
            out.push('"');
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &body[start..i];
            if let Some(val) = lookup(word) {
                // Skip recursive expansion directly next to `##`.
                let mut peek = i;
                while peek < bytes.len() && bytes[peek].is_ascii_whitespace() {
                    peek += 1;
                }
                let pasted = bytes.get(peek) == Some(&b'#') && bytes.get(peek + 1) == Some(&b'#');
                if pasted {
                    out.push_str(&val);
                } else {
                    let mut nested = false;
                    let mut blocked = BTreeSet::new();
                    out.push_str(&proc.expand_impl(&val, None, &mut blocked, &mut nested, false, 1));
                }
            } else {
                out.push_str(word);
            }
            continue;
        }
        let ch = body[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[derive(Clone, Debug)]
enum PpTok {
    Num(i128, bool),
    Op(&'static str),
}

fn lex_pp_expr(s: &str) -> Option<Vec<PpTok>> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b.is_ascii_digit() {
            let start = i;
            let (radix, d_start) = if b == b'0' && i + 1 < bytes.len() && matches!(bytes[i + 1], b'x' | b'X') {
                i += 2;
                (16u32, i)
            } else if b == b'0' && i + 1 < bytes.len() && matches!(bytes[i + 1], b'b' | b'B') {
                i += 2;
                (2u32, i)
            } else if b == b'0' {
                i += 1;
                (8u32, start)
            } else {
                (10u32, start)
            };
            while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                i += 1;
            }
            let digits = &s[d_start..i];
            let mut unsigned = false;
            while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                if matches!(bytes[i], b'u' | b'U') {
                    unsigned = true;
                }
                i += 1;
            }
            let val = if digits.is_empty() {
                0u128
            } else {
                u128::from_str_radix(digits, radix).ok()?
            };
            out.push(PpTok::Num(val as i128, unsigned));
            continue;
        }
        if b == b'\'' {
            i += 1;
            let ch = if bytes.get(i) == Some(&b'\\') {
                i += 1;
                let esc = *bytes.get(i)?;
                i += 1;
                match esc {
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    b'0' => 0,
                    other => other,
                }
            } else {
                let c = *bytes.get(i)?;
                i += 1;
                c
            };
            if bytes.get(i) == Some(&b'\'') {
                i += 1;
            }
            out.push(PpTok::Num(ch as i128, false));
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            // Per C11 6.10.1p4, remaining identifiers in #if evaluate to 0.
            out.push(PpTok::Num(0, false));
            continue;
        }
        const OPS: &[&str] = &[
            "||", "&&", "==", "!=", "<=", ">=", "<<", ">>",
            "(", ")", "?", ":", "|", "^", "&", "<", ">", "+", "-", "*", "/", "%", "!", "~",
        ];
        let rest = &s[i..];
        let op = OPS.iter().copied().find(|o| rest.starts_with(o))?;
        out.push(PpTok::Op(op));
        i += op.len();
    }
    Some(out)
}

struct PpParser<'a> {
    toks: &'a [PpTok],
    pos: usize,
}

impl PpParser<'_> {
    fn peek_op(&self) -> Option<&'static str> {
        match self.toks.get(self.pos) {
            Some(PpTok::Op(op)) => Some(*op),
            _ => None,
        }
    }

    fn eat_op(&mut self, op: &str) -> bool {
        if self.peek_op() == Some(op) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn parse_ternary(&mut self) -> Option<(i128, bool)> {
        let cond = self.parse_bin(1)?;
        if self.eat_op("?") {
            let t = self.parse_ternary()?;
            if !self.eat_op(":") {
                return None;
            }
            let f = self.parse_ternary()?;
            let unsigned = t.1 || f.1;
            return Some((if cond.0 != 0 { t.0 } else { f.0 }, unsigned));
        }
        Some(cond)
    }

    fn parse_bin(&mut self, min_prec: u8) -> Option<(i128, bool)> {
        let mut lhs = self.parse_unary()?;
        while let Some(op) = self.peek_op() {
            let prec = match op {
                "||" => 1,
                "&&" => 2,
                "|" => 3,
                "^" => 4,
                "&" => 5,
                "==" | "!=" => 6,
                "<" | "<=" | ">" | ">=" => 7,
                "<<" | ">>" => 8,
                "+" | "-" => 9,
                "*" | "/" | "%" => 10,
                _ => break,
            };
            if prec < min_prec {
                break;
            }
            self.pos += 1;
            let rhs = self.parse_bin(prec + 1)?;
            let unsigned = lhs.1 || rhs.1;
            let (a, b) = (lhs.0, rhs.0);
            lhs = match op {
                "||" => (((a != 0) || (b != 0)) as i128, false),
                "&&" => (((a != 0) && (b != 0)) as i128, false),
                "|" => (a | b, unsigned),
                "^" => (a ^ b, unsigned),
                "&" => (a & b, unsigned),
                "==" => ((a == b) as i128, false),
                "!=" => ((a != b) as i128, false),
                "<" => (
                    (if unsigned { (a as u128) < (b as u128) } else { a < b }) as i128,
                    false,
                ),
                "<=" => (
                    (if unsigned { (a as u128) <= (b as u128) } else { a <= b }) as i128,
                    false,
                ),
                ">" => (
                    (if unsigned { (a as u128) > (b as u128) } else { a > b }) as i128,
                    false,
                ),
                ">=" => (
                    (if unsigned { (a as u128) >= (b as u128) } else { a >= b }) as i128,
                    false,
                ),
                "<<" => (a.wrapping_shl(b as u32), lhs.1),
                ">>" => (
                    if lhs.1 {
                        ((a as u128).wrapping_shr(b as u32)) as i128
                    } else {
                        a.wrapping_shr(b as u32)
                    },
                    lhs.1,
                ),
                "+" => (a.wrapping_add(b), unsigned),
                "-" => (a.wrapping_sub(b), unsigned),
                "*" => (a.wrapping_mul(b), unsigned),
                "/" => {
                    if b == 0 {
                        (0, unsigned)
                    } else if unsigned {
                        ((a as u128 / b as u128) as i128, true)
                    } else {
                        (a.wrapping_div(b), false)
                    }
                }
                "%" => {
                    if b == 0 {
                        (0, unsigned)
                    } else if unsigned {
                        ((a as u128 % b as u128) as i128, true)
                    } else {
                        (a.wrapping_rem(b), false)
                    }
                }
                _ => return None,
            };
        }
        Some(lhs)
    }

    fn parse_unary(&mut self) -> Option<(i128, bool)> {
        if self.eat_op("(") {
            let v = self.parse_ternary()?;
            self.eat_op(")");
            return Some(v);
        }
        if self.eat_op("!") {
            let v = self.parse_unary()?;
            return Some(((v.0 == 0) as i128, false));
        }
        if self.eat_op("~") {
            let v = self.parse_unary()?;
            return Some((!v.0, v.1));
        }
        if self.eat_op("-") {
            let v = self.parse_unary()?;
            return Some((v.0.wrapping_neg(), v.1));
        }
        if self.eat_op("+") {
            return self.parse_unary();
        }
        match self.toks.get(self.pos)? {
            PpTok::Num(n, u) => {
                self.pos += 1;
                Some((*n, *u))
            }
            PpTok::Op(_) => None,
        }
    }
}
