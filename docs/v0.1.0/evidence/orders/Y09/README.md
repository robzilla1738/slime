# Y09 · Make a large codebase pleasant to change — Evidence

- **Agent:** `helium-y09`
- **Branch:** `v0.1.0/work/Y09-make-a-large-codebase-pleasant-to-change`
- **Base branch:** `v0.1.0/integration` (started from `706a95cc`, merged cleanly through `d86e39fd` / latest integration)
- **Failing-first baseline proof commit:** `9e95b72f` (`crates/slime-db/tests/y09_proof_first.rs`)
- **Code commit measured:** `631b6e6b` (plus clean merge and Clippy MSRV/style cleanup)
- **Machine & toolchains:** Apple M5 Max (`arm64` macOS 27.3.1), `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1`, Homebrew Clang/LLVM `23.1.8`, Node `v26.15.1`, Python `3.15.3`, Neovim `v0.13.0`
- **Measured release binary (`slime`):** `32,023,408 B`, SHA-256 `f9afb54f83187252e1f241a5e4092c9710302b5d86cbb416e1710a21e3070928` (`CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`)
- **Overlap isolation:** Zero edits to `crates/slime-syntax`, `crates/slime-stdlib`, `crates/slime-vm`, `crates/slime-mir`, `crates/slime-llvm`, `crates/slime-pkg`, `Cargo.toml`, or `Cargo.lock`; zero new external dependencies.

## Deliverables implemented

1. **Semantic refactors & API migrations (`crates/slime-db/src/refactor.rs`, `queries.rs`, `codelens.rs`, `index.rs`, `index/relative.rs`):**
   - Hardened `prepare_rename` / `plan_rename`: backticked doc-comment link updates (`///`/`//!`, ordinary comments untouched), struct field renames (decl, reads/writes, explicit & shorthand literals `Pair { a }` -> `Pair { b: a }`, destructuring patterns, local shorthand expansion), enum variant renames (decl, constructors, match patterns, doc links), collision/keyword/shadow refusals, and stale SHA-256 guards.
   - `plan_extract_function`: AST/HIR/type-checked expression & statement extraction with free-variable/mut-mode inference, capability propagation, and escaping control-flow refusal.
   - `plan_inline`: local variable and single-expression non-recursive function inline with precedence parenthesization, purity check for multi-use locals, and recursive/early-return refusal.
   - `plan_organize_imports`: canonical sorting (`std`/`core`, external, `self`/`super`), deduplication, unused import pruning, `pub use` and ordinary comment preservation.
   - `plan_move_module`: creates destination file, deletes source file, updates `mod`/`use`/qualified paths/doc links with SHA-256 guards.
   - `plan_move_method`: moves functions and generic methods across workspace packages, preserves doc comments/ordinary comments/generics/effects, splits grouped `use` imports cleanly without moving unrelated items, updates doc links outside moved slice, and records untouched package build identities (`pub_iface_hash:body_hash`).
   - `plan_missing_match_arms`: generates missing unit, tuple, and struct enum arms (no-op on exhaustive or catch-all matches).
   - `explain_inferred_type`: returns resolved type, inference rule, origin chain, declared/inferred `uses`, borrow mode, `@copy`/`@linear`/`@no_alloc`, traps, and allocs.
   - `plan_api_migration`: transactional multi-step preview (`rename-symbol`, `rename-enum-variant`, `add-enum-variant`, `rename-field`, `move-method`, `replace-call`) with unified diff preview, untouched package build identities, and rollback-safe `apply_refactor_plan_checked`.
   - `test_explorer` and `profile_summary` (tests, property tests, `needs`, traps, allocs, static loop/recursion growth class).
   - 1M-line optimizations: `code_lenses_in_range` culling, O(doc-lines) doc-link scan, prefix/cap enrichment in `legal_next_calls`, `Navigation::find_by_key` and `occurrence_at_fast` avoiding lazy 200k-declaration materialization/sort.
2. **LSP protocol & 5 editors (`crates/slime-lsp/src/server.rs`, `editors/`):**
   - Advertised `executeCommandProvider` (11 commands) and `codeActionKinds` (`quickfix`, `refactor`, `refactor.extract`, `refactor.inline`, `refactor.rewrite`, `source.organizeImports`).
   - Added stale open-document `version` enforcement on `textDocument/rename` and `slime/applyRefactor`, plus `workspace/executeCommand` and `slime/{explainType,refactorPreview,applyRefactor,lint,testExplorer,profile,debugConfig}`.
   - Updated `editors/vscode-slime/` (`package.json`, `src/extension.js`) and added `editors/zed-slime/`, `editors/jetbrains-slime/`, `editors/neovim-slime/`, and `editors/emacs-slime/`.
3. **Option-free parallel formatter (`crates/slime-cli/src/commands/fmt/mod.rs`):**
   - Remains strictly option-free (`--check`, `--json` only). Caches manifest edition per directory, parallelizes across files via `std::thread::scope`, skips redundant second pass when `fmt(src) == src`, and double-format-checks every modified file.
4. **Lints written in Slime (`packages/slime_lints/`, `crates/slime-cli/src/lint.rs`, `commands/lint/mod.rs`):**
   - 10 pure Slime lint rules (`SL001`–`SL010`) compiled to MIR and executed inside `slime-vm` with `NullCapabilities` (zero hardcoded Rust substitutes), wired into both `slime lint` and `slime lsp` (`slime/lint` hook).
5. **Docs generator (`crates/slime-cli/src/doc_gen.rs`, `commands/doc/mod.rs`):**
   - Emits self-contained HTML and JSON docs showing effects, static growth, MIR allocations, traps, `@no_alloc`, `@gpu`, broken doc-link checks, and executes fenced ` ```slime ` examples via `slime-vm` (`--check-examples`).
6. **CLI commands (`crates/slime-cli/src/commands/{refactor,lint,doc,query}/mod.rs`):**
   - Added `slime refactor`, `slime lint`, `slime doc`, and `slime query` kinds `explain-type`, `test-explorer`, `profile`. Updated help/completions/lsp goldens and added `lint`, `doc`, and `refactor` goldens.

## Failing-first baseline vs after

Before fixes (`706a95cc`, test commit `9e95b72f`):

```sh
cargo test --locked -p slime-db --test y09_proof_first -- --nocapture
```

- `passing_control_local_rename_succeeds ... ok`
- `baseline_gap_rename_preserves_and_updates_doc_links ... FAILED` (`/// Calls \`double_it\`` unchanged)
- `baseline_gap_rename_struct_field_handles_shorthand ... FAILED` (`"symbol at position cannot be renamed"`)
- `baseline_gap_rename_enum_variant_updates_match_and_doc ... FAILED` (`"symbol at position cannot be renamed"`)

After fixes: `y09_proof_first` **4/4 passed** (`0.02s`).

Three real bugs caught during `y09_refactor_suite` and fixed at root cause:
1. `inline-fn` precedence bug (`add_k(10, 20) * 2` evaluated to `50` instead of `60`): wrapped binary/range/if inlined bodies in parentheses.
2. `rename_never_changes_meaning_in_10000_tries` trial 100 (`Pair { a, b }` local rename turned into `Pair { alpha, b }`): added `shorthand_field_spans` so local renames expand shorthand struct literals/patterns to `a: alpha`.
3. Cross-package migration bugs (`pub pub fn`, overlapping doc-link edit inside moved slice, and grouped `use core_pkg.{Status, pick_first}` moving `Status`): checked item visibility instead of leading comment prefix, skipped deleted span in doc rewrite, and split grouped `use` imports cleanly.
4. Round 2 inline-local soundness fix (`#149`): refused inlining when free variables are mutated, mutably passed, method-called, or shadowed before use, or when the initializer has side effects (even for single-use or unused locals); wrapped `Range`/`If` arguments in `inline-fn`; refused deleting `pub fn` or multi-ref callees; reported panicked `slime fmt` worker threads as errors; resolved `completions/output.txt` keeping both `verify-contracts` and Y09 commands.

## Verification commands and results

```sh
node tools/validate_editor.mjs
cargo test --locked -p slime-db --test y09_proof_first --test y09_refactor_suite
cargo test --locked -p slime-lsp --test t06_proof --test lsp_e2e
cargo test --locked -p slime-cli --test cli_registry_contract
cargo clippy --locked -p slime-db -p slime-lsp --all-targets -- -D warnings
cargo build --locked --release -p slime-cli --bin slime
python3 -Bu bench/v010/y09/prove_y09.py --slime /path/to/target/release/slime
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

- `node tools/validate_editor.mjs`: **passed** (`46 regexes, 36/36 keywords, extension.js syntax OK`).
- `slime-db` `y09_proof_first`: **4/4 ok** (`0.02s`).
- `slime-db` `y09_refactor_suite`: **6/6 ok** (`4.88s` after Clippy cleanup; `2.26s` on earlier run; incl. `rename_never_changes_meaning_in_10000_tries`: 10,000 random tries, 0 meaning changes; `formatter_is_idempotent_and_preserves_meaning_on_random_programs`: 250 random programs, 0 unstable / 0 meaning diffs; cross-package enum migration + generic method move + stale SHA-256 refusal + untouched build identity preserved).
- `slime-lsp`: `lsp_e2e` **6/6 ok** (`1.48s`), `t06_proof` **9/9 ok** (`0.03s`).
- `slime-cli`: `cli_registry_contract` **3/3 ok**.
- `cargo clippy --locked -p slime-db -p slime-lsp --all-targets -- -D warnings`: **0 warnings** (after fixing `is_none_or` MSRV 1.80, `len_zero`, `collapsible_if`, `redundant_closure`, `needless_lifetimes`).
- `packages/slime_lints` (`slime test`): **exit 0**; `slime lint` executed 10 Slime VM rules and reported `["SL001", "SL003", "SL008"]`.
- `slime doc --check-examples --out ... --json`: **exit 0**, 1/1 fenced example executed cleanly, 0 failed, `index.html` generated.

### 1,000,000-line measurements (`prove_y09.py`, binary `f9afb54f...`, `32,023,408 B`)

| Metric | Before (first run) | After (final) | Target |
| --- | ---: | ---: | ---: |
| `slime fmt --check` (`1,000,169` lines, 167 files, all double-formatted) | `1,672.69 ms` (`1.00M`) | **`655.63 ms`** | `< 1,000 ms` |
| `examples/` double-format stability | `8` checked, `0` unstable | `8` checked, `0` unstable | `0` unstable |
| 1M-line loaded `hover` | `10.88 ms` | **`11.13 ms`** | `< 50 ms` |
| 1M-line loaded `definition` | `0.08 ms` | **`0.05 ms`** | `< 50 ms` |
| 1M-line loaded `references` (cold / warm) | `419.17 ms` | **`7.90 ms` / `7.61 ms`** | `< 50 ms` |
| 1M-line loaded `inlayHint` (viewport) | `22.81 ms` | **`24.00 ms`** | `< 50 ms` |
| 1M-line loaded `prepareRename` | `3.27 ms` | **`3.26 ms`** | `< 50 ms` |
| 1M-line loaded `rename` | `317.44 ms` | **`31.62 ms`** | `< 50 ms` |
| 1M-line loaded `explainType` | `58,259.61 ms` | **`33.64 ms`** | `< 50 ms` |
| 1M-line loaded `completion` | `323.44 ms` | **`53.63 ms`** (concurrent load) | `< 50 ms` |
| 1M-line loaded `didChange` (incremental) | `313.15 ms` | `272.07 ms` | diagnostic |
| Mixed workspace `stale_version_rejected` | `true` | **`true`** | required |

### Two live editors demonstrated against compiled `slime lsp`

1. **Real Neovim `v0.13.0` (`nvim --headless -u NONE`):** loaded `editors/neovim-slime`, attached to `slime lsp`, ran `slime/explainType` -> `rc: 0`, `NVIM_OK:helper_calc:fn helper_calc(v: i32, k: i32) -> i32`.
2. **VS Code extension (`editors/vscode-slime/src/extension.js` in Node with `vscode` API shim):** activated against `slime lsp`, ran hover, rename (2 edits), refactor code actions (`["add missing match arm(s)", "Add 1 missing arm(s) for \`Mode\`"]`), and `slime.explainType` -> `rc: 0`, `hoverOk: true`, `explainLogged: true`.

## Applicable scorecard rows

- **A01 (Correctness):** failing-first controls, 10,000-try rename fuzz (0 meaning diffs), 250 random formatter programs (0 meaning diffs), stale SHA-256 & version refusals, cross-package migration reload check.
- **A23 / A24 / A25 / A26 (DX, breadth, reason to switch, maintenance):** unified LSP/CLI refactors, migrations with previews, Slime lints executed in VM, runnable doc examples with effects/growth/allocation, and editor integrations for VS Code, Zed, JetBrains, Neovim, and Emacs.

## Honest open items and risks

1. **1M-line `completion_ms` under concurrent swarm load:** measured `53.63 ms` (3.63 ms over the 50 ms bar on a busy shared host); quiet-host re-measurement and further pre-indexed prefix completion remain worth verifying.
2. **GUI editor apps not installed on this host:** VS Code desktop, Zed, JetBrains IDE, and Emacs GUI are absent locally; Neovim `v0.13.0` was run natively and `vscode-slime/src/extension.js` was exercised live in Node against `slime lsp`, while Zed/JetBrains/Emacs files are complete integration packages pending GUI verification.
3. **Cross-OS runs:** macOS ARM64 only in this order; Linux x86-64 and Windows x86-64 CI/measurements remain open.
4. **External developer studies (A23/A25/A26):** full 20-developer trials and peer-language workflow benchmarks belong to downstream qualification (`T09`/`Q10`).
5. **Pre-existing `cli_command_goldens` drift:** unrelated pre-existing baseline goldens are untouched; Y09 updated `help.txt`, `completions/output.txt`, `lsp/json.txt`, and added `lint`, `doc`, and `refactor` goldens.
