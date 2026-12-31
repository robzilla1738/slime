# Contributing to Slime

Welcome. This directory documents how Slime evolves safely, how subsystems fit together, and how an outside contributor adds a library capability, platform adapter, or diagnostic with no compiler special case.

## Guides

- [Governance, editions, RFCs, bisection, backports, stability, and incidents](governance.md)
- [Subsystem architecture (verified against `Cargo.toml` and `facts.json`)](architecture.md)
- [RFC template](../rfcs/TEMPLATE.md) and [RFC 0001 · Extension model](../rfcs/0001-extension-model.md)
- [Outside-contributor walkthrough protocol (external check)](outside-contributor-protocol.md)
- [Self-contained contributor extension kit](../../tools/y11/verify_y11.py)

## First contribution: run one targeted proof

Always keep build outputs isolated and low-disk (`CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0`):

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo build --locked --offline -p slime-cli --bin slime

# Pure Slime package (VM + JIT)
target/debug/slime check packages/edge_science
target/debug/slime test packages/edge_science/tests --backend vm
target/debug/slime test packages/edge_science/tests --backend jit

# One Rust crate test + strict lint
cargo test --locked --offline -p slime-diagnostics
cargo clippy --locked --offline --no-deps -p slime-diagnostics -- -D warnings

# Docs & spec single source of truth
python3 -B tools/spec_facts.py --check
bash tools/check_docs_codeblocks.sh
python3 -B tools/y11/verify_y11.py target/debug/slime
```

## Five rules for every PR

1. Keep scope tight to one subsystem or package; never widen permissions, limits, or tolerances.
2. Add a failing-first test or negative control alongside every fix.
3. No compiler special cases for application or ordinary package code.
4. Keep `docs/spec/generated/*` consistent with source (`python3 -B tools/spec_facts.py --check`).
5. Never commit secrets, tokens, or host paths.
