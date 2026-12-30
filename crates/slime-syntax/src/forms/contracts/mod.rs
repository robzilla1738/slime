//! Contextual function contract clauses: `requires`, `ensures`, `invariant`, and `decreases`.
//!
//! Zero-cost when unused: functions without a contract clause allocate nothing and
//! format identically to before. Contract keywords remain valid identifiers everywhere
//! outside the header slot between a function's `where` clause and its body `{ ... }`.

use crate::forms::prelude::*;

/// Role of a function contract clause in the verification ladder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContractKind {
    /// Precondition assumed at function entry and verified at callers/counterexamples.
    Requires,
    /// Postcondition verified on every non-trapping return path (`ensures [|out|] expr`).
    Ensures,
    /// Loop invariant proved inductively across a loop (`invariant expr`).
    Invariant,
    /// Loop termination measure strictly decreasing each iteration (`decreases expr`).
    Decreases,
}

impl ContractKind {
    /// Canonical Slime spelling of this contract keyword.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Requires => "requires",
            Self::Ensures => "ensures",
            Self::Invariant => "invariant",
            Self::Decreases => "decreases",
        }
    }

    /// Parses a contextual keyword into a [`ContractKind`].
    pub fn from_keyword(raw: &str) -> Option<Self> {
        match raw {
            "requires" => Some(Self::Requires),
            "ensures" => Some(Self::Ensures),
            "invariant" => Some(Self::Invariant),
            "decreases" => Some(Self::Decreases),
            _ => None,
        }
    }
}

/// Single contract clause attached to a [`FnItem`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContractClause {
    /// Role of this clause (`requires`, `ensures`, `invariant`, or `decreases`).
    pub kind: ContractKind,
    /// Optional return-value binder on `ensures |out| expr`.
    pub binder: Option<Ident>,
    /// Specification expression (boolean for `requires`/`ensures`/`invariant`, measure for `decreases`).
    pub expr: Expr,
    /// Full source span covering the keyword through the end of the expression.
    pub span: Span,
}

impl<'a> Parser<'a> {
    /// Parses zero or more trailing `requires`, `ensures`, `invariant`, or `decreases`
    /// clauses after a function signature's `where` clause and before its body.
    pub(crate) fn parse_contract_clauses(&mut self) -> Vec<ContractClause> {
        let mut clauses = Vec::new();
        while let TokenKind::Ident(name) = self.cur_kind() {
            let Some(kind) = ContractKind::from_keyword(name) else {
                break;
            };
            clauses.push(self.parse_contract_clause(kind));
        }
        clauses
    }

    fn parse_contract_clause(&mut self, kind: ContractKind) -> ContractClause {
        let kw_tok = self.bump();
        let start = kw_tok.span;
        let binder = self.parse_contract_binder(kind);

        if self.at_eof()
            || matches!(
                self.cur_kind(),
                TokenKind::LBrace | TokenKind::RBrace | TokenKind::Semi
            )
            || self.starts_next_contract_clause()
        {
            self.error_msg(
                "E0217",
                format!("expected expression after `{}` contract clause", kind.as_str()),
                self.cur_span(),
            );
            let expr = Expr {
                kind: ExprKind::Error,
                span: self.cur_span(),
            };
            return ContractClause {
                kind,
                binder,
                expr,
                span: start.merge(self.prev_span()),
            };
        }

        let expr = self.parse_expr(false);
        let span = start.merge(expr.span);
        ContractClause {
            kind,
            binder,
            expr,
            span,
        }
    }

    fn starts_next_contract_clause(&self) -> bool {
        let TokenKind::Ident(s) = self.cur_kind() else {
            return false;
        };
        if ContractKind::from_keyword(s).is_none() {
            return false;
        }
        // Only treat a contract keyword as starting the next clause when the
        // following token cannot continue an identifier expression (so e.g.
        // `requires ensures >= 0` parses `ensures` as a variable name).
        match self.peek_at(1).map(|t| &t.kind) {
            None
            | Some(TokenKind::LBrace)
            | Some(TokenKind::RBrace)
            | Some(TokenKind::Semi) => true,
            Some(
                TokenKind::EqEq
                | TokenKind::BangEq
                | TokenKind::Lt
                | TokenKind::LtEq
                | TokenKind::Gt
                | TokenKind::GtEq
                | TokenKind::Plus
                | TokenKind::Minus
                | TokenKind::Star
                | TokenKind::Slash
                | TokenKind::Percent
                | TokenKind::Amp
                | TokenKind::AmpAmp
                | TokenKind::PipePipe
                | TokenKind::Caret
                | TokenKind::Shl
                | TokenKind::Shr
                | TokenKind::Dot
                | TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::Question,
            ) => false,
            Some(_) => true,
        }
    }

    fn parse_contract_binder(&mut self, kind: ContractKind) -> Option<Ident> {
        if self.check(&TokenKind::PipePipe) {
            let tok = self.bump();
            self.error_msg(
                "E0217",
                format!(
                    "expected return binder identifier between `|...|` in `{}`",
                    kind.as_str()
                ),
                tok.span,
            );
            return None;
        }
        if !self.check(&TokenKind::Pipe) {
            return None;
        }
        let open = self.bump();
        if kind != ContractKind::Ensures {
            let mut end = open.span;
            while !self.check(&TokenKind::Pipe) && !self.at_eof() && !self.cur_has_newline() {
                end = self.bump().span;
            }
            if let Some(close) = self.eat(&TokenKind::Pipe) {
                end = close.span;
            }
            self.error_msg(
                "E0217",
                format!(
                    "`{}` cannot declare a return binder `|...|` (only `ensures` binds a return value)",
                    kind.as_str()
                ),
                open.span.merge(end),
            );
            return None;
        }
        if self.check(&TokenKind::Pipe) {
            let close = self.bump();
            self.error_msg(
                "E0217",
                "expected return binder identifier between `|...|` in `ensures`",
                open.span.merge(close.span),
            );
            return None;
        }
        let ident = self.expect_ident(" for `ensures` return binder");
        if self.eat(&TokenKind::Comma).is_some() {
            let mut bad_end = self.prev_span();
            while !self.check(&TokenKind::Pipe) && !self.at_eof() && !self.cur_has_newline() {
                bad_end = self.bump().span;
            }
            self.error_msg(
                "E0217",
                "`ensures` accepts at most one return binder `|out|`",
                open.span.merge(bad_end),
            );
        }
        let _ = self.expect(&TokenKind::Pipe, " to close `ensures` return binder");
        ident
    }
}
