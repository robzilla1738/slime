# R03 · Track text through every write and move

**Builder:** grove  
**Work branch:** `v0.1.0/work/R03-track-text-through-every-write-and-move`  
**Base branch:** `v0.1.0/integration` (started from `be386d0b`)  
**Failing proof commit:** `5ae9d34c`  
**Implementation commit:** `e3260d60`  
**Test-fixture tightening follow-up:** `2733006e` (test-only; checker source identical)
**Reviewer follow-up 1 (named view/mut-view alias storage):** `78191ee9`
**CLI regression follow-up 1:** `189ac20f`
**Reviewer follow-up 2 failing proof (chained method-base assignment targets):** `1a0c8f52`
**Reviewer follow-up 2 implementation (chained method receivers):** `e991a399`
**Reviewer follow-up 3 failing proof (helper-returned view chains):** `39287ed2`
**Reviewer follow-up 3 loop-base proof:** `25e125a5`
**Reviewer follow-up 3 implementation (helper return provenance in storage places):** `d01100ad`
**Reviewer follow-up 4 failing proof (labeled-argument storage reordering):** `ba1d17fd`
**Reviewer follow-up 4 extra method/default proofs:** `d4db328c`
**Reviewer follow-up 4 implementation (label-to-parameter slots):** `12c3bfdc`

## What changed

- Replaced the `push`-only `Vec<str>` special case with typed storage and transfer summaries in `crates/slime-check/src/{collections,checker,views}.rs`.
- Built-in collection storage slots (`push`, `insert`, `Map`/`Set` insert, `entry`, `or_insert`, table/column writes) are declared alongside their signatures and derive moves and stored view loans from the argument and receiver types.
- User and std method/helper calls derive storage receivers from `mut` parameters whose type can keep views (`type_stores_view_loans`); every view-carrying or owner argument passed to such a call extends its loan to that receiver. Parameter-escape checks reject storing views of locals/`take` parameters through `mut` parameters.
- Forward `borrowed_views` sources now follow indexed writes, container field writes, helpers, nested aggregates (options, tuples, arrays, maps, vectors, view structs), `split`/`lines`, loops and `break` values, branches, closures capturing/storing views, and task captures. Loop fixed-point propagation uses the same storage paths.
- Backward NLL loan analysis mirrors storage, computes loop fixed points through stored views, propagates closure/loop/task loans, and ends loans on clear/overwrite/reassignment while preserving last-use, overwrite and disjoint-branch controls.
- Added the three historical `evidence/0.0.10/check-only` programs as permanent checker/CLI tests (checked only, never executed); they are refused at their conflicts (`loop.slime` E0404 line 4, `entry.slime` E0404 line 5, `insert.slime` E0404 lines 6/7 and E0409 line 8).
- **Reviewer follow-up fix:** named `view`/`mut`-view bindings now record their backing storage places in `BorrowedViewInfo.view_aliases` and storage destinations expand through those aliases to every owning container (`storage_place_paths`). This covers match/`if let`/`let else` bindings from `get_mut`, `unwrap`, `entry`, `as_mut_slice`, conditional alias views, `for mut` container binders, and helper-returned mutable views. The reviewer's exact nested `Vec<Vec<str>>` repro is now refused with E0404 at both `s.clear()` and `s.push_str(...)` plus E0409 at the later `outer` use; no corrupt runtime output is reachable. Nested `Vec` insert, nested `Map` insert/`or_insert`, indexed writes, view-struct fields, helper-returned mutable views and valid last-use twins are covered by regression tests.
- **Reviewer follow-up 2 fix:** `storage_place_paths` now peels field/index projections off an assignment target and recursively follows method receivers (`unwrap`, `get_mut`/`get`, `first_mut`/`first`, `last_mut`/`last`, `entry`/`or_insert`/`as_mut_slice`, `Try`, block tails, `if` branches and `match` arms) back to owning locals, expanding named aliases at the local. Direct chained targets without a named binding (`outer.get_mut(0usize).unwrap().text = s.as_str()` on `Vec<Holder>` and `outer.get_mut(0usize).unwrap()[0usize] = s.as_str()` on `Vec<Vec<str>>`) are now refused with E0404 at `s.clear()` and `s.push_str(...)` plus E0409 at the later `outer` use; no corrupt runtime output is reachable. `first_mut`/`last_mut` on `Vec<Vec<str>>` and `Vec<Holder>`, `Map<i32, Vec<str>>` indexed targets, and valid last-use twins are covered by regression tests.
- **Reviewer follow-up 3 fix:** `storage_place_paths` now carries signature context (`hir`, `fn_sigs`, `call_trait_ids`) and systematically resolves every expression form that can supply a storage base: field/index projections over `Block` tails, `If` branches, `Match` arms, `Try`, `TypeApply`, `Loop` break values (without crossing nested loops/closures), `ComptimeFor`/`Provide` bodies, built-in/collection `MethodCall` projections, user/trait method `return_loans` (receiver param 0 or argument params `i+1`), and `Call` return provenance from helper `return_loans` (including multiple-parameter helpers that borrow a chosen argument, helper methods borrowing a non-receiver parameter, and `Some`/`Ok`/`Err` payload forwarding). The three exact helper repros (`borrow_holder(mut outer).text = s.as_str()`, `borrow_row(mut outer)[0usize] = s.as_str()`, `borrow_row(mut outer).insert(0usize, s.as_str())`) are refused with E0404 at the mutations and E0409 at the later owner use; nested map/vec helper views, multiple-param provenance, and helper views through block/if/match/try/loop bases are covered with valid last-use twins.
- **Reviewer follow-up 4 fix:** added shared `call_arg_param_indices` to map labeled arguments to signature parameter slots by name and unlabeled arguments to sequential slots, matching `check_call_against_sig`; applied it to `storage_place_paths`, `signature_storage_effects`, `collect_expr_view_origins`, `collect_expr_loans`, and checker `collect_view_alias_places`/`collect_view_sources` for both `Call` and `MethodCall`, including method receiver offset 0 and trait/inherent signatures. `callee_resolution` now peels `TypeApply` so generic helper calls use the same label mapping. The exact direct `pick(outer: mut outer, tag: 1)[0usize] = s.as_str()` and method `k.pick(outer: mut outer, tag: 1)[0usize] = s.as_str()` repros are refused with E0404 at the mutations and E0409 at the later owner use; multiple-label permutations, mixed positional/labeled calls, defaults before/after borrowed params, named bindings, multiple borrow sources, nested projections, trait methods and generic helpers are covered with valid twins.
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
- Built and tested from the worktree root with `. .swarm/env-ssd.sh` (shared SSD `CARGO_TARGET_DIR`, `CARGO_BUILD_JOBS=2`, `SLIME_ENFORCE_TIMING=0`); earlier parent-commit checks used `. .swarm/env.sh`.

## Proof and controls

### Failing control before the change

- `target/debug/slime check docs/v0.1.0/evidence/0.0.10/check-only/{loop,entry,insert}.slime --json` returned `[]` (zero errors, exit 0) for all three fixtures.
- At `5ae9d34c`, `cargo test --locked -p slime-check --test borrowed_storage` failed all 4 tests: `check_only_fixtures_are_refused`, `stored_views_reject_mutation_of_their_owner`, `stored_views_reject_owner_moves_until_last_use`, `valid_stored_view_twins_remain_accepted`.
- At `1a0c8f52`, `cargo test --locked -p slime-check --test borrowed_storage chained_method_base_mutation_targets_reject_owner_mutations` failed because `chained_holder_get_mut_unwrap_field` was accepted; all 7 chained method-base assignment cases returned `[]` from `slime check --json` before the fix, and `cargo test --locked -p slime-cli --test borrowed_storage stored_text_conflicts_are_reported_at_the_mutation_or_move` failed with `chained_mut_view_field_assignment: []`.
- At `39287ed2`, `cargo test --locked -p slime-check --test borrowed_storage helper_returned_mut_view_chains_reject_owner_mutations` failed because `helper_returned_holder_field_assign` was accepted; all 14 helper-returned view-chain invalid cases returned `[]` from `slime check --json` before the fix, and `cargo test --locked -p slime-cli --test borrowed_storage stored_text_conflicts_are_reported_at_the_mutation_or_move` failed with `helper_returned_holder_field_assignment: []`. At `25e125a5`, the loop-base case `helper_returned_view_through_loop` also returned `[]` before loop-break propagation was added.
- At `ba1d17fd`, all 13 labeled-argument invalid cases returned `[]` from `slime check --json` before the fix, and `cargo test --locked -p slime-cli --test borrowed_storage stored_text_conflicts_are_reported_at_the_mutation_or_move` failed with `labeled_helper_argument_reorder: []`; the valid provenance twin `labeled_two_borrow_second_provenance_last_use` was also rejected (E0404/E0409) before the fix because the loan was attributed to the wrong parameter. At `d4db328c`, the added labeled method named-binding and method default cases also returned `[]` before the fix.
- The baseline workspace already has the known audit failures `print_parity::unused_print_emits_zero_helpers_or_imports`, `t06_repo_bench` nested-sort `E_ALIAS_CONFLICT`, and `builtins_table_verify::every_builtin_example_runs_on_every_claimed_target` (`Net.wait` contract example); they are unrelated to R03.

### Passing controls after the change (including reviewer follow-up)

- `cargo test --locked -p slime-check --test borrowed_storage`: 12 passed, 0 failed. Includes 205 explicit labeled cases (132 unsafe + 73 valid controls): the original stored-view/owner-move controls, 13 nested mutable-view alias rejections, 7 chained method-base field/index rejections, 15 helper-returned mut-view chain rejections, and 15 labeled-argument reordering rejections (exact direct and method repros, named bindings, multiple-label permutations, mixed positional/labeled, defaults, multiple borrow sources, nested projections, trait methods, generic helpers) with their valid last-use and provenance twins. All exact repros with `s.clear(); s.push_str("omega ...")` are refused with E0404 at the mutations and E0409 at the final use.
- `cargo test --locked -p slime-check --test ownership_matrix`: 3 passed, 0 failed. Generated 1,400 programs: 616 paired storage/mutation/transfer pairs (`7 owner×view-source` × 8 holders × 11 forms, each with a valid last-use twin = 1,232 programs), 56 paired return-transfer pairs (112 programs), and 56 escaping-closure checks. All unsafe programs were refused with conflict/escape diagnostics; all 672 valid twins were accepted.
- `cargo test --locked -p slime-check --test t05_views`: 31 passed, preserving all prior view/aliasing controls including last-use, field overwrite and disjoint-branch tests.
- `cargo test --locked -p slime-check`: full crate passed (including `t05_views`, negative corpus, inference, linear, generics, columns, examples).
- `cargo test --locked -p slime-cli --test borrowed_storage`: 3 passed. Checks the three historical fixtures at their conflict lines, checks 14 stored-text mutation/move conflict fixtures including both chained method-base assignment repros at E0404 line 7, all three helper-returned view repros at E0404 lines 10/10/9, and both exact labeled direct/method reorder repros at E0404 lines 9/13, and runs a valid stored-view program on VM, JIT and native (output `11`, no panic).
- `cargo test --locked -p slime-cli --test owner_moves --test indexed_views --test ticket15_everyday_ops --test ticket16_loop_any_list`: all passed after reviewer follow-up 4 (144 paired move controls, indexed view parity, 142 everyday operations, and loop-any-list controls).
- All 73 explicit valid controls also passed the full `slime check --json` pipeline (checker + lowering/MIR) with 0 rejected.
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
- The test-only follow-up `2733006e` tightened the static stored-view valid twin and made the generated matrix hold an extracted `str` view; the checker build is identical to `e3260d60`. All 36 explicit valid controls and all 672 generated valid twins were also swept through the full `target/debug/slime check --json` pipeline (checker + lowering/MIR): 0 rejected.
- **Reviewer follow-up 1:** after `78191ee9`/`189ac20f`, reran `cargo test --locked -p slime-check` (all pass), CLI `borrowed_storage`/`owner_moves`/`indexed_views` (all pass), clippy no-deps `-D warnings` (clean), and the 36 explicit valid controls through full CLI check (0 rejected).
- **Reviewer follow-up 2:** after `e991a399`, reran full `cargo test --locked -p slime-check` (all pass), CLI `borrowed_storage`/`owner_moves`/`indexed_views`/`ticket15_everyday_ops`/`ticket16_loop_any_list` (all pass), clippy no-deps `-D warnings` for `slime-check` and the CLI `borrowed_storage` test target (clean), and all 43 explicit valid controls through full CLI check (0 rejected).
- **Reviewer follow-up 3:** after `d01100ad`, reran full `cargo test --locked -p slime-check` (all pass), CLI `borrowed_storage`/`owner_moves`/`indexed_views`/`ticket15_everyday_ops`/`ticket16_loop_any_list` (all pass), clippy no-deps `-D warnings` for `slime-check` and the CLI `borrowed_storage` test target (clean), and all 58 explicit valid controls through full CLI check (0 rejected).
- **Reviewer follow-up 4:** after `12c3bfdc`, reran full `cargo test --locked -p slime-check` (all pass), CLI `borrowed_storage`/`owner_moves`/`indexed_views`/`ticket15_everyday_ops`/`ticket16_loop_any_list` (all pass), clippy no-deps `-D warnings` for `slime-check` and the CLI `borrowed_storage` test target (clean), and all 73 explicit valid controls through full CLI check (0 rejected). The full workspace snapshot above was not rerun after any reviewer follow-up; it remains scoped to `e3260d60`.


## Missing cases and what is still not true

- **Original Linux matrix:** the historical 1,167-case ownership corpus and its paired twins are not present in this checkout (R02 owns recovery). This run can therefore not enumerate the 43 Linux misses or claim the literal 1,167/1,167 count; it reconstructs 672 paired unsafe cases plus 56 escaping-closure cases with valid twins and checks every supplied historical fixture (`move.slime`, `loop.slime`, `entry.slime`, `insert.slime`) and the 144 existing paired move controls.
- **Platform:** checks ran on macOS ARM64 only; Linux x86-64 checker/runtime behavior and the 43-case Linux matrix remain unverified in this worktree. All source changes are platform-independent in `slime-check`.
- **Engines:** the valid stored-view control was run on VM, JIT and native; Wasm/GPU were not exercised by this order (no engine code changed). The historical check-only programs were never executed.
- **Gate scope:** `bash tools/ci.sh`, Wasm crate tests, editor validation and the full-workspace strict Clippy gate were not all run to completion; targeted R03 checks, affected crate tests, and the workspace test snapshot above are recorded separately.
- **Cost:** code and test change size is 7 files, +5,692/−218 lines from base `be386d0b` to implementation commit `12c3bfdc` (implementation commit `e3260d60` alone +2,493/−126; reviewer follow-up 2 fix `e991a399` +105/−32; reviewer follow-up 3 fix `d01100ad` +231/−49; reviewer follow-up 4 fix `12c3bfdc` +165/−134; follow-up 4 test proofs `ba1d17fd` +459 and `d4db328c` +78); no runtime, app or package bytes changed. Focused test runs take seconds; the generated matrix runs in ~4–11 s. No controlled timing or release-binary-size measurement was made in this worktree.
