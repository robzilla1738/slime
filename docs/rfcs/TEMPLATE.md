# RFC NNNN: Short Title

- **Status:** Draft | Review | Accepted | Rejected | Superseded
- **Authors:** `<name or handle>`
- **Affected rules:** `SL-XXX-000` (`docs/spec/rules.toml`)
- **Core Slime impact:** None | `R1..R11` (`formal/semantics/CORE-SLIME.md`)
- **Editions:** `0.4` | `0.5` | `2026`

## 1. Motivation

What concrete problem does this solve, and why can existing library code not solve it?

## 2. Design

Exact syntax, types, API signatures, and error codes. Keep compiler special cases at zero unless strictly justified.

## 3. Capabilities, memory, and unsafe surface

List every new capability, allocation site, `@no_alloc` interaction, or `unsafe`/FFI boundary.

## 4. Compatibility, deprecation, and rollback

Explain how old consumers, new consumers, and reversible rollback work on one dependency graph. Specify any `slime fix --edition` rewrite.

## 5. Failure modes and negative tests

List malformed, unsupported, or adversarial inputs and the exact error code / fail-closed behavior required.

## 6. Targeted proof plan

Exact commands proving the change across reachable engines (`vm`, `jit`, `native`, `wasm`, `gpu`).
