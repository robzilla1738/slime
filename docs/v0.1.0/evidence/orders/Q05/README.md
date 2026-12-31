# Q05 · Teach from working applications

**Status:** submitted for independent review on `v0.1.0/work/Q05-teach-from-working-applications` (base `v0.1.0/integration` `874cd870`). [Brief](../../../work/Q05.md) · [Scorecard](../../../SCORECARD.md)

## Summary

Repaired drifted documentation facts and catalog completeness on `v0.1.0/integration`, expanded the executable Slime Book with four new chapters covering working repo applications, editions/diagrams, deployment/debugging/measured limits, and the five-user pilot kit, and built a single-file, zero-CDN, searchable, mobile-ready offline manual (`docs/book/offline-help.html`).

### Deliverables

1. **Fixed real `ERROR_CATALOG` and generated spec-fact drift on `v0.1.0/integration` (`874cd870`):**
   - Added 5 missing cluster error codes to `crates/slime-diagnostics/src/explain.rs` (`E_BAD_GRAD_RESP`, `E_BAD_SHARD_REQ`, `E_EMPTY_RANKS`, `E_NON_FINITE_LOSS`, `E_NON_FINITE_PARAM`) in alphabetical order.
   - Regenerated `docs/spec/generated/{facts.json,cli-and-mcp.md,stdlib-and-packages.md,diagnostics.md,targets.md,trap-codes-and-abi.md,rule-index.md}` and the inline generated block in `docs/spec/00-overview.md` via `python3 -B tools/spec_facts.py --write`.
   - Removed the hand-typed error count (`253`) and hardcoded `std.*` list from `docs/book/reference.md`, pointing directly to the generated catalogs.
2. **Executable book expansions (`docs/book/`):**
   - `07-working-apps-tour.md`: tour across `examples/01_hello_math.slime`, `apps/slime_shop`, `apps/fluid`, `apps/dispatch`, `apps/relay`, `packages/tensor`, and `packages/edge_science`, with 3 runnable `slime,run` patterns (explicit route refusal, sentinel-padded strided read, memory reclamation ledger).
   - `08-editions-and-diagrams.md`: edition guide (`0.4`, `0.5`, `2026`, `slime fix --edition`), capability flow diagram + `compile_fail(E0315)` proof, and memory/execution layout diagram (stack, owned heap, SoA `table<T>`/`columns<T>`, S04 stackless coro frames, T05 resident GPU buffers).
   - `09-deploy-debug-and-limits.md`: build/package/size workflow, `SLMDEVR1` / `slime open --json` debugging, tested recovery drill table + `compile_fail(E0008)` / `compile_fail(E0406)` proofs, and honest measured overhead & limitations table linked to S04, X09, M03, and T07.
   - `10-pilot-user-kit.md`: self-contained 4-task rubric and anonymous session template for the **5 external pilot users** (explicitly open).
   - `index.md`: updated navigation linking chapters 7–10, `offline-help.html`, generated catalogs, and `skills/slime/SKILL.md`.
3. **Searchable offline help & automated verifier (`tools/q05/`):**
   - `tools/q05/build_offline_help.py` (`--write` / `--check`): builds `docs/book/offline-help.html` (`172,255 B`, `20` sections) from `docs/book/*.md`, `skills/slime/SKILL.md`, and `docs/spec/generated/*`, embedding zero external URLs/CDNs and reading version/counts directly from `docs/spec/generated/facts.json`.
   - `tools/q05/verify_q05.py`: end-to-end check covering `spec_facts.py --check`, `gen_v007_api_docs.py --check`, `build_offline_help.py --check`, `tools/check_docs_codeblocks.sh`, inherited ticket `04` (`slime new` starters), recovery drills, and headless Chrome desktop/phone rendering.

## Machine & Tool Versions

- Host: macOS `arm64`, Apple M5 Max (18 cores)
- Tools: `python3` `3.15.3`, Google Chrome headless, `slime` debug built from branch at `874cd870` + `explain.rs` fix

## Before (Baseline on `874cd870`)

`python3 -B tools/spec_facts.py --check` failed with 5 errors:
- `diagnostic codes emitted in crates/ missing from ERROR_CATALOG: ['E_BAD_GRAD_RESP', 'E_BAD_SHARD_REQ', 'E_EMPTY_RANKS', 'E_NON_FINITE_LOSS', 'E_NON_FINITE_PARAM']`
- stale `docs/spec/generated/facts.json`
- stale `docs/spec/generated/cli-and-mcp.md`
- stale `docs/spec/generated/stdlib-and-packages.md`
- stale inline block in `docs/spec/00-overview.md`

## Reproduction Commands

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR=".slime-local/targets/Q05"

cargo build --locked --offline -p slime-cli --bin slime
python3 -B tools/q05/verify_q05.py "$CARGO_TARGET_DIR/debug/slime"
cargo test --locked --offline -p slime-diagnostics
cargo clippy --locked --offline --no-deps -p slime-diagnostics -- -D warnings
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

## Observed Results

- `spec_facts.py --check`: `OK: spec facts verified (compiler=0.0.10, keywords=36, stdlib=56, packages=58, cli=49, mcp=16, targets=29, diagnostics=274)`
- `gen_v007_api_docs.py --check`: `OK: docs/v0.0.7-api-reference.md matches contracts/v007_ops.toml`
- `build_offline_help.py --check`: `OK: docs/book/offline-help.html fresh (172255 bytes, 20 offline sections)` (zero external URLs)
- `check_docs_codeblocks.sh`: `OK: verified 106 slime code blocks (check=11, run=52, pkg=1, compile_fail=42, ignore=0, legacy_spec_fragments=0)`
- Inherited ticket `04` (`slime new` starters):
  - `app`: check ok, VM test ok, JIT test ok, native build ok
  - `game`: check ok, VM test ok, JIT test ok
  - `lib`: check ok, VM test ok, JIT test ok, web Wasm build ok (`221 B`)
  - `service`: check ok, VM test ok, JIT test ok
- Recovery drills: `slime explain --json` passed for `E0008`, `E0315`, `E0406`, `E_EMPTY_RANKS`, `E_BAD_GRAD_RESP`, `E_BAD_SHARD_REQ`, `E_NON_FINITE_LOSS`, `E_NON_FINITE_PARAM`; `slime guide --list --json` returned valid catalog; tampered `SLMDEVR1` `.slimecase` rejected by `slime open --json`.
- Headless Chrome: desktop `1280x800` and phone `390x844` both rendered all `20` offline sections cleanly.

## Open External Check (Not Counted as Passed)

- **People (`plan.json` `external`):** **five pilot users** have not yet completed the `docs/book/10-pilot-user-kit.md` rubric (`build`, `diagnose`, `test`, `distribute`). Kept honestly open.
- **Note on ticket 04 & runtime/perf:** zero changes to compiler codegen or runtime; only 5 static documentation entries added to `slime-diagnostics/src/explain.rs`.
