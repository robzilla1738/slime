# L02 — Make lifetime-free ownership scale

**Agent:** `l02-builder`
**Base:** `v0.1.0/integration` at `9ce090ad526e6875b45f069454c2fb20a9f443ed` (includes `L01`, `S01`, `B01`, PR #62, PR #63)
**Work branch:** `v0.1.0/work/L02-make-lifetime-free-ownership-scale`
**Code commit measured:** `05ac3ab8d4ed29577ef94651e5b7577d44bc0489`
(proof-first failing tests: `241ec1cdc0d0e78425dd29a5e63b936332987585`; implementation: `94af8f3075f90bc42095fa1f23e4cc164d48eaee`; integration merge: `880e47a3e4d630b86899aaa16d2a0775db34dfbb`; MSRV 1.80 clippy & test helper cleanup: `05ac3ab8d4ed29577ef94651e5b7577d44bc0489`)
**Host / toolchain:** macOS `27.3.1` (`26C91`), `arm64`, 18 CPUs, `137438953472` B RAM, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Python 3.15.3`, `Homebrew clang version 23.1.8`

## Summary of root-cause changes

Production delta vs `9ce090ad`: 13 files (`+1463 / -196`). Test additions: 4 new files (`+2586 / -0`). `Cargo.toml`, `Cargo.lock`, and all `crates/*/Cargo.toml` files are unchanged (zero new dependencies, no tracing GC, no runtime borrow table, no extra copy).

1. **MIR borrow checker and verifier hardening (`crates/slime-mir/src/borrow/{checks,drops,places}.rs`, `crates/slime-mir/src/passes/verify/function.rs`).**
   - `drops.rs`: `can_hold_borrow` now recurses into `Type::Table(id) | Type::Columns(id)` (bounds-checked with cycle guard tag `2u8`).
   - `places.rs`: removed `Deref` early returns in `check_read_exclusivity` and `check_write_exclusivity`; added `check_borrow_exclusivity_excluding`; `check_write_exclusivity` now takes `module` and rejects writes through immutable `Type::Ref`/`Type::Slice` directly with `E_ALIAS_CONFLICT` even when `check_and_insert_drops` runs standalone; `check_call_arg_aliasing` inspects `state.projected_loans(p)` instead of only plain locals.
   - `checks.rs`: added `compose_borrow_range` and target exclusivity checks (excluding `source.local`) in `Rvalue::Subslice`; added `append_container_loans` guarded by `can_hold_borrow` on `src` (so scalar elements read from slices do not leak slice loans onto `Table<u8>`/`Columns`) for `TableInsert`/`TableTryInsert`/`TableSet`/`TableSetAt`/`ColumnsPush`/`ColumnsTryPush`/`ColumnsSetAt`; propagated container loans on `TableGet`/`TableGetAt`/`ColumnsGetAt`/`TableIntoColumns`/`ColumnsIntoTable`; added `finish_stmt_dst` (linear unconsumed check, write exclusivity, overwrite drop planning when `!reads_self`, `remove_borrow`, `invalidate_bound_local`, `set_init`, `remove_heap_alloc`, and container loan propagation) for `TableRemove`/`TableSwapRemove`/`ColumnsPop`/`ColumnsRemove`/`ColumnsSwapRemove`/`ColumnsWithAt`/`CapabilityCall`; switched `extra_args` checks to `state.projected_loans(&p)`; non-plain `Statement::Drop` now calls `check_write_exclusivity`.
   - `passes/verify/function.rs`: `returns_only_declared_loans` now tracks `Statement::Swap`, marks `ColumnsWithAt` as `has_local_borrow: true`, propagates origins on container inserts/sets (guarded by `contains_borrow(module, &ty)` on `src`), and propagates table/columns origins on reads/removals/conversions.
2. **L01 `#69` follow-up (`crates/slime-mir/src/semantics.rs`).**
   - `verify_semantic_contracts` now checks `module.carried_type_transfer` for `TransferStatus::Violated` entries in scope (`owner.is_none() || pkg_owner_of(&expected.value.name) == owner ||` referenced in `contract.transfer_obligations`) and emits `E_CONTRACT_MISMATCH` if omitted from `contract.type_transfer`.
3. **Lifetime-free views scaled to tagged variants, regular/generic structs, generics, and `dyn Trait` (`crates/slime-check/src/{views/{analyzer,loans,return_loans,storage}.rs,view_fields.rs,layout/aliases.rs,checker/access.rs}`, `crates/slime-lower/src/calls/specialize.rs`).**
   - `return_loans.rs` (`1496` lines, within `h08_module_layout`'s `1500`-line limit): added `hir.enums` + `subst_ty` handling to `contains_return_view_inner`, `contains_mut_view_inner`, `all_views_are_mut_in`, and `type_stores_view_loans` (removed `s.is_view &&`, added cycle guard); switched `resolve_return_loans` and `check_return_view_expr` to `contains_mut_view_in`/`all_views_are_mut_in`; added `collect_type_params`, `ty_has_infer`, and `generic_ret_borrowed_params` (handling `Ty::Infer` via `expected_ty` and argument types, with `map_or(true, ty_has_infer)` for MSRV `1.80.0`); added body-derived exact `from` suggestion (`suggest_from_body_params`); added `EnumShorthand`/`Variant`/`StructLit` arms to `check_mut_return_slots`.
   - `loans.rs`: switched origin checks to `contains_return_view_in`; handled `Ty::DynTrait`/`Ty::BoxDyn` in `resolve_method_def`; wired `generic_ret_borrowed_params` into `Call`/`MethodCall` in `collect_expr_view_origins` and `collect_expr_loans`; handled `MethodCall` on `Ty::TypeRef(Enum)` (e.g. `Token.Word(s.as_str())`) in `collect_expr_loans`.
   - `storage.rs` and `analyzer.rs`: wired `generic_ret_borrowed_params` into `Call`/`MethodCall`; added `target_known_store` checking `sig.params[pidx].2` alongside `expr_types` so `put(mut w, s.as_str())` works when `w` is `Wrap<Infer>`; `binding_loans` falls back to `local_types.get(&local)` so `let d: dyn Reader = doc` retains `Loan { owner: doc }`; added `record_stored_loans_with_hint`/`record_stored_loans_place_with_hint`.
   - `view_fields.rs`: removed `.filter(|s| s.is_view)` when computing view-holding fields.
   - `layout/aliases.rs`: added `hir.enums` + `subst_ty` to `contains_view_inner`; wired `generic_ret_borrowed_params` into `collect_view_alias_places` and `collect_view_sources`.
   - `checker/access.rs`: generalized outlives-scope check to `Ty::Named(..) | Ty::Array(..) | Ty::Tuple(..) | Ty::Option(..) | Ty::Result(..) | Ty::DynTrait(..)`.
   - `crates/slime-lower/src/calls/specialize.rs`: generalized return-loan mask propagation from `hfn.builtin_owner.is_some()` to `hfn.builtin_owner.is_some() || !hfn.generics.is_empty()` so monomorphized user generics like `fn id<T>(x: T) -> T` returning `str` propagate `return_loan_shared_mask`.

## Proof-first failing controls (`241ec1cd`)

Both proof suites were committed before any production change:

```sh
git show --stat 241ec1cdc0d0e78425dd29a5e63b936332987585
cargo test --locked -p slime-mir --test l02_mir_borrow --no-fail-fast
cargo test --locked -p slime-check --test l02_views_scale --no-fail-fast
```

Pre-fix observed results at `241ec1cd`:
- `l02_mir_borrow`: `test result: FAILED. 0 passed; 7 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s` (all 7 tests failed: `deref_reborrow_and_immutable_deref_write_enforce_exclusivity`, `projected_call_args_detect_aliasing_and_allow_disjoint_fields`, `nested_subslice_ranges_compose_offsets`, `container_insert_and_extract_propagate_loans_in_mir`, `table_remove_and_columns_pop_enforce_overwrite_drops_and_linear_check`, `forged_swap_cannot_escape_local_borrow_in_mir_verifier`, `deleting_violated_type_transfer_entry_is_rejected`).
- `l02_views_scale` initial pre-fix run: `test result: FAILED. 0 passed; 6 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s`. (After fixing the test-harness `struct Pair` to `view struct Pair` and before the 4 `slime-check` root-cause fixes for `Ty::Infer`/`TypeRef(Enum)`/`DynTrait` coercion, 4/6 still failed: `generic_forwarding_functions_propagate_view_loans`, `regular_and_generic_structs_holding_views_track_stored_loans`, `tagged_variant_holding_views_prevents_escape_and_owner_mutation`, `dynamic_dispatch_methods_keep_receiver_loans_live`.)

## Verification commands and observed results (`05ac3ab8`)

Commands executed with:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
```

### L02 proof, place-model, and end-to-end tests

```sh
cargo test --locked -p slime-check --test l02_views_scale --no-fail-fast
cargo test --locked -p slime-mir --test l02_mir_borrow --no-fail-fast
cargo test --locked -p slime-mir --test l02_place_model -- --nocapture
cargo test --locked -p slime-lower --test l02_packet_and_editor --no-fail-fast
```

Observed results:
- `l02_views_scale`: `test result: ok. 6 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s` (covers tagged variants, regular and generic structs, generic forwarding, dynamic dispatch, exact `from` suggestions, and fresh vs incremental check agreement on the packet decoder and nested record editor).
- `l02_mir_borrow`: `test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s`.
- `l02_place_model` (independent flat-cell + finite capability-set place model vs `slime_mir::verify_all`):
  - `bounded_exhaustive_place_corpus: checked=1264 accepted=594 rejected=670 mismatches=0`
  - `generated_100k_edits: total=100000 accepted=58380 rejected=41620 mismatches=0 elapsed=2.397553541s`
  - `test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 2.40s`
- `l02_packet_and_editor` (VM and Cranelift JIT with `VerifyMode::Structural` and `verify_memory: true`):
  - `zero_copy_packet_decoder_runs_without_alloc_or_lifetimes` (`@no_alloc`, no named lifetimes, expected `7100`) — `ok`
  - `nested_record_editor_generic_id_split_ranges_and_loop_joins` (nested fields, generic `id<T>`, `split_at_mut`, loop joins, expected `4135`) — `ok`
  - `dyn_dispatch_and_closures_with_views_run_with_parity` (`dyn Meter`, mutable closure, expected `42`) — `ok`
  - `tagged_variant_view_checks_clean_and_reports_lowering_status` (`enum Frame { Data(Header), Empty }`, expected `3`) — `ok`
  - `test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.29s`

### Regression suites, Clippy, docs, and ledger checks

```sh
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
git diff --check
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
cargo test --locked -p slime-mir --test passes ownership_check_scales_near_linearly_4x_size_within_5x_time -- --nocapture
cargo test --locked -p slime-mir --test passes --test l01_contracts --test l01_review --no-fail-fast
cargo test --locked -p slime-check --test borrowed_storage --test t05_views --test ownership_matrix --test generic_transfer --no-fail-fast
cargo test --locked -p slime-lower --test r04_sort_reborrows --test b01_specialize_dedup --test b01_review_specialize_adversarial --test t05_views_parity --test t10_dyn_closures_shared_parity --no-fail-fast
```

Observed results:
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: exit `0` (`Finished dev profile [unoptimized] target(s) in 1.89s`).
- `bash tools/check_docs_codeblocks.sh`: `OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)`.
- `git diff --check`: exit `0` (clean).
- `swarm.py verify --against origin/v0.1.0/integration`: exit `0` (`Nothing was dropped or reworded since origin/v0.1.0/integration.`, `Valid plan with 177 work orders, 45 gates and 28 inherited tickets.`, `427 source items traced, none left over.`).
- `slime-mir`: `l01_contracts` 4/4, `l01_review` 5/5, `passes` 18/18 (`ownership scaling small_ns=1350000 large_ns=6040542 ratio=4.474476`).
- `slime-check`: `borrowed_storage` 12/12, `generic_transfer` 20/20, `ownership_matrix` 3/3, `t05_views` 31/31.
- `slime-lower`: `b01_review_specialize_adversarial` 7/7, `b01_specialize_dedup` 4/4, `r04_sort_reborrows` 6/6, `t05_views_parity` 2/2, `t10_dyn_closures_shared_parity` 3/3 (`t10_fused_iterator_matches_manual_loop_within_2_percent` passed).

### Pre-existing integration failures (not introduced by L02)

```sh
cargo test --locked -p slime-check --test h08_module_layout --no-fail-fast
```

- `slime-check --test h08_module_layout`: `1 passed; 1 failed` — `no_checker_file_exceeds_1500_lines` panics on `files over 1500 lines: [("src/output.rs", 1585)]`. `src/output.rs` was last modified by `L01` commit `1497ba1d` and is untouched by `L02`. `L02`'s largest edited checker file is `crates/slime-check/src/views/return_loans.rs` at `1496` lines (within the `1500`-line limit).
- Prior integration reports on `v0.1.0/integration` also noted `L01` `relocate_spans`/`carried_transfer` failures in `slime-db --test db_suite` and `incremental_trials::differential_smoke` (being addressed separately in `B02`).

## Size and performance costs

- **MIR ownership scaling (`A17` fixture):** `small_ns=1350000`, `large_ns=6040542`, `ratio=4.474476` (under the `5x` limit for `4x` input).
- **100,000 generated edits (unoptimized debug):** `2.397553541s` (~24 µs per full MIR lower + `verify_all` + independent place-model check).
- **Dependencies / runtime:** 0 changes to `Cargo.toml`, `Cargo.lock`, or runtime crates; no extra allocations, tracing GC, or runtime borrow tables.
- **Unmeasured budget items (open):** Release `slime` binary byte delta vs `tools/ci_perf_baseline.json` (`40722312` B) and warm F100 `check_ms` latency deltas vs `9ce090ad` (`dispatch` `15.34 ms`, `hello` `3.58 ms`, `order_service` `178.07 ms`, `shop` `21.01 ms`) were not measured in this macOS session.

## Remaining open gaps (disclosed honestly)

- **Single borrow checker / deleting HIR view-loan pass (raised bar):** `slime-check`'s HIR view/loan pass is retained alongside the hardened MIR borrow checker because `slime check` stops before MIR lowering and relies on exact HIR spans, `E0403`/`E0404`/`E0405`/`E0409`/`E0421` quick fixes, exact `from` suggestions, and incremental check latency (`A17`/`A27`).
- **Raised-bar campaigns not run here:** 10 million planted errors with zero accepted (`A34`), 99.9% valid generated campaign, direct comparison against `H03`'s Core Slime interpreter (`formal/semantics/`), original 1,167 historical invalid cases (`R02` remains provisional on the ledger), full 144 paired move controls re-audit, and Linux/Windows CI runs were not executed in this macOS session.
- **Pre-existing closure-parameter limitation in `checker/access.rs:45`:** Broadening the outlives-scope check to `VecList`/`Map`/`Set` broke `borrowed_storage::part2` (`closure_parameter_store_last_use`, false `E0409` on `Vec<str>`), so `access.rs:45` intentionally covers `Ty::Named | Array | Tuple | Option | Result | DynTrait` pending that separate closure-parameter loan fix.
