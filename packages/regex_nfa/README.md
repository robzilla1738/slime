# regex_nfa

Linear-time Thompson NFA regular expression compiler and matcher (`@no_alloc`, zero backtracking) in pure safe Slime `0.5`.

- **Capabilities / grants:** none (grant-free, no `trusted`, no `extern "c"`).
- **License:** `MIT OR Apache-2.0`
- **Compatibility:** `slime >= 0.0.10`

## Supported Syntax

- Literals, `.` (any byte except `\n`), escapes (`\\`, `\.`, `\*`, `\+`, `\?`, `\|`, `\(`, `\)`, `\[`, `\]`, `\^`, `\$`)
- Alternation `a|b`, grouping `(...)`, quantifiers `*`, `+`, `?`
- Character classes `[abc]`, ranges `[a-z]`, negated classes `[^0-9]`
- Anchors `^` and `$`
- Guaranteed `O(|pattern| * |text|)` worst-case runtime (no ReDoS exponential backtracking).

## API

- `RegexError`, `NfaState`, `Nfa`
- `compile_regex(pattern: [u8]) -> Result<Nfa, RegexError>`
- `nfa_is_match(nfa: Nfa, text: [u8]) -> bool`
