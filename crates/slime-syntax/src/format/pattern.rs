//! Formatting for patterns and struct pattern fields.

use super::*;

impl Formatter {
    pub(super) fn fmt_pattern(&mut self, pat: &Pattern) {
        match &pat.kind {
            PatternKind::Wildcard => self.out.push('_'),
            PatternKind::Ident {
                is_mut,
                name,
                subpattern,
            } => {
                if *is_mut {
                    self.out.push_str("mut ");
                }
                self.out.push_str(&name.name);
                if let Some(sub) = subpattern {
                    self.out.push_str(" @ ");
                    self.fmt_pattern(sub);
                }
            }
            PatternKind::Literal { lit, negated } => {
                if *negated {
                    self.out.push('-');
                }
                self.fmt_literal(lit);
            }
            PatternKind::Range {
                start,
                end,
                inclusive,
            } => {
                if let Some(s) = start {
                    self.fmt_pattern(s);
                }
                self.out.push_str(if *inclusive { "..=" } else { ".." });
                if let Some(e) = end {
                    self.fmt_pattern(e);
                }
            }
            PatternKind::Path(p) => self.fmt_path(p),
            PatternKind::EnumShorthand { name, payload } => {
                self.out.push('.');
                self.out.push_str(&name.name);
                match payload {
                    EnumPatPayload::Unit => {}
                    EnumPatPayload::Tuple(fields) => {
                        self.out.push('(');
                        for (i, f) in fields.iter().enumerate() {
                            if i > 0 {
                                self.out.push_str(", ");
                            }
                            self.fmt_pattern(f);
                        }
                        self.out.push(')');
                    }
                    EnumPatPayload::Struct { fields, has_rest } => {
                        self.fmt_struct_pat_fields(fields, *has_rest);
                    }
                }
            }
            PatternKind::TupleStruct { path, fields } => {
                self.fmt_path(path);
                self.out.push('(');
                for (i, f) in fields.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.fmt_pattern(f);
                }
                self.out.push(')');
            }
            PatternKind::Struct {
                path,
                fields,
                has_rest,
            } => {
                self.fmt_path(path);
                self.fmt_struct_pat_fields(fields, *has_rest);
            }
            PatternKind::Tuple(elems) => {
                self.out.push('(');
                for (i, el) in elems.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.fmt_pattern(el);
                }
                if elems.len() == 1 {
                    self.out.push(',');
                }
                self.out.push(')');
            }
            PatternKind::Slice(elems) => {
                self.out.push('[');
                for (i, el) in elems.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.fmt_pattern(el);
                }
                self.out.push(']');
            }
            PatternKind::Or(alts) => {
                for (i, a) in alts.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(" | ");
                    }
                    self.fmt_pattern(a);
                }
            }
            PatternKind::Error => self.out.push_str("/* error pat */"),
        }
    }

    pub(super) fn fmt_struct_pat_fields(&mut self, fields: &[StructPatField], has_rest: bool) {
        self.out.push_str(" { ");
        for (i, f) in fields.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            if f.is_mut {
                self.out.push_str("mut ");
            }
            self.out.push_str(&f.name.name);
            if let Some(p) = &f.pattern {
                self.out.push_str(": ");
                self.fmt_pattern(p);
            }
        }
        if has_rest {
            if !fields.is_empty() {
                self.out.push_str(", ");
            }
            self.out.push_str("..");
        }
        self.out.push_str(" }");
    }
}
