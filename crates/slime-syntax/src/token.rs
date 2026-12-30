//! Single source of truth for Slime lexical tokens, the keyword table and
//! preserved trivia. Standing owner: `crates/slime-syntax/src/token.rs`;
//! parser and HIR modules must not duplicate token tables.

use slime_diagnostics::Span;

/// Kind of non-semantic lexical trivia preserved for formatting and tooling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TriviaKind {
    /// Horizontal whitespace (` `, `\t`, etc.).
    Whitespace,
    /// Line break (`\n` or `\r\n`).
    Newline,
    /// Single-line comment (`// ...`).
    LineComment,
    /// Outer doc comment (`/// ...`).
    DocComment,
    /// Inner doc comment (`//! ...`).
    InnerDocComment,
    /// Block comment (`/* ... */`, supports nesting).
    BlockComment,
}

/// A preserved trivia slice with exact byte span.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trivia {
    /// Kind of trivia.
    pub kind: TriviaKind,
    /// Byte span in the source file.
    pub span: Span,
    /// Raw text of the trivia.
    pub text: String,
}

impl Trivia {
    /// Returns `true` if this trivia represents any comment form.
    #[inline]
    pub fn is_comment(&self) -> bool {
        matches!(
            self.kind,
            TriviaKind::LineComment
                | TriviaKind::DocComment
                | TriviaKind::InnerDocComment
                | TriviaKind::BlockComment
        )
    }
}

/// Radix of an integer literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IntBase {
    /// Decimal literal (`42`).
    Decimal,
    /// Binary literal (`0b1010`).
    Binary,
    /// Octal literal (`0o755`).
    Octal,
    /// Hexadecimal literal (`0xdead_beef`).
    Hex,
}

impl IntBase {
    /// Radix for parsing the prefix-free digits stored in integer tokens.
    pub const fn radix(self) -> u32 {
        match self {
            Self::Binary => 2,
            Self::Octal => 8,
            Self::Decimal => 10,
            Self::Hex => 16,
        }
    }

    /// Prefix string used when formatting this radix.
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Decimal => "",
            Self::Binary => "0b",
            Self::Octal => "0o",
            Self::Hex => "0x",
        }
    }
}

/// Semantic kind of a Slime lexical token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenKind {
    // Identifiers
    /// Regular identifier (`foo`, `vec2`, `table`).
    Ident(String),
    /// Loop label (`'outer`, `'inner`).
    Label(String),

    // Keywords
    /// `mod`
    Mod,
    /// `use`
    Use,
    /// `pub`
    Pub,
    /// `fn`
    Fn,
    /// `struct`
    Struct,
    /// `enum`
    Enum,
    /// `trait`
    Trait,
    /// `impl`
    Impl,
    /// `type`
    Type,
    /// `capability`
    Capability,
    /// `const`
    Const,
    /// `extern`
    Extern,
    /// `test`
    Test,
    /// `let`
    Let,
    /// `mut`
    Mut,
    /// `take`
    Take,
    /// `if`
    If,
    /// `else`
    Else,
    /// `match`
    Match,
    /// `for`
    For,
    /// `in`
    In,
    /// `while`
    While,
    /// `loop`
    Loop,
    /// `break`
    Break,
    /// `continue`
    Continue,
    /// `return`
    Return,
    /// `defer`
    Defer,
    /// `errdefer`
    ErrDefer,
    /// `assert`
    Assert,
    /// `where`
    Where,
    /// `uses`
    Uses,
    /// `with`
    With,
    /// `self`
    SelfLower,
    /// `Self`
    SelfUpper,
    /// `true`
    True,
    /// `false`
    False,

    // Literals
    /// Integer literal with preserved raw digit text (without radix prefix or suffix) and optional suffix.
    Int {
        /// Literal radix.
        base: IntBase,
        /// Digit text (underscores preserved for lossless formatting).
        text: String,
        /// Optional type suffix such as `u32`, `i64`.
        suffix: Option<String>,
    },
    /// Floating-point literal with preserved raw text and optional suffix (`f32`, `f64`).
    Float {
        /// Numeric text without suffix.
        text: String,
        /// Optional type suffix such as `f32`, `f64`.
        suffix: Option<String>,
    },
    /// Decoded UTF-8 string literal.
    String(String),
    /// Raw string literal (`r"..."` or `r#"..."#`).
    RawString {
        /// Number of `#` delimiters used.
        hashes: u8,
        /// Exact unescaped contents.
        value: String,
    },
    /// Decoded Unicode scalar character literal.
    Char(char),

    // Delimiters
    /// `(`
    LParen,
    /// `)`
    RParen,
    /// `{`
    LBrace,
    /// `}`
    RBrace,
    /// `[`
    LBracket,
    /// `]`
    RBracket,

    // Punctuation
    /// `,`
    Comma,
    /// `;`
    Semi,
    /// `:`
    Colon,
    /// `.`
    Dot,
    /// `..`
    DotDot,
    /// `..=`
    DotDotEq,
    /// `->`
    Arrow,
    /// `=>`
    FatArrow,
    /// `@`
    At,
    /// `@!`
    AtBang,
    /// `?`
    Question,
    /// `_`
    Underscore,

    // Operators
    /// `+`
    Plus,
    /// `+=`
    PlusEq,
    /// `-`
    Minus,
    /// `-=`
    MinusEq,
    /// `*`
    Star,
    /// `*=`
    StarEq,
    /// `/`
    Slash,
    /// `/=`
    SlashEq,
    /// `%`
    Percent,
    /// `%=`
    PercentEq,
    /// `=`
    Eq,
    /// `==`
    EqEq,
    /// `!=`
    BangEq,
    /// `<`
    Lt,
    /// `<=`
    LtEq,
    /// `>`
    Gt,
    /// `>=`
    GtEq,
    /// `!`
    Bang,
    /// `&&`
    AmpAmp,
    /// `||`
    PipePipe,
    /// `&`
    Amp,
    /// `&=`
    AmpEq,
    /// `|`
    Pipe,
    /// `|=`
    PipeEq,
    /// `^`
    Caret,
    /// `^=`
    CaretEq,
    /// `~`
    Tilde,
    /// `<<`
    Shl,
    /// `<<=`
    ShlEq,
    /// `>>`
    Shr,
    /// `>>=`
    ShrEq,

    // Special
    /// Unrecognized character (already diagnosed by the lexer).
    Error(char),
    /// End of file sentinel.
    Eof,
}

impl TokenKind {
    /// Looks up a keyword token kind for an identifier word (exact 36 keywords).
    pub fn keyword(word: &str) -> Option<Self> {
        Some(match word {
            "assert" => Self::Assert,
            "break" => Self::Break,
            "capability" => Self::Capability,
            "const" => Self::Const,
            "continue" => Self::Continue,
            "defer" => Self::Defer,
            "else" => Self::Else,
            "enum" => Self::Enum,
            "errdefer" => Self::ErrDefer,
            "extern" => Self::Extern,
            "false" => Self::False,
            "fn" => Self::Fn,
            "for" => Self::For,
            "if" => Self::If,
            "impl" => Self::Impl,
            "in" => Self::In,
            "let" => Self::Let,
            "loop" => Self::Loop,
            "match" => Self::Match,
            "mod" => Self::Mod,
            "mut" => Self::Mut,
            "pub" => Self::Pub,
            "return" => Self::Return,
            "self" => Self::SelfLower,
            "Self" => Self::SelfUpper,
            "struct" => Self::Struct,
            "take" => Self::Take,
            "test" => Self::Test,
            "trait" => Self::Trait,
            "true" => Self::True,
            "type" => Self::Type,
            "use" => Self::Use,
            "uses" => Self::Uses,
            "where" => Self::Where,
            "while" => Self::While,
            "with" => Self::With,
            _ => return None,
        })
    }

    /// Returns a concise human-readable description for diagnostics.
    pub fn describe(&self) -> &'static str {
        match self {
            Self::Ident(_) => "identifier",
            Self::Label(_) => "loop label",
            Self::Mod => "`mod`",
            Self::Use => "`use`",
            Self::Pub => "`pub`",
            Self::Fn => "`fn`",
            Self::Struct => "`struct`",
            Self::Enum => "`enum`",
            Self::Trait => "`trait`",
            Self::Impl => "`impl`",
            Self::Type => "`type`",
            Self::Capability => "`capability`",
            Self::Const => "`const`",
            Self::Extern => "`extern`",
            Self::Test => "`test`",
            Self::Let => "`let`",
            Self::Mut => "`mut`",
            Self::Take => "`take`",
            Self::If => "`if`",
            Self::Else => "`else`",
            Self::Match => "`match`",
            Self::For => "`for`",
            Self::In => "`in`",
            Self::While => "`while`",
            Self::Loop => "`loop`",
            Self::Break => "`break`",
            Self::Continue => "`continue`",
            Self::Return => "`return`",
            Self::Defer => "`defer`",
            Self::ErrDefer => "`errdefer`",
            Self::Assert => "`assert`",
            Self::Where => "`where`",
            Self::Uses => "`uses`",
            Self::With => "`with`",
            Self::SelfLower => "`self`",
            Self::SelfUpper => "`Self`",
            Self::True => "`true`",
            Self::False => "`false`",
            Self::Int { .. } => "integer literal",
            Self::Float { .. } => "float literal",
            Self::String(_) => "string literal",
            Self::RawString { .. } => "raw string literal",
            Self::Char(_) => "character literal",
            Self::LParen => "`(`",
            Self::RParen => "`)`",
            Self::LBrace => "`{`",
            Self::RBrace => "`}`",
            Self::LBracket => "`[`",
            Self::RBracket => "`]`",
            Self::Comma => "`,`",
            Self::Semi => "`;`",
            Self::Colon => "`:`",
            Self::Dot => "`.`",
            Self::DotDot => "`..`",
            Self::DotDotEq => "`..=`",
            Self::Arrow => "`->`",
            Self::FatArrow => "`=>`",
            Self::At => "`@`",
            Self::AtBang => "`@!`",
            Self::Question => "`?`",
            Self::Underscore => "`_`",
            Self::Plus => "`+`",
            Self::PlusEq => "`+=`",
            Self::Minus => "`-`",
            Self::MinusEq => "`-=`",
            Self::Star => "`*`",
            Self::StarEq => "`*=`",
            Self::Slash => "`/`",
            Self::SlashEq => "`/=`",
            Self::Percent => "`%`",
            Self::PercentEq => "`%=`",
            Self::Eq => "`=`",
            Self::EqEq => "`==`",
            Self::BangEq => "`!=`",
            Self::Lt => "`<`",
            Self::LtEq => "`<=`",
            Self::Gt => "`>`",
            Self::GtEq => "`>=`",
            Self::Bang => "`!`",
            Self::AmpAmp => "`&&`",
            Self::PipePipe => "`||`",
            Self::Amp => "`&`",
            Self::AmpEq => "`&=`",
            Self::Pipe => "`|`",
            Self::PipeEq => "`|=`",
            Self::Caret => "`^`",
            Self::CaretEq => "`^=`",
            Self::Tilde => "`~`",
            Self::Shl => "`<<`",
            Self::ShlEq => "`<<=`",
            Self::Shr => "`>>`",
            Self::ShrEq => "`>>=`",
            Self::Error(_) => "invalid character",
            Self::Eof => "end of file",
        }
    }

    /// Returns `true` if this token can terminate a statement on a newline (spec §1.6).
    pub fn ends_stmt(&self) -> bool {
        matches!(
            self,
            Self::Ident(_)
                | Self::Label(_)
                | Self::Int { .. }
                | Self::Float { .. }
                | Self::String(_)
                | Self::RawString { .. }
                | Self::Char(_)
                | Self::True
                | Self::False
                | Self::SelfLower
                | Self::SelfUpper
                | Self::Return
                | Self::Break
                | Self::Continue
                | Self::RParen
                | Self::RBracket
                | Self::RBrace
                | Self::Question
        )
    }

    /// Returns `true` if this token suppresses newline statement termination when it appears next (spec §1.6).
    pub fn is_continuation(&self) -> bool {
        matches!(
            self,
            Self::Dot
                | Self::Else
                | Self::Where
                | Self::Comma
                | Self::RParen
                | Self::RBracket
                | Self::RBrace
        )
    }
}

/// A single non-trivia token with exact span and attached leading trivia.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    /// Token kind.
    pub kind: TokenKind,
    /// Exact byte span of the token itself (excluding trivia).
    pub span: Span,
    /// Trivia (whitespace, newlines, comments) immediately preceding this token.
    pub leading_trivia: Vec<Trivia>,
    /// Whether at least one line break occurred in `leading_trivia`.
    pub has_newline_before: bool,
}
