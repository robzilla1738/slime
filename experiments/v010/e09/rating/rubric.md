# E09 independent reading rubric

The reader is an agent that did not write the translation. Read only
`rating/packet.md` before scoring; do not read `baseline/mech/` or `results/`
first, because those files show which functions were mechanically emitted and
which were edited.

For each of the 20 sampled functions in `rating/packet.md`, score five
dimensions from 1 to 5:

| Score | Meaning |
| ---: | --- |
| 1 | Would not keep: unclear, broken-looking, or wrong idiom |
| 2 | Hard to read or obviously machine-shaped |
| 3 | Understandable but a reader would rewrite parts |
| 4 | Clear and natural; minor translation artifacts |
| 5 | Reads like hand-written Slime anyone would keep |

Dimensions:

1. `names` — identifiers and structure preserve intent and names.
2. `clarity` — control flow and data flow are easy to follow.
3. `idiomatic` — uses Slime spelling (`Option`/`Result`, `mut`, `view`,
   `str`, `Vec`, interpolation) naturally rather than Rust leftovers.
4. `artifacts` — no leftover Rust-only constructs, mechanical padding,
   awkward `.to_string()`/helper calls or dead markup added by translation.
5. `worth_keeping` — would you merge this function into a hand-written Slime
   codebase without rewriting it?

Also give one overall 1-5 score for the 20-function sample and a one-sentence
reason. Enter the numbers in `score_sheet.json` (or `score_sheet.md`) and name
the reader session. A score is not a pass/fail gate in E09; it is recorded as
the second reader's evidence next to the raw translation numbers.
