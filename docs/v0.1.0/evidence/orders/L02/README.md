# L02 — Make lifetime-free ownership scale

**Agent:** `l02-builder`
**Base:** `v0.1.0/integration` at `250534ebdc8f4b6430e7fb16041df12ec39e3906` (original start `9ce090ad526e6875b45f069454c2fb20a9f443ed`; merged PR #64 `std-prune`, `T01` `26938129`, `T08` `438dbda7`, and PR #66 `250534eb`)
**Work branch:** `v0.1.0/work/L02-make-lifetime-free-ownership-scale`
**Code commit measured:** `5524c063` (merged with `250534eb` at `ae23db4f8d401fca82a2c9f6cadfe4f1b3a52109`)
(proof-first failing tests: `241ec1cdc0d0e78425dd29a5e63b936332987585`; Round 1 fix: `94af8f3075f90bc42095fa1f23e4cc164d48eaee`, MSRV cleanup `05ac3ab8d4ed29577ef94651e5b7577d44bc0489`, Round 1 submit `354b9cc75e3372379250337399af4bd5bbbea121`; Round 2 fixes for `#170`: `5524c063`)
**Host / toolchain:** macOS `27.3.1` (`26C91`), `arm64`, 18 CPUs, `137438953472` B RAM, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Python 3.15.3`, `Homebrew clang version 23.1.8`

## Summary of root-cause changes

Production delta vs `250534eb`: 14 files (`+2078 / -297`). Test additions: 4 new files (`+3024 / -0`). `Cargo.toml`, `Cargo.lock`, and all `crates/*/Cargo.toml` files are unchanged (zero new dependencies, no tracing GC, no runtime borrow table, no extra copy).

1. **MIR borrow checker and verifier hardening (`crates/slime-mir/src/borrow/{checks,drops,move_states,places}.rs`, `crates/slime-mir/src/passes/verify/function.rs`).**
   - `drops.rs`: `can_hold_borrow` recurses into `Type::Table(id) | Type::Columns(id)` (cycle guard tag `2u8`); added `can_hold_mut_borrow`, `drop_places_for_state`, `collect_live_drop_places`, and `collect_moved_diff_drops` for exact per-field partial-move drops (no whole `Drop` double-drops on overwrites, exits, or asymmetric/conditional CFG edges); `DropPlan` tracks `Vec<Place>` / `Place` rather than only whole locals.
   - `move_states.rs`: added `moved_or_partial_mask` and `edge_drop_candidates_with_partial` so edge drops decompose `PartialMoved` joins without altering the existing `edge_drop_candidates` unit-test contract (marked `#[cfg(test)]`).
   - `places.rs`: removed `Deref` early returns in `check_read_exclusivity` and `check_write_exclusivity`; `check_write_exclusivity` rejects writes through immutable `Type::Ref`/`Type::Slice` standalone with `E_ALIAS_CONFLICT`; `check_borrow_exclusivity_excluding` matches both `borrower` and `borrower_path`; `check_call_arg_aliasing` inspects `state.projected_loans(p)`; `check_terminator` calls `state.remove_heap_alloc(d.local)` on call overwrites, emits partial-move-aware `before_term` drops, and conservatively propagates borrow-carrying argument loans on indirect calls (respecting `can_hold_mut_borrow` on `dst`); `apply_drop_plan` stages replacements via `stmt_dst_mut` for container/capability statements as well as `Assign` and emits per-place `Statement::Drop`.
   - `checks.rs`: added `compose_borrow_range`; nested `Rvalue::Subslice` keeps the direct loan targeting `source` (when `!shared_header && source.local != place.local`) in addition to composed inherited root loans so parent+child mutable slices conflict while disjoint splits remain valid; added `append_container_loans` guarded by `can_hold_borrow` on `src`; propagated container loans on `TableGet`/`TableGetAt`/`ColumnsGetAt`/`TableIntoColumns`/`ColumnsIntoTable`/`TableRemove`/`TableSwapRemove`; added `stmt_reads_conflict` (excluding `dst` itself so disjoint `ColumnsPop { columns: w.1, dst: Some(w.0) }` drops `w.0` directly before `ColumnsPop`, while genuinely overlapping reads stage into a temp) and `finish_stmt_dst` (partial-move-aware overwrite drops, linear check, write exclusivity, deref escape check, container loan propagation); added `record_or_escape_deref_loans` rejecting local borrows stored through param or unknown-target `*out_slot` (`E_BORROW_ESCAPE`) and propagating loans to local targets; non-plain `Statement::Drop` calls `check_write_exclusivity`; `Assign` and `StorageDead` use `drop_places_for_state`.
   - `passes/verify/function.rs`: `write_origin` rejects `has_local_borrow` written through `Projection::Deref` on a parameter; `returns_only_declared_loans` tracks `Statement::Swap`, propagates container origins on inserts/sets (guarded by `contains_borrow`) and reads/removals (`TableRemove`/`TableSwapRemove`/`ColumnsPop`/`ColumnsRemove`/`ColumnsSwapRemove`/conversions), and marks `ColumnsWithAt`/`CapabilityCall` as `has_local_borrow: true`.
2. **L01 `#69` follow-up (`crates/slime-mir/src/semantics.rs`).**
   - `verify_semantic_contracts` flags omitted in-scope `TransferStatus::Violated` entries from `module.carried_type_transfer` with `E_CONTRACT_MISMATCH`.
   - Uses identifier-boundary matching (`contains_type_ident`, treating ASCII alphanumeric, `_`, and `.` as type-identifier bytes) so wrapped obligations like `Chan<dep.Holder>` require `__pkg_dep__Holder` while `Chan<dep.HolderExtra>` does not false-match.
3. **Lifetime-free views scaled to tagged variants, regular/generic structs, generics, and `dyn Trait` (`crates/slime-check/src/{views/{analyzer,loans,return_loans,storage}.rs,view_fields.rs,layout/aliases.rs,checker/access.rs}`, `crates/slime-lower/src/calls/specialize.rs`).**
   - `return_loans.rs` (`1496` lines, within `h08_module_layout`'s `1500`-line limit): `hir.enums` + `subst_ty`, cycle-guarded `type_stores_view_loans` without `s.is_view &&`, `contains_mut_view_in`/`all_views_are_mut_in`, `generic_ret_borrowed_params` (handling `Ty::Infer` via `expected_ty` and arg types, MSRV `1.80.0`-clean `map_or`), body-derived exact `from` suggestion, and `EnumShorthand`/`Variant`/`StructLit` arms in `check_mut_return_slots`.
   - `loans.rs`: `contains_return_view_in`, `DynTrait`/`BoxDyn` in `resolve_method_def`, `generic_ret_borrowed_params` in `Call`/`MethodCall`, `MethodCall` on `Ty::TypeRef(Enum)`, and `is_mut` now checks `sig.params[i].1 == ParamMode::Mut || contains_mut_view_in(self.hir, &sig.params[i].2)`.
   - `storage.rs` and `analyzer.rs`: `generic_ret_borrowed_params`, `target_known_store` checking `sig.params[pidx].2`, `local_types` fallback in `binding_loans` for `dyn Trait` coercions, and `record_stored_loans_with_hint`/`record_stored_loans_place_with_hint`.
   - `view_fields.rs` and `layout/aliases.rs`: removed `.filter(|s| s.is_view)`, added `hir.enums` + `subst_ty` + `generic_ret_borrowed_params`.
   - `checker/access.rs`: generalized outlives-scope check to `Ty::Named(..) | Ty::Array(..) | Ty::Tuple(..) | Ty::Option(..) | Ty::Result(..) | Ty::DynTrait(..)`.
   - `crates/slime-lower/src/calls/specialize.rs`: propagates return-loan masks for monomorphized user generics (`!hfn.generics.is_empty()`) and sets `return_loan_mut_mask` (rather than `return_loan_shared_mask`) when both `ret_ty` and the parameter contain a mutable borrow (via local cycle-guarded `mir_contains_mut_borrow`).

## Round 1 review defects (`#170`) — all 8 fixed in `5524c063`

| # | Defect (`#170`) | Root-cause fix | Regression test (`l02_mir_borrow.rs`) |
| --- | --- | --- | --- |
| 1 | Nested mut subslice allowed dual live mut access | `checks.rs` keeps direct `source` loan on nested `Subslice` (`!shared_header && source.local != place.local`); `skip_view` matches `(borrower, borrower_path)` | `round2_nested_mut_subslice_rejects_overlap_and_allows_disjoint_split` |
| 2 | `finish_stmt_dst` leaked overwritten owner when `dst` was also read | `stmt_reads_conflict` excludes `dst` from reads; `finish_stmt_dst` + `apply_drop_plan` stage overlapping writes via `stmt_dst_mut` | `round2_columns_pop_into_sibling_field_drops_old_owner_before_pop` |
| 3 | Call overwriting heap alloc omitted `remove_heap_alloc` | `places.rs` calls `state.remove_heap_alloc(d.local)` on `Terminator::Call` dst | `round2_call_overwrite_alloc_and_indirect_call_and_deref_store_and_table_remove` |
| 4 | Write through `*out_slot` escaped local loan | `checks.rs` computes loans for deref destinations and calls `record_or_escape_deref_loans`; `verify/function.rs` `write_origin` rejects param-deref local borrows | same |
| 5 | Indirect call dropped arg loans | `places.rs` preserves borrow-carrying arg loans conservatively on non-`FuncRef` calls (mutability bounded by `can_hold_mut_borrow`) | same |
| 6 | `TableRemove`/`TableSwapRemove` passed `container: None` | `checks.rs` passes `Some(table)`; `verify/function.rs` propagates table origins on `TableRemove`/`TableSwapRemove` | same |
| 7 | Partial-move overwrite / conditional / asymmetric edge double-dropped whole `p` | `drops.rs` `drop_places_for_state` + `collect_moved_diff_drops` + `move_states.rs` `edge_drop_candidates_with_partial` | `round2_partial_move_drops_never_emit_whole_double_drop` |
| 8 | Wrapped `carried_type_transfer` (`Chan<dep.Holder>`) omission missed | `semantics.rs` `contains_type_ident` matches identifier boundaries inside `ob.value.detail` | `round2_deleting_violated_wrapped_type_transfer_in_consumer_pkg_is_rejected` |

Audit notes from `#170`:
- `specialize.rs` now populates `return_loan_mut_mask` when `ret_ty` and param contain a mutable borrow.
- `views/loans.rs` now checks `contains_mut_view_in` in addition to `ParamMode::Mut`.
- `u64` return-loan masks (`>64` parameters): unchanged here to avoid widening `Function`'s cross-crate ABI in `ops/function.rs`; disclosed honestly below (`verify/function.rs` soundly rejects `pick_64` with `E_BORROW_ESCAPE`, never unsoundly accepts it).

## Proof-first failing controls (`241ec1cd`)

```sh
git show --stat 241ec1cdc0d0e78425dd29a5e63b936332987585
cargo test --locked -p slime-mir --test l02_mir_borrow --no-fail-fast
cargo test --locked -p slime-check --test l02_views_scale --no-fail-fast
```

Pre-fix observed results at `241ec1cd`:
- `l02_mir_borrow`: `test result: FAILED. 0 passed; 7 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s`.
- `l02_views_scale`: `test result: FAILED. 0 passed; 6 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s` (4/6 still failed after updating test-harness `struct Pair` to `view struct Pair`, prior to the 4 `slime-check` root-cause fixes).

## Verification commands and observed results (`5524c063`, Round 2)

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked -p slime-mir --no-fail-fast
cargo test --locked -p slime-mir --test l02_place_model -- --nocapture
cargo test --locked -p slime-mir --test passes ownership_check_scales_near_linearly_4x_size_within_5x_time -- --nocapture
cargo test --locked -p slime-check --test l02_views_scale --test borrowed_storage --test t05_views --test ownership_matrix --test generic_transfer --test negative_tests --test invalid_source_corpus --no-fail-fast
cargo test --locked -p slime-lower --test l02_packet_and_editor --test r04_sort_reborrows --test r04_disjoint_collections --test r04_generated --test borrow_cleanup --test b01_specialize_dedup --test b01_review_specialize_adversarial --test t05_views_parity --test t10_dyn_closures_shared_parity --test linear_tx --no-fail-fast
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
git diff --check
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

Observed results:
- `slime-mir`: unit tests `17/17`, `b01_review_shake_adversarial` `2/2`, `b01_shake_reachability` `5/5`, `l01_contracts` `4/4`, `l01_review` `5/5`, `l02_mir_borrow` `12/12`, `l02_place_model` `2/2` (`bounded_exhaustive_place_corpus: checked=1264 accepted=594 rejected=670 mismatches=0`; `generated_100k_edits: total=100000 accepted=58380 rejected=41620 mismatches=0 elapsed=2.247667167s`), `passes` `18/18` (`ownership scaling small_ns=1320083 large_ns=5813375 ratio=4.403795`), `r04_edge_alloc` `1/1`, `r04_sparse_cfg` `1/1`, `r18_ownership_order` `2/2`, `semantics_matrix` `2/2`.
- `slime-check`: `borrowed_storage` `12/12`, `generic_transfer` `20/20`, `invalid_source_corpus` `2/2`, `l02_views_scale` `6/6`, `negative_tests` `28/28`, `ownership_matrix` `3/3`, `t05_views` `31/31`.
- `slime-lower`: `b01_review_specialize_adversarial` `7/7`, `b01_specialize_dedup` `4/4`, `borrow_cleanup` `6/6`, `l02_packet_and_editor` `4/4` (VM + Cranelift JIT `verify_memory: true`), `linear_tx` `3/3`, `r04_disjoint_collections` `4/4`, `r04_generated` `2/2`, `r04_sort_reborrows` `6/6`, `t05_views_parity` `2/2`, `t10_dyn_closures_shared_parity` `3/3`.
- Post-clippy-style-fix re-run (`places.rs` loop counter, `function.rs` collapsible match): `slime-mir` `--lib` `17/17`, `l02_mir_borrow` `12/12`, `l02_place_model` `2/2`, `passes` `18/18`; `cargo clippy --locked --workspace --all-targets -- -D warnings`: exit `0` (`22.07s`); `bash tools/check_docs_codeblocks.sh`: `OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)`; `git diff --check`: exit `0`; `wc -l crates/slime-check/src/views/return_loans.rs`: `1496`.
- Merged `250534eb` (PR #66, zero file overlap with `slime-mir`/`slime-check`/`slime-lower`) cleanly at `ae23db4f`.

### Pre-existing integration failures (not introduced by L02)

```sh
cargo test --locked -p slime-check --test h08_module_layout --no-fail-fast
```

- `slime-check --test h08_module_layout`: `1 passed; 1 failed` — `no_checker_file_exceeds_1500_lines` panics on `files over 1500 lines: [("src/output.rs", 1585)]` (from `L01` `1497ba1d`, untouched by `L02`; tracked for splitting after `D02`).
- Prior integration reports also noted `L01` `relocate_spans`/`carried_transfer` failures in `slime-db --test db_suite` and `incremental_trials::differential_smoke` (being addressed in `B02`).

## Size and performance costs

- **MIR ownership scaling (`A17` fixture):** `small_ns=1320083`, `large_ns=5813375`, `ratio=4.403795` (under the `5x` cap for `4x` input).
- **100,000 generated edits (unoptimized debug):** `2.247667167s` (~22.5 µs per full MIR lower + `verify_all` + independent place-model check).
- **Dependencies / runtime:** 0 changes to `Cargo.toml`, `Cargo.lock`, or runtime crates; no extra allocations, tracing GC, or runtime borrow tables.
- **Unmeasured budget items (open):** Release `slime` binary byte delta vs `tools/ci_perf_baseline.json` (`40722312` B) and warm F100 `check_ms` latency deltas vs `250534eb` were not measured in this macOS session.

## Remaining open gaps (disclosed honestly)

- **Single borrow checker / deleting HIR view-loan pass (raised bar):** `slime-check`'s HIR view/loan pass is retained alongside the hardened MIR borrow checker because `slime check` stops before MIR lowering and relies on exact HIR spans, `E0403`/`E0404`/`E0405`/`E0409`/`E0421` quick fixes, exact `from` suggestions, and incremental check latency (`A17`/`A27`).
- **`>64`-parameter return-loan masks:** `Function::return_loan_{shared,mut}_mask` remain `u64` bitmasks (not widened in `ops/function.rs` here). `verify/function.rs` conservatively rejects parameter indices `>= 64` carrying borrows with `E_BORROW_ESCAPE` rather than accepting unsound aliasing.
- **Raised-bar campaigns not run here:** 10 million planted errors with zero accepted (`A34`), 99.9% valid generated campaign, direct comparison against `H03`'s Core Slime interpreter (`formal/semantics/`), original 1,167 historical invalid cases (`R02` remains provisional on the ledger), full 144 paired move controls re-audit, and Linux/Windows CI runs were not executed in this macOS session.
- **Pre-existing closure-parameter limitation in `checker/access.rs:45`:** Broadening the outlives-scope check to `VecList`/`Map`/`Set` broke `borrowed_storage::part2` (`closure_parameter_store_last_use`, false `E0409` on `Vec<str>`), so `access.rs:45` intentionally covers `Ty::Named | Array | Tuple | Option | Result | DynTrait` pending that separate closure-parameter loan fix.
