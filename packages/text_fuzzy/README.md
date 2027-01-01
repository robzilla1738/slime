# text_fuzzy

Pure `@no_alloc` line/word metrics, bounded Levenshtein distance, and fuzzy scorer.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 2 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`count_lines`, `count_words`, `levenshtein32`, `fuzzy_score`

## Usage

```sh
slime check packages/text_fuzzy --offline
slime verify packages/text_fuzzy --json
slime test packages/text_fuzzy --offline --no-record --json
```
