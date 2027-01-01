//! Rust text methods missing from the native Slime string API.
use super::Emitter;

#[derive(Default)]
pub(crate) struct TextHelpers {
    boundary: bool,
    rfind: bool,
}

impl Emitter {
    pub(super) fn text_offset_call(
        &mut self,
        method: &str,
        call: &syn::ExprMethodCall,
        receiver: &str,
        argument: &str,
    ) -> Option<String> {
        if !matches!(method, "is_char_boundary" | "rfind") || call.turbofish.is_some() {
            return None;
        }
        let ty = self.infer_simple_expr_type(&call.receiver)?;
        let receiver = match self.index.resolve_type_alias(&ty) {
            "str" => receiver.to_owned(),
            "String" if !self.custom_string() => format!("{receiver}.as_str()"),
            _ => return None,
        };
        let prefix = &self.text_prefix;
        if method == "is_char_boundary" {
            self.text_helpers.boundary = true;
            return Some(format!("{prefix}_boundary({receiver}, {argument})"));
        }

        let pattern = self.infer_simple_expr_type(call.args.first()?)?;
        let needle = match self.index.resolve_type_alias(&pattern) {
            "str" => argument.to_owned(),
            "String" if !self.custom_string() => format!("{argument}.as_str()"),
            "char" => self.text_pattern("rfind", call, argument)?,
            _ => return None,
        };
        self.text_helpers.rfind = true;
        Some(format!("{prefix}_rfind({receiver}, {needle})"))
    }

    pub(crate) fn emit_text_helpers(&mut self) {
        let used = std::mem::take(&mut self.text_helpers);
        let prefix = &self.text_prefix;
        if used.boundary {
            self.out.push_str(&format!(
                r#"
@no_alloc
fn {prefix}_boundary(text: str, index: usize) -> bool {{
    if index >= text.len() {{ return index == text.len() }}
    (text.as_bytes()[index] & 0xc0u8) != 0x80u8
}}
"#
            ));
        }
        if used.rfind {
            // Valid UTF-8 needles cannot start inside a continuation byte.
            self.out.push_str(&format!(
                r#"
@no_alloc
fn {prefix}_rfind(text: str, needle: str) -> Option<usize> {{
    let bytes = text.as_bytes()
    let query = needle.as_bytes()
    if query.len() > bytes.len() {{ return None }}
    let mut start = bytes.len() - query.len()
    loop {{
        let mut n = 0usize
        while n < query.len() && bytes[start + n] == query[n] {{ n += 1usize }}
        if n == query.len() {{ return Some(start) }}
        if start == 0usize {{ return None }}
        start -= 1usize
    }}
}}
"#
            ));
        }
    }
}
