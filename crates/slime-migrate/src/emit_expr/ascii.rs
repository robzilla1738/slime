//! On both primitive types the ASCII predicates classify the scalar
//! number. Never narrow a Unicode scalar to a byte.
use super::Emitter;

impl Emitter {
    pub(super) fn ascii_test(
        &self,
        call: &syn::ExprMethodCall,
        method: &str,
        receiver: &str,
    ) -> Option<String> {
        if !method.starts_with("is_ascii") {
            return None;
        }
        let ty = self.infer_simple_expr_type(&call.receiver)?;
        if !matches!(self.index.resolve_type_alias(&ty), "u8" | "char") {
            return None;
        }
        let cp = self.fresh_slice_tmp("_ascii", &[]);
        let range = |lo: u8, hi: u8| format!("({cp} >= {lo}u32 && {cp} <= {hi}u32)");
        let digit = || range(b'0', b'9');
        let alpha = || format!("{} || {}", range(b'A', b'Z'), range(b'a', b'z'));
        let test = match method {
            "is_ascii" => format!("{cp} <= 127u32"),
            "is_ascii_control" => format!("{cp} < 32u32 || {cp} == 127u32"),
            "is_ascii_digit" => digit(),
            "is_ascii_lowercase" => range(b'a', b'z'),
            "is_ascii_uppercase" => range(b'A', b'Z'),
            "is_ascii_alphabetic" => alpha(),
            "is_ascii_alphanumeric" => format!("{} || {}", alpha(), digit()),
            "is_ascii_hexdigit" => format!(
                "{} || {} || {}",
                digit(),
                range(b'A', b'F'),
                range(b'a', b'f')
            ),
            "is_ascii_graphic" => range(b'!', b'~'),
            "is_ascii_punctuation" => format!(
                "{} || {} || {} || {}",
                range(b'!', b'/'),
                range(b':', b'@'),
                range(b'[', b'`'),
                range(b'{', b'~')
            ),
            // Rust excludes vertical tab (11) from ASCII whitespace.
            "is_ascii_whitespace" => {
                format!("{cp} == 32u32 || {} || {}", range(9, 10), range(12, 13))
            }
            _ => return None,
        };
        Some(format!("({{ let {cp} = ({receiver}).to_u32(); {test} }})"))
    }
}
