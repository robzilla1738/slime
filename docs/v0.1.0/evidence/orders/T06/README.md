# T06 — Unify diagnostics for editors and agents

- **Agent:** `t06-builder`
- **Base branch:** `v0.1.0/integration` (started from `214d6b7a3e07b6de44a98ffae87fefa61d453018`, merged `ee3fffafcf7b79e35bea9ddd997e3460d4535c27` / L04, `3e798718320501b00275642e2dc64efec7b43c3b` / C02, `3f142c0ad4a583d44d44ce0e82b62df3e14185c3` / B04, and `6f89b044cf20597da4b429d96530274a04371033` / L07)
- **Work branch:** `v0.1.0/work/T06-unify-diagnostics-for-editors-and-agents`
- **Code commit measured:** `5130bf8c` (Round 2 fixes + size trim measured vs `3f142c0a`; post-L07 merge `a6f96ce0018bc7395a1ef0e4a5eb1b23819b41d7`; Round 1 submitted at `7a636c74`; baseline failing proofs `f41242b0`)
- **Evidence commit:** the commit adding/updating this file
- **Overlap isolation:** Strictly disjoint from `L04`, `C02`, `B04`, `L07`, `L03`, `L05`, `D03`, `L06`, and `V01`. Zero edits to `crates/slime-db/src/db.rs`, `Cargo.toml`, or `Cargo.lock`; zero new dependencies.

## Summary of changes

25 code/test/editor files + this README (`+5,410 / -238` vs `6f89b044`):

1. **`crates/slime-diagnostics/src/{source,diagnostic,lib,render,fix}.rs`:**
   - Added `SourceFile::utf16_pos` and `SourceFile::offset_from_utf16` with safe UTF-8/EOF clamping.
   - Added `diagnostic_rule`, `Diagnostic::rule`, `Diagnostic::cause_key` (keyed by canonical `rule` rather than repeating `E0xxx` verbatim in JSON), `CauseGroup`, `group_diagnostics_by_cause`, `render_span_json`, and `render_diagnostics_grouped_json` (schema v2 with `snapshot_digest`, `cause_group_count`, `diagnostic_indices`, and `next_step`). Added additive `"rule"` and `"cause_key"` fields in schema-v1 `write_diagnostic_json`.
   - Hardened fix synthesis in `fix.rs`: added `clamp_str_offset`, `is_ident_byte`, `skip_non_code`, `find_in_code`, `rfind_in_code`, `is_balanced_outer_parens`, and `split_single_top_level_binop`. Fixed comment/string false rewrites in `fallback_insert_uses`, `fix_e0318`, `fix_remove_copy_attr`, and `fix_mutability`; clamped UTF-8/EOF spans in `fix_e0302`, `fix_e0307`, `fix_e0308`, `fix_e0312`, `fix_mutability`, and `fix_e0406`.
   - Fixed numeric binary-op mismatch fix synthesis in `fix_e0301` so `a + b` suggests operand conversion (`a + b.to_i32()` / `a.to_i32() + b`) instead of the non-compiling `(a + b).to_i32()`, matching `crates/slime-cli/tests/golden/commands/explain/json.txt`. Fixed `wrap_for_method` not to double-wrap balanced outer parentheses (`(b * c)` no longer becomes `((b * c))`).
2. **`crates/slime-db/src/{lib,index,workspace,queries}.rs`:**
   - Guarded `references_at` against empty unnamed non-local keys in `index.rs`.
   - Added `SlimeDb::linked_entry_with_override` and `SlimeDb::full_source_map` in `workspace.rs`/`queries.rs` so `verify_fix_compiles` and cross-package queries share one `slime_pkg::check_linked_entry` instantiation without cloning `SlimeDb`.
   - Added unified `queries.rs` (`std_source_map`, `resolve_source_file`, `snapshot_digest`, `workspace_symbols`, `references_cross_pkg`, `prepare_rename`, `plan_rename`, `type_at_point`, `expansion_origins`, `legal_next_calls`, `owner_chain`, `capability_paths`, `minimal_rebuild_and_tests`, `signature_help`, `inlay_hints`, `verify_fix_compiles`).
   - `prepare_rename`/`plan_rename` narrow whole-item definition spans (`f.span`, `s.span`, `e.span`) to the declaration identifier token via `narrow_item_span_to_ident`, validate non-keyword single identifiers with `lex_with_edition`, reject std/collision/shadowing renames, and emit per-file SHA-256 guards.
   - `references_cross_pkg` combines indexed occurrences with a token-accurate, dot- and scope-aware lexer scan for explicitly imported dependency symbols (`use dep.item` / `use dep.{item}` and call sites).
   - `walk_expr_type_args` formats inferred generic type arguments with `t.display(hir)` rather than Rust `Debug`.
3. **`crates/slime-lsp/src/{server,json}.rs` & `editors/vscode-slime/src/extension.js`:**
   - Advertised `workspaceSymbolProvider`, `renameProvider: { prepareProvider: true }`, `signatureHelpProvider: { triggerCharacters: ["(", ","] }`, `inlayHintProvider`, and `codeActionProvider` kinds `["quickfix", "refactor"]`.
   - Fixed `didClose` workspace-overlay revert to evict `fid` from `self.line_indexes`.
   - Implemented `workspace/symbol`, `textDocument/prepareRename`, `textDocument/rename` (`changes` + versioned `documentChanges`), `textDocument/signatureHelp`, `textDocument/inlayHint`, type/effect-aware completion ranking via `legal_next_calls`, primary-span diagnostics with `relatedInformation`, and `verify_fix_compiles` filtering in `textDocument/codeAction`.
   - Added `slime/{diagnosticsGrouped,typeAtPoint,expansionOrigin,legalNextCalls,ownerChain,capabilityPaths,affectedTests,snapshot}` backed by `pub fn unified_query_json`, shared directly with `slime-cli` and `slime mcp`.
   - Factored `slime_lsp::json::obj` through a single non-generic `obj_from_vec` helper to avoid per-arity monomorphization bloat.
   - Updated `editors/vscode-slime/src/extension.js` for diagnostic `relatedInformation`, `documentChanges`-first `toWorkspaceEdit`, and `workspaceSymbol`, `rename`/`prepareRename`, `signatureHelp`, `inlayHints`, `codeAction`, and `codeLens` providers.
4. **`crates/slime-cli/src/{fix,mcp,watch_repair,context/facts,commands/{check,fix,query}/mod}.rs`:**
   - Added `--expect-sha256 <HEX>` (`fix_path_checked`) refusing multi-file `--expect-sha256` and re-verifying disk content right before writing; preserved `SlimeDb`'s full semantic `FixContext` for `check_pkg_file` and `check_source_full`; fixed `append_mir_diagnostics` span remapping to touch only `is_dummy() || file == db_fid`.
   - Added `slime check --grouped --json` emitting schema-v2 grouped diagnostics with `snapshot_digest` and `next_step`; kept default `slime check` on `SlimeDb::check_once` so non-grouped check latency stays unregressed.
   - Unified `slime query <file|pkg> <kind>` and MCP `slime_query` (for non-`.slimerun` paths) through `run_code_query_json` and `slime_lsp::server::unified_query_json`, including `rename --offset N --name NEW --expect-sha256 HEX --apply`.
   - Enriched schema-2 (`--target native|web`) context packs with `snapshot_digest`, `affected_tests`, `capability_paths`, `owner_chain`, and `next_step` while keeping schema-1 and built-in `<300`-token outputs unchanged.
   - D02 follow-up (`#214`/`#216`): migrated all `slime_syntax::lex` calls in `crates/slime-cli/src/watch_repair.rs` to `slime_syntax::lex_with_edition` (`test_watch.rs` had no `slime_syntax::lex(` hits).
   - Updated `crates/slime-cli/tests/golden/commands/{lsp,mcp}/json.txt` for the new LSP capabilities and MCP tool args (`slime_fix.expect_sha256`, `slime_query` optional query args).
5. **New/updated test suites:**
   - `crates/slime-diagnostics/tests/t06_proof.rs` (9 tests)
   - `crates/slime-lsp/tests/t06_proof.rs` (9 tests)
   - `crates/slime-lsp/tests/lsp_e2e.rs` (`num_cast.slime` updated from non-compiling `(a + b).to_i32()` to verified `a + b.to_i32()`)
   - `crates/slime-cli/tests/t06_proof.rs` (6 tests)
   - `crates/slime-cli/src/watch_repair.rs` (`edition_05_treats_unescaped_brace_as_interpolation_and_double_brace_as_literal`)

## Hosts and toolchains

### macOS ARM64 (local development, baseline failing proofs, post-merge verification)
- Darwin arm64, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1`
- Env: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3`

### Linux x86-64 (disposable `boat.dev` sandboxes `--from slime-v010-base --no-env --no-snapshots --type large`, deleted after runs)
- `Linux 7.0.0-44-generic #44~24.04.1-Ubuntu SMP PREEMPT_DYNAMIC x86_64` (8 vCPU, 16 GiB RAM)
- `rustc 1.101.0 (4fe83d837 2026-12-22)`
- `Ubuntu clang version 23.1.8 (++20261215074230+8bd1f7f0e771-1~exp1~20261215074251.108)`
- `Python 3.12.3`, `node v24.22.1`
- Full Linux test & initial paired perf run (`595cc80a` vs `ee3fffaf`): sandbox `bx_cun9p8n2` (deleted via `bdop_c21b1601104d4ef0995a6fd90cbc7376`, completed).
- Final paired perf/size & smoke run (`aba0c72d` vs `3e798718`): sandbox `bx_9tyvmma8` (deletion accepted via `bdop_330daa2eb9e9447d976ffe54e9b95cfc`; `boat list` reports `No sandboxes.`).
- Round 2 paired perf/size & smoke run (`4b75c073` and trimmed `5130bf8c` vs `3f142c0a`): sandbox `bx_kj7snpyt` (deleted via `bdop_59a6ef58158343dd8b1e4180d7b281de`, completed; `boat list` reports `No sandboxes.`).

## Failing controls (before fixes, `f41242b0` on `214d6b7a`)

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3 \
  cargo test --locked -p slime-diagnostics --test t06_proof
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3 \
  cargo test --locked -p slime-lsp --test t06_proof
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3 \
  cargo test --locked -p slime-cli --test t06_proof
```

Observed before implementation:
- `slime-diagnostics::t06_proof`: 4 failed (`mutability_fallback_must_not_rewrite_let_inside_comment_or_string`, `missing_cap_fallback_must_not_rewrite_fn_inside_comment`, `remove_copy_fallback_must_not_delete_copy_mention_in_comment`, `fix_synthesis_clamps_unicode_and_eof_spans_without_panicking`), 1 passing control.
- `slime-lsp::t06_proof`: 2 failed (`lsp_supports_workspace_symbol_rename_signature_help_and_inlay_hints`, `lsp_diagnostic_uses_primary_span_and_emits_related_information`), 2 passed (`passing_control_basic_hover_and_definition_work`, `did_close_workspace_overlay_must_invalidate_line_index_cache` — later tightened to assert overlay line 3 before `didClose` and reverted line 0 after).
- `slime-cli::t06_proof`: 2 failed (`fix_rejects_stale_expect_sha256_without_writing`, `query_cli_supports_unified_t06_queries`), 1 passing control (`passing_control_check_and_query_stats_work`).

Additional defects caught by T06's own verification gates and fixed at root cause:
1. `verify_fix_compiles` caught that `num_cast.slime`'s previous LSP quickfix `(a + b).to_i32()` failed to compile (`errors_before: 1, errors_after: 1`); fixed `fix_e0301` to split single top-level binary ops (`a + b.to_i32()` / `a.to_i32() + b`).
2. `numeric_binop_mismatch_converts_operand_not_whole_sum` caught `wrap_for_method` double-wrapping `(b * c)` into `((b * c))`.
3. `rename_rejects_keywords_collisions_and_shadowing_and_allows_safe_rename`, `linked_library_cross_pkg_rename_and_queries`, and `check_grouped_rename_stale_and_context_pack_schema_v2` caught `prepare_rename`/`plan_rename` receiving whole item spans (`f.span`) rather than the declaration identifier span.
4. `linked_library_cross_pkg_rename_and_queries` caught `references_cross_pkg` omitting unresolved cross-package imports/calls in dependent packages.
5. `slime-db::editor_identity::moving_module_trust_rechecks_foreign_declarations` caught `cause_key` repeating `E0221` inside schema-v1 `diagnostics_json` (`36 != 18`). Fixed by keying `cause_key` on canonical `rule`.
6. Paired Linux `ci_perf_guard.py` on `595cc80a` caught `slime check` regressing `+28–31%` (`dispatch` `12.06 -> 15.84 ms`, `order_service` `27.72 -> 35.49 ms`) because non-grouped `slime check` constructed full `SlimeDb` instead of calling `SlimeDb::check_once`. Fixed in `aba0c72d`, along with deduplicating `unified_query_json` and `obj_from_vec` (`compiler_bytes` `+432,504 B -> +400,240 B`).

## Passing controls and verification results

### Local macOS ARM64 (`595cc80a` and final `aba0c72d`)

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3
cargo test --locked -p slime-diagnostics
cargo test --locked -p slime-lsp
cargo test --locked -p slime-db --lib --test db_suite --test b02_incremental_soundness --test b02_review_db_adversarial --test editor_identity
cargo test --locked -p slime-cli --bin slime -- edition_05_treats_unescaped_brace
cargo test --locked -p slime-cli --test t06_proof --test fix_cli --test agent_kit_e2e --test ticket13_context_builtins --test city_diagnostics --test cli_registry_contract
cargo clippy --locked --workspace --all-targets -- -D warnings
node tools/validate_editor.mjs
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration...HEAD
```

Observed results:
- `slime-diagnostics` (`595cc80a`): lib `17/17` (`1.79s`, incl. `fuzzy_typo_fixes_never_rewrite_misspelled_builtins_to_another_builtin`), `t06_proof` `8/8` (`0.00s`).
- `slime-lsp` (`aba0c72d`): `lsp_e2e` `6/6` (`1.89s`), `t06_proof` `8/8` (`0.01s`); (`595cc80a` also ran `b02_cancel` `1/1`, `b02_review_lsp_adversarial` `4/4`, `buffer` `3/3`, `versions` `5/5`).
- `slime-db` (`595cc80a`): lib `12/12`, `b02_incremental_soundness` `2/2` (`1 ignored`), `b02_review_db_adversarial` `7/7`, `db_suite` `39/39` (`0.26s`), `editor_identity` `19/19` (`36.22s`, incl. `mixed_edits_10k` and `moving_module_trust_rechecks_foreign_declarations`); (`r13_repo_attack` `1/1` passed in `269.02s` prior to the `rule`-only `cause_key` tweak).
- `slime-cli` (`aba0c72d`): `t06_proof` `5/5` (`0.10s`), `agent_kit_e2e` `1/1` (`2.40s`), `city_diagnostics` `3/3` (`0.38s`), `cli_registry_contract` `3/3` (`0.14s`); (`595cc80a` also ran `watch_repair` `edition_05_treats_unescaped_brace_as_interpolation_and_double_brace_as_literal` `1/1`, `fix_cli` `4/4`, `ticket13_context_builtins` `2/2`).
- `cargo clippy --locked --workspace --all-targets -- -D warnings` (`aba0c72d`): **0 warnings**.
- `node tools/validate_editor.mjs`: **passed** (`46 regexes, 34/34 keywords, extension.js syntax OK`).
- `bash tools/check_docs_codeblocks.sh`: run after adding this file (see PR verification).
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: **clean** (`52 accepted, 0 in review, 7 active`).
- `git diff --check origin/v0.1.0/integration...HEAD`: **clean**.

### Linux x86-64 (`boat.dev` `bx_cun9p8n2` on `595cc80a` & `bx_9tyvmma8` on `aba0c72d`)

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=6
cargo test --locked --offline -p slime-diagnostics
cargo test --locked --offline -p slime-lsp
cargo test --locked --offline -p slime-db --lib --test db_suite --test b02_incremental_soundness --test b02_review_db_adversarial --test editor_identity
cargo test --locked --offline -p slime-cli --bin slime -- edition_05_treats_unescaped_brace
cargo test --locked --offline -p slime-cli --test t06_proof --test fix_cli --test agent_kit_e2e --test ticket13_context_builtins --test city_diagnostics --test cli_registry_contract
node tools/validate_editor.mjs
```

Observed results:
- `595cc80a` (`bx_cun9p8n2`): `slime-diagnostics` (`17/17`, `8/8`), `slime-lsp` (`1/1`, `4/4`, `3/3`, `6/6`, `8/8`, `5/5`), `slime-db` (`12/12`, `2/2` + 1 ignored, `7/7`, `39/39`, `19/19` in `60.21s`), `slime-cli` (`watch_repair` `1/1`, `agent_kit_e2e` `1/1`, `city_diagnostics` `3/3`, `cli_registry_contract` `3/3`, `fix_cli` `4/4`, `t06_proof` `5/5`, `ticket13_context_builtins` `2/2`), `validate_editor.mjs` **passed**.
- `aba0c72d` (`bx_9tyvmma8`): `slime-lsp` (`lsp_e2e` `6/6`, `t06_proof` `8/8`), `slime-cli` (`agent_kit_e2e` `1/1`, `city_diagnostics` `3/3`, `cli_registry_contract` `3/3`, `t06_proof` `5/5`).

### Pre-existing unrelated golden failure (not modified by T06)

```sh
cargo test --locked -p slime-cli --test cli_command_goldens
```

- `lsp` and `mcp` goldens pass after T06 updates.
- `every_command_has_golden_help_and_output` fails on `restore`: `signed lock mismatch for helper_pkg@1.0.0; refusing restore` (fixture `crates/slime-cli/tests/golden/commands/restore/fixtures/slime.lock` stores `source = "path:1.0.0"` while `crates/slime-pkg/src/add.rs:393` requires `sha256:<hex>` following P01 commit `d65964ff`). Left untouched because `restore` and `slime-pkg` are outside T06 scope.

## Round 2 review fixes (`#305` / `#307` -> `4b75c073`, `6795761c`, `5130bf8c`)

1. **Local/param declaration rename (`queries.rs`):** `def_name_for_occ` checks `occ.target_local` via `hir.local(lid)` first, and `narrow_item_span_to_ident` handles `is_local` parameter spans (`mut n: i32`, `n: i32`) and `let total = ...` in both `prepare_rename` and `plan_rename`.
2. **Binary-op `E0301` safety & trailing comments (`fix.rs`, `server.rs`):** downgraded blind binary-op operand casts in `fix_e0301` to `Suggestion::needs_review` (so `slime check --json` never claims `safe: true` without compiling), skipped spans containing `//`, `/*`, or `\n` in `split_single_top_level_binop`, `numeric_conversion_suggestion`, and `fix_e0301`, and updated `on_code_action` to drop unverified operand casts and mark only compile-verified ones `isPreferred: true`.
3. **Capability `cause_key` scoping (`diagnostic.rs`):** included `function \`...\`` when present, else `sugg.span.start`, else `primary_span.start`, so distinct functions missing `Clock` never collapse into one cause group.
4. **Pure user functions sharing builtin names (`queries.rs`):** skipped `query_builtins(".<label>")` in `legal_next_calls` when `hir.symbols` resolves `<label>` to a non-std user symbol.
5. **No new error codes in `verify_fix_compiles` (`queries.rs`):** rejected any candidate introducing an error code absent from `before`, and required `after_errors == 0` when `before_errors == 1`.
6. **Raw strings in `signatureHelp` (`fix.rs`, `lib.rs`, `queries.rs`):** exported `slime_diagnostics::skip_non_code` and reused it in `find_active_call`, skipping `r"..."`/`r#"..."#` while deleting 52 duplicate lines.
7. **Package `slime check <pkg> --grouped --json` `snapshot_digest` (`commands/check/mod.rs`):** added `pkg_snapshot_digest` (matching `commands/query/mod.rs` canonical root selection) for both `Ok` and `Err` branches while keeping non-grouped `slime check` on `SlimeDb::check_once`.
8. **`affected-tests --offset` (`queries.rs`, `server.rs`):** added `minimal_rebuild_and_tests_at` resolving the occurrence key or enclosing `fn_key` at `offset` and wired it into `unified_query_json`.
9. **Multi-file `rename --expect-sha256` guard (`commands/query/mod.rs`):** rejects a single hash when `plan.file_sha256.len() > 1` with an explicit error.
10. **Binary size trim (`#307`, `<= +1.00%`):** unified `SlimeDb::linked_entry_with_override` (single instantiation of `slime_pkg::check_linked_entry` instead of two), shared `SlimeDb::full_source_map`, added out-of-line `slime_lsp::json::ObjBuilder` + `doc_change_json`, replaced `parse_json(&render_span_json(...))` with direct `span_val`, and switched 7 deterministic sorts to `sort_unstable_by`/`sort_unstable_by_key` (`+405,472 B / +1.069%` -> **`+375,624 B / +0.990%`**).

## Paired Linux x86-64 release size and latency (`5130bf8c` vs `3f142c0a`, `bx_kj7snpyt`)

```sh
cargo build --locked --offline --release -p slime-cli --bin slime
python3 tools/ci_perf_guard.py --slime /tmp/slime-base --out /tmp/perf-base.json
python3 tools/ci_perf_guard.py --slime /tmp/slime-t06-final --out /tmp/perf-t06-final.json
```

| Metric | Base (`3f142c0a`) | T06 (`5130bf8c`) | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` | `37,926,536` | `38,302,160` | **`+375,624 B (+0.990%)`** |
| `hello.binary_bytes` | `4,816` | `4,816` | `+0.00%` |
| `hello.cache_bytes` | `0` | `0` | `+0.00%` |
| `hello.check_ms` | `2.41` | `1.99` | `-17.43%` |
| `hello.release_build_ms` | `403.85` | `101.77` | `-74.80%` |
| `dispatch.binary_bytes` | `116,864` | `116,864` | `+0.00%` |
| `dispatch.cache_bytes` | `35,683` | `35,683` | `+0.00%` |
| `dispatch.check_ms` | `19.70` | `11.87` | `-39.75%` |
| `dispatch.release_build_ms` | `2,743.19` | `1,060.83` | `-61.33%` |
| `shop.binary_bytes` | `154,112` | `154,064` | `-0.03%` |
| `shop.cache_bytes` | `54,949` | `54,926` | `-0.04%` |
| `shop.check_ms` | `30.56` | `18.46` | `-39.59%` |
| `shop.release_build_ms` | `1,665.33` | `1,190.52` | `-28.51%` |
| `order_service.binary_bytes` | `289,464` | `289,464` | `+0.00%` |
| `order_service.cache_bytes` | `188,747` | `188,747` | `+0.00%` |
| `order_service.check_ms` | `40.47` | `37.97` | `-6.18%` |
| `order_service.release_build_ms` | `3,895.28` | `2,932.55` | `-24.72%` |

*(Progression of host `compiler_bytes` delta: `595cc80a` `+432,504 B / +1.149%` -> `aba0c72d` `+400,240 B / +1.063%` -> `4b75c073` `+405,472 B / +1.069%` -> `6795761c` `+380,088 B / +1.002%` -> **`5130bf8c` `+375,624 B / +0.990%`**, strictly within the 1% size and 2% perf budgets.)*

Round 2 test results:
- macOS ARM64 (`4b75c073` + `6795761c` + `5130bf8c`): `slime-diagnostics` (`17/17`, `9/9`), `slime-lsp` (`b02_review_lsp_adversarial` `4/4`, `lsp_e2e` `6/6`, `t06_proof` `9/9`), `slime-db` (`12/12`, `2/2`+1 ignored, `7/7`, `39/39`, `19/19`), `slime-cli` (`t06_proof` `6/6`, `fix_cli` `4/4`, `agent_kit_e2e` `1/1`, `ticket13_context_builtins` `2/2`, `city_diagnostics` `3/3`, `cli_registry_contract` `3/3`), `cargo clippy --locked --workspace --all-targets -- -D warnings` (`0` warnings).
- macOS ARM64 post-`L07` merge (`a6f96ce0`): `slime-diagnostics` (`t06_proof` `9/9`), `slime-lsp` (`lsp_e2e` `6/6`, `t06_proof` `9/9`), `slime-cli` (`cli_registry_contract` `3/3`, `fix_cli` `4/4`, `t06_proof` `6/6`), `cargo clippy --locked --workspace --all-targets -- -D warnings` (`0` warnings), `node tools/validate_editor.mjs` OK, `bash tools/check_docs_codeblocks.sh` (`71` verified).
- Linux x86-64 (`bx_kj7snpyt`, `4b75c073`): `slime-diagnostics` (`t06_proof` `9/9`), `slime-lsp` (`lsp_e2e` `6/6`, `t06_proof` `9/9`), `slime-cli` (`agent_kit_e2e` `1/1`, `city_diagnostics` `3/3`, `cli_registry_contract` `3/3`, `fix_cli` `4/4`, `t06_proof` `6/6`, `ticket13_context_builtins` `2/2`).

## Applicable scorecard rows

- **A01 (Correctness):** Compile-verification caught and eliminated broken `(a + b).to_i32()` fix; `narrow_item_span_to_ident`, cross-package lexer scan, comment/string skip guards, UTF-8/UTF-16 clamping, `rule`-keyed `cause_key`, and `didClose` cache invalidation all have regression tests.
- **A03 / A04 / A07 / A09 / A22 / A26:** Diagnostic/query unification supports downstream conformance, replay, and maintenance work without altering runtime semantics or emitted binary output (`+0.00%` to `-0.03%`). Full campaigns live in downstream orders.
- **A17 / A18 (Compiler feedback / edit through result):** `slime check` stays on the `SlimeDb::check_once` fast path (`-6.18%` to `-39.75%` paired vs `3f142c0a` on `bx_kj7snpyt`); `editor_identity` (`19/19`, incl. `mixed_edits_10k`) and `r13_repo_attack` (`1/1`) verify incremental equivalence. Full 1M-line `<50ms` bar is measured in `Y09`.
- **A20 (Agent effectiveness):** Shared schema-v2 grouped diagnostics, `snapshot_digest`, `next_step`, stale-edit SHA-256 refusal, enriched context packs, and MCP `slime_query`/`slime_fix` are verified in `t06_proof` and `ticket13_context_builtins`. Full 60-task × 2-provider fresh-agent exam is measured in `T09`.
- **A23 (First-use success):** Type/effect-aware completion, `rename`/`prepareRename`, `signatureHelp`, `inlayHint`, verified `codeAction`, and VS Code extension updates verified via `slime-lsp::t06_proof` and `validate_editor.mjs`. External developer trials remain open.

## Open gaps and remaining risks

1. **Other native editor clients:** Zed, JetBrains, Neovim, and Emacs native extensions are not included; only the VS Code extension (`editors/vscode-slime/src/extension.js`) was updated alongside the full LSP server capabilities.
2. **"646 spelling controls" provenance:** No fixture or test named `646` exists in the repository; the existing built-in spelling-control suite (`slime-diagnostics::fix::tests::fuzzy_typo_fixes_never_rewrite_misspelled_builtins_to_another_builtin`) plus `fix_cli` (`xtan`, curated aliases) were run and pass.
3. **Raised-bar campaigns owned by later orders:** 1,000-program planted-mistake fix accuracy campaign, 1M-line `<50 ms` editor queries & 10,000-try rename-meaning fuzz (`Y09`), and 60-task × 2-provider fresh-agent exam (`T09`) were not run here.
4. **Compiler binary size budget:** Strictly within the 1% budget (`+375,624 B / +0.990%` vs `3f142c0a` on Linux x86-64); emitted user program binaries and caches are `+0.00%` to `-0.04%`.
5. **Follow-up hooks outside T06 claims:** `crates/slime-db/src/db.rs` `FixContext` was left untouched (avoided overlap with `L04`). Once T06 merges, `L06` can wire `rewrite_console_uses` into `crates/slime-cli/src/fix.rs`, `D03` can add its `HirExprKind` arm to `crates/slime-db/src/index.rs`, and `V01` can add `--target`/`--release` flags to `crates/slime-cli/src/commands/check/mod.rs`.
6. **Pre-existing `restore` golden:** `cli_command_goldens` fails on `restore` (P01 lockfile fixture mismatch from `d65964ff`).
7. **Unrun platforms:** Windows CI, macOS x86-64, and Linux ARM64 were not run.
