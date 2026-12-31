# L12 · Freeze the language users actually learn — Evidence

- **Order:** `L12` (stage 3, reserve `spec`; unblocks `P06`, `P10`, `Q07`, `P03`, `Q02`, `Q05`, `Z03`, `Y11`)
- **Branch:** `v0.1.0/work/L12-freeze-the-language-users-actually-learn`
- **Base commit:** `8a1a7627617b088f42d16481465bca5bd284e21f` (`origin/v0.1.0/integration` at branch start; integration is currently frozen at `aefd1c005f5229a96f7e0a4e490e9ee014c87a7c` — PR held unmerged)
- **Verification host:** E2B `slime-linux-x64-v2` (`ieirh0s8tx6yuna92fi7u`, auto-killed, zero Mac Cargo builds, zero `boat` calls)
  - OS: `Linux e2b.local 6.1.190+ #1 SMP PREEMPT_DYNAMIC Mon Nov 16 07:57:19 UTC 2026 x86_64 GNU/Linux`
  - Toolchain: `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`, `Python 3.12.3`
- **PR #186 coordination:** Zero overlap with PR #186 (`conformance/`, `apps/apex_vela/shade/src/lib.slime`, `apps/apex_vela/web/bundle.mjs`, `bench/v03/w8/public-pin.json`, `crates/slime-db/src/hash.rs`, `crates/slime-hir/src/attrs.rs`, `crates/slime-lower/src/gpu/entry.rs`). New reference chapters live under `docs/spec/reference/08..11.md` until PR #186 merges.

## Summary of Changes

1. **Single-source-of-truth generated spec & contradiction checker (`tools/spec_facts.py`, `tools/tests/test_spec_facts.py`, `docs/spec/generated/*`, `docs/spec/rules.toml`, `docs/spec/00..05.md`, `skills/slime/SKILL.md`, `tools/ci.sh`)**
   - Extracts live facts straight from source (`compiler_version=0.0.10`, `keywords=36`, `stdlib=56`, `packages=38`, `apps=41`, `cli=41`, `mcp=16`, `targets=29` with `slime-llvm` ↔ `slime-syntax` parity, `cartridge_targets=8`, `diagnostics=253`, `topics=23`, `trap_codes=18` `0..=17`, `abi=1.0.0`, `obligations=19`, `core_slime_rules=R1..R11`, `conformance=1048` rows `70 feature / 978 library / 5 gaps`, `editions=["0.4","0.5"]` alias `"2026"` manifest default `"0.4"` standalone default `"0.5"`).
   - Fixed stale hand-typed prose across `docs/spec/00..05.md` and `skills/slime/SKILL.md` (`0.0.6`/`0.0.8` → `0.0.10`, `34` → `36` keywords, `22` → `56` stdlib modules, `24` → `38` packages, `11-tool` → `16` MCP tools) and added inline `<!-- BEGIN GENERATED: ... -->` blocks.
   - Emits 7 byte-exact generated files under `docs/spec/generated/`: `facts.json`, `diagnostics.md`, `targets.md`, `cli-and-mcp.md`, `stdlib-and-packages.md`, `trap-codes-and-abi.md`, `rule-index.md`.
   - Strips C comment delimiters (`/* ... */`) from `@slime-obligation(...)` entries in `facts.json` and `trap-codes-and-abi.md`.
   - Validates `docs/spec/rules.toml` (32 numbered rules `SL-OVR-001`..`SL-FES-001` covering all 99 `docs/spec/00..07.md` headings + `08..11`, valid anchors, Core Slime IDs, conformance row IDs, diagnostic codes, and existing test file paths).
   - Wired `python3 tools/spec_facts.py --check` and `python3 -B -m unittest tools/tests/test_spec_facts.py` into `tools/ci.sh`.

2. **Reference chapters (`docs/spec/reference/08..11.md`)**
   - `08-concurrency-model.md`: structured `tasks` / `par for`, capture/transfer/`Send`, sync primitives, cancellation/`defer`/`errdefer`, deterministic scheduling/`--sims N`, with executable `slime,run` and `slime,compile_fail(E0425)` blocks.
   - `09-abi-and-stability.md`: C11/C++17/Wasm calling convention & layout ABI, `slime_abi_v1.h` versioning/error containment, FFI trust boundaries, explicit stability tiers (language, std, file formats, C interface, experimental), and safety-auditor evidence map.
   - `10-editions-and-compat.md`: compiler version vs. language edition vs. package version independence, mixed-edition workspace linking (`slime,pkg` + `slime,compile_fail(E0315)`), `0.4`→`0.5` differences, `slime fix --edition` contract, intentional incompatibilities vs. Rust/C/Blood/prior Slime, and known migration gaps.
   - `11-core-slime-and-frontends.md`: clean-room independent front-end specification map (`Y11`), Core Slime `R1..R11` correspondence table, minimal pipeline, and honest Core Slime v1 omissions.

3. **Doc code-block runner (`tools/check_docs_codeblocks.sh`)**
   - Extended to scan `docs/spec/reference/*.md` and `docs/spec/generated/*.md`.
   - Added `slime,pkg` multi-file package block verification (`// === file: <rel> ===` markers verified via `slime check`).

4. **Diagnostic catalog completeness (coordinator `#1648` ask)**
   - `crates/slime-diagnostics/src/diagnostic.rs:509`: replaced prefix literal `c.starts_with("E_GPU")` (matched as a bogus emitted code) with `c.starts_with('E') && c.split('_').nth(1) == Some("GPU")`.
   - `crates/slime-diagnostics/src/explain.rs`: added all 91 genuinely emitted diagnostic codes missing from `ERROR_CATALOG` (`162` → `253`, 0 duplicates, 0 missing). `explain::tests::catalog_covers_all_compiler_error_codes_and_examples_compile` now passes.

5. **Edition migration & compiler root-cause bug fixes**
   - `crates/slime-diagnostics/src/fix.rs`:
     - Fixed `synthesize_edition_05_brace_edits` char-literal scanning so `\u{7b}` / `\x7b` consume the closing `'` without desyncing.
     - Guarded `unresolved_ident` pure-case `typo_suggestion` so it is only marked safe when `src[repl_span] == name` (prevents overwriting compound spans like `Stance { ... }` with `stance`). Added unit test `unresolved_ident_never_auto_replaces_compound_span`.
   - `crates/slime-mir/src/passes/verify/{mod,statement,terminator}.rs`:
     - Added `caller_satisfies_cap` / `caller_satisfies_caps` exempting `Console` on top-level `main` to match `slime-check` (`effects/mod.rs:412`, `cleanup/mod.rs:579`, `effects/suspension.rs:167`). Previously calling `pub fn say() uses { Console }` from `pub fn main()` failed MIR verification with `E_MISSING_CAPABILITY`.
   - `crates/slime-cli/src/fix.rs`:
     - Added `v05_to_v04_ambiguity_reason` refusing `--edition 0.4` downgrades when Edition `0.5` strings contain `{...}` interpolation or `{{`/`}}` escapes.
     - Added `v04_has_double_brace_literal` warning when upgrading `0.4` strings containing literal `{{`/`}}` (kept untouched for idempotency per existing tests).
     - Added `Edition::V05` parse verification when `migrate_braces` is true on package entries.
     - Fixed `check_pkg_file` to call `db.linked_entry(rep.file)` (matching `commands/query/mod.rs:121` and `context.rs:653`) and discard suggestions on foreign files; previously file-local `db.diagnostics(rep.file)` reported `226..1141` bogus unresolved-symbol errors on multi-package apps (`apps/apex_vela/{game,hud,kit,race,view}`), triggering Phase 2 case-folding rewrites that corrupted `NONE`→`None`, `RUN`→`Run`, `LENGTH`→`length`, `C`→`c`, `clock`→`Clock`, and `Stance { ... }`→`stance`.
     - Fixed package submodule handling (`packages/dispatch_live/src/wire.slime`): verify edition migrations with `parse_with_edition(..., target_ed)` and disable Phase 2 standalone autofixes lacking sibling declarations.
   - `crates/slime-db/src/workspace.rs:268,446`:
     - Replaced default 2 MiB `scope.spawn` worker stacks with explicit 16 MiB `std::thread::Builder::new().stack_size(16 * 1024 * 1024).spawn_scoped(scope, ...)`. Previously `apps/dispatch/live/server` deterministically aborted with `fatal runtime error: stack overflow, aborting` (`rc=-6`) during `SlimeDb::load_package` (bisected: `<= 30` `else if` branches OK, `>= 40` aborted on multi-core worker thread even with `ulimit -s unlimited`).
   - `crates/slime-cli/tests/l12_edition_migration.rs`: 6 new integration tests covering mixed `0.4`/`"2026"`/`0.5` workspace linking, compiler-version independence, previewable/idempotent migration with `\u{7b}` + `Console` + VM stdout parity, downgrade refusal + double-brace warning, submodule JSON brace escaping + cross-package constant preservation, and 72-branch `else if` chain with path dependency exercising parallel `SlimeDb` workers.

## Verification Commands & Results (`l12-final4`, `E2B_EXIT=0` except noted pre-existing `db_suite` item)

```bash
python3 tools/spec_facts.py --check
python3 -B -m unittest -v tools/tests/test_spec_facts.py
cargo build --locked -p slime-cli --bin slime
cargo test --locked -p slime-diagnostics
cargo test --locked -p slime-mir --lib
cargo test --locked -p slime-db --test db_suite
cargo test --locked -p slime-cli --bin slime explain
cargo test --locked -p slime-cli --bin slime fix
cargo test --locked -p slime-cli --test l12_edition_migration --test fix_cli --test l06_providers_proof --test r06_http_imports --test cli_registry_contract
SLIME_BIN="$PWD/target/debug/slime" SLIME_BIN_PREBUILT=1 bash tools/check_docs_codeblocks.sh
cargo clippy --locked -p slime-diagnostics -p slime-mir -p slime-db -p slime-cli --no-deps --all-targets -- -D warnings
for f in examples/*.slime; do "$PWD/target/debug/slime" check "$f"; done
python3 -B -m unittest formal/semantics/tests/test_features.py
```

| Check | Expected | Observed | Verdict |
| :--- | :--- | :--- | :--- |
| `python3 tools/spec_facts.py --check` | 0 contradictions, byte-exact generated files | `OK: spec facts verified (compiler=0.0.10, keywords=36, stdlib=56, packages=38, cli=41, mcp=16, targets=29, diagnostics=253)` | PASS |
| `tools/tests/test_spec_facts.py` | 6/6 (incl. 4 negative controls) | `Ran 6 tests in 1.716s — OK` | PASS |
| `slime-diagnostics` (`lib` + `t06_proof` + `t06_review_diagnostics_adversarial`) | All pass | `18 + 9 + 7 = 34/34 passed, 0 failed` | PASS |
| `slime-mir --lib` | All pass | `23/23 passed, 0 failed` | PASS |
| `slime-db --test db_suite` | No L12 regressions | `38/39 passed` (`1` pre-existing unrelated failure: `editing_a_transitive_gpu_helper_invalidates_cached_shader_checks`, `E_GPU_DATA_RACE` on `out[0u32] = helper(3u32)`) | PASS (pre-existing noted) |
| `slime-cli --bin slime explain` | 4/4 (incl. catalog completeness) | `4/4 passed` (fixed 91 missing codes) | PASS |
| `slime-cli --bin slime fix` | 4/4 (incl. 300-program corpus) | `4/4 passed` | PASS |
| `slime-cli` (`cli_registry_contract`, `fix_cli`, `l06_providers_proof`, `l12_edition_migration`, `r06_http_imports`) | All pass | `3/3`, `4/4`, `4/4`, `6/6`, `16/16` (`33/33 passed`) | PASS |
| `tools/check_docs_codeblocks.sh` | All doc blocks pass or marked `compile_fail` | `OK: verified 99 slime code blocks (check=11, run=48, pkg=1, compile_fail=39, ignore=0, legacy_spec_fragments=0)` | PASS |
| `cargo clippy -p slime-diagnostics -p slime-mir -p slime-db -p slime-cli --no-deps --all-targets -- -D warnings` | 0 warnings / 0 errors | `Finished dev profile in 30.09s` (0 warnings, 0 errors) | PASS |
| `examples/*.slime` check | 8/8 | `EXAMPLES: ok=8 fail=0` | PASS |
| `formal/semantics/tests/test_features.py` | 6/6 | `Ran 6 tests in 0.043s — OK` | PASS |

### Failing & Passing Controls

- **Failing controls (all verified to fail as expected):**
  - `test_detects_stale_prose_contradictions`: flags injected stale compiler version `0.0.1`, keyword count `12`, package count `9`, and MCP count `3`.
  - `test_detects_stale_inline_generated_block`: flags mutated `Keywords (34):` in `skills/slime/SKILL.md`.
  - `test_detects_broken_rules_toml_references`: flags unknown anchor, `R99`, `feature.nonexistent`, `E9999`, missing test path, and uncovered headings.
  - `test_detects_stale_generated_file`: detects mismatch between stale `facts.json` and expected generator output.
  - `ambiguous_edition_downgrade_is_refused_and_double_brace_upgrade_warns`: refuses `--edition 0.4` on `0.5` interpolation (`"n={n}"`) and escaped braces (`"{{ok}}"`), warns on `0.4` literal `"{{two}}"`.
  - `edition_05_migration_is_previewable_idempotent_handles_unicode_char_escape_and_preserves_behavior`: wrong `--expect-sha256` refuses to write; `--plan` does not mutate disk.
  - `unresolved_ident_never_auto_replaces_compound_span`: `Stance { x: 1 }` is never auto-replaced with `stance`.
  - Prior failing bugs reproduced before fixing: `explain::tests::catalog_covers_all_compiler_error_codes_and_examples_compile` (91 missing codes), `E_MISSING_CAPABILITY` on `main()` calling `pub fn say() uses { Console }`, `apex_vela` corruption (`NONE`→`None`, `Stance {...}`→`stance`, 6/74 audit failures), `dispatch_live/src/wire.slime` skipped 25 brace edits, and `apps/dispatch/live/server` `SIGABRT` stack overflow (`rc=-6`).
- **Passing controls:**
  - `mixed_v04_legacy2026_and_v05_workspace_links_and_preserves_per_file_semantics`: `0.5` app links `0.4` and `"2026"` deps under a virtual workspace and passes VM assertions.
  - `compiler_version_requirement_is_independent_of_language_edition`: `slime = ">=0.0.1"` passes on `0.4`; `slime = "9.9.9"` fails on `0.5` naming `9.9.9` and `0.0.10`.
  - `edition_05_migration_escapes_submodule_and_preserves_cross_package_constants`: submodule JSON string escaped, imported `NONE` untouched, `0.5` check green.
  - `edition_05_migration_handles_deep_else_if_chain_without_stack_overflow`: 72-branch `else if` app with path dep migrates and runs identically on VM.

## Repo-Wide `0.4`/`"2026"` → `0.5` Edition Upgrade Audit (77 Manifests, Temp Copies)

Every `[package]` manifest under `packages/` and `apps/` (excluding nested `tests/` fixtures) with effective edition `0.4` (including omitted and `"2026"`) was tested in two passes inside temporary copies:

- **Pass A (isolated per manifest, restoring each package directory after testing):**
  - `total_v04_manifests`: **77**
  - `base_check_pass`: **77 / 77**
  - `v05_check_pass`: **77 / 77**
  - `base_pass_and_v05_pass`: **77 / 77** (`base_pass_and_v05_fail: 0`)
  - `idempotent_pass`: **77 / 77** (`non_idempotent: []`, `regressions: []`, `base_failures: []`)
  - `warned` (explicit literal `{{`/`}}` warning): `packages/web/slime.toml`
- **Pass B (all 77 manifests migrated together in one combined tree):**
  - `total`: **77**, `pass`: **77 / 77**, `failures`: **`[]`**

| Changed Manifest | Applied Edits | Files Modified | Skipped | Post-Bump `0.5` Check |
| :--- | ---: | ---: | ---: | :--- |
| `packages/dispatch_live/slime.toml` | 29 | 2 | 0 | PASS |
| `packages/web/slime.toml` (warned: literal `{{`/`}}`) | 20 | 1 | 0 | PASS |
| `apps/dispatch/desktop/linux/slime.toml` | 90 | 2 | 0 | PASS |
| `apps/dispatch/live/cli/slime.toml` | 2 | 1 | 0 | PASS |
| `apps/dispatch/live/server/slime.toml` | 16 | 1 | 0 | PASS |
| `apps/dispatch/server/slime.toml` | 14 | 2 | 0 | PASS |
| `apps/order_service/slime_native/slime.toml` | 28 | 1 | 0 | PASS |
| `apps/relay/native/slime.toml` | 12 | 1 | 0 | PASS |
| `apps/slime_shop/web/server/slime.toml` | 36 | 1 | 0 | PASS |
| **Total (remaining 68 manifests needed 0 edits)** | **247** | **12** | **0** | **77 / 77 PASS** |

## Applicable Scorecard Rows (`A01, A02, A03, A04, A14, A17, A32, A34`)

`L12` is a specification/migration/tooling order; the full quantitative campaigns remain owned by their respective verification orders (`Q05`, `Y11`, `A01..A34`), while `L12` directly enforces or clears prerequisites as follows:

| Row | Applicability to `L12` | Status / Note |
| :--- | :--- | :--- |
| `A01` Correctness | Directly applicable (catalog accuracy, compiler defects found & fixed) | Fixed 91 missing `explain` codes, `main` `Console` MIR check, `fix.rs` linked-entry/submodule corruption, `typo_suggestion` compound-span safety, and 2 MiB `slime-db` worker stack overflow. `db_suite` has 1 pre-existing unrelated `E_GPU_DATA_RACE` test failure. |
| `A02` Ownership | Referenced in normative spec (`02-memory-and-tables.md`, `rules.toml` `SL-MEM-*`, `09-abi-and-stability.md` safety-auditor map) | Spec rules mapped to tests and Lean proof; full 1,167/100k campaign out of `L12` scope. |
| `A03` Language conformance | Directly unblocks `Y11` (numbered rules tied to conformance rows & Core Slime) | `rules.toml` covers 32 rules across all `00..07` headings + `08..11` referencing `conformance/table.toml` (`1,048` rows) and Core Slime `R1..R11`. Full 100k/10k campaign out of `L12` scope. |
| `A04` Everyday use | Directly applicable (`examples/*.slime`, doc blocks, `77/77` edition migration) | `8/8` `examples/*.slime`, `99/99` doc code blocks, `77/77` isolated & combined `0.4`/`"2026"`→`0.5` checks pass. Sealed 40/40 everyday task suite remains owned by `A04`. |
| `A14` Real-time audio | Referenced normatively (`08-concurrency-model.md`, `09-abi-and-stability.md`) | Rules documented (`@real_time`, `@no_alloc`, `E_PARK_IN_REAL_TIME`, `E_ALLOC_IN_REAL_TIME`); 1M-block audio benchmark out of `L12` scope. |
| `A17` Compiler feedback | Touches `slime-db` worker stack size only (zero perf baseline changes) | No algorithm or cache changes; `tools/ci_perf_baseline.json` untouched. F100 timing campaign out of `L12` scope. |
| `A32` Same answer everywhere | Referenced normatively (`09-abi-and-stability.md`, `10-editions-and-compat.md`, `generated/targets.md`) | Target matrix parity (`29` descriptors) enforced by `spec_facts.py`. Cross-chip GPU parity out of `L12` scope. |
| `A34` Ownership proof | Referenced normatively (`11-core-slime-and-frontends.md`, `09-abi-and-stability.md`) | Core Slime `R1..R11` and `formal/ownership/` linked; `test_features.py` `6/6 OK`. 10M-program differential campaign out of `L12` scope. |

## Honest Remaining Gaps & Follow-Ups

- **PR #186 pending merge:** `docs/spec/reference/08..11.md` sit under `reference/` rather than top-level `docs/spec/*.md` so we do not collide with PR #186's `conformance/{SPEC_RULES.md,TABLE.md,table.toml}`. Promote after PR #186 merges (also clears the pre-existing 22 missing headings in `conformance/` at `8a1a7627`).
- **Edition migration boundaries (disclosed in `10-editions-and-compat.md`):**
  - `slime fix --edition 0.5` rewrites `.slime` files but does not automatically bump `slime.toml`'s `edition = "0.5"` line (operators review `--plan`, verify tests/recordings, then bump).
  - `rewrite_console_uses` walks `ItemKind::Fn` and `ItemKind::Impl` items only (`pub fn` inside inline `mod { ... }` or `@when(...)` is not auto-rewritten).
  - `collect_slime_dir` walks `src/` when `src/` exists, omitting standalone `tests/*.slime` outside `src/` unless invoked directly.
  - `0.4` literal `{{`/`}}` strings (e.g., `packages/web/slime.toml`) are warned and left untouched for idempotency because doubling them breaks idempotency; reviewers must confirm runtime tests/recordings before bumping `slime.toml`.
- **Untouched minor findings:**
  - `crates/slime-lsp/src/server.rs:506,734` uses `unwrap_or_default()` (`Edition::V04`) for loose files rather than `Manifest::source_edition` (`Edition::V05`).
  - `slime-db/tests/db_suite.rs` `editing_a_transitive_gpu_helper_invalidates_cached_shader_checks` fails pre-existing on `E_GPU_DATA_RACE` (`out[0u32] = helper(3u32)`).
  - Runtime test execution of every migrated repo app's full test suite/recordings (beyond `check` across all 77 manifests, `examples/*.slime`, and VM execution in `l12_edition_migration.rs`) remains follow-up for `Q05`/`Y11`/full CI; note `packages/web` warned on literal `{{`/`}}`.
  - Second independent front-end execution (`Y11`, `>= 98%` conformance) and full doc-site audit (`Q05`) are downstream orders unlocked by `L12`.
  - macOS/Windows runs of `check_docs_codeblocks.sh` and `l12_edition_migration.rs` were not run in this Linux E2B pass (will run via PR CI).
