# Slime Reference — 11 · Core Slime Mapping and Independent Front-End Guide

This chapter equips a second independent small front end (roadmap order `Y11`) to implement Slime from the specification alone without reading the Rust compiler's internals.

## 1. Authoritative Specification Map (`SL-FES-001`)

A clean-room front end reads these exact files in order:

1. **Lexical tokens & keywords**: `docs/spec/01-grammar-and-types.md` §1 + generated [`trap-codes-and-abi.md`](../generated/trap-codes-and-abi.md) (exact keyword list from `crates/slime-syntax/src/token.rs`).
2. **Grammar & editions**: `docs/spec/01-grammar-and-types.md` §2 + [`10-editions-and-compat.md`](10-editions-and-compat.md) (`0.4` vs `0.5` string interpolation and `Console` effect rules).
3. **Types, numeric semantics & conversions**: `docs/spec/01-grammar-and-types.md` §3 + `docs/spec/06-portable-stdlib.md` + `docs/spec/07-streaming-and-codecs.md`.
4. **Ownership, views, exclusivity, `columns<T>`, `table<T>`, `@linear`, `@no_alloc`**: `docs/spec/02-memory-and-tables.md`.
5. **Concurrency & structured tasks**: [`08-concurrency-model.md`](08-concurrency-model.md).
6. **GPU shaders & compute graphs**: `docs/spec/03-gpu-and-shaders.md`.
7. **Capabilities, replay, `forall`, `std.verify`, `@world`**: `docs/spec/04-capabilities-and-worlds.md`.
8. **Cartridges, ABI, stability tiers, CLI**: `docs/spec/05-interop-and-budgets.md` + [`09-abi-and-stability.md`](09-abi-and-stability.md) + generated [`targets.md`](../generated/targets.md) & [`cli-and-mcp.md`](../generated/cli-and-mcp.md).
9. **Diagnostic catalog**: generated [`diagnostics.md`](../generated/diagnostics.md) (100% of codes emitted in `crates/`).
10. **Numbered rules, Core Slime, and tests**: generated [`rule-index.md`](../generated/rule-index.md) backed by `docs/spec/rules.toml`.

## 2. Core Slime v1 Rule Correspondence (`SL-FES-002`)

Core Slime (`formal/semantics/CORE-SLIME.md`) is the independent, compiler-free reference semantics implemented as a plain Python interpreter (`formal/semantics/core_interp.py`) and formalized in Lean 4 (`formal/semantics/lean/CoreSlime.lean`, `Eval.lean`).

| Core Slime Rule | Title | Primary Spec Sections | Concrete Slime Diagnostic Family |
| :--- | :--- | :--- | :--- |
| `R1` | Values and types | `01#3.1`, `01#3.2`, `02#1.1` | `E0301`, `E0401` |
| `R2` | Moves | `02#1.1`, `02#1.2` | `E0407`, `E0404`, `E0409` |
| `R3` | Views and loans | `02#1.2.1`, `02#1.2.2`, `02#2` | `E0404`, `E0409`, `E_ALIAS_CONFLICT` |
| `R4` | Mutation and exclusivity | `02#1.2`, `02#1.2.3`, `02#2` | `E0404`, `E0405`, `E0406`, `E0409` |
| `R5` | Effects | `04#1` | `E0315` |
| `R6` | Checked arithmetic and traps | `01#3.3`, `02#standardized-runtime-trap-codes` | Traps `1`, `2`, `3`, `6` |
| `R7` | Scoped tasks | `02#2.1`, `02#2.4`, `02#2.5`, `08#1` | `E0421`, `E0424`, `E0409` |
| `R8` | Static diagnostics | `docs/spec/generated/diagnostics.md` | `C0100..C0402` → `E0211..E0424` |
| `R9` | Plain reference interpreter | `formal/semantics/core_interp.py` | Runtime traps on `--no-check` |
| `R10` | Translation to concrete Slime | `formal/semantics/slime_translate.py` | Differential oracle parity |
| `R11` | Supported effect rows | `04#1` | `C0303` → `E0315` (only `Clock` in Core v1) |

## 3. Minimal Pipeline for a Second Front End (`SL-FES-003`)

To achieve >= 98% conformance against `conformance/table.toml` without hidden compiler assumptions:

1. **Per-file edition lexing**: carry `Edition` (`0.4` or `0.5`) per `FileId`. Lex nested block comments, raw strings `r#"..."#`, optional statement-ending newlines (`ends_stmt` / `is_continuation` in `01#1.5`), and Edition `0.5` interpolation (`{{`/`}}` vs `{expr[:spec]}`). Reject `::` with `E0008`.
2. **Parsing**: implement the EBNF in `01#2` plus `defer` / `errdefer` statements, `when` / `@when(...)` conditional items/expressions, `comptime for`, `tasks { spawn { ... } }`, `par for`, and `requires`/`ensures`/`invariant`/`decreases` contract clauses. Keep `NoStructExpr` disambiguation in `if`/`while`/`match`/`for` headers and `>`/`>>` splitting inside generic type arguments.
3. **Name resolution & modules**: `.` path separator, `crate`/`super`, `pub use` re-exports preserving nominal identity, cycle check (`E0212`), and embedded `std.*` resolution per module edition (`crates/slime-stdlib/src/lib.rs`).
4. **Type inference & checking**: default unsuffixed ints to `i32` (with late inference across generic calls) and floats to `f32`; no implicit numeric casts (`E0301`); range check literals against inferred type and target pointer width (`E0319`); exhaustive `match` (`E0312`); `?` error matching (`E0313`).
5. **Ownership, views, linearity & effects**: enforce single ownership, `@copy` checks (`E0401`), Law of Exclusivity (`E0404`), call-site `mut` (`E0406`), use-after-move (`E0407`), returned `view`/`mut` with `from` (`E0409`), `@linear` consumption on all paths (`E_LINEAR_UNCONSUMED`), transitive `@no_alloc` (`E_ALLOC_IN_NO_ALLOC`), and explicit `uses` on `pub fn` (`E0315`).
6. **Backend contract & trap codes**: check exact `TrapCode` numbers `0..=17` (noting Wasm collapses host traps to `unreachable`), CORE-MATH `0 ULP` transcendentals, shortest round-trip float display, and `conformance/verify.py` verification.

## 4. Known Spec-vs-Core-Slime Gaps (`SL-FES-004`)

Disclosed honestly so `Y11` knows exactly what sits outside Core Slime v1:

- Core Slime v1 intentionally omits traits, generics, closures, strings, `Map`/`Set`, `table<T>`/`columns<T>`, `@linear`, `@no_alloc`, `@gpu`, `forall`/`std.verify`, capabilities beyond `Clock`, blocking channel waits, and arbitrary thread interleavings.
- `conformance/table.toml` contains a small set of recorded backend `[[gaps]]` (exact count in [`facts.json`](../generated/facts.json)).
- `docs/spec/01-grammar-and-types.md` §2 EBNF predates `defer`/`errdefer` and `@when(...)`/`when` conditional syntax; normative grammar notes in `01#1.2` / `01#2` and `docs/spec/generated/trap-codes-and-abi.md` carry the exact generated keyword list.
- Full `08..11` promotion into top-level `docs/spec/08-*.md`..`11-*.md` (so `conformance/SPEC_RULES.md` indexes them directly alongside `00..07`) waits for PR #186's `conformance/` changes to merge onto `v0.1.0/integration`.
