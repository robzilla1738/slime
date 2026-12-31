# Slime Quick Reference

Use `slime explain <code>` (or the browser playground Diagnostics pane, or VS Code `Slime: Explain Error Code or Topic`) for exact offline recovery guidance on the 253 cataloged compiler error codes and language/stdlib topics.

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

## Standard library modules (`std.*`)

`std.a11y`, `std.arrow`, `std.assets`, `std.audio`, `std.bitset`, `std.cli`, `std.collections`, `std.color`, `std.compress`, `std.csv`, `std.grad`, `std.graph`, `std.hash`, `std.http`, `std.interner`, `std.io`, `std.io_stream`, `std.iter`, `std.json`, `std.map`, `std.math`, `std.msgpack`, `std.option`, `std.ordered_map`, `std.parquet`, `std.path`, `std.physics2d`, `std.protobuf`, `std.rand`, `std.render`, `std.result`, `std.ring`, `std.rpc`, `std.serde`, `std.set`, `std.sim`, `std.simd`, `std.slotmap`, `std.smallvec`, `std.sql`, `std.store`, `std.str`, `std.stream`, `std.tar`, `std.term`, `std.time`, `std.toml`, `std.ui`, `std.utf8`, `std.vec`, `std.verify`, `std.wire`, `std.ws`, `std.xml`, `std.yaml`, `std.zip`.

See also: `docs/spec/` (full language specification) and `skills/slime/SKILL.md` (agent guide).
