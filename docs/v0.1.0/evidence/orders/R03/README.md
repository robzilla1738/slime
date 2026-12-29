# R03 · Track text through every write and move

**Builder:** grove  
**Work branch:** `v0.1.0/work/R03-track-text-through-every-write-and-move`  
**Base branch:** `v0.1.0/integration` (started from `be386d0b`)  
**Failing proof commit:** `5ae9d34c`  
**Implementation commit:** `e3260d60`  
**Test-fixture tightening follow-up:** `2733006e` (test-only; checker source identical)

## What changed

- Replaced the `push`-only `Vec<str>` special case with typed storage and transfer summaries in `crates/slime-check/src/{collections,checker,views}.rs`.
- Built-in collection storage slots (`push`, `insert`, `Map`/`Set` insert, `entry`, `or_insert`, table/column writes) are declared alongside their signatures and derive moves and stored view loans from the argument and receiver types.
- User and std method/helper calls derive storage receivers from `mut` parameters whose type can keep views (`type_stores_view_loans`); every view-carrying or owner argument passed to such a call extends its loan to that receiver. Parameter-escape checks reject storing views of locals/`take` parameters through `mut` parameters.
- Forward `borrowed_views` sources now follow indexed writes, container field writes, helpers, nested aggregates (options, tuples, arrays, maps, vectors, view structs), `split`/`lines`, loops and `break` values, branches, closures capturing/storing views, and task captures. Loop fixed-point propagation uses the same storage paths.
- Backward NLL loan analysis mirrors storage, computes loop fixed points through stored views, propagates closure/loop/task loans, and ends loans on clear/overwrite/reassignment while preserving last-use, overwrite and disjoint-branch controls.
- Added the three historical `evidence/0.0.10/check-only` programs as permanent checker/CLI tests (checked only, never executed); they are refused at their conflicts (`loop.slime` E0404 line 4, `entry.slime` E0404 line 5, `insert.slime` E0404 lines 6/7 and E0409 line 8).
- No source rewriting, forced clone, feature removal, test skip or weakened check.

## Files

- `crates/slime-check/src/collections.rs`
- `crates/slime-check/src/checker.rs`
- `crates/slime-check/src/views.rs`
- `crates/slime-check/tests/borrowed_storage.rs`
- `crates/slime-check/tests/ownership_matrix.rs`
- `crates/slime-cli/tests/borrowed_storage.rs`

## Environment

- macOS ARM64 (`Darwin arm64`)
- rustc 1.99.1, cargo 1.99.1
- Homebrew clang 23.1.8 / LLVM 23
- Python 3.14.6
- Built and tested from the worktree root with `. .swarm/env.sh` environment (`CARGO_BUILD_JOBS=2`, `SLIME_ENFORCE_TIMING=0`).

## Proof and controls

### Failing control before the change

- `target/debug/slime check docs/v0.1.0/evidence/0.0.10/check-only/{loop,entry,insert}.slime --json` returned `[]` (zero errors, exit 0) for all three fixtures.
- At `5ae9d34c`, `cargo test --locked -p slime-check --test borrowed_storage` failed all 4 tests: `check_only_fixtures_are_refused`, `stored_views_reject_mutation_of_their_owner`, `stored_views_reject_owner_moves_until_last_use`, `valid_stored_view_twins_remain_accepted`.
- The baseline workspace already has the known audit failures `print_parity::unused_print_emits_zero_helpers_or_imports`, `t06_repo_bench` nested-sort `E_ALIAS_CONFLICT`, and `builtins_table_verify::every_builtin_example_runs_on_every_claimed_target` (`Net.wait` contract example); they are unrelated to R03.

### Passing controls after the change

- `cargo test --locked -p slime-check --test borrowed_storage`: 8 passed, 0 failed. Includes 106 explicit labeled cases: paired unsafe stored-view mutations/owner moves and valid twins, helper local-escape checks, container clear/reassign overwrite controls, closure parameter storage, table insertion, whole-view-struct overwrite, and map/remove lookup non-storage controls.
- `cargo test --locked -p slime-check --test ownership_matrix`: 3 passed, 0 failed. Generated 1,400 programs: 616 paired storage/mutation/transfer pairs (`7 owner×view-source` × 8 holders × 11 forms, each with a valid last-use twin = 1,232 programs), 56 paired return-transfer pairs (112 programs), and 56 escaping-closure checks. All unsafe programs were refused with conflict/escape diagnostics; all 672 valid twins were accepted.
- `cargo test --locked -p slime-check --test t05_views`: 31 passed, preserving all prior view/aliasing controls including last-use, field overwrite and disjoint-branch tests.
- `cargo test --locked -p slime-check`: full crate passed (including `t05_views`, negative corpus, inference, linear, generics, columns, examples).
- `cargo test --locked -p slime-cli --test borrowed_storage`: 3 passed. Checks the three historical fixtures at their conflict lines, checks stored-text mutation/move line attribution, and runs a valid stored-view program on VM, JIT and native (output `11`, no panic).
- `cargo test --locked -p slime-cli --test owner_moves --test indexed_views --test ticket15_everyday_ops --test ticket16_loop_any_list`: all passed (including the 144 paired move controls, indexed view runtime parity, 142 everyday operations, and loop-any-list controls).
- `cargo clippy --locked -p slime-check --no-deps --all-targets -- -D warnings`: clean.
- `cargo clippy --locked -p slime-cli --no-deps --test borrowed_storage -- -D warnings`: clean for the R03 test target; the full workspace Clippy still hits pre-existing audit diagnostics in `slime-syntax` and `slime-cli` tests.

## Full workspace test snapshot

An affected/full workspace pass was started at implementation commit `e3260d60` with `SLIME_ENFORCE_TIMING=0 cargo test --locked --workspace --no-fail-fast` and observed through the CLI suites. It did not finish all long CLI e2e tests before the worktree run was stopped; completed targets showed only the known baseline audit failures:

- `slime-check` (all unit and integration targets, including `borrowed_storage`, `ownership_matrix`, `t05_views`, negative corpus, inference, linear, generics, columns): all passed.
- `slime-cli` unit tests (`--bin slime`): 60 passed, 1 failed — known audit fixture `fix::tests::fix_never_modifies_compiling_programs_and_edition_05_is_idempotent` (fixture 3 references undefined `world`).
- `slime-cli --test builtins_table_verify`: known audit failure `every_builtin_example_runs_on_every_claimed_target` (`Net.wait` contract example, 419.54 s).
- `slime-cli --test city_diagnostics`: known audit failure `contextual_hints_are_consistent` (`vec3.length()` expected to fail).
- `slime-cli --test cli_e2e`: 18 passed. `borrowed_storage`, `owner_moves`, `indexed_views`, `ticket15_everyday_ops`, `ticket16_loop_any_list`, `cartridges_e2e` (first test passed), and other completed CLI targets showed no R03 regression. The run was stopped during later long CLI e2e tests (`ticket22_real_json`, `contracts_v007_sync`, etc.).
- A separate `cargo test --locked -p slime-lower --no-fail-fast` run completed all targets; only the known audit failures `print_parity` (`@write` declaration) and `t06_repo_bench` (nested-sort `E_ALIAS_CONFLICT`) failed.
- The test-only follow-up `2733006e` tightened the static stored-view valid twin and made the generated matrix hold an extracted `str` view; the checker build is identical to `e3260d60`. All 24 explicit valid controls and all 672 generated valid twins were also swept through the full `target/debug/slime check --json` pipeline (checker + lowering/MIR): 0 rejected.


## Missing cases and what is still not true

- **Original Linux matrix:** the historical 1,167-case ownership corpus and its paired twins are not present in this checkout (R02 owns recovery). This run can therefore not enumerate the 43 Linux misses or claim the literal 1,167/1,167 count; it reconstructs 672 paired unsafe cases plus 56 escaping-closure cases with valid twins and checks every supplied historical fixture (`move.slime`, `loop.slime`, `entry.slime`, `insert.slime`) and the 144 existing paired move controls.
- **Platform:** checks ran on macOS ARM64 only; Linux x86-64 checker/runtime behavior and the 43-case Linux matrix remain unverified in this worktree. All source changes are platform-independent in `slime-check`.
- **Engines:** the valid stored-view control was run on VM, JIT and native; Wasm/GPU were not exercised by this order (no engine code changed). The historical check-only programs were never executed.
- **Gate scope:** `bash tools/ci.sh`, Wasm crate tests, editor validation and the full-workspace strict Clippy gate were not all run to completion; targeted R03 checks, affected crate tests, and the workspace test snapshot above are recorded separately.
- **Cost:** code and test change size is 6 files, about +3,240/−122 lines from base `be386d0b` to `2733006e` (implementation commit `e3260d60` alone +2,493/−126); no runtime, app or package bytes changed. Focused test runs take seconds; the generated matrix runs in ~3–14 s. No controlled timing or release-binary-size measurement was made in this worktree.
