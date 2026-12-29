# R13 · Repair editor identity after a move

## Identity

- Order: `R13` (`flint`)
- Base: `be386d0b` (`v0.1.0/integration`)
- Work branch: `v0.1.0/work/R13-repair-editor-identity-after-a-move`
- Initial failing regression test commit: `5754049c665f142136e711b2bbd69d9f57e447b3`
- Implementation commits: `280d5bf4b529716bb56786f191aecd83847e9d23`,
  `29d9330897a777e7946ecddf9a102676573b3990`,
  `2fb592cfaf81e0c656dc615bef96c5b7447d3049`,
  `a0c98bbd4096d16922c54b1625af7f43f8dceee2`
- Review regression test commit (failing first): `75968a957d8f5da641d2a50d935cbf7a3213624a`
- Final code commit: `c5a0cd3dc29a2e86d813ca60bb82a3b7882fc5b3`
- Evidence commit: branch `HEAD` after this file is committed.
- Machine: macOS 27.3 (Darwin 27.3.0 arm64), 10 CPUs, 32 GiB RAM.
- Tools: `rustc 1.99.1 (58cf8f9c3 2026-10-13)`, `cargo 1.99.1`, Homebrew clang 23.1.8 / LLD 23 on `PATH`.
- All commands were run from the worktree root after sourcing the swarm environment settings
  (`PATH` with LLVM 23, `CARGO_BUILD_JOBS=2`, `SLIME_ENFORCE_TIMING=0`). No personal paths, keys
  or secrets are included.

## What changed

- **Declaration-owned relocation.** `crates/slime-db/src/index/relocate.rs` now keeps a
  `Shift` per retained function containing its old/new declaration spans and old/new local
  ranges. Occurrence spans are rebased relative to their own declaration with checked
  `checked_sub`/`checked_add`; occurrence locals are resolved through the declaration that owns
  the `LocalId` and mapped into that declaration's new local range. Out-of-bounds, stale,
  cross-declaration-unowned, or overflowed mappings fail the preflight instead of panicking or
  editing an entry conditionally. Failed shifts are removed from `kept`, their old entries are
  dropped, and `finish_refresh` reindexes only those functions (with prefix-max dirty tracking from
  the earliest changed hover/occurrence). `restore_same_bindings` also uses checked shifts and
  falls back to a fresh index if a checked shift or local lookup fails.
- **Embedded std declarations carry real lowering provenance.** Embedded `std/` modules reuse
  the importing file's `FileId`, so their spans overlap user source offsets and even identical
  `@copy` user declarations can match the same bytes and names. `DefInfo::from_std`
  (`crates/slime-hir/src/hir.rs`) is now recorded at registration in
  `crates/slime-hir/src/lower.rs` from the actual lowering source identity:
  `LowerCtx::is_std_source` for embedded/standalone std modules, or
  `ModuleScopes::is_std_file(span.file)` for package-linked std files. `HirModule::is_std_def`
  reads that provenance instead of the removed `(span.start, span.end, name)` heuristic, so a
  user declaration copied verbatim at std/color.slime offsets stays indexed alongside a real user
  `Rgba`. The per-file index, code lenses and fix context still skip genuine std definitions,
  restoring user navigation for a standard-library source file such as `std/utf8.slime` while
  removing phantom std symbols/hovers/occurrences that shadowed user fields (including the
  `retain_mut` table completion case).
- **Block items and already-diagnostic files stay coherent.** Same-bindings HIR reuse is
  bypassed when block-local functions (`__slime_local_*`) are added or removed, so nested
  declarations and document symbols are rebuilt (the attack found a missing generated symbol after
  inserting a nested `fn`). Nested declaration shifts (outer function containing a block-local
  function) are ordered by `(old.start, Reverse(old.end))`, and span lookup walks enclosing shift
  parents instead of misattributing tail spans to the later-starting inner shift; local ownership
  similarly chooses the innermost containing local range. Moving an outer function with a nested
  `fn` now keeps tail hovers/occurrences indistinguishable from a fresh database. Incremental
  syntax splicing is bypassed and checks with existing diagnostics are fully rechecked, so
  comments that swallow or move already-invalid/duplicate declarations match a clean build instead
  of retaining stale diagnostics.
- **Deterministic / fresh semantic queries.** `FileIndex` method tables are sorted; completion
  offsets clamp to a UTF-8 char boundary; `SlimeDb::diagnostics` sorts diagnostics deterministically
  so std module load order does not change published diagnostic order; `RecoverySnapshot` reports
  `check_clean` from its actual diagnostics; rekeyed declarations with existing diagnostics are
  fully rechecked so warning/error spans follow moves; work/trivia edits over specializations with
  an overlapping byte shift rebuild specialization spans instead of retaining old offsets.

## Failing control (before the fix, base `be386d0b`)

Run before any source edit:

```sh
SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-db --test db_suite moved_declaration_relowers_generated_table_callback -- --nocapture
# panicked at crates/slime-db/src/index/relocate.rs:225:54: attempt to subtract with overflow

SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-db --test db_suite semantic_queries_on_golden_particle_arena_and_landing_flight -- --nocapture
# panicked at crates/slime-db/tests/db_suite.rs:432: expected retain_mut completion, got [list without retain_mut]

SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-lsp --test lsp_e2e full_lsp_session_over_stdio_framing_on_golden_examples -- --nocapture
# panicked at crates/slime-db/src/index/relocate.rs:225:54: attempt to subtract with overflow
```

The initial regression tests (`crates/slime-db/tests/editor_identity.rs`,
`crates/slime-db/tests/r13_repo_attack.rs`, the added assertions in `db_suite.rs`, and the LSP
move test in `lsp_e2e.rs`) are in the failing-test commit `5754049c`; the pure-test trivia hover
regression was added with the fix in `29d93308`, the std-source-file guard in `2fb592cf`, and the
nested-block-function / diagnostic-coherence regressions in `a0c98bbd`.
Review regressions in `75968a95` failed first on the returned branch:
`user_declaration_copied_at_std_module_offsets_is_still_indexed` produced only `main` in
`document_symbols` (no user `Rgba`), and
`moving_function_with_nested_block_fn_keeps_tail_navigation` lost tail hovers `108..118 "expr"`
and `116..117 "v"`. Both pass on `c5a0cd3d`, together with the stale-warning/stale-MIR/
stale-prefix-max, std-source-file, nested-symbol and existing-diagnostic cases found by the
repository attack.

## Passing control and focused verification (final code commit `c5a0cd3d`)

```sh
SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-db --no-fail-fast
# lib: 9 passed; db_suite: 39 passed; editor_identity: 10 passed, 1 ignored (large trial);
# embedded_inputs: 2 passed; incremental_trials: 2 passed, 8 existing ignored;
# pkg_incremental: 7 passed; r13_repo_attack: 1 ignored (100k trial); shader_fingerprint: 1 passed;
# t09_comptime_db_bench: 1 passed. 0 failed.

SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-lsp --no-fail-fast
# buffer: 3 passed; lsp_e2e: 6 passed; versions: 5 passed. 0 failed.

SLIME_ENFORCE_TIMING=0 cargo clippy --locked --no-deps -p slime-db -p slime-lsp --all-targets -- -D warnings
# passed (workspace-wide strict clippy is already red on base in slime-syntax/parser.rs:2748
# and slime-hir/lower.rs:1407, untouched by this order).

SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-hir --lib
# 1 passed.

env -u SLIME_ENFORCE_TIMING cargo test --locked -p slime-db --test db_suite \
  semantic_queries_on_golden_particle_arena_and_landing_flight -- --nocapture
# 1 passed in 0.45s (existing <30 ms warm-edit guard active).

SLIME_ENFORCE_TIMING=0 cargo check --locked --workspace
# passed.
```

Logs kept outside Git:
- db tests: 8936 bytes, sha256 `0ca2a17678a2f8598ba2916d22c6f52e78cdc61957d378991c3f2103d380516c`
- lsp tests: 2389 bytes, sha256 `8358257f86bfe4b7a89fe16b27c37ce822b9bb98c24fd788772435d17b324232`
- scoped clippy: 648 bytes, sha256 `51dd7c9014e8ceeb1df65b6c3a6a6d1e46a090d5eec2120c9ed8245dbb127d96`
- warm timing guard: 368 bytes, sha256 `27d28d63d6535731297c3a251ac56ea3cb84fbf0d2d43ed1a4d5fd9501cbec14`

### 10,000 mixed edits

Command:

```sh
RUST_MIN_STACK=33554432 SLIME_ENFORCE_TIMING=0 \
  cargo test --locked --release -p slime-db --test editor_identity mixed_edits_10k -- --ignored --nocapture
```

Expected: 10,000 deterministic mixed move/delete/paste/rename/body/trivia/broken edits with
diagnostics, full `FileIndex`, verified MIR, VM output and hover/definition/references/completions
matching a clean database after every step (all byte offsets queried every 500 steps; anchor
offsets every step).

Observed: `test result: ok. 1 passed; 0 failed; ... finished in 19.03s` (seed
`0x123456789abcdef0`, 10,000 edits, zero differences or crashes). Log: 818 bytes, sha256
`07065db69dd5a356c737337ceb6aa2bbc3a7da4ee24e39562d2a5950a9e062f7`.

### 100,000-edit repository attack

Command:

```sh
R13_ATTACK_EDITS=100000 R13_ATTACK_SEED=1311768467463790320 RUST_MIN_STACK=33554432 \
  SLIME_ENFORCE_TIMING=0 cargo test --locked --release -p slime-db --test r13_repo_attack -- --ignored --nocapture
```

Expected: random edit scripts of declaration moves, deletes, renames, pastes and malformed
fragments over all 930 `.slime` files in the repository (excluding the check-only fixture
directory), comparing diagnostics, full `FileIndex`, verified MIR and sampled
hover/definition/references/completions with a clean database after every edit; zero crashes and
zero differences.

Observed: `R13_ATTACK_OK files=930 edits=100000 seed=0x123456789abcdef0`, followed by
`test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 97.10s`
(no crashes, no diagnostic/index/MIR/query differences). Log: 977 bytes, sha256
`d03ed6f6c69d1038612f3b4d9aec484196051051da81f872352d3329102c2f91`.

## Costs and limits

- Source diff: 11 files, 1,821 insertions, 271 deletions (tests included, excluding evidence);
  no runtime, std, package or binary artifacts changed; no new dependencies. Existing guarded
  builds are not changed by this order.
- One-time cost: `DefInfo` carries one `from_std: bool` recorded during lowering registration;
  `HirModule::is_std_def` is a direct field lookup with no lazy parsing or extra lookup tables.
- Verification cost: focused debug suites under 20s total; 10k release mixed-edit trial 19.03s
  test time; 100k release repository attack 97.10s test time.
- The order asks for rows A01, A02, A04, A05, A06, A08, A13, A16, A17 to be selected where
  applicable. This repair exercises editor correctness (A01/A13 semantic editor identity) and
  preserves the existing `semantic_queries_on_golden_particle_arena_and_landing_flight` warm-edit
  guard; it does not change the measured runtime/service/package budgets in A05/A06/A08/A16, and
  full A17 response percentiles on all large fixtures remain with R18/R19.

## What is still not true

- `bash tools/ci.sh` / the whole workspace gate was not run; the base is already red on unrelated
  known failures recorded in the 0.0.10 audit (including strict workspace clippy in
  `slime-syntax` and `slime-hir/lower.rs`). Focused affected-crate tests and clippy pass.
- Debug-thread stack test runs on `apps/slime_editor/highlight.slime` need a larger stack
  (`RUST_MIN_STACK=33554432`) because deep debug MIR lowering overflows the default 2 MiB Rust test
  thread stack; this predates R13 and passes with the release profile and normal main-thread stack.
- Raw `check_result.expr_types` maps are keyed by `HirId` and include loaded std-module nodes whose
  order depends on existing hash-map iteration in lowering; editor-facing diagnostics, indexes,
  queries and MIR are deterministic and compared here. Fixing that internal ID order would require
  `slime-hir/src/lower.rs`, held by another active order.
- No external/Linux/hardware checks are needed for this editor-index repair; no publication or
  release action was taken.
