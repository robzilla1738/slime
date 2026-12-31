//! Independent Rust oracle helper for Z03 (Write Slime in Slime).
//! Compares the real Rust `slime-syntax` lexer and parser outputs against
//! the self-hosted `compiler/` Slime implementation on any file or corpus.

use slime_diagnostics::FileId;
use slime_syntax::ast::ItemKind;
use slime_syntax::token::{TokenKind, TriviaKind};
use slime_syntax::{lex_with_edition, parse_with_edition, Edition};

fn json_escape(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 32 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn token_kind_name(k: &TokenKind) -> &'static str {
    match k {
        TokenKind::Ident(_) => "Ident",
        TokenKind::Label(_) => "Label",
        TokenKind::Mod => "Mod",
        TokenKind::Use => "Use",
        TokenKind::Pub => "Pub",
        TokenKind::Fn => "Fn",
        TokenKind::Struct => "Struct",
        TokenKind::Enum => "Enum",
        TokenKind::Trait => "Trait",
        TokenKind::Impl => "Impl",
        TokenKind::Type => "Type",
        TokenKind::Capability => "Capability",
        TokenKind::Const => "Const",
        TokenKind::Extern => "Extern",
        TokenKind::Test => "Test",
        TokenKind::Let => "Let",
        TokenKind::Mut => "Mut",
        TokenKind::Take => "Take",
        TokenKind::If => "If",
        TokenKind::Else => "Else",
        TokenKind::Match => "Match",
        TokenKind::For => "For",
        TokenKind::In => "In",
        TokenKind::While => "While",
        TokenKind::Loop => "Loop",
        TokenKind::Break => "Break",
        TokenKind::Continue => "Continue",
        TokenKind::Return => "Return",
        TokenKind::Defer => "Defer",
        TokenKind::ErrDefer => "ErrDefer",
        TokenKind::Assert => "Assert",
        TokenKind::Where => "Where",
        TokenKind::Uses => "Uses",
        TokenKind::With => "With",
        TokenKind::SelfLower => "SelfLower",
        TokenKind::SelfUpper => "SelfUpper",
        TokenKind::True => "True",
        TokenKind::False => "False",
        TokenKind::Int { .. } => "Int",
        TokenKind::Float { .. } => "Float",
        TokenKind::String(_) => "String",
        TokenKind::RawString { .. } => "RawString",
        TokenKind::Char(_) => "Char",
        TokenKind::LParen => "LParen",
        TokenKind::RParen => "RParen",
        TokenKind::LBrace => "LBrace",
        TokenKind::RBrace => "RBrace",
        TokenKind::LBracket => "LBracket",
        TokenKind::RBracket => "RBracket",
        TokenKind::Comma => "Comma",
        TokenKind::Semi => "Semi",
        TokenKind::Colon => "Colon",
        TokenKind::Dot => "Dot",
        TokenKind::DotDot => "DotDot",
        TokenKind::DotDotEq => "DotDotEq",
        TokenKind::Arrow => "Arrow",
        TokenKind::FatArrow => "FatArrow",
        TokenKind::At => "At",
        TokenKind::AtBang => "AtBang",
        TokenKind::Question => "Question",
        TokenKind::Underscore => "Underscore",
        TokenKind::Plus => "Plus",
        TokenKind::PlusEq => "PlusEq",
        TokenKind::Minus => "Minus",
        TokenKind::MinusEq => "MinusEq",
        TokenKind::Star => "Star",
        TokenKind::StarEq => "StarEq",
        TokenKind::Slash => "Slash",
        TokenKind::SlashEq => "SlashEq",
        TokenKind::Percent => "Percent",
        TokenKind::PercentEq => "PercentEq",
        TokenKind::Eq => "Eq",
        TokenKind::EqEq => "EqEq",
        TokenKind::BangEq => "BangEq",
        TokenKind::Lt => "Lt",
        TokenKind::LtEq => "LtEq",
        TokenKind::Gt => "Gt",
        TokenKind::GtEq => "GtEq",
        TokenKind::Bang => "Bang",
        TokenKind::AmpAmp => "AmpAmp",
        TokenKind::PipePipe => "PipePipe",
        TokenKind::Amp => "Amp",
        TokenKind::AmpEq => "AmpEq",
        TokenKind::Pipe => "Pipe",
        TokenKind::PipeEq => "PipeEq",
        TokenKind::Caret => "Caret",
        TokenKind::CaretEq => "CaretEq",
        TokenKind::Tilde => "Tilde",
        TokenKind::Shl => "Shl",
        TokenKind::ShlEq => "ShlEq",
        TokenKind::Shr => "Shr",
        TokenKind::ShrEq => "ShrEq",
        TokenKind::Error(_) => "Error",
        TokenKind::Eof => "Eof",
    }
}

fn trivia_kind_name(k: TriviaKind) -> &'static str {
    match k {
        TriviaKind::Whitespace => "Whitespace",
        TriviaKind::Newline => "Newline",
        TriviaKind::LineComment => "LineComment",
        TriviaKind::DocComment => "DocComment",
        TriviaKind::InnerDocComment => "InnerDocComment",
        TriviaKind::BlockComment => "BlockComment",
    }
}

fn dump_lex_json(src: &str, edition: Edition) -> String {
    let res = lex_with_edition(FileId(0), src, edition);
    let mut out = String::from("{\"tokens\":[");
    for (i, t) in res.tokens.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"k\":");
        json_escape(&mut out, token_kind_name(&t.kind));
        out.push_str(&format!(
            ",\"s\":{},\"e\":{},\"nl\":{}",
            t.span.start,
            t.span.end,
            if t.has_newline_before { "true" } else { "false" }
        ));
        match &t.kind {
            TokenKind::Ident(v) | TokenKind::Label(v) | TokenKind::String(v) => {
                out.push_str(",\"v\":");
                json_escape(&mut out, v);
            }
            TokenKind::RawString { hashes, value } => {
                out.push_str(",\"v\":");
                json_escape(&mut out, value);
                out.push_str(&format!(",\"h\":{hashes}"));
            }
            TokenKind::Int { base, text, suffix } => {
                out.push_str(&format!(",\"b\":\"{base:?}\",\"v\":"));
                json_escape(&mut out, text);
                out.push_str(",\"suf\":");
                json_escape(&mut out, suffix.as_deref().unwrap_or(""));
            }
            TokenKind::Float { text, suffix } => {
                out.push_str(",\"v\":");
                json_escape(&mut out, text);
                out.push_str(",\"suf\":");
                json_escape(&mut out, suffix.as_deref().unwrap_or(""));
            }
            TokenKind::Char(c) | TokenKind::Error(c) => {
                out.push_str(&format!(",\"c\":{}", *c as u32));
            }
            _ => {}
        }
        out.push_str(",\"tr\":[");
        for (ti, tr) in t.leading_trivia.iter().enumerate() {
            if ti > 0 {
                out.push(',');
            }
            out.push_str("{\"k\":");
            json_escape(&mut out, trivia_kind_name(tr.kind));
            out.push_str(&format!(",\"s\":{},\"e\":{}}}", tr.span.start, tr.span.end));
        }
        out.push_str("]}");
    }
    out.push_str("],\"diags\":[");
    for (di, d) in res.diagnostics.as_slice().iter().enumerate() {
        if di > 0 {
            out.push(',');
        }
        let (ds, de) = d.primary_span().map(|s| (s.start, s.end)).unwrap_or((0, 0));
        out.push_str("{\"code\":");
        json_escape(&mut out, d.code.as_ref().map(|c| c.0).unwrap_or(""));
        out.push_str(&format!(",\"s\":{ds},\"e\":{de}}}"));
    }
    out.push_str("]}");
    out
}

fn dump_parse_json(src: &str, edition: Edition) -> String {
    let res = parse_with_edition(FileId(0), src, edition);
    let mut out = String::from("{\"items\":[");
    for (i, it) in res.module.items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let (kind, name) = match &it.kind {
            ItemKind::Fn(f) => ("Fn", f.name.name.as_str()),
            ItemKind::Struct(s) => ("Struct", s.name.name.as_str()),
            ItemKind::Enum(e) => ("Enum", e.name.name.as_str()),
            ItemKind::Trait(t) => ("Trait", t.name.name.as_str()),
            ItemKind::Impl(_) => ("Impl", ""),
            ItemKind::Mod(m) => ("Mod", m.name.name.as_str()),
            ItemKind::Use(_) => ("Use", ""),
            ItemKind::TypeAlias(t) => ("TypeAlias", t.name.name.as_str()),
            ItemKind::Const(c) => ("Const", c.name.name.as_str()),
            ItemKind::Extern(_) => ("ExternFn", ""),
            ItemKind::Capability(c) => ("Capability", c.name.name.as_str()),
            ItemKind::Test(t) => ("Test", t.name.as_str()),
            ItemKind::Error(_) => ("Error", ""),
        };
        out.push_str("{\"kind\":");
        json_escape(&mut out, kind);
        out.push_str(",\"name\":");
        json_escape(&mut out, name);
        out.push_str(&format!(",\"s\":{},\"e\":{}}}", it.span.start, it.span.end));
    }
    out.push_str("],\"diags\":[");
    for (di, d) in res.diagnostics.as_slice().iter().enumerate() {
        if di > 0 {
            out.push(',');
        }
        let (ds, de) = d.primary_span().map(|s| (s.start, s.end)).unwrap_or((0, 0));
        out.push_str("{\"code\":");
        json_escape(&mut out, d.code.as_ref().map(|c| c.0).unwrap_or(""));
        out.push_str(&format!(",\"s\":{ds},\"e\":{de}}}"));
    }
    out.push_str("]}");
    out
}

#[test]
fn z03_oracle_smoke_and_corpus_dump() {
    let sample = "/// doc\n/* a /* b */ c */\npub fn add(a: i32, b: i32) -> i32 { a + b }\n";
    let lex_j = dump_lex_json(sample, Edition::V04);
    assert!(lex_j.contains("\"DocComment\""));
    assert!(lex_j.contains("\"BlockComment\""));
    assert!(lex_j.contains("\"diags\":[]"));
    let parse_j = dump_parse_json(sample, Edition::V04);
    assert!(parse_j.contains("\"kind\":\"Fn\",\"name\":\"add\""));

    // Optional corpus parity run when Z03_SLIMEC is provided.
    let Ok(slimec) = std::env::var("Z03_SLIMEC") else {
        return;
    };
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let list_out = std::process::Command::new("git")
        .args(["-C", root.to_str().expect("utf8 root"), "ls-files", "*.slime"])
        .output()
        .expect("git ls-files");
    assert!(list_out.status.success());
    let files: Vec<String> = String::from_utf8_lossy(&list_out.stdout)
        .lines()
        .filter(|l| !l.is_empty())
        .map(|s| s.to_owned())
        .collect();
    let mut lex_ok = 0usize;
    let mut lex_fail = 0usize;
    let mut lex_samples = Vec::new();
    let mut parse_diag_agree = 0usize;
    let mut parse_diag_mismatch = 0usize;
    let mut parse_samples = Vec::new();
    for rel in &files {
        let abs = root.join(rel);
        let Ok(raw_bytes) = std::fs::read(&abs) else { continue };
        let Ok(src) = String::from_utf8(raw_bytes) else { continue };
        // Determine edition from nearest slime.toml if possible; default V04.
        let mut ed = Edition::V04;
        let mut ed_flag = "0.4";
        let mut dir = abs.parent();
        while let Some(d) = dir {
            let mf = d.join("slime.toml");
            if mf.is_file() {
                if let Ok(txt) = std::fs::read_to_string(&mf) {
                    if txt.contains("edition = \"0.5\"") {
                        ed = Edition::V05;
                        ed_flag = "0.5";
                    }
                }
                break;
            }
            if d == root {
                break;
            }
            dir = d.parent();
        }
        let rust_lex = dump_lex_json(&src, ed);
        let sl_out = std::process::Command::new(&slimec)
            .current_dir(&root).env("SLIME_GRANT_FS_ROOT", &root).args(["lex", "--edition", ed_flag, rel.as_str()])
            .output()
            .expect("run slimec lex");
        let sl_lex = String::from_utf8_lossy(&sl_out.stdout).trim().to_owned();
        if sl_out.status.success() && sl_lex == rust_lex {
            lex_ok += 1;
        } else {
            lex_fail += 1;
            if lex_samples.len() < 10 {
                lex_samples.push(format!("{rel} (rc={})", sl_out.status.code().unwrap_or(-1)));
            }
        }
        let rust_p = dump_parse_json(&src, ed);
        let rust_has_err = !rust_p.contains("\"diags\":[]");
        let sp_out = std::process::Command::new(&slimec)
            .current_dir(&root).env("SLIME_GRANT_FS_ROOT", &root).args(["parse", "--edition", ed_flag, rel.as_str()])
            .output()
            .expect("run slimec parse");
        let sl_has_err = !sp_out.status.success();
        if sl_has_err == rust_has_err {
            parse_diag_agree += 1;
        } else {
            parse_diag_mismatch += 1;
            if parse_samples.len() < 10 {
                parse_samples.push(format!("{rel} (rust_err={rust_has_err}, slime_err={sl_has_err})"));
            }
        }
    }
    println!("Z03_CORPUS_LEX: ok={lex_ok} fail={lex_fail} total={}", lex_ok + lex_fail);
    for s in &lex_samples {
        println!("  LEX_DIFF: {s}");
    }
    println!("Z03_CORPUS_PARSE_VALIDITY: agree={parse_diag_agree} mismatch={parse_diag_mismatch}");
    for s in &parse_samples {
        println!("  PARSE_DIFF: {s}");
    }
    assert_eq!(lex_fail, 0, "lexer parity mismatches found");
}
