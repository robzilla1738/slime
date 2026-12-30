# Y01 External Human Study Protocol (Open Check: 20 First-Time Developers)

This packet prepares the only external requirement of `Y01` (`docs/v0.1.0/work/Y01.md` and `SCORECARD.md` row `A23`):

> At least 20 first-time developers across Rust, Blood, scripting, and early-career backgrounds. `>= 90%` independently complete creation, one meaningful edit, a test, a diagnostic repair, and packaging from public docs. Every browser export rebuilds offline.

## Participant mix (minimum 20 total)

| Background | Target count | Primary doc entry |
| --- | ---: | --- |
| Rust developers | 5+ | `docs/book/from-rust.md` |
| Blood developers | 5+ | `docs/book/from-blood.md` |
| Scripting developers (Python/JS/TS) | 5+ | `docs/book/index.md` -> Ch 1–3 |
| Early-career / students | 5+ | `docs/book/index.md` -> Ch 1–2 |

## Setup (blank host, zero pre-configuration)

- Provide only the extracted Slime SDK (`bin/slime` + `share/slime/`), local static HTTP URL for the built playground (`site/`), and editor with `editors/vscode-slime`.
- No Slime account, no `~/.slime` config, no external web search allowed. Record OS, viewport (desktop + 390px phone spot-check for `docs/book/`), and CLI version (`slime --version`).

## Zero-hint task script

1. **Create & run:** Using only the book, create a new project (`slime new first_proj --template app`), run `slime check`, `slime run`, and `slime test`.
2. **Meaningful edit:** Change `add_scaled` to return a new verified calculation, update the unit test, run `slime fmt` and `slime test`.
3. **Diagnostic repair (`E0404`):** Open or paste the overlapping borrow snippet (`swap(mut x, mut x)`), fix it using only the compiler diagnostic and `slime explain E0404` (or playground/VS Code explain panel).
4. **Missing-SDK recovery:** Move a copy of `bin/slime` into an isolated directory without `share/slime`, invoke `slime new disp --template dispatch`, and follow the error message without external docs.
5. **Browser export offline rebuild:** Open the playground, load a starter (`Starter: App` or `Starter: Service`), click **Export**, unzip offline, run `slime check . --locked --offline` and `slime test . --offline`, and open in VS Code.
6. **Package:** Build and package the edited project (`slime build . --target native --release` and `slime package . --format appdir` or platform format) and run the output binary without any runtime install.

## Pass/fail recording template (`results.csv`)

```csv
participant_id,background,os,created,edited,tested,fixed_e0404,recovered_missing_sdk,browser_export_offline_ok,packaged_ok,median_minutes,phone_book_ok,notes
P01,rust,linux-x86_64,,,,,,,,,,,
```

## Acceptance threshold

- `>= 18 / 20` (`>= 90%`) complete creation, edit, test, diagnostic repair, and packaging without facilitator hints.
- `100%` of browser exports rebuild offline with `slime check . --locked --offline`.
- Every chapter page in `book/*.html` renders cleanly with zero horizontal overflow at `390px` width.
- Status: **OPEN** until executed with 20 real external participants.
