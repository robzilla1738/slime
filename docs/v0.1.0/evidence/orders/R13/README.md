# R13 · Repair editor identity after a move

## Identity

- Order: `R13` (`flint`)
- Base: `be386d0b` (`v0.1.0/integration`)
- Work branch: `v0.1.0/work/R13-repair-editor-identity-after-a-move`
- Failing regression test commit: `5754049c665f142136e711b2bbd69d9f57e447b3`
- Implementation commits: `280d5bf4b529716bb56786f191aecd83847e9d23`,
  `29d9330897a777e7946ecddf9a102676573b3990`,
  `2fb592cfaf81e0c656dc615bef96c5b7447d3049` and
  `a0c98bbd4096d16922c54b1625af7f43f8dceee2` (final code commit)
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
- **Embedded std declarations no longer share user navigation.** Embedded `std/` modules reuse
  the importing file's `FileId`, so their spans overlap user source offsets. `HirModule::is_std_def`
  (`crates/slime-hir/src/hir.rs`) marks standard-library definitions: functions by `from_std`, and
  non-function declarations whose exact source key matches a declaration in an embedded module
  that is actually loaded into the HIR (evidenced by its `from_std` functions). The per-file
  index, code lenses and fix context skip those definitions, restoring user navigation for a
  standard-library source file such as `std/utf8.slime` while removing phantom std
  symbols/hovers/occurrences that shadowed user fields (including the `retain_mut` table
  completion case). Only the shipped HIR file could be changed; `lower.rs` and `std_imports.rs`
  are held by other active orders.
- **Block items and already-diagnostic files stay coherent.** Same-bindings HIR reuse is
  bypassed when block-local functions (`__slime_local_*`) are added or removed, so nested
  declarations and document symbols are rebuilt (the attack found a missing generated symbol after
  inserting a nested `fn`). Incremental syntax splicing is bypassed and checks with existing
  diagnostics are fully rechecked, so comments that swallow or move already-invalid/duplicate
  declarations match a clean build instead of retaining stale diagnostics.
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
Together they exercise the recorded failures and the stale-warning/stale-MIR/stale-prefix-max,
std-source-file, nested-symbol and existing-diagnostic cases found by the repository attack.

## Passing control and focused verification (final code commit `a0c98bbd`)

```sh
SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-db --no-fail-fast
# lib: 8 passed; db_suite: 39 passed; editor_identity: 8 passed, 1 ignored (large trial);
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
# 1 passed in 0.61s (existing <30 ms warm-edit guard active).
```

Logs kept outside Git:
- db tests: 8382 bytes, sha256 `82810a53270a34a3e4bcef8e6ce664a8fc253c9125579b9d37c84edf02b60134`
- lsp tests: 2336 bytes, sha256 `4ab1a337fa5e01b3b5e2da75e20a9f21e9b7c913567c4fd6b9700742f79fe0c0`
- scoped clippy: 315 bytes, sha256 `7376be0bbe4dd5a2d0709507a8b54e9002196ab44031fdbde206c668fc309392`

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

Observed: `test result: ok. 1 passed; 0 failed; ... finished in 30.33s` (seed
`0x123456789abcdef0`, 10,000 edits, zero differences or crashes). Log: 501 bytes, sha256
`7546de4f9556c2ba40a7fb5159273de4e973c15ca9a6446a3a224cc28d813db5`.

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
`test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 139.62s`
(no crashes, no diagnostic/index/MIR/query differences). Log: 1157 bytes, sha256
`4d66535c6d98acc5df2d8a75b0b3057d17d8b12920355e5b93f58c942b9d8031`.

## Costs and limits

- Source diff: 10 files, 1,764 insertions, 267 deletions (tests included); no runtime, std, package
  or binary artifacts changed; no new dependencies. Existing guarded builds are not changed by
  this order.
- One-time cost: `HirModule::is_std_def` lazily parses the embedded standard modules once per
  process into a small `HashMap<(u32,u32), Vec<String>>` (`OnceLock`) and otherwise does only
  hash lookups.
- Verification cost: focused debug suites under 20s total; 10k release mixed-edit trial 30.33s
  and 100k release repository attack 139.62s test time.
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
