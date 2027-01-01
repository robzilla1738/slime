# Slime Subsystem Architecture

This map reflects the real workspace layout in `Cargo.toml` (`33` workspace crates; compiler `0.0.10`, LLVM `23`, `52` CLI commands, `57` stdlib modules, `274` cataloged diagnostics). It supersedes older snapshots referencing LLVM 18 or 15 CLI commands.

## Compilation and execution pipeline

```text
  Source (.slime) + slime.toml
    |
    v
  crates/slime-syntax       Lexing, parsing, editions, syntax errors
    |
    v
  crates/slime-pkg          Manifests, lockfiles, offline package graph
  crates/slime-hir          Two-pass name resolution, attrs, DefHash
    |
    v
  crates/slime-check        Types, traits, capabilities, refinements, exclusivity
    |
    v
  crates/slime-lower        Lowering to MIR, GPU IR, interop ABI
    |
    v
  crates/slime-mir          Typed CFG mid-level IR, ownership, bounds, safety passes
    |
    +--> crates/slime-vm         Reference oracle interpreter
    +--> crates/slime-cranelift  Fast JIT compilation & hot-swap
    +--> crates/slime-llvm       LLVM 23 IR -> native & wasm32 (+ stackless coros)
    +--> crates/slime-gpu        Naga -> WGSL / MSL / HLSL / SPIR-V + SLMDEVR1 replay
    +--> crates/slime-interop    C/TS/Python/Swift/Kotlin/C#/Go/WIT bindings
```

## Supporting crates

| Area | Crates |
| --- | --- |
| Diagnostics & tooling | `crates/slime-diagnostics`, `crates/slime-db`, `crates/slime-lsp`, `crates/slime-debug`, `crates/slime-cli` |
| Replay, verification & fuzzing | `crates/slime-replay`, `crates/slime-verify`, `crates/slime-fuzz` |
| Runtime services | `crates/slime-io`, `crates/slime-tasks`, `crates/slime-net`, `crates/slime-store`, `crates/slime-app`, `crates/slime-live`, `crates/slime-cluster` |
| Stdlib, math & interop helpers | `crates/slime-stdlib`, `crates/slime-math`, `crates/slime-bind-registers`, `crates/slime-forks` |
| Migrations & ports | `crates/slime-migrate`, `crates/slime-port` |
| Independent specification & test tools | `formal/`, `conformance/`, `compiler/`, `tools/test-allocator` |

## Adding extensions without compiler special cases

1. **Ordinary library capability:** add a pure package under `packages/` with explicit `capabilities = []` and consumer tests (example: `tools/y11/sample_ext/cap_meter/`).
2. **Platform adapter:** model platform differences as an explicit typed config/interface returning `Result` on unsupported operations — zero silent fallback (example: `tools/y11/sample_ext/platform_adapter/`).
3. **Diagnostic or lint rule:** add pure lint checks following `packages/slime_lints/src/lib.slime` (or standalone rule checks like `tools/y11/sample_ext/custom_diag/check_rule.py`), or register compiler codes in `crates/slime-diagnostics/src/explain.rs` and run `python3 -B tools/spec_facts.py --check`.
4. **Cross-engine verification:** keep VM, JIT, native, Wasm, and GPU consistent using `conformance/verify.py` and `docs/spec/11-core-slime-and-frontends.md`.
