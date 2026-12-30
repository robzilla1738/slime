#!/usr/bin/env bash
# E09 independent-review adversarial test: runs the translated package with
# two additional lexer/FormatSpec test blocks (7 tests total: 5 original + 2 new).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
SLIME="${SLIME:-${CARGO_TARGET_DIR:-$ROOT/target}/debug/slime}"
if [ ! -x "$SLIME" ]; then
  echo "slime binary not found: $SLIME (build with cargo build --locked -p slime-cli)" >&2
  exit 2
fi

TMP="$(mktemp -d "${TMPDIR:-/tmp}/e09-adversarial.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT
cp -R "$ROOT/experiments/v010/e09/translated/slime/." "$TMP/"

cat >> "$TMP/src/lexer.slime" <<'SLIME'

    test "adversarial_e09_unicode_raw_and_escapes" {
        let res = lex(FileId.new(0u32), "\u{2003}x")
        assert res.diagnostics.is_empty()
        assert res.tokens[0].kind == TokenKind.Ident(String.from("x"))
        assert res.tokens[0].leading_trivia.len() == 1
        assert res.tokens[0].leading_trivia[0].kind == TriviaKind.Whitespace
        assert res.tokens[0].leading_trivia[0].span.len() == 3

        let res2 = lex(FileId.new(0u32), "\u{200B}x")
        assert res2.diagnostics.has_errors()
        assert res2.tokens[0].kind == TokenKind.Error('\u{200B}')

        let (k3, errs3) = kinds("r##\"a\"#b\"##")
        assert errs3 == 0
        assert k3.len() == 1
        assert k3[0] == TokenKind.RawString { hashes: 2u8, value: String.from("a\"#b") }

        let (k4, errs4) = kinds("'\\u{{1F600}}' '\\x7f'")
        assert errs4 == 0
        assert k4.len() == 2
        assert k4[0] == TokenKind.Char('\u{1F600}')
        assert k4[1] == TokenKind.Char('\u{7f}')
        let bad5 = lex(FileId.new(0u32), "'\\x80' '\\u{{D800}}' '\\u{{110000}}'")
        assert bad5.diagnostics.error_count() == 3
    }
SLIME

cat >> "$TMP/src/fmt_spec.slime" <<'SLIME'

    test "adversarial_e09_multibyte_fill_and_bounds" {
        let s = FormatSpec.parse("é>8").unwrap()
        assert s.fill == 'é'
        assert s.align == Some(FormatAlign.Right)
        assert s.width == Some(8)
        assert FormatSpec.parse("é<1024").unwrap().width == Some(1024)
        assert FormatSpec.parse(".12x").unwrap().precision == Some(12)
        assert FormatSpec.parse(".0x").unwrap().precision == Some(0)
        assert FormatSpec.parse(".13x").is_err()
        assert FormatSpec.parse("{{>8").is_err()
        assert FormatSpec.parse("}}>8").is_err()
    }
SLIME

OUT="$("$SLIME" test "$TMP" --no-record 2>&1)"
printf '%s\n' "$OUT"
printf '%s\n' "$OUT" | grep -q 'test result: 7 passed; 0 failed'
