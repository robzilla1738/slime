//! Rust text methods missing from the native Slime string API.
use super::Emitter;

#[derive(Default)]
pub(crate) struct TextHelpers {
    first: bool,
    boundary: bool,
    rfind: bool,
}

enum FirstItem {
    Byte,
    Character,
    Segment { scalar: bool },
}

struct FirstTextItem<'a> {
    iter: &'a syn::ExprMethodCall,
    item: FirstItem,
    owned: bool,
}

impl Emitter {
    fn text_view(&self, call: &syn::ExprMethodCall, receiver: &str) -> Option<String> {
        let ty = self.infer_simple_expr_type(&call.receiver)?;
        match self.index.resolve_type_alias(&ty) {
            "str" => Some(receiver.to_owned()),
            "String" if !self.custom_string() => Some(format!("{receiver}.as_str()")),
            _ => None,
        }
    }

    // Recognize the complete chain in one place. A following consumer such
    // as map_or needs the same payload type as the expression we emit.
    fn first_text_chain<'a>(&self, next: &'a syn::ExprMethodCall) -> Option<FirstTextItem<'a>> {
        if next.method != "next" || !next.args.is_empty() || next.turbofish.is_some() {
            return None;
        }
        let syn::Expr::MethodCall(iter) = super::unwrap_parens(&next.receiver) else {
            return None;
        };
        if iter.turbofish.is_some() {
            return None;
        }
        let item = match (iter.method.to_string().as_str(), iter.args.len()) {
            ("chars", 0) => FirstItem::Character,
            ("bytes", 0) => FirstItem::Byte,
            ("split", 1) => {
                let ty = self.infer_simple_expr_type(&iter.args[0])?;
                let scalar = match self.index.resolve_type_alias(&ty) {
                    "str" => false,
                    "char" => true,
                    _ => return None,
                };
                FirstItem::Segment { scalar }
            }
            _ => return None,
        };
        let ty = self.infer_simple_expr_type(&iter.receiver)?;
        let owned = match self.index.resolve_type_alias(&ty) {
            "str" => false,
            "String" if !self.custom_string() => true,
            _ => return None,
        };
        Some(FirstTextItem { iter, item, owned })
    }

    pub(super) fn first_text_type(&self, next: &syn::ExprMethodCall) -> Option<&'static str> {
        Some(match self.first_text_chain(next)?.item {
            FirstItem::Character => "Option<char>",
            FirstItem::Byte => "Option<u8>",
            FirstItem::Segment { .. } => "Option<str>",
        })
    }

    pub(super) fn first_text_item(&mut self, next: &syn::ExprMethodCall) -> Option<String> {
        let FirstTextItem { iter, item, owned } = self.first_text_chain(next)?;
        let mut recv = self.render_expr(&iter.receiver);
        if owned {
            recv = format!("({recv}).as_str()");
        }
        let FirstItem::Segment { scalar } = item else {
            return Some(format!("({recv}).{}().get(0usize)", iter.method));
        };
        let mut sep = self.render_expr(&iter.args[0]);
        if scalar {
            sep = self.text_pattern("split_once", iter, &sep)?;
        }
        self.text_helpers.first = true;
        Some(format!("Some({}_first({recv}, {sep}))", self.text_prefix))
    }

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
        let receiver = self.text_view(call, receiver)?;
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
        if used.first {
            self.out.push_str(&format!(
                r#"
@no_alloc
fn {prefix}_first(text: str, sep: str) -> str from text {{
    if sep.is_empty() {{ return text[..0usize] }}
    match text.find(sep) {{
        Some(at) => text[..at],
        None => text,
    }}
}}
"#
            ));
        }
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

impl Emitter {
    pub(super) fn reverse_predicate(
        &mut self,
        call: &syn::ExprMethodCall,
        receiver: &str,
    ) -> Option<String> {
        if call.method != "rfind" || call.turbofish.is_some() || call.args.len() != 1 {
            return None;
        }
        let syn::Expr::Closure(callback) = super::unwrap_parens(&call.args[0]) else {
            return None;
        };
        let (pat, body) = super::map_or::inline_callback(callback)?;
        let receiver = self.text_view(call, receiver)?;
        self.push_type_scope();
        self.bind_pat_safe_refs_typed(pat, false, Some("char"));
        let binding = self.render_pat(pat);
        let pad = self.indent_str();
        self.indent += 2;
        let test = self.render_bool_expr(body);
        self.indent -= 2;
        self.pop_type_scope();

        // Slime's chars() materializes scalars. Walk UTF-8 continuation
        // bytes separately so Rust callbacks observe original byte offsets.
        let prefix = &self.text_prefix;
        Some(format!(
            r#"({{
{pad}    let {prefix}_text = {receiver}
{pad}    let {prefix}_chars = {prefix}_text.chars()
{pad}    let mut {prefix}_at = {prefix}_text.len()
{pad}    let mut {prefix}_pos = {prefix}_chars.len()
{pad}    let mut {prefix}_found: Option<usize> = None
{pad}    while {prefix}_pos > 0usize {{
{pad}        {prefix}_pos -= 1usize
{pad}        {prefix}_at -= 1usize
{pad}        while ({prefix}_text.as_bytes()[{prefix}_at] & 0xc0u8) == 0x80u8 {{ {prefix}_at -= 1usize }}
{pad}        let {binding} = {prefix}_chars[{prefix}_pos]
{pad}        if ({test}) {{
{pad}            {prefix}_found = Some({prefix}_at)
{pad}            break
{pad}        }}
{pad}    }}
{pad}    {prefix}_found
{pad}}})"#
        ))
    }
}
