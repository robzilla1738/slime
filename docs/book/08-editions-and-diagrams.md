# 8. Edition guide, capability flow, and memory diagrams

## Editions and migrations

See the normative rules in [10 · Editions and compatibility](../spec/10-editions-and-compat.md).

| Edition | Key traits | Migration tool |
| --- | --- | --- |
| `0.4` | Explicit `mut` at call sites, `.` separator, `uses { ... }` capabilities | `slime fix <pkg> --plan --edition 0.4` |
| `0.5` | String interpolation (`"{x:.1}"`, `"{mask:x}"`), `@no_alloc fmt_into` | `slime fix <pkg> --plan --edition 0.5` |
| `2026` | Current package manifest edition (`edition = "2026"` in `slime.toml`) used by `packages/tensor`, `packages/ml`, `packages/edge_science` | `slime check <pkg> --offline` |

Always preview automated rewrites with `--plan` before applying them, then re-run `slime test <pkg> --offline`.

```sh
slime fix my_app --plan --edition 0.5
slime fix my_app --edition 0.5
slime test my_app --offline
```

Edition `0.5` formatting example (verified by the compiler):

```slime,run
fn format_hex_byte(b: u32) -> String {
    "0x{b:x}"
}

test "hex formatting works offline" {
    assert format_hex_byte(255u32) == "0xff"
}
```

## Capability flow diagram

Slime denies ambient authority. Every OS/device effect flows explicitly downward from a `with { ... }` handler or host grant flag through `uses { ... }` signatures:

```text
  Host / Test Harness
    |-- CLI runtime grants (--allow-fs, --allow-net, ...)
    |-- OR deterministic test scope: with { Clock.Fixed(dt: 0.5f32) } { ... }
    v
  pub fn entry() uses { Clock, Fs }
    |-- pure fn compute(x: f32) -> f32          [NO capabilities allowed]
    |-- fn read_dt() -> f32 uses { Clock }      [ONLY Clock allowed]
    v
  Compiler check (E0315):
    Missing `uses { Clock }` on a public caller fails at compile time.
    Recording (--record) logs boundary events only when opted in.
```

Compile-time refusal verified by `tools/check_docs_codeblocks.sh`:

```slime,compile_fail(E0315)
fn helper() -> f32 uses { Clock } { Clock.delta_secs() }
pub fn public_caller() -> f32 { helper() }
```

## Memory and execution layout diagram

Slime has zero garbage collector and zero `'a` lifetime annotations. Storage lives in explicit regions sized to the job:

```text
  +--------------------+------------------------------------------------+
  | Region             | Lifetime & typical use                         |
  +--------------------+------------------------------------------------+
  | Stack locals       | Scoped to fn; @copy scalars, small fixed arrays|
  | Owned heap (Vec)   | Single owner; moved via `take`, freed at drop  |
  | SoA table<T> /     | Columnar dense storage + checked Id<T> handles |
  |   columns<T>       |   (disjoint column borrows; @no_alloc try_push)|
  | Stackless coro     | Native & Wasm32 heap frames (24 B / 16 B hdr)  |
  |   task frame (S04) |   ~418 B/parked task (no OS fiber stack!)      |
  | Resident GPU       | Private/shared device buffers; zero per-step   |
  |   buffers (T05)    |   readback in steady state; 0 B reclaim delta  |
  +--------------------+------------------------------------------------+
```

## Exercise

Draw the capability boundary for a small CLI that reads a CSV file and computes a summary. Mark the parser pure (`@no_alloc` where bounded) and isolate `Fs` at the entry function.
