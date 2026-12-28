# Slime 0.0.9 Frozen Everyday Exam (Ticket 26)

This directory contains the frozen 40-program everyday exam used to measure
first-try ergonomics and compiler-advice recovery across Slime's interpreter
(`vm`), Cranelift (`jit`), and LLVM (`native`) backends.

## Integrity Rules

- **DO NOT edit any file under `orig/` or `manifest.json` after the freeze commit.**
- All 40 programs were authored on first draft strictly from public documentation
  (`README.md`, `docs/spec/`, `docs/v0.0.7-tutorial.md`,
  `docs/v0.0.7-api-reference.md`, `skills/slime/SKILL.md`, and public `std/`
  headers), without reading `crates/slime-check`, `crates/slime-lower`, or
  `contracts/`, and without iterating against compiler diagnostics prior to
  freezing.
- Entries `01`–`16` are faithful first-draft reconstructions of the 16 original
  prompts (`slime-v009/everyday` was not present on disk or in Boat snapshots).
- Entries `17`–`40` are 24 new everyday tasks spanning lists, maps, sets, text
  processing, JSON, CSV/logs, iterators, `Option`/`Result`/`?`, multi-file
  packages, math/PRNG, loopback HTTP client/server, sorting/search, CLI flags,
  and trusted C zlib FFI.

## Running the Exam

```sh
python3 -B bench/v009/everyday/run_exam.py \
  --slime target/release/slime \
  --out target/everyday-exam.json
```

Pass `--fixes-dir <dir>` to evaluate one-round advice-assisted fixes stored
outside `orig/` (never mutating the frozen originals).
