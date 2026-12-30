//! Generates test-stripped copies of every bundled `std/*.slime` module.
//!
//! Each top-level `test` item (including any attached leading doc comments,
//! `@attr` annotations, and `pub` modifier) is replaced with ASCII spaces while
//! preserving every `\n` and `\r` byte verbatim so byte offsets, line numbers,
//! and column numbers of all remaining items stay bit-for-bit identical to
//! `std/*.slime`.

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let std_dir = manifest_dir.join("..").join("..").join("std");

    println!("cargo::rerun-if-changed={}", std_dir.display());

    let mut entries: Vec<PathBuf> = fs::read_dir(&std_dir)
        .expect("read std directory")
        .map(|entry| entry.expect("read std dir entry").path())
        .filter(|path| path.extension().and_then(|s| s.to_str()) == Some("slime"))
        .collect();
    entries.sort();

    for path in entries {
        println!("cargo::rerun-if-changed={}", path.display());
        let src = fs::read_to_string(&path).expect("read std module source");
        let stripped = strip_top_level_tests(&src);
        assert_eq!(
            stripped.len(),
            src.len(),
            "byte length changed while stripping tests from {}",
            path.display()
        );
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .expect("utf-8 std module stem");
        let dest = out_dir.join(format!("{stem}.no_tests.slime"));
        fs::write(&dest, stripped).expect("write stripped std module");
    }
}

fn strip_top_level_tests(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0usize;
    let mut brace_depth = 0usize;
    let mut pending_start: Option<usize> = None;

    while i < src.len() {
        let b = bytes[i];
        if b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' {
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            if brace_depth == 0 {
                let third = bytes.get(i + 2).copied();
                let fourth = bytes.get(i + 3).copied();
                if third == Some(b'/') && fourth != Some(b'/') {
                    if pending_start.is_none() {
                        pending_start = Some(i);
                    }
                } else if third == Some(b'!') {
                    pending_start = None;
                }
            }
            i = skip_line_comment(src, i);
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i = skip_block_comment(src, i);
            continue;
        }
        if b == b'"' {
            if brace_depth == 0 {
                pending_start = None;
            }
            i = skip_string(src, i);
            continue;
        }
        if b == b'\'' {
            if brace_depth == 0 {
                pending_start = None;
            }
            i = skip_char(src, i);
            continue;
        }
        if b == b'r' && matches!(bytes.get(i + 1), Some(b'"' | b'#')) {
            if let Some(end) = try_skip_raw_string(src, i) {
                if brace_depth == 0 {
                    pending_start = None;
                }
                i = end;
                continue;
            }
        }
        if b == b'{' {
            brace_depth += 1;
            pending_start = None;
            i += 1;
            continue;
        }
        if b == b'}' {
            brace_depth = brace_depth.saturating_sub(1);
            pending_start = None;
            i += 1;
            continue;
        }
        if brace_depth == 0 && b == b'@' {
            let is_module_attr = bytes.get(i + 1) == Some(&b'!');
            if is_module_attr {
                pending_start = None;
            } else if pending_start.is_none() {
                pending_start = Some(i);
            }
            i = skip_attribute(src, i, is_module_attr);
            continue;
        }
        if is_ident_start(b) {
            let end = skip_ident(src, i);
            if brace_depth == 0 {
                let word = &src[i..end];
                if word == "pub" {
                    if pending_start.is_none() {
                        pending_start = Some(i);
                    }
                    i = end;
                    continue;
                }
                if word == "test" {
                    if let Some(test_end) = try_skip_test_item(src, end) {
                        let start = pending_start.take().unwrap_or(i);
                        blank_preserving_newlines(&mut out[start..test_end]);
                        i = test_end;
                        continue;
                    }
                }
                pending_start = None;
            }
            i = end;
            continue;
        }
        if brace_depth == 0 {
            pending_start = None;
        }
        let ch = src[i..].chars().next().expect("valid char boundary");
        i += ch.len_utf8();
    }

    String::from_utf8(out).expect("stripping tests preserves UTF-8")
}

fn blank_preserving_newlines(slice: &mut [u8]) {
    for byte in slice {
        if *byte != b'\n' && *byte != b'\r' {
            *byte = b' ';
        }
    }
}

fn is_ident_start(b: u8) -> bool {
    b == b'_' || b.is_ascii_alphabetic()
}

fn is_ident_continue(b: u8) -> bool {
    b == b'_' || b.is_ascii_alphanumeric()
}

fn skip_ident(src: &str, start: usize) -> usize {
    let bytes = src.as_bytes();
    let mut i = start;
    while i < bytes.len() && is_ident_continue(bytes[i]) {
        i += 1;
    }
    i
}

fn skip_line_comment(src: &str, start: usize) -> usize {
    let bytes = src.as_bytes();
    let mut i = start + 2;
    while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
        i += 1;
    }
    i
}

fn skip_block_comment(src: &str, start: usize) -> usize {
    let bytes = src.as_bytes();
    let mut i = start + 2;
    let mut depth = 1usize;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            depth += 1;
            i += 2;
        } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return i;
            }
        } else {
            i += 1;
        }
    }
    bytes.len()
}

fn skip_string(src: &str, start: usize) -> usize {
    let mut i = start + 1;
    while i < src.len() {
        let ch = src[i..].chars().next().expect("valid char boundary");
        i += ch.len_utf8();
        if ch == '"' {
            return i;
        }
        if ch == '\\' {
            if let Some(esc) = src[i..].chars().next() {
                i += esc.len_utf8();
            }
        }
    }
    src.len()
}

fn skip_char(src: &str, start: usize) -> usize {
    let mut i = start + 1;
    let Some(first) = src[i..].chars().next() else {
        return src.len();
    };
    i += first.len_utf8();
    if first == '\'' {
        return i;
    }
    if first == '\\' {
        if let Some(esc) = src[i..].chars().next() {
            i += esc.len_utf8();
            if esc == 'x' {
                i = advance_ascii_bytes(src, i, 2);
            } else if esc == 'u' && src.as_bytes().get(i) == Some(&b'{') {
                i += 1;
                while i < src.len() {
                    let b = src.as_bytes()[i];
                    if b == b'}' {
                        i += 1;
                        break;
                    }
                    if b == b'\n' || b == b'\r' {
                        break;
                    }
                    i += 1;
                }
            }
        }
    }
    if src.as_bytes().get(i) == Some(&b'\'') {
        i + 1
    } else {
        while i < src.len() {
            let b = src.as_bytes()[i];
            if b == b'\'' {
                return i + 1;
            }
            if b == b'\n' || b == b'\r' {
                return i;
            }
            i += 1;
        }
        src.len()
    }
}

fn advance_ascii_bytes(src: &str, mut i: usize, count: usize) -> usize {
    for _ in 0..count {
        let Some(ch) = src[i..].chars().next() else {
            break;
        };
        if ch == '\'' || ch == '\n' || ch == '\r' {
            break;
        }
        i += ch.len_utf8();
    }
    i
}

fn try_skip_raw_string(src: &str, start: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut i = start + 1;
    let mut hashes = 0usize;
    while bytes.get(i) == Some(&b'#') {
        hashes += 1;
        i += 1;
    }
    if bytes.get(i) != Some(&b'"') {
        return None;
    }
    i += 1;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let mut matched = 0usize;
            while matched < hashes && bytes.get(i + 1 + matched) == Some(&b'#') {
                matched += 1;
            }
            if matched == hashes {
                return Some(i + 1 + hashes);
            }
        }
        i += 1;
    }
    Some(bytes.len())
}

/// Skips whitespace and comments, returning `(next_offset, crossed_newline)`.
fn skip_trivia(src: &str, start: usize) -> (usize, bool) {
    let bytes = src.as_bytes();
    let mut i = start;
    let mut saw_newline = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' || b == b'\r' {
            saw_newline = true;
            i += 1;
        } else if b == b' ' || b == b'\t' {
            i += 1;
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i = skip_line_comment(src, i);
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let end = skip_block_comment(src, i);
            if bytes[i..end].iter().any(|&c| c == b'\n' || c == b'\r') {
                saw_newline = true;
            }
            i = end;
        } else {
            break;
        }
    }
    (i, saw_newline)
}

fn skip_balanced(src: &str, start: usize, open: u8, close: u8) -> usize {
    let bytes = src.as_bytes();
    let mut i = start + 1;
    let mut depth = 1usize;
    while i < src.len() {
        let b = bytes[i];
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i = skip_line_comment(src, i);
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i = skip_block_comment(src, i);
        } else if b == b'"' {
            i = skip_string(src, i);
        } else if b == b'\'' {
            i = skip_char(src, i);
        } else if b == b'r' && matches!(bytes.get(i + 1), Some(b'"' | b'#')) {
            if let Some(end) = try_skip_raw_string(src, i) {
                i = end;
            } else {
                i = skip_ident(src, i);
            }
        } else if is_ident_start(b) {
            i = skip_ident(src, i);
        } else if b == open {
            depth += 1;
            i += 1;
        } else if b == close {
            depth -= 1;
            i += 1;
            if depth == 0 {
                return i;
            }
        } else {
            let ch = src[i..].chars().next().expect("valid char boundary");
            i += ch.len_utf8();
        }
    }
    src.len()
}

fn skip_attribute(src: &str, start: usize, is_module_attr: bool) -> usize {
    let after_marker = start + if is_module_attr { 2 } else { 1 };
    let (name_start, _) = skip_trivia(src, after_marker);
    if name_start >= src.len() || !is_ident_start(src.as_bytes()[name_start]) {
        return after_marker;
    }
    let name_end = skip_ident(src, name_start);
    let (after_name, saw_newline) = skip_trivia(src, name_end);
    if !saw_newline && src.as_bytes().get(after_name) == Some(&b'(') {
        skip_balanced(src, after_name, b'(', b')')
    } else {
        name_end
    }
}

fn skip_string_or_raw(src: &str, start: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    if bytes.get(start) == Some(&b'"') {
        Some(skip_string(src, start))
    } else if bytes.get(start) == Some(&b'r') && matches!(bytes.get(start + 1), Some(b'"' | b'#')) {
        try_skip_raw_string(src, start)
    } else {
        None
    }
}

/// If `after_test_kw` begins a top-level `test "..." ... { ... }` item, returns
/// the byte offset immediately after the body's closing `}`.
fn try_skip_test_item(src: &str, after_test_kw: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let (name_start, _) = skip_trivia(src, after_test_kw);
    let mut i = skip_string_or_raw(src, name_start)?;

    let (next, _) = skip_trivia(src, i);
    i = next;
    if bytes.get(i) == Some(&b'(') {
        i = skip_balanced(src, i, b'(', b')');
        let (next, _) = skip_trivia(src, i);
        i = next;
    }
    if i < bytes.len() && is_ident_start(bytes[i]) {
        let word_end = skip_ident(src, i);
        if &src[i..word_end] == "uses" {
            let (brace_start, _) = skip_trivia(src, word_end);
            if bytes.get(brace_start) != Some(&b'{') {
                return None;
            }
            i = skip_balanced(src, brace_start, b'{', b'}');
            let (next, _) = skip_trivia(src, i);
            i = next;
        }
    }
    for clause in ["replay", "releases"] {
        if i < bytes.len() && is_ident_start(bytes[i]) {
            let word_end = skip_ident(src, i);
            if &src[i..word_end] == clause {
                let (lit_start, _) = skip_trivia(src, word_end);
                i = skip_string_or_raw(src, lit_start)?;
                let (next, _) = skip_trivia(src, i);
                i = next;
            }
        }
    }
    if bytes.get(i) != Some(&b'{') {
        return None;
    }
    Some(skip_balanced(src, i, b'{', b'}'))
}
