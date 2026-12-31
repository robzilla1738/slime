# Slime Quick Reference

Use `slime explain <code>` (or `docs/book/offline-help.html`, or VS Code `Slime: Explain Error Code or Topic`) for exact offline recovery guidance across every cataloged compiler error code and language/stdlib topic in [the generated diagnostics catalog](../spec/generated/diagnostics.md).

## Core language

- **Separators:** `.` for modules, methods, associated functions, and user enum variants (`E0008` rejects `::`). Bare `Some`/`None`/`Ok`/`Err` for built-ins.
- **Parameter modes:** `x: T` (read), `mut x: T` (exclusive; call site writes `mut`), `take x: T` (move).
- **Refinements & attributes:** `where self >= 0.0`, `@copy`, `@linear`, `@no_alloc`, `@export("sym")`, `@world`, `@step`, `@gpu(vertex|fragment|compute)`, `@!budget(binary_kb <= N)`.
- **Generics:** `foo.<i32>(x)`, `columns.<Particle>.with_capacity(64u32)`.
- **Edition `0.5` interpolation:** `"{x:.1}"`, `"{mask:x}"`, `"{mask:b}"`, `{{`/`}}` escapes, `@no_alloc fmt_into(mut buf, fmt)`.

```slime,run
pub fn summary(label: str, n: i32, pct: f64) -> String {
    "{label}: {n} ({pct:.1}%)"
}

test "edition 0.5 formatting" {
    assert summary("ok", 7, 99.54f64) == "ok: 7 (99.5%)"
}
```

## CLI commands

| Command | Purpose |
| --- | --- |
| `slime new <name> [--template app\|game\|lib\|service\|dispatch]` | Scaffold a project using shared `onboarding/` templates & inputs |
| `slime check <file\|pkg> [--locked] [--offline] [--grouped] [--json]` | Parse, resolve, type/ownership/effect-check |
| `slime run <file\|pkg> [--backend vm\|jit\|native] [--record ...]` | Run with explicit capability grants; recording defaults to off |
| `slime test <file\|pkg> [--offline] [--sims N] [--gpu-oracle] [--json]` | Run unit tests and seeded `forall` properties |
| `slime fmt <file\|dir> [--check]` | Format canonically |
| `slime fix <file\|pkg> [--plan] [--edition 0.4\|0.5]` | Apply verified safe quick-fixes |
| `slime build <file\|pkg> --target native\|web\|web-worklet\|clap\|c\|swift\|rust\|windows-x86_64-msvc` | Build standalone binary or engine cartridge |
| `slime package <file\|pkg> --format deb\|appimage\|appdir\|nsis\|app\|all` | Package desktop/app bundle |
| `slime size <bin> [--ledger] [--why --source FILE]` | Raw/gzip bytes and 7-category attribution |
| `slime explain <E0xxx\|E_*\|topic\|--list> [--json]` | Shared offline error catalog & topic docs |
| `slime guide [--section TOPIC\|--list] [--json]` | Embedded `skills/slime/SKILL.md` agent guide |
| `slime rewind <file.slimerun>` / `slime prove <file.slimerun>` | Offline time-travel debug and contract verification |

## Common error codes

| Code | Meaning | Fix |
| --- | --- | --- |
| `E0008` | Used `::` instead of `.` | Replace `::` with `.` |
| `E0301` | Type mismatch / implicit cast | Convert explicitly (`.to_i32()`, `.to_f32()`) |
| `E0312` | Non-exhaustive `match` | Cover all variants or add `_` |
| `E0315` | Missing capability at public boundary | Add `uses { ... }` or `with { ... } { ... }` |
| `E0404` | Overlapping mutable borrow (exclusivity) | Pass disjoint locals, fields, or `columns.project(...)` |
| `E0406` | Missing call-site `mut` | Write `f(mut x)` |
| `E0407` | Use after move | Pass read view or reorder before `take` |
| `E_ALLOC_IN_NO_ALLOC` | Allocation inside `@no_alloc` | Use `try_push`, `try_insert`, or fixed arrays |
| `E_LINEAR_UNCONSUMED` | `@linear` handle not consumed | Consume via `take self` on every branch |

## Generated catalogs (single source of truth)

Counts, versions, CLI commands, targets, diagnostics, and standard-library/package inventories are generated directly from compiler and workspace sources (`python3 tools/spec_facts.py --check`):

- [Standard library and packages catalog](../spec/generated/stdlib-and-packages.md)
- [CLI and MCP catalog](../spec/generated/cli-and-mcp.md)
- [Diagnostics catalog](../spec/generated/diagnostics.md)
- [Targets catalog](../spec/generated/targets.md)
- [Trap codes and ABI catalog](../spec/generated/trap-codes-and-abi.md)
- [Full language specification](../spec/00-overview.md) and [agent guide](../../skills/slime/SKILL.md)
- [Searchable offline manual](offline-help.html) (rebuild with `python3 tools/q05/build_offline_help.py --write`)
