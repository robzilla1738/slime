//! Formatting for literals.

use super::*;

impl Formatter {
    pub(super) fn fmt_literal(&mut self, lit: &Literal) {
        match lit {
            Literal::Int { base, text, suffix } => {
                self.out.push_str(base.prefix());
                self.out.push_str(text);
                if let Some(s) = suffix {
                    self.out.push_str(s);
                }
            }
            Literal::Float { text, suffix } => {
                self.out.push_str(text);
                if let Some(s) = suffix {
                    self.out.push_str(s);
                }
            }
            Literal::String(s) => write_escaped_string(&mut self.out, s),
            Literal::RawString { hashes, value } => {
                self.out.push('r');
                for _ in 0..*hashes {
                    self.out.push('#');
                }
                self.out.push('"');
                self.out.push_str(value);
                self.out.push('"');
                for _ in 0..*hashes {
                    self.out.push('#');
                }
            }
            Literal::Char(c) => write_escaped_char(&mut self.out, *c),
            Literal::Bool(b) => self.out.push_str(if *b { "true" } else { "false" }),
        }
    }

}
