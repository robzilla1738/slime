# 09 · Diagnostics

- Contract: `slime.diagnostics`
- Version: **1**
- Encoding: canonical JSON envelope; `schema.json` also has `$defs.result`
- Sides: **A** `sides/a.py` (diagnostic builder / checker stub) → **B** `sides/b.mjs` (validator + deterministic renderer)
- Unblocks: H08, H13; one machine and human shape for every error code

## Types

- `Span { start: u32, end: u32 }` — UTF-8 byte offsets, half-open `[start, end)`, `start <= end`. V1 labels and suggestions are single-line: the bytes in the span must not contain `\n` or `\r`.
- `Label { style:"primary"|"secondary", span:Span, message:string }` with a non-empty message.
- `Suggestion { message, span:Span, replacement:string, applicability:"machine-applicable"|"maybe-incorrect"|"has-placeholders" }`.
- `Diagnostic { code, severity:"error"|"warning"|"note"|"help", message, file, labels: Label[], suggestion?: Suggestion }`.
  - `code` matches `^E[0-9]{4}$` (existing ranges: 00xx lexer, 01xx syntax, 02xx names, 03xx types/traits/effects, 04xx ownership/tables, 05xx contracts).
  - `labels` has exactly one primary label, and it is `labels[0]`; secondary labels follow sorted by `(span.start, span.end, message)`.
  - `file` names one entry of the payload's `files` array.
- Wire payload: `{ files: [{path, text}] }` sorted by unique `path`, and `diagnostics` sorted by `(file, primary span start, primary span end, code)` with no exact duplicates.
- Receiver checks: every span lies inside its file and is single-line (`E_DIAG_SPAN`), file exists (`E_DIAG_FILE`), code shape (`E_DIAG_CODE`), applicability/severity enums (`E_DIAG_APPLICABILITY` / `E_DIAG_STRUCTURE`), canonical order/labels/duplicates (`E_DIAG_NONCANONICAL`), and required strings are non-empty.

### Side A input

`{files:[{path,text}], findings:[{code, severity, message, file, primary:{needle,label}, secondary?:[{needle,label}], suggestion?:{needle,replacement,applicability,message}}]}`. Side A finds the **first** UTF-8 byte occurrence of each `needle` in its file's text; a missing/empty/multi-line needle fails `E_DIAG_NEEDLE`. It builds primary/secondary/suggestion spans from those occurrences, checks code (`E_DIAG_CODE`), severity and applicability (`E_DIAG_APPLICABILITY`), sorts files by path, secondary labels by `(start,end,message)`, diagnostics by `(file,primary.start,primary.end,code)`, and rejects exact duplicate diagnostics (`E_DIAG_STRUCTURE`).

### Side B result and exact human rendering

Side B result (`schema.json` `$defs.result`): `{valid:true, count, codes: string[], errors, warnings, human}` where `codes` lists diagnostic codes in wire order, `errors` counts `severity=="error"`, `warnings` counts `severity=="warning"`.

For each diagnostic in wire order, compute positions in its file's UTF-8 bytes: `line = 1 + number of 0x0A bytes before offset`; `lineStart` is the byte after the last `0x0A` before offset (0 if none); `col = offset - lineStart + 1` (1-based byte column). The source line is the bytes from `lineStart` to the next `0x0A` (or EOF), with one trailing `0x0D` removed, decoded as UTF-8. Render a block as these lines:

1. `<file>:<line>:<col>: <severity>[<code>]: <message>` using the primary label's start.
2. The source line text.
3. `<col-1 ASCII spaces><^ repeated max(1, primary.end-primary.start) times> <primary label message>`.
4. For each secondary label in wire order: `  <file>:<secondary line>:<secondary col>: <label message>` using that label's start.
5. If a suggestion exists: `  help: <message> (<applicability>): replace <old-json> with <replacement-json>` where `old` is the UTF-8 text in the suggestion span and `old-json`/`replacement-json` are JSON string literals (double-quoted with JSON escaping, as in `JSON.stringify`).

Blocks are joined with a single `\n` and the result has no trailing newline; zero diagnostics produce `human:""`. All indentation and caret text is ASCII spaces/`^`.

## Example

File `src/main.slime` (source text used by the stub; `text` fence because it is not a runnable program):

```text
fn main() {
    let listed = make_list()
    drop(listed)
}
```

One `E0404` error at the first `listed` (line 2, column 9; bytes `[20,26)`) with a secondary label on `make_list()` (bytes `[29,40)`) and a `maybe-incorrect` suggestion replacing `listed` with `copy(listed)`. Side A builds the diagnostic; Side B validates it and renders:

```text
src/main.slime:2:9: error[E0404]: cannot move `listed` while borrowed
    let listed = make_list()
        ^^^^^^ move occurs here
  src/main.slime:2:18: loan created here
  help: copy the view before moving (maybe-incorrect): replace "listed" with "copy(listed)"
```

Side B also returns `{valid:true, count:1, codes:["E0404"], errors:1, warnings:0, human:"..."}`.

## Tiny stub

- `sides/a.py` locates needle byte offsets, assigns primary/secondary/suggestion spans, validates codes/severities/applicability, sorts files/diagnostics/labels canonically, and rejects missing needles (`E_DIAG_NEEDLE`), bad codes (`E_DIAG_CODE`) and bad applicability (`E_DIAG_APPLICABILITY`).
- `sides/b.mjs` checks all spans, ordering, enums and shapes, then renders the deterministic report above.

## Negative controls

- Envelope controls (`E_CONTRACT_*`).
- Primary span past the file end → `E_DIAG_SPAN`; code `"BAD"` → `E_DIAG_CODE`; unknown file → `E_DIAG_FILE`; extra primary label → `E_DIAG_NONCANONICAL`.
- Missing needle → `E_DIAG_NEEDLE`; code `"BAD"` / applicability `"always"` from input → `E_DIAG_CODE` / `E_DIAG_APPLICABILITY`.
