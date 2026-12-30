//! H12 parser fuzz regression: deterministic token-soup and raw-character
//! inputs must parse in both editions without panicking or hanging.

#![allow(clippy::unwrap_used, missing_docs)]

use slime_diagnostics::FileId;
use slime_syntax::{parse, parse_with_edition, Edition};

const TOKENS: &[&str] = &[
    "fn", "struct", "enum", "trait", "impl", "capability", "mod", "use", "pub", "let", "mut",
    "take", "const", "type", "extern", "test", "if", "else", "match", "for", "in", "while",
    "loop", "break", "continue", "return", "assert", "where", "uses", "with", "self",
    "Self", "true", "false", "x", "Foo", "_", "(", ")", "{", "}", "[", "]", "<", ">", "<<",
    ">>", "<=", ">=", "==", "!=", "=", "+=", ".", "..", "..=", ",", ";", ":", "::", "->", "=>",
    "@", "@!", "?", "+", "-", "*", "/", "%", "!", "~", "&", "&&", "|", "||", "^", "0", "1.5f32",
    "0xff", "\"s\"", "r#\"raw\"#", "'a'", "\n", "// c\n", "/* c */", "\"\\u{1F600}\"", "café",
    "\"unterminated", "/* nested /*", "r###\"", "\\", "\u{0000}", "\u{7f}",
];

fn next_u64(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

#[test]
fn deterministic_token_soup_fuzz_100k_never_panics() {
    let mut state = 0x51a3_e001_c0de_cafeu64;
    let mut src = String::with_capacity(256);
    for i in 0..100_000 {
        src.clear();
        if next_u64(&mut state) & 7 == 0 {
            let len = (next_u64(&mut state) % 32) as usize;
            for _ in 0..len {
                src.push(char::from(b' ' + ((next_u64(&mut state) % 95) as u8)));
            }
        } else {
            let len = (next_u64(&mut state) % 28) as usize;
            for _ in 0..len {
                let tok = TOKENS[(next_u64(&mut state) as usize) % TOKENS.len()];
                src.push_str(tok);
                if !tok.ends_with('\n') {
                    src.push(' ');
                }
            }
        }
        if i & 1 == 0 {
            let parsed = parse(FileId(0), &src);
            let _ = format_module(&parsed.module);
        } else {
            let parsed = parse_with_edition(FileId(0), &src, Edition::V05);
            let _ = format_module(&parsed.module);
        }
    }
}

use slime_syntax::format_module;
