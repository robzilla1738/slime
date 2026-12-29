# 09 · Diagnostics

- Contract: `slime.diagnostics`
- Version: **1**
- Encoding: canonical JSON envelope
- Sides: **A** `sides/a.py` (diagnostic builder / checker stub) → **B** `sides/b.mjs` (validator + deterministic renderer)
- Unblocks: H08, H13; one machine and human shape for every error code

## Types

- `Span { start: u32, end: u32 }` — UTF-8 byte offsets, half-open `[start, end)`, `start <= end`. V1 labels and suggestions are single-line: the bytes in the span must not contain `\n` or `\r`.
- `Label { style:"primary"|"secondary", span:Span, message:string }` with a non-empty message.
- `Suggestion { message, span:Span, replacement:string, applicability:"machine-applicable"|"maybe-incorrect"|"has-placeholders" }`.
- `Diagnostic { code, severity:"error"|"warning"|"note"|"help", message, file, labels: Label[], suggestion?: Suggestion }`.
  - `code` matches `^E[0-9]{4}$` (the existing diagnostic code ranges: 00xx lexer, 01xx syntax, 02xx names, 03xx types/traits/effects, 04xx ownership/tables, 05xx contracts).
  - `labels` has exactly one primary label, and it is `labels[0]`; secondary labels follow sorted by `(span.start, span.end, message)`.
  - `file` names one entry of the payload's `files` array.
- Wire payload: `{ files: [{path, text}] }` sorted by unique `path`, and `diagnostics` sorted by `(file, primary span start, primary span end, code)`.
- Receiver checks: every span lies inside its file and single-line (`E_DIAG_SPAN`), file exists (`E_DIAG_FILE`), code shape (`E_DIAG_CODE`), applicability/severity enums (`E_DIAG_APPLICABILITY` / `E_DIAG_STRUCTURE`), canonical order/labels (`E_DIAG_NONCANONICAL`), and required strings are non-empty.

## Example

File `src/main.slime` (source text used by the stub; `text` fence because it is not a runnable program):

```text
fn main() {
    let listed = make_list()
    drop(listed)
}
```

One `E0404` error at the first `listed` (line 2, column 9) with a secondary label on `make_list()` and a `maybe-incorrect` suggestion. Side A finds the needles by byte offset and emits the canonical diagnostic; Side B validates it and renders:

```text
src/main.slime:2:9: error[E0404]: cannot move `listed` while borrowed
    let listed = make_list()
        ^^^^^^ move occurs here
  src/main.slime:2:18: loan created here
  help: copy the view before moving (maybe-incorrect): replace "listed" with "copy(listed)"
```

Side B also returns `{valid, count, codes, errors, warnings, human}` with `"count":1, "codes":["E0404"], "errors":1, "warnings":0`.

## Tiny stub

- `sides/a.py` locates needle byte offsets, assigns primary/secondary/suggestion spans, validates codes/severities/applicability, sorts files/diagnostics/labels canonically, and rejects missing needles (`E_DIAG_NEEDLE`), bad codes (`E_DIAG_CODE`) and bad applicability (`E_DIAG_APPLICABILITY`).
- `sides/b.mjs` checks all spans, ordering, enums and shapes, then renders the deterministic human report above. Byte columns are 1-based and carets count the primary span width (minimum one).

## Negative controls

- Envelope controls (`E_CONTRACT_*`).
- Primary span past the file end → `E_DIAG_SPAN`; code `"BAD"` → `E_DIAG_CODE`; unknown file → `E_DIAG_FILE`.
- Missing needle → `E_DIAG_NEEDLE`; code `"BAD"` / applicability `"always"` from input → `E_DIAG_CODE` / `E_DIAG_APPLICABILITY`.
