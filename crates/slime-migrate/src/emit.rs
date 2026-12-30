//! Shared emitter state for translating a parsed Rust AST into readable Slime source text.

use crate::comments::{CommentCursor, SourceComment};
use crate::keywords::MigrateDiag;
use crate::safety::SafetyObligation;
use std::collections::BTreeSet;

/// Per-function translation record used for exact coverage reporting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnRecord {
    /// Qualified function or test name within the module.
    pub name: String,
    /// 1-based line number in the original Rust source file.
    pub line: usize,
    /// True when the function carried `#[test]` or lived in a test module/file.
    pub is_test: bool,
    /// True when translated with zero `M_*` manual-review diagnostics.
    pub clean: bool,
    /// Exact diagnostic codes triggered inside this function (empty when `clean`).
    pub diag_codes: Vec<String>,
}

/// Active emission context shared across item, statement, and expression emitters.
pub struct Emitter {
    /// Output Slime buffer.
    pub out: String,
    /// Current nesting depth (4 spaces per level).
    pub indent: usize,
    /// Source comment stream for exact comment preservation.
    pub comments: CommentCursor,
    /// Collected manual-review diagnostics.
    pub diagnostics: Vec<MigrateDiag>,
    /// Collected `unsafe` / FFI safety obligations.
    pub obligations: Vec<SafetyObligation>,
    /// Per-function translation outcomes.
    pub fn_records: Vec<FnRecord>,
    /// Names of local `macro_rules!` expanded out of the AST.
    pub macros_expanded: usize,
    /// True when any `unsafe`, `extern "C"`, or raw pointer construct was seen.
    pub uses_trusted: bool,
    /// Current `impl` target type name (used to substitute `Self` where helpful).
    pub self_ty_name: Option<String>,
    /// Active function name (for attributing diagnostics & obligations).
    pub current_fn: Option<String>,
    /// Diagnostic index marking the start of the active function body.
    pub current_fn_diag_start: usize,
    /// Running counter for unique `@slime-obligation` ids.
    pub obligation_counter: usize,
    /// True when translating inside a `#[cfg(test)]` module or test file.
    pub in_test_context: bool,
    /// True when translating inside a trait declaration body.
    pub in_trait: bool,
    /// Type names declared in this module that are marked `view struct`.
    pub view_types: BTreeSet<String>,
}

impl Emitter {
    /// Creates an emitter primed with `src` comments.
    pub fn new(src: &str, in_test_context: bool) -> Self {
        Self {
            out: String::with_capacity(src.len()),
            indent: 0,
            comments: CommentCursor::scan(src),
            diagnostics: Vec::new(),
            obligations: Vec::new(),
            fn_records: Vec::new(),
            macros_expanded: 0,
            uses_trusted: false,
            self_ty_name: None,
            current_fn: None,
            current_fn_diag_start: 0,
            obligation_counter: 0,
            in_test_context,
            in_trait: false,
            view_types: BTreeSet::new(),
        }
    }

    /// Returns the indentation prefix string for the current depth.
    pub fn indent_str(&self) -> String {
        "    ".repeat(self.indent)
    }

    /// Writes `indent_str()` to the output buffer.
    pub fn write_indent(&mut self) {
        for _ in 0..self.indent {
            self.out.push_str("    ");
        }
    }

    /// Records a manual-review diagnostic attributed to the current function when active.
    pub fn flag(&mut self, code: &str, line: usize, message: impl Into<String>) {
        self.diagnostics.push(MigrateDiag::new(
            code,
            line,
            self.current_fn.as_deref(),
            message,
        ));
    }

    /// Emits comments that appeared before `line` in the original source.
    pub fn flush_comments_before(&mut self, line: usize, include_doc: bool) {
        if line == 0 {
            return;
        }
        let comments = self.comments.take_before(line, include_doc);
        self.emit_comment_list(&comments);
    }

    /// Emits any trailing comment on `line` at the end of the current output line.
    pub fn flush_trailing_comment(&mut self, line: usize) {
        if line == 0 {
            return;
        }
        let trailing = self.comments.take_trailing(line);
        for c in trailing {
            self.out.push(' ');
            self.out.push_str(&c.text);
        }
    }

    /// Emits a list of preserved comments at the current indentation.
    pub fn emit_comment_list(&mut self, comments: &[SourceComment]) {
        for c in comments {
            for part in c.text.lines() {
                self.write_indent();
                self.out.push_str(part);
                self.out.push('\n');
            }
        }
    }

    /// Emits any remaining trailing comments at EOF.
    pub fn flush_eof_comments(&mut self) {
        let rest = self.comments.take_remaining();
        if !rest.is_empty() {
            if !self.out.ends_with('\n') && !self.out.is_empty() {
                self.out.push('\n');
            }
            self.emit_comment_list(&rest);
        }
    }

    /// Records the start of a function or test for per-function accounting.
    pub fn begin_fn(&mut self, name: String) {
        self.current_fn = Some(name);
        self.current_fn_diag_start = self.diagnostics.len();
    }

    /// Finalizes the active function record with its exact diagnostic codes.
    pub fn end_fn(&mut self, name: String, line: usize, is_test: bool) {
        let mut codes: Vec<String> = self.diagnostics[self.current_fn_diag_start..]
            .iter()
            .map(|d| d.code.clone())
            .collect();
        codes.sort();
        codes.dedup();
        self.fn_records.push(FnRecord {
            name,
            line,
            is_test,
            clean: codes.is_empty(),
            diag_codes: codes,
        });
        self.current_fn = None;
    }

    /// Records and emits safety obligations as `@slime-obligation(...)` comments.
    pub fn emit_obligations(&mut self, obs: Vec<SafetyObligation>) {
        if obs.is_empty() {
            return;
        }
        self.uses_trusted = true;
        let indent = self.indent_str();
        for ob in obs {
            self.out.push_str(&ob.to_slime_comment(&indent));
            self.obligations.push(ob);
        }
    }
}
