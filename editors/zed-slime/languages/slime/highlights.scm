[
  (keyword)
  "fn" "pub" "struct" "enum" "trait" "impl" "mod" "use" "uses" "let" "mut"
  "take" "if" "else" "match" "for" "in" "while" "loop" "break" "continue"
  "return" "type" "const" "where" "extern" "capability" "test" "assert" "with"
] @keyword

[ "true" "false" ] @boolean
[ "self" "Self" ] @variable.special
(line_comment) @comment
(block_comment) @comment
(string_literal) @string
(number_literal) @number
(attribute) @attribute
(function_item name: (identifier) @function)
(call_expression function: (identifier) @function.call)
(type_identifier) @type
