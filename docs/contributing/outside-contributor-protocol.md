# Outside Contributor Protocol (`Y11`)

> **Status:** ready to execute — **human outside-contributor check remains OPEN** (`external: people — one outside contributor`). Automated extension verification in `tools/y11/verify_y11.py` proves the mechanics work; it does not replace an actual outside contributor.

## Tasks (using only `docs/contributing/`, `docs/rfcs/`, and `docs/book/`)

1. **Orient:** read `docs/contributing/README.md`, `architecture.md`, and `governance.md`. Identify where a new capability package, platform adapter, and diagnostic belong.
2. **Library capability:** implement a small pure Slime 2026 package (modeled on `tools/y11/sample_ext/cap_meter/`) with zero compiler edits and passing VM/JIT tests.
3. **Platform adapter:** add a second adapter implementation returning explicit `Err` for unsupported operations (zero silent fallback).
4. **Diagnostic:** add a lint/diagnostic rule rejecting one forbidden pattern with file/line/code/fix output, plus a clean passing control.
5. **Migration:** evolve the package (`v1` -> `v2` preserving `v1` API), verify both an old consumer and a new consumer pass, and roll the old consumer back to `v1`.
6. **Spec / front-end feedback:** record any ambiguous or missing rule in `docs/spec/11-core-slime-and-frontends.md` or `docs/spec/rules.toml`.

## Record template

| Field | Value |
| --- | --- |
| Contributor (anonymous ID) | `C1` |
| Prior experience | Rust / Blood / C / Python / other |
| Slime commit | `<git-rev>` |
| Compiler special cases needed | must be `0` |
| Task pass/fail & friction notes | (copy verbatim into follow-up doc/spec PR) |
