# Y11 · Give contributors a language they can extend

**Status:** submitted for independent review on `v0.1.0/work/Y11-give-contributors-a-language-they-can-extend` (base `v0.1.0/integration` `152510da`). [Brief](../../../work/Y11.md) · [Scorecard](../../../SCORECARD.md)

## Summary

Published complete contributor governance, RFC process, up-to-date subsystem architecture (matching all `32` crates in `Cargo.toml` and `docs/spec/generated/facts.json` rather than stale LLVM 18 / 15-command docs), outside-contributor protocol, and a runnable extension proof kit under `tools/y11/` demonstrating an ordinary library capability, a platform adapter, a custom diagnostic rule, and an additive `v1 -> v2 -> v1` reversible migration on one dependency graph — with zero compiler special cases and zero edits to `crates/`, `runtime/`, `Cargo.toml`, or `docs/spec/generated/`.

### Deliverables

1. **Contributor & governance guides (`docs/contributing/`):**
   - `README.md`: first-contribution walkthrough and exact single-targeted-proof commands.
   - `governance.md`: defines all 9 policies (edition compatibility, RFC review, feature experiments, deterministic `git bisect`, backport policy, package ownership, stability matrix synced to `facts.json`, incident response citing `SECURITY.md`, deprecation diagnostics).
   - `architecture.md`: verified pipeline and crate map covering all `32` workspace crates (`compiler 0.0.10`, LLVM `23`, `50` CLI commands, `57` stdlib modules, `274` diagnostics).
   - `outside-contributor-protocol.md`: 6-task rubric and anonymous log template for the **external outside contributor** (honestly open).
2. **RFC framework (`docs/rfcs/`):**
   - `TEMPLATE.md`: standard Slime RFC template tied to `SL-*` rule IDs and Core Slime rules.
   - `0001-extension-model.md`: accepted baseline extension model with zero compiler special cases.
3. **Working sample extension kit & automated verifier (`tools/y11/`):**
   - `sample_ext/cap_meter/`: pure Slime 2026 ordinary library capability (`QuotaMeter`), zero `unsafe`, zero implicit caps.
   - `sample_ext/platform_adapter/`: interchangeable `Desktop`/`Embedded` adapters failing closed (`Err`) on unsupported ops (`has_fs = false`, over-budget buffers).
   - `sample_ext/custom_diag/check_rule.py`: JSON diagnostic checker (`Y11_NO_UNSAFE`, `Y11_NO_TODO_MARKER`) ignoring comments and string literals, returning exit `1` on violation and `0` on clean source.
   - `sample_ext/dep_graph/`: `ext_lib_v1` and additive `ext_lib_v2` (preserves `score_v1` alongside `score_v2`).
   - `verify_y11.py`: verifies every referenced repo path (`57` paths), all `32` Cargo workspace members, `governance.md` matrix parity against `facts.json`, VM + JIT runs of `cap_meter`/`platform_adapter`, `custom_diag` positive + negative controls, `dep_graph` (`old_consumer` on `v1`, `new_consumer` fail-closed on `v1`, upgrade `v1 -> v2` passing both `old_consumer` and `new_consumer`, reversible rollback `v2 -> v1` passing `old_consumer`), `spec_facts.py --check`, and `tools/check_docs_codeblocks.sh`.

## Machine & Tool Versions

- Host: macOS `arm64`, Apple M5 Max (18 cores)
- Tools: `python3` `3.15.3`, `slime` debug built from `152510da`

## Failing-First Check

Before adding `docs/contributing/`, `docs/rfcs/`, and `tools/y11/`, none of those directories existed on `152510da`, and `docs/architecture.md` still documented older LLVM 18 / 15-command counts.

## Reproduction Commands

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR=".slime-local/targets/Y11"

cargo build --locked --offline -p slime-cli --bin slime
python3 -B tools/y11/verify_y11.py "$CARGO_TARGET_DIR/debug/slime"
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

## Observed Results

```text
docs: verified 57 repo paths and all 32 workspace crates + facts.json matrix
ext: cap_meter + platform_adapter passed VM and JIT
ext: custom_diag flagged bad.slime (Y11_NO_UNSAFE line 2), ignored comments/strings, rejected missing file
ext: dep_graph v1 -> v2 -> v1 reversible migration + negative control passed
spec_facts: OK: spec facts verified (compiler=0.0.10, keywords=36, stdlib=57, packages=58, cli=50, mcp=16, targets=29, diagnostics=274)
codeblocks: OK: verified 106 slime code blocks (check=11, run=52, pkg=1, compile_fail=42, ignore=0, legacy_spec_fragments=0)
Y11 verify OK
```

Zero changes to compiler/runtime code or guarded binary sizes/speeds.

## Open Checks (Honestly Reported)

- **External (`plan.json`):** `people: one outside contributor` remains open (protocol ready in `docs/contributing/outside-contributor-protocol.md`).
- **Raised bar (`draft S03`):** `docs/spec/11-core-slime-and-frontends.md`, `docs/spec/rules.toml` (`47` rules), and `conformance/table.toml` (`1,090` rows, `5` gaps) exist on the base line; a fresh independent second front-end run passing `>= 98%` of all `1,090` conformance rows is **not** performed or claimed in this PR.
- **Security contact (`C06`):** `SECURITY.md` still awaits a project-owner-assigned private contact address.

## Wave 2B Addendum — Independent Second Front-End (`tools/s03_frontend/`, `draft S03`)

Added a standalone, clean-room Python Core Slime second front-end under `tools/s03_frontend/` (`lexer.py`, `parser.py`, `checker.py`, `__init__.py`, `run_conformance.py`, `conformance_report.json`) built strictly from `docs/spec/11-core-slime-and-frontends.md`, `docs/spec/01-grammar-and-types.md`, `docs/spec/generated/trap-codes-and-abi.md` (36 keywords), and `contracts/v007_ops.toml`. The front-end never imports `crates/` and never reads `conformance/table.toml` (only `run_conformance.py` compares finished verdicts against `table.toml` afterwards).

```sh
python3 -B tools/s03_frontend/run_conformance.py
```

Observed results (`tools/s03_frontend/conformance_report.json`, exit `0`):

- **Total rows:** **`1,080 / 1,090` (`99.08%`, exceeding `>= 98%`)**
- **`works` accepted:** `1,038 / 1,039` (`99.90%`)
- **Runtime traps (`refused:TRAP_*`) accepted statically:** `33 / 33` (`100%`)
- **Static refusals (`refused:E*`) caught:** **`9 / 18`** (honestly disclosed — catches `use_after_move`, `borrow_parent`, `linear_unconsumed`, `no_alloc_heap`, `gpu_divergent_barrier`, `gpu_binding_alias`, `private_effect`, `clock_precision`, `literal_width`; still misses `Net.dns_resolve`, `str` escape into `spawn`, 5 desktop `Window.*` op refusals, and 2 `Gpu.*_barrier` outside `@gpu`)
- **Independent negative controls:** `10 / 10` (`double_colon`, `unclosed_brace`, `unterminated_str`, `unterminated_comment`, `immutable_assign`, `type_mismatch_int_float`, `type_mismatch_str_int`, `no_alloc_vec`, `missing_console_effect`, `gpu_divergent_barrier`).
- Still open: full type inference/trait solver/full `E0310`/`E0331` refusal recall (`9/18` remaining) and the external outside-contributor trial.
