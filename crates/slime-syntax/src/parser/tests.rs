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
