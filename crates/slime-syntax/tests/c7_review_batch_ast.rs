//! Cross-check parser recovery and lossless trivia at UTF-8 edit boundaries.
use slime_diagnostics::FileId;
use slime_syntax::token::TriviaKind;
use slime_syntax::{lex_with_edition, parse_ast_with_edition, parse_with_edition, Edition};

const FILE: FileId = FileId(917);

fn check_both(source: &str, edition: Edition) {
    let ast = parse_ast_with_edition(FILE, source, edition);
    let full = parse_with_edition(FILE, source, edition);
    assert_eq!(ast.module, full.module, "{edition} {source:?}");
    assert_eq!(ast.diagnostics, full.diagnostics, "{edition} {source:?}");
    assert_eq!(full.tokens, lex_with_edition(FILE, source, edition).tokens);
    let mut rebuilt = String::new();
    for token in full.tokens {
        let start = rebuilt.len();
        for trivia in token.leading_trivia {
            assert_eq!(trivia.span.file, FILE);
            assert_eq!(trivia.span.start as usize, rebuilt.len());
            rebuilt.push_str(&trivia.text);
            assert_eq!(trivia.span.end as usize, rebuilt.len());
        }
        assert_eq!(token.span.file, FILE);
        assert_eq!(token.span.start as usize, rebuilt.len());
        assert_eq!(
            token.has_newline_before,
            rebuilt[start..].contains(['\r', '\n'])
        );
        rebuilt.push_str(&source[token.span.start as usize..token.span.end as usize]);
    }
    assert_eq!(rebuilt, source);
}

#[test]
fn interleaved_doc_and_plain_comments_attach_to_the_same_items() {
    let src = "//! α\r\n//// plain\n/// one\r/* x /*y*/ z */\u{a0}/// two\nfn f() {}\t//尾";
    for edition in [Edition::V04, Edition::V05] {
        check_both(src, edition);
        let full = parse_with_edition(FILE, src, edition);
        assert_eq!(full.module.inner_docs, ["α"]);
        assert_eq!(full.module.items[0].docs, ["one", "two"]);
        use TriviaKind::*;
        let kinds: Vec<_> = full.tokens[0]
            .leading_trivia
            .iter()
            .map(|t| t.kind)
            .collect();
        assert_eq!(
            kinds,
            [
                InnerDocComment,
                Newline,
                LineComment,
                Newline,
                DocComment,
                Newline,
                BlockComment,
                Whitespace,
                DocComment,
                Newline,
            ]
        );
        let eof = full.tokens.last().expect("lossless parser retains EOF");
        assert_eq!(eof.leading_trivia[1].text, "//尾");
    }
}

#[test]
fn every_utf8_prefix_of_ambiguous_syntax_keeps_recovery_and_newlines() {
    for edition in [Edition::V04, Edition::V05] {
        for input in [
            "fn f() { let v = 3i32 /* a\r/* β */z */.Next \n v }",
            "fn f(v: Vec<Vec<i32>>) -> i32 { v[0][0] >> 1 }",
            "//! 文\r\nfn x() { \"α{value /* β */}\" } // tail\t",
            "////\n/// docs\r\nfn f(,) { .Ok(\0) } /* outer /* inner */",
            "fn f() { r##\"/* text */\"## }\n/// unfinished",
        ] {
            for end in input.char_indices().map(|(i, _)| i).chain([input.len()]) {
                check_both(&input[..end], edition);
            }
        }
    }
}
