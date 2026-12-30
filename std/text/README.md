# `std/text` — Unicode 17.0.0 Text Processing

Standalone pure-Slime package (edition `"0.4"` / `"2026"`). Because it lives under `std/text/` rather than `std/*.slime`, it adds **zero bytes** to the compiler binary and **zero bytes** to programs that do not import it (such as `hello world`).

Data tables are split per feature module (`data_case`, `data_norm`, `data_width`, `data_linebreak`, `data_ducet`, `data_props`) so programs pull in only the Unicode data they call.

## Modules

- `grapheme` — UAX #29 extended grapheme clusters (GB1–GB13 including GB9c Indic conjuncts and Unicode 17.0.0 Kirat Rai `V`), built on `std.utf8.GraphemeSegmenter`.
- `case` — Full Unicode 17.0.0 lowercase, uppercase, word-boundary titlecase, case folding (`C + F` and Turkish `T`), and `eq_ignore_case`. Supports `CaseLocale`: `Root`, `Turkish` (`tr`/`az`), `Lithuanian` (`lt`), and `Dutch` (`nl` `IJ` titlecase).
- `norm` — UAX #15 `NFD`, `NFC`, `NFKD`, `NFKC`, predicates `is_*`, `combining_class`, and `compose_pair` (Hangul algorithmic + full composition exclusions).
- `collation` — UTS #10 DUCET (`allkeys.txt` 17.0.0, `NonIgnorable` and `Shifted`, strengths `Primary`..`Identical`, non-contiguous contractions, implicit weights for CJK/Tangut/Nushu/Khitan/Unassigned) plus locale tailorings (`Root`, `GermanPhonebook`, `FrenchCanadian`, `Spanish`, `Swedish`/`fi`, `Danish`/`no`/`nb`/`nn`, `Turkish`/`az`, `Polish`, `Czech`).
- `width` — UAX #11 East Asian Width and grapheme display width (`Narrow`/`Wide` ambiguous option, combining marks, controls, flags, ZWJ emoji, VS15/VS16, skin-tone modifiers, keycaps).
- `linebreak` — UAX #14 line breaking (LB1–LB31 including Unicode 17.0.0 `HH`, LB15a–d, LB19/LB19a, LB20a, LB28a) and width-aware `wrap_lines`.
- `pad` — Grapheme- and display-width-aware padding (`pad_left_*`, `pad_right_*`, `pad_center_*`) and truncation (`truncate_width`, `truncate_width_ellipsis`, `truncate_graphemes`).
- `regex` — Guaranteed linear-time `O(m * n)` Thompson NFA / Pike VM regular expression engine with zero recursion and zero backtracking. Enforces explicit `RegexLimits` (`max_pattern_bytes = 1 MiB` by default), includes a KMP linear-time literal fast-path, and supports captures, anchors, word boundaries, lazy/bounded quantifiers, Unicode properties `\p{...}` / `\P{...}`, inline flags `(?i)`/`(?m)`/`(?s)`, and `\X` grapheme clusters.

## Regenerating Unicode 17.0.0 Tables

All `src/data_*.slime` tables and the marked `UAX29_17` block in `std/utf8.slime` are generated deterministically from official Unicode 17.0.0 UCD and UCA files (input SHA-256 checksums are embedded in each generated file header):

```sh
python3 std/text/gen_unicode.py --ucd-dir /path/to/ucd17 --update-utf8
```
