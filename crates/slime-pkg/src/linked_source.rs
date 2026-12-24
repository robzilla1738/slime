//! Map the compiler's linked byte offsets back to package source files.

use std::collections::BTreeMap;
use std::ops::Range;

use slime_diagnostics::{Diagnostic, FileId, SourceMap, Span};
use slime_syntax::{lex, token::TokenKind};

use crate::ResolvedPackage;

struct Edit {
    linked: Range<usize>,
    original: Range<usize>,
}

struct Section {
    start: usize,
    end: usize,
    file: FileId,
    edits: Vec<Edit>,
}

impl Section {
    fn original_offset(&self, offset: usize) -> usize {
        let offset = offset.min(self.end);
        let next = self
            .edits
            .partition_point(|edit| edit.linked.start < offset);
        if next == 0 {
            return offset - self.start;
        }
        let edit = &self.edits[next - 1];
        edit.original.end + offset.saturating_sub(edit.linked.end)
    }
}

#[derive(Default)]
pub(crate) struct LinkedSource {
    pub text: String,
    sections: Vec<Section>,
}

impl LinkedSource {
    pub fn append(
        &mut self,
        pkg: &ResolvedPackage,
        source: &str,
        names: &BTreeMap<String, String>,
        sources: Option<&mut SourceMap>,
    ) {
        if !self.text.is_empty() {
            self.text.push_str("\n\n");
        }
        self.text
            .push_str(&format!("// === package `{}` ===\n", pkg.name));
        let start = self.text.len();
        let mut edits = Vec::new();
        let mut cursor = 0;
        if !names.is_empty() {
            let mut protected = false;
            for token in lex(FileId(0), source).tokens {
                if let TokenKind::Ident(name) = &token.kind {
                    if let Some(replacement) = names.get(name).filter(|_| !protected) {
                        let original = token.span.start as usize..token.span.end as usize;
                        self.text.push_str(&source[cursor..original.start]);
                        let from = self.text.len();
                        self.text.push_str(replacement);
                        cursor = original.end;
                        if sources.is_some() {
                            edits.push(Edit {
                                linked: from..self.text.len(),
                                original,
                            });
                        }
                    }
                }
                protected = matches!(
                    token.kind,
                    TokenKind::Dot | TokenKind::At | TokenKind::AtBang
                );
            }
        }
        self.text.push_str(&source[cursor..]);
        if let Some(map) = sources {
            let entry = pkg
                .entry_file
                .strip_prefix(&pkg.root)
                .unwrap_or(&pkg.entry_file);
            let file = map.add_file(
                format!("{}/{}", pkg.name, entry.display()),
                &pkg.entry_source,
            );
            self.sections.push(Section {
                start,
                end: self.text.len(),
                file,
                edits,
            });
        }
    }

    pub fn remap(&self, mut errors: Vec<Diagnostic>) -> Vec<Diagnostic> {
        for error in &mut errors {
            let labels = error.labels.iter_mut().map(|label| &mut label.span);
            let suggestions = error.suggestions.iter_mut().map(|fix| &mut fix.span);
            for span in labels.chain(suggestions) {
                let start = span.start as usize;
                if span.file.is_dummy() {
                    continue;
                }
                if let Some(section) = self.sections.iter().rev().find(|s| start >= s.start) {
                    *span = Span::from_usize(
                        section.file,
                        section.original_offset(start),
                        section.original_offset(span.end as usize),
                    );
                }
            }
        }
        errors
    }
}
