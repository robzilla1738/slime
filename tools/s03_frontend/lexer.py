"""Clean-room Slime lexer derived from docs/spec/01-grammar-and-types.md §1."""

from __future__ import annotations

from dataclasses import dataclass

KEYWORDS: frozenset[str] = frozenset(
    {
        "Self", "assert", "break", "capability", "const", "continue", "defer",
        "else", "enum", "errdefer", "extern", "false", "fn", "for", "if",
        "impl", "in", "let", "loop", "match", "mod", "mut", "pub", "return",
        "self", "struct", "take", "test", "trait", "true", "type", "use",
        "uses", "where", "while", "with",
    }
)

MULTI_OPS: tuple[str, ...] = (
    "<<=", ">>=", "..=", "...",
    "->", "=>", "==", "!=", "<=", ">=", "&&", "||",
    "<<", ">>", "..", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "::",
)

SINGLE_OPS: frozenset[str] = frozenset("(){}[];:,.+-*/%&|^!<>?=@#~")

INT_SUFFIXES: frozenset[str] = frozenset(
    {"i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize"}
)
FLOAT_SUFFIXES: frozenset[str] = frozenset({"f32", "f64"})


@dataclass(frozen=True)
class Diagnostic:
    code: str
    message: str
    line: int
    col: int


@dataclass(frozen=True)
class Token:
    kind: str  # KW, IDENT, INT, FLOAT, STR, BYTESTR, CHAR, OP, EOF
    text: str
    line: int
    col: int
    start: int
    end: int


def _is_ident_start(ch: str) -> bool:
    return ch == "_" or ch.isalpha()


def _is_ident_cont(ch: str) -> bool:
    return ch == "_" or ch.isalnum()


def lex(source: str) -> tuple[list[Token], list[Diagnostic]]:
    tokens: list[Token] = []
    diags: list[Diagnostic] = []
    n = len(source)
    i = 0
    line = 1
    col = 1

    def advance(k: int = 1) -> None:
        nonlocal i, line, col
        for _ in range(k):
            if i >= n:
                return
            if source[i] == "\n":
                line += 1
                col = 1
            else:
                col += 1
            i += 1

    while i < n:
        ch = source[i]
        if ch in " \t\r\n":
            advance()
            continue

        # Line comment
        if ch == "/" and i + 1 < n and source[i + 1] == "/":
            while i < n and source[i] != "\n":
                advance()
            continue

        # Nested block comment
        if ch == "/" and i + 1 < n and source[i + 1] == "*":
            sl, sc = line, col
            advance(2)
            depth = 1
            while i < n and depth > 0:
                if source[i] == "/" and i + 1 < n and source[i + 1] == "*":
                    depth += 1
                    advance(2)
                elif source[i] == "*" and i + 1 < n and source[i + 1] == "/":
                    depth -= 1
                    advance(2)
                else:
                    advance()
            if depth != 0:
                diags.append(Diagnostic("E0002", "unterminated block comment", sl, sc))
            continue

        start, sl, sc = i, line, col

        # Raw strings r#"..."# / br#"..."#
        if ch == "r" and i + 1 < n and source[i + 1] in '#"':
            advance()
            hashes = 0
            while i < n and source[i] == "#":
                hashes += 1
                advance()
            if i < n and source[i] == '"':
                advance()
                closer = '"' + ("#" * hashes)
                end_idx = source.find(closer, i)
                if end_idx < 0:
                    diags.append(Diagnostic("E0002", "unterminated raw string", sl, sc))
                    advance(n - i)
                else:
                    advance(end_idx + len(closer) - i)
                    tokens.append(Token("STR", source[start:i], sl, sc, start, i))
                continue
            i, line, col = start, sl, sc

        # Byte string b"..." / byte char b'...' / raw byte string br#"..."#
        if ch == "b" and i + 1 < n and source[i + 1] in ('"', "'", "r"):
            if source[i + 1] == "r":
                advance(2)
                hashes = 0
                while i < n and source[i] == "#":
                    hashes += 1
                    advance()
                if i < n and source[i] == '"':
                    advance()
                    closer = '"' + ("#" * hashes)
                    end_idx = source.find(closer, i)
                    if end_idx < 0:
                        diags.append(Diagnostic("E0002", "unterminated raw byte string", sl, sc))
                        advance(n - i)
                    else:
                        advance(end_idx + len(closer) - i)
                        tokens.append(Token("BYTESTR", source[start:i], sl, sc, start, i))
                    continue
                i, line, col = start, sl, sc
            elif source[i + 1] == '"':
                advance(2)
                closed = False
                while i < n:
                    if source[i] == "\\":
                        advance(2 if i + 1 < n else 1)
                    elif source[i] == '"':
                        advance()
                        closed = True
                        break
                    else:
                        advance()
                if not closed:
                    diags.append(Diagnostic("E0002", "unterminated byte string", sl, sc))
                else:
                    tokens.append(Token("BYTESTR", source[start:i], sl, sc, start, i))
                continue
            elif source[i + 1] == "'":
                advance(2)
                closed = False
                while i < n:
                    if source[i] == "\\":
                        advance(2 if i + 1 < n else 1)
                    elif source[i] == "'":
                        advance()
                        closed = True
                        break
                    elif source[i] == "\n":
                        break
                    else:
                        advance()
                if not closed:
                    diags.append(Diagnostic("E0002", "unterminated byte literal", sl, sc))
                else:
                    tokens.append(Token("INT", source[start:i], sl, sc, start, i))
                continue

        # Normal string (incl. Edition 0.5 interpolation)
        if ch == '"':
            advance()
            closed = False
            while i < n:
                if source[i] == "\\":
                    advance(2 if i + 1 < n else 1)
                elif source[i] == '"':
                    advance()
                    closed = True
                    break
                else:
                    advance()
            if not closed:
                diags.append(Diagnostic("E0002", "unterminated string literal", sl, sc))
            else:
                tokens.append(Token("STR", source[start:i], sl, sc, start, i))
            continue

        # Char literal
        if ch == "'":
            advance()
            closed = False
            while i < n:
                if source[i] == "\\":
                    advance(2 if i + 1 < n else 1)
                elif source[i] == "'":
                    advance()
                    closed = True
                    break
                elif source[i] == "\n":
                    break
                else:
                    advance()
            if not closed:
                diags.append(Diagnostic("E0002", "unterminated char literal", sl, sc))
            else:
                tokens.append(Token("CHAR", source[start:i], sl, sc, start, i))
            continue

        # Identifier / Keyword
        if _is_ident_start(ch):
            while i < n and _is_ident_cont(source[i]):
                advance()
            txt = source[start:i]
            kind = "KW" if txt in KEYWORDS else "IDENT"
            tokens.append(Token(kind, txt, sl, sc, start, i))
            continue

        # Numeric literal
        if ch.isdigit():
            is_float = False
            if ch == "0" and i + 1 < n and source[i + 1] in "xXbBoO":
                advance(2)
                while i < n and (source[i].isalnum() or source[i] == "_"):
                    advance()
            else:
                while i < n and (source[i].isdigit() or source[i] == "_"):
                    advance()
                if (
                    i < n
                    and source[i] == "."
                    and i + 1 < n
                    and source[i + 1].isdigit()
                ):
                    is_float = True
                    advance()
                    while i < n and (source[i].isdigit() or source[i] == "_"):
                        advance()
                if i < n and source[i] in "eE":
                    is_float = True
                    advance()
                    if i < n and source[i] in "+-":
                        advance()
                    while i < n and (source[i].isdigit() or source[i] == "_"):
                        advance()
            if i < n and _is_ident_start(source[i]):
                suf_start = i
                while i < n and _is_ident_cont(source[i]):
                    advance()
                suf = source[suf_start:i]
                if suf in FLOAT_SUFFIXES:
                    is_float = True
                elif suf not in INT_SUFFIXES:
                    diags.append(Diagnostic("E0001", f"unknown numeric suffix `{suf}`", sl, sc))
            tokens.append(Token("FLOAT" if is_float else "INT", source[start:i], sl, sc, start, i))
            continue

        # Multi-character operators
        matched = None
        for op in MULTI_OPS:
            if source.startswith(op, i):
                matched = op
                break
        if matched is not None:
            advance(len(matched))
            if matched == "::":
                diags.append(Diagnostic("E0008", "use `.` instead of `::` as path separator", sl, sc))
            tokens.append(Token("OP", matched, sl, sc, start, i))
            continue

        if ch in SINGLE_OPS:
            advance()
            tokens.append(Token("OP", ch, sl, sc, start, i))
            continue

        advance()
        diags.append(Diagnostic("E0001", f"unexpected character {ch!r}", sl, sc))

    tokens.append(Token("EOF", "", line, col, n, n))
    return tokens, diags
