# The Slime Book

Slime is a systems language for small, fast native and WebAssembly software with zero garbage collection, no `'a` lifetime annotations, explicit capabilities, and deterministic rewind/proof tooling.

Every code example in this book is verified by the Slime compiler in CI (`bash tools/check_docs_codeblocks.sh`), and every chapter ends with a self-contained exercise you can finish offline with no account or external documentation.

## Choose your path

| Reader | Start here |
| --- | --- |
| New to Slime | [Chapter 1 · First project](01-first-project.md) |
| Coming from Rust | [Slime for Rust users](from-rust.md) |
| Coming from Blood | [Slime for Blood users](from-blood.md) |
| Looking up syntax, CLI, or errors | [Quick reference](reference.md) |

## Chapters

- [1. Create, run, test, and package your first project](01-first-project.md)
- [2. Ownership, `mut`, `take`, and fixing borrow errors](02-ownership-and-borrowing.md)
- [3. Structs, enums, `Option`, `Result`, refinements, and tests](03-types-errors-and-tests.md)
- [4. Collections, `table<T>`, `columns<T>`, and `@no_alloc`](04-collections-and-no-alloc.md)
- [5. Capabilities, recording, rewind, and offline proof](05-capabilities-and-rewind.md)
- [6. Unified CPU+GPU shaders and shipping small binaries](06-gpu-and-shipping.md)
- [7. Tour of working applications in this repository](07-working-apps-tour.md)
- [8. Edition guide, capability flow, and memory diagrams](08-editions-and-diagrams.md)
- [9. Deployment, debugging, recovery drills, and measured limits](09-deploy-debug-and-limits.md)
- [10. Five-user pilot kit and offline verification](10-pilot-user-kit.md)

## Generated references & offline help

- [Browser playground (interactive editor, rewind, and shaders)](../../site/index.html) ([source module](../../site/playground.mjs))
- [Searchable offline help (single-file HTML, mobile-ready)](offline-help.html)
- [Generated API, CLI, diagnostics, and target catalogs](../spec/generated/stdlib-and-packages.md)
- [Agent guide (`skills/slime/SKILL.md`)](../../skills/slime/SKILL.md)

## Same starters everywhere

The CLI (`slime new`), the browser playground (`Export`), and the VS Code extension (`Slime: New Project from Starter`) share the same four starters and sample input files under `onboarding/catalog.json`:

| Starter | Entry file | Sample input | Best for |
| --- | --- | --- | --- |
| `app` | `main.slime` | `inputs/sample.json` | Native or web CLI/app logic |
| `game` | `main.slime` | `inputs/scene.json` | SoA `table<T>`, `@world`, `@gpu` shaders |
| `lib` | `lib.slime` | `inputs/vectors.json` | `@export` WASM/TS and C ABI libraries |
| `service` | `src/main.slime` | `inputs/orders.json` | Offline-replayable services with `record.toml` & `order.contract` |
