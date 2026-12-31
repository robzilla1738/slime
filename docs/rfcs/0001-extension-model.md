# RFC 0001: Public Extension Model Without Compiler Special Cases

- **Status:** Accepted (baseline policy for `v0.1.0`)
- **Affected rules:** `SL-OVR-001`, `SL-FES-001`, `SL-FES-002`, `SL-FES-003`
- **Core Slime impact:** None (uses existing language surface)
- **Editions:** `2026` (interoperates with `0.4`/`0.5` consumers)

## 1. Motivation

Contributors need to add ordinary library capabilities, platform adapters, and lint/diagnostic rules without patching compiler internals for application-specific logic.

## 2. Design

1. **Ordinary library capabilities:** modeled as pure Slime packages (`slime.toml` with explicit `capabilities = []` and zero `unsafe`) whose state/quota values are passed explicitly (`tools/y11/sample_ext/cap_meter/`).
2. **Platform adapters:** explicit typed descriptors/enums returning `Result` on unsupported operations with zero silent fallback (`tools/y11/sample_ext/platform_adapter/`).
3. **Diagnostics & lints:** pure rule functions (matching `packages/slime_lints/src/lib.slime`) or standalone source checkers (`tools/y11/sample_ext/custom_diag/check_rule.py`) returning machine-readable codes and spans. Compiler-emitted codes live solely in `crates/slime-diagnostics/src/explain.rs` and stay synchronized via `tools/spec_facts.py --check`.
4. **Reversible dependency evolution:** keep `v1` entry points intact when introducing `v2` APIs so old consumers, new consumers, and rollbacks share one graph cleanly (`tools/y11/sample_ext/dep_graph/`).

## 3. Capabilities, memory, and unsafe surface

Zero new capabilities, zero implicit allocations, zero `unsafe` blocks.

## 4. Compatibility, deprecation, and rollback

Additive `v2` APIs allow `old_consumer` to run identically on `v1` and `v2`, and roll back to `v1` with identical output. `new_consumer` fails closed at compile time if pointed at `v1`.

## 5. Failure modes and negative tests

- Quota exhaustion / over-limit allocation fails closed (`Err`).
- Unsupported platform operation (`has_fs = false`) fails closed (`Err`).
- Forbidden pattern caught by custom diagnostic returns non-zero exit with exact `file:line:col`.
- `new_consumer` against `ext_lib_v1` fails compilation (missing `score_v2`).

## 6. Targeted proof plan

Run `python3 -B tools/y11/verify_y11.py <slime-bin>`.
