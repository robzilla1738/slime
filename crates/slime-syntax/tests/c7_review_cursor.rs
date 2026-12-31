//! Check lossless source coordinates independently of the scanner's token count.
use slime_diagnostics::FileId;
use slime_syntax::{parse_with_edition, Edition};

#[test]
fn every_byte_belongs_to_one_token_or_trivia_even_during_recovery() {
    for edition in [Edition::V04, Edition::V05] {
        for boundary in [
            "",
            "\n",
            "\r",
            "\r\n",
            "\t  ",
            "/*\nλ*/",
            "// 🪵\r\n",
            "\u{2003}",
            "∎",
            "\0",
        ] {
            for tail in [
                "",
                "fn second() -> i32 { 5 }",
                "fn bad( ,,.}",
                "/* unterminated ζ",
            ] {
                let source = format!("fn a_019() -> i32 {{ 3 }}{boundary}{tail}");
                let result = parse_with_edition(FileId(87), &source, edition);
                let mut offset = 0;
                for token in result.tokens {
                    for trivia in token.leading_trivia {
                        assert_eq!(trivia.span.file, FileId(87));
                        assert_eq!(trivia.span.start, offset);
                        offset += trivia.text.len() as u32;
                        assert_eq!(trivia.span.end, offset);
                        assert_eq!(
                            &source[trivia.span.start as usize..offset as usize],
                            trivia.text
                        );
                    }
                    assert_eq!(token.span.file, FileId(87));
                    assert_eq!(token.span.start, offset, "{source:?}");
                    assert!(token.span.end >= offset);
                    offset = token.span.end;
                    assert!(source.is_char_boundary(offset as usize));
                }
                assert_eq!(offset as usize, source.len());
            }
        }
    }
}

#[test]
fn punctuation_after_identifier_runs_is_still_parsed() {
    for len in [1, 31, 64, 255, 4097] {
        let name = format!("r{}", "X_32".repeat(len));
        let source = format!("fn {name}() -> i32 {{ 1 }}\r\nfn main() -> i32 {{ {name}() + 2 }}");
        for edition in [Edition::V04, Edition::V05] {
            let result = parse_with_edition(FileId(12), &source, edition);
            assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
            assert_eq!(result.module.items.len(), 2);
            let names = result
                .tokens
                .iter()
                .filter(|t| source[t.span.start as usize..t.span.end as usize] == name)
                .count();
            assert_eq!(names, 2);
        }
    }
}
