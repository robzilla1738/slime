use super::*;
use crate::{lex, Edition};

fn needs_drop<T>(_: &T) -> bool {
    std::mem::needs_drop::<T>()
}

#[test]
fn advancing_does_not_duplicate_lexer_storage() {
    let file = FileId(123);
    let source = "/// Read me\n  sample_name /* nested /* block */ */ >> \n";
    let lexed = lex(file, source);
    let mut parser = Parser::new(file, source, &lexed.tokens, lexed.diagnostics, Edition::V04);
    let id = parser.bump();
    let TokenKind::Ident(name) = &lexed.tokens[0].kind else {
        panic!("identifier")
    };
    assert!(matches!(&id.kind, TokenKind::Ident(read) if read.as_ptr() == name.as_ptr()));
    assert_eq!(id.span, lexed.tokens[0].span);
    assert!(!needs_drop(&id));
    assert!(parser.last_ended_stmt);

    let shift = lexed.tokens[1].span;
    let first = parser.eat_type_gt().expect("first angle");
    assert_eq!(first, Span::new(file, shift.start, shift.start + 1));
    let second = parser.expect(&TokenKind::Gt, "type").expect("second angle");
    assert_eq!(second.span, Span::new(file, shift.start + 1, shift.end));
    assert!(matches!(second.kind, TokenKind::Gt));
    assert!(!parser.last_ended_stmt && parser.cur_has_newline());
    assert_eq!(parser.bump().span, parser.bump().span);
    assert!(parser.at_eof());
    assert_eq!(lexed.tokens, lex(file, source).tokens);
}

#[test]
fn mixed_trivia_preserves_byte_offsets_at_ascii_token_boundaries() {
    let source = "name_0\u{2003} \t// λ\r\n/// Ω\r\t_2é";
    let result = lex(FileId(17), source);
    let first = &result.tokens[0];
    let second = &result.tokens[1];
    assert!(matches!(&first.kind, TokenKind::Ident(s) if s == "name_0"));
    assert!(matches!(&second.kind, TokenKind::Ident(s) if s == "_2"));
    assert!(second.has_newline_before);
    let mut offset = first.span.end as usize;
    for (trivia, (kind, text)) in second.leading_trivia.iter().zip([
        (TriviaKind::Whitespace, "\u{2003} \t"),
        (TriviaKind::LineComment, "// λ"),
        (TriviaKind::Newline, "\r\n"),
        (TriviaKind::DocComment, "/// Ω"),
        (TriviaKind::Newline, "\r"),
        (TriviaKind::Whitespace, "\t"),
    ]) {
        assert_eq!(trivia.kind, kind);
        assert_eq!(trivia.text, text);
        assert_eq!(
            trivia.span,
            Span::from_usize(FileId(17), offset, offset + text.len())
        );
        offset += text.len();
    }
    assert_eq!(second.leading_trivia.len(), 6);
    assert_eq!(
        second.span,
        Span::from_usize(FileId(17), offset, offset + 2)
    );
    assert_eq!(
        result.tokens[2].span,
        Span::from_usize(FileId(17), offset + 2, source.len())
    );
    assert!(result.diagnostics.has_errors());
}
