# D06 Evidence · Build one source for many targets

- **Order:** `D06` ([work/D06.md](../../work/D06.md))
- **Branch:** `v0.1.0/work/D06-build-one-source-for-many-targets`
- **Base revision:** `a90e9757` (`origin/v0.1.0/integration` after P08 merge; clean `merge-tree` checked against latest `origin/v0.1.0/integration`)
- **Submitted commit:** recorded on PR #179 (`8a1a7627`, merged in Candidate #2 `dcf92ece`) and the R3 closure PR (`v0.1.0/fix/d06-closure` off `dcf92ece`). R1 `7342feb8`; R2 addressed all 9 `#1556` review defects plus 3 self-catches; R3 closes transitive manifest `enables`/`conflicts` in `solver.rs`, per-profile folding, real `@!when` source spans, stacked `@when` support in `slime size`, and stale R1 stats below.
- **Verification hosts:**
  - R1: macOS `27.3.1` (`Darwin 27.3.0 arm64`), `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Apple clang version 21.0.0 (clang-2100.5.3.3)` (`CARGO_BUILD_JOBS=2 nice -n 10`, serialized Mac Slot #30)
  - R2: Linux `6.1.190+ x86_64` (E2B `slime-linux-x64-v2`), `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`, `clippy 0.1.101 (4fe83d837d 2026-12-22)`, `Ubuntu clang version 23.1.8` (`--jobs 4`)
  - R3: Linux `6.1.190+ x86_64` (E2B `slime-linux-x64-v2`), `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`, `clippy 0.1.101 (4fe83d837d 2026-12-22)`

## Scope & Implementation

Merged PR #179 (`8a1a7627`) diff size: `95 files changed, 6829 insertions(+), 144 deletions(-)`, zero new crate dependencies, zero `runtime/` edits, zero `Cargo.*` edits. R3 closure delta: `9` code/test files (`+467 / -63`) plus this README refresh.

1. **Typed target, capability, and feature conditions (`crates/slime-syntax/src/forms/targets/`):**
   - `mod.rs`: closed typed enums mirroring all 29 P08 `slime_llvm::targets::TARGETS` descriptors (`TargetArch`, `TargetOs`, `TargetEnv`, `TargetFamily`, `TargetTier`, `TargetKindName`, `TargetCap`, `TargetCaps`, `TargetProfile`, `ALL_TARGETS`), `TargetContext`, `TargetField`, `TargetValue`, `TargetCond`, `is_valid_feature_name`. Parity against `slime_llvm::targets::TARGETS` is enforced by `d06_cli_and_size_ledger::syntax_target_profiles_match_p08_descriptors_exactly`.
   - `parse.rs`: `@when(<cond>)` / `@!when(<cond>)` attribute parser (`E0218` on malformed syntax, unknown fields/values/capabilities, wrong literal types, invalid feature names, or empty combinators) and contextual `when <cond> { ... } [else when ... | else { ... }]` expression parser (preserving `when` as a valid variable/function name).
   - `solver.rs`: exact finite decision solver over the 29 P08 target profiles × `2^k` feature assignments (`MAX_SOLVER_FEATURES = 12`) filtered by manifest `conflicts` (`is_satisfiable`, `disjoint`, `first_overlap`, `implies`, `first_counterexample`, `covers_all`).
2. **Parse & type-check both sides, disjointness, guard implication, and additive-only checks (`crates/slime-hir/`, `crates/slime-check/src/targets/mod.rs`, `crates/slime-diagnostics/`):**
   - Both sides of `@when` items, `when` expressions (with/without `else`), and `@when` tests are always parsed, lowered to HIR, name-checked, and type-checked on the host target.
   - `cond_groups` allow conditional sibling definitions for `Fn`/`ExternFn`, `Const`, `TypeAlias`, and inherent methods with identical signatures and provably disjoint conditions (`E0219`).
   - Referencing a conditional item (via path resolution, struct literal, type application, or direct call) requires the enclosing guard to imply the item's union condition, failing with a concrete target/feature counterexample (`E0219`).
   - Standalone items with non-monotone feature conditions (odd negation count over `feature(...)` without a matching fallback sibling) are rejected with `E0219`.
   - Diagnostics `E0218` (`targets/invalid-condition`) and `E0219` (`targets/condition-mismatch`) wired into `slime explain`.
3. **Zero-byte omission in lowering (`crates/slime-lower/`):**
   - `mir_lower.rs`, `core/{types,bodies,expr}.rs`, `calls/{direct,method}.rs`, `gpu/mod.rs`, and `interop_lower.rs` redirect calls/constants through the single active sibling and skip inactive structs, enums, functions, externs, drop impls, tests, GPU entries, and ABI exports. `HirExprKind::When` lowers only the active branch, emitting zero MIR instructions/locals for inactive branches.
4. **Incremental DB, additive package features, CLI, size ledger, and docs:**
   - `crates/slime-db/`: hashes `HirExprKind::When` (tag `33`) and falls back from partial recheck when conditional items exist.
   - `crates/slime-pkg/src/features/mod.rs` + `manifest.rs` / `graph.rs` / `compile.rs`: rejects disabling manifest keys (`disables`, `disable`, `removes`, `remove`, `without`, `excludes`) and negating feature tokens (`!`, `-`, `disable:`, `no:`, `without:`, `remove:`), validates feature monotonicity, constructs `TargetContext`, and exposes `evaluate_all_feature_pairs`.
   - `crates/slime-cli/`: adds `--features` to `slime build`, `--target-triple` + `--features` to `slime check`, and `--target-triple` + `--features` condition attribution to `slime size --ledger --source FILE|PKG` (`commands/size/conditions.rs`, reporting `active` and `linked_bytes: 0` for inactive items/branches; rejects `--target-triple`/`--features` with `--ledger` without `--source`).
   - `docs/target-conditions.md`: proposed syntax, typed predicate table, safety guarantees, diagnostics, and CLI/size-ledger usage.

## Real Bugs Caught & Fixed During Verification

1. **`crates/slime-db/src/hash.rs:2161,2164`:** `HirExprKind::When` arm called `h.write_u8` (trait not in scope) instead of `slime_hir::Hasher::write_bool`. Fixed to `h.write_bool(true/false)`.
2. **Direct call / struct literal / type-apply guard bypasses (`slime-check`):** `calls/mod.rs`, `checker/access.rs`, and `checker/expr.rs` bypassed `check_path_res`, allowing unguarded references to conditional items. Added `targets::check_def_guard` at all three sites.
3. **Exhaustive match missed in example (`crates/slime-check/examples/conformance_receivers.rs:214`):** caught by `cargo clippy --all-targets --keep-going`; added `E::When` arm walking both branches.
4. **MSRV 1.80.0 compatibility (`clippy::incompatible_msrv`):** replaced 5 `.is_none_or(...)` calls (Rust 1.82+) in `slime-hir/src/relocate.rs` and `slime-lower/src/{core/types.rs,gpu/mod.rs,interop_lower.rs}` with explicit `match`.
5. **Clippy cleanliness (`-W missing-docs`, `result_large_err`, `too_many_arguments`, `unwrap_used`, `unused_mut`):** documented all public items in `targets/mod.rs`, `features/mod.rs`, and crate headers in the 3 new test files; boxed `Diagnostic` in `build_target_context`; passed `&CheckArgs` to `cmd_check_with_mode`; removed unused `mut` in `commands/check/mod.rs:374`; replaced `unwrap()`/`unwrap_err()` with `expect()`/`expect_err()` in the 3 new test files.

### Round 2 Fixes (`#1556` Review Defects + E2B Self-Catches)

1. **`pointer_width` from resolved profile (`crates/slime-pkg/src/compile.rs`):** resolved `target_ctx` before lowering and derived `PointerWidth` from `target_ctx.profile.pointer_width` (`riscv32-none-elf` -> `W32`, `wasm64-unknown-unknown` -> `W64`).
2. **`--target web` preserves `--target-triple` (`crates/slime-cli/src/commands/build/mod.rs`):** changed `BuildTarget::Web | BuildTarget::WebWorklet` to `req.target_triple.or(Some("wasm32-browser"))` and allowed Wasm triples on `--target web` while keeping `ticket24_cross_compile`'s `--target-triple requires --target native` diagnostic for non-Wasm triples.
3. **Strict `impl_when` + conditional trait-impl/`Drop` siblings (`crates/slime-hir/src/forms/item/lower.rs`, `crates/slime-lower/src/core/types.rs`):** computed `impl_when` strictly from `self.mod_attrs.when_cond` + `item.attrs` (no longer inheriting `mids.first()`); grouped conditional sibling methods on the same trait into `cond_groups`; filtered `register_drop_impls` with `self.is_def_active(mid)` and `self.lookup_func(&drop_did)`.
4. **Expanded guard implication (`crates/slime-check/src/targets/mod.rs`, `calls/methods.rs`, `checker/{access,items}.rs`):** wired `check_def_guard` into `Enum.Variant(...)`, associated fns, inherent/trait/fallback methods, `Resolution::Variant` path/struct-variant literals, `let` annotations, and deterministically sorted top-level struct/enum/alias/const/fn/extern type annotations.
5. **Non-monotone checks + exact semantic group monotonicity (`crates/slime-check/src/targets/mod.rs`, `crates/slime-syntax/src/forms/targets/solver.rs`, `crates/slime-pkg/src/linked_source.rs`):** enforced `is_feature_monotone()` on module `@!when`, `mod` items (caught during `linked_source.rs` flattening where `mod sub {}` was otherwise erased before HIR, including undeclared feature `E0218` checks), ungrouped/empty/trait `impl`, and `test`; added `is_semantically_monotone` (`k * 2^k`, `<= 12` features) for sibling group unions so fallback pairs like `feature("dep_feat") || !feature("dep_feat")` are accepted.
6. **Per-package dependency feature contexts (`crates/slime-hir/src/hir/module.rs`, `crates/slime-pkg/src/compile.rs`, `slime-check/src/targets/mod.rs`, `slime-lower/`):** added `file_target_contexts: HashMap<FileId, TargetContext>` so dependencies validate and evaluate `@when(feature(...))` against their own manifest, enabled features, and conflicts.
7. **Size-ledger accuracy (`crates/slime-cli/src/commands/size/conditions.rs`, `crates/slime-pkg/src/features/mod.rs`):** added `resolve_enabled_features` (seeding `default` when declared and expanding transitive `enables` — caught when `beta_fn` via `default -> alpha -> beta` first showed `active: false` in `wasi_demo`), removed loose `_{symbol}` suffix aliasing, reported `linked_bytes: null` for active inline `when_expr` (`0` when inactive), and walked `@!when`, `mod`, `impl`, `extern`, `const`, `test`, and every `ExprKind` variant exhaustively.
8. **Sibling parity (`crates/slime-check/src/targets/mod.rs`):** compared `vis.is_pub()` (fixing a `Span`-equality bug on `Visibility::Public(Span)` caught by `dependency_features_evaluate_against_dependency_manifest`), generic count/const-kind/bounds/closure-bounds, and `TypeAlias` generics.
9. **Control-flow header `when(...)` (`crates/slime-syntax/src/forms/expression/primary.rs`):** gated `is_when_expr_start()` on `allow_struct_lit` so `if`/`match`/`while` headers parse `when(flag)` as a normal function call.

### Round 3 Closure Fixes (`v0.1.0/fix/d06-closure` off `dcf92ece`)

1. **Transitive manifest `enables` / `conflicts` + per-profile folding (`crates/slime-syntax/src/forms/targets/{mod,solver}.rs`, `crates/slime-pkg/src/{lib,features/mod}.rs`, `crates/slime-check/src/targets/mod.rs`):** added `TargetCond::simplify_for_profile`, `TargetContext::feature_enables` / `with_feature_enables`, `manifest_feature_enables` (cycle-safe transitive closure over local features), transitive conflict closure in `manifest_feature_conflicts`, and `*_with_enables` solver entrypoints wired into `TargetGuardIndex`. Preserves `MAX_SOLVER_FEATURES = 12` per profile while solving target-partitioned conditions with `> 12` total features exactly.
2. **Real source `Span` on module `@!when` (`crates/slime-hir/src/attrs.rs`, `crates/slime-check/src/targets/mod.rs:160-171`):** added `ValidatedAttrs::when_span` and replaced both `Span::DUMMY` diagnostics (`E0218` and `E0219`) with `hir.attrs.when_span.unwrap_or(Span::DUMMY)`.
3. **Stacked `@when` attributes in size ledger (`crates/slime-cli/src/commands/size/conditions.rs:42-48`):** changed `item_when` from `.find(...)` to `.filter(...).filter_map(...).reduce(TargetCond::conjoin)`.
4. **Honest `linked_bytes: null` semantics:** active `when_expr` branches live inside their enclosing function symbol, and active `mod`/`trait`/`type`/`module`/`test` items have no standalone linked symbol in `ByteLedger`; keeping `linked_bytes: null` avoids inventing byte counts.

## Verification Commands & Observed Results (R3, E2B `slime-linux-x64-v2`, `rustc 1.101.0`, `clippy 0.1.101`)

```text
cargo test --locked -p slime-syntax --test d06_target_conditions --test d06_review_adversarial
  -> d06_target_conditions:  ok. 5 passed; 0 failed; 0 ignored; finished in 0.00s
  -> d06_review_adversarial: ok. 3 passed; 0 failed; 0 ignored; finished in 0.00s

cargo test --locked -p slime-hir --lib
  -> ok. 2 passed; 0 failed; 0 ignored; finished in 0.00s

cargo test --locked -p slime-check --lib
  -> ok. 24 passed; 0 failed; 0 ignored; finished in 0.01s

cargo test --locked -p slime-pkg --test d06_multi_target_and_features --test p01_resolution
  -> d06_multi_target_and_features: ok. 11 passed; 0 failed; 0 ignored; finished in 0.62s
  -> p01_resolution:                ok. 11 passed; 0 failed; 0 ignored; finished in 0.02s

cargo test --locked -p slime-cli --bin slime commands::size::conditions::tests
  -> ok. 1 passed; 0 failed; 0 ignored; finished in 0.00s

cargo test --locked -p slime-cli --test d06_cli_and_size_ledger --test cli_registry_contract --test ticket24_cross_compile
  -> d06_cli_and_size_ledger: ok. 2 passed; 0 failed; 0 ignored; finished in 1.53s
  -> cli_registry_contract:   ok. 3 passed; 0 failed; 0 ignored; finished in 0.17s
  -> ticket24_cross_compile:  ok. 6 passed; 0 failed; 0 ignored; finished in 0.52s

cargo clippy --locked -p slime-syntax -p slime-hir -p slime-check -p slime-pkg -p slime-cli --no-deps --all-targets -- -D warnings
  -> 0 warnings, 0 errors (clippy 0.1.101)
```
*(R2 `slime-lower --lib` `5/5`, `slime-db --lib` `12/12`, and `tools/check_docs_codeblocks.sh` `95/95` remain unchanged since R3 does not touch `slime-lower`, `slime-db`, `skills/slime/SKILL.md`, or `docs/spec/*.md`.)*

### Passing & Failing Controls

- **Multi-target single package (`d06_multi_target_and_features::one_package_builds_for_native_wasm_bare_metal_and_two_oses_with_distinct_host_calls`):** same package built through check + MIR lowering for Linux (`linux-x86_64-gnu`), macOS (`macos-arm64`), Windows (`windows-x86_64-msvc`), Wasm (`wasm32-browser`), and bare metal (`riscv32-none-elf`), each retaining only its own host call / fallback.
- **20-package feature-pair matrix (`d06_multi_target_and_features::every_feature_pair_across_20_packages_builds_or_refuses_with_named_reason`):** 20 packages × 6 features (`default`, `core`, `simd`, `trace`, `fast`, `tiny` = 21 unordered pairs including singletons) = **420** combinations: **413** built, **7** conflict-marked `(fast, tiny)` pairs refused with named diagnostic reasons.
- **Inactive-branch typing error caught on host (`typing_mistakes_in_inactive_branches_are_caught_on_this_target`):** type error planted inside a non-host target branch is reported while compiling for the host target.
- **Zero-byte unused branch (`unused_target_branch_emits_zero_mir_instructions_and_locals` & `d06_cli_and_size_ledger::cli_check_build_explain_and_condition_size_ledger_zero_bytes`):**
  - MIR: identical function count and `main` block count with/without a 24-statement `@when(target.os == "none")` helper; `unused_bare_helper` absent from lowered MIR.
  - Wasm release artifact (`slime build --target web --release`): base package and package with 24-statement `@when(target.os == "none") pub fn dead_bare_metal` + `@when(feature("extra")) pub fn extra_only` produce identical `.wasm` byte length (`0 B` added).
  - Size ledger JSON (`slime size <wasm> --ledger --source <pkg> --target-triple wasm32-unknown-unknown --json`): emits `"conditions":[...]` listing `dead_bare_metal` and `extra_only` with `"active":false,"linked_bytes":0`.
- **Negative controls:**
  - Invalid condition syntax/fields/values/capabilities/feature names rejected with `E0218` (`d06_target_conditions::rejects_invalid_typed_conditions_with_e0218`); single `=` rejected by parser.
  - Unguarded calls/references, overlapping sibling guards, signature mismatches, and standalone negated feature conditions rejected with `E0219`.
  - Disabling manifest keys (`disables`) and negated CLI `--features -extra` rejected with `"features only add"`.

## Applicable Scorecard Rows

| Row | Status for D06 | Notes |
| --- | --- | --- |
| A01 | Partial | Zero D06 defects across 68 passing R3 tests on E2B `slime-linux-x64-v2` (`rustc 1.101.0`, `clippy 0.1.101` 0w/0e across all 5 touched crates); full cross-OS native linking/execution remains external. |
| A21 | Open | Physical/cross-OS clean-machine execution for Windows, macOS, Wasm runtimes, and bare-metal hardware is not run on the Linux x86-64 E2B host. |
| A38 | Partial | Both sides parsed/type-checked, exact finite solver over 29 profiles × non-conflicting features (≤ 12 surviving features per profile, transitive `enables`/`conflicts` closed), additive-only enforcement, and size-ledger condition attribution implemented and tested. |

## Costs & Remaining Risks / Honest Unrun Gaps

- **Compile/runtime cost:** `d06_target_conditions` runs in `0.00s`; 420 full package compiles in `d06_multi_target_and_features` (11 tests total) complete in `0.62s` on E2B `slime-linux-x64-v2` (debug); modules without conditional items take the fast path (`hir.cond_groups` empty).
- **Exact solver feature limit:** `solver.rs` folds target/capability predicates per profile and enumerates `2^k` feature assignments up to `MAX_SOLVER_FEATURES = 12` surviving features per profile (4,096 assignments max per profile). Beyond 12 surviving features on a single profile, solver calls fail closed conservatively rather than hanging.
- **Unrun on Linux x86-64 E2B (no cross-sysroots/emulators/hardware; `boat.dev` prohibited):**
  - End-to-end native executable linking and execution of macOS, Windows, and bare-metal (`riscv32-none-elf`, `thumbv7em-none-eabihf`, etc.) targets were not run; multi-target proof covers parsing, checking, MIR lowering, CLI `slime check --target-triple`, and Wasm `--release` artifact emission + size ledger on Linux x86-64.
  - Full workspace `cargo test` was not run in this D06 closure pass (targeted suites listed above ran).
  - Conditional compilation syntax is explicitly documented as proposed syntax in `docs/target-conditions.md`.
- **Clean-up:** `/tmp/d06-work1.tgz` deleted and all E2B sandboxes (`d06-verify1`, `d06-verify2`, `d06-verify3`) auto-killed.

## Addendum — DPLL/Tseitin CNF Feature Solver (`<= 64`) & Non-Null `ByteLedger` Attribution

**Base:** `v0.1.0/integration` (`4f53d7fa530bb4370cc6019ffc4c313c5e7d0684`, merged with latest `origin/v0.1.0/integration` before PR). **Host:** macOS `arm64` (`Darwin arm64`), `rustc 1.100.1 (20ddd0171 2026-11-25)`, LLVM/Clang `23.1.8`, Python `3.15.3`, Node `v26.15.1`.

### Changes

- **`crates/slime-syntax/src/forms/targets/solver.rs`:** replaced `2^n` brute-force enumeration (`MAX_SOLVER_FEATURES = 12`) with Tseitin CNF encoding + DPLL solver (unit propagation, pure-literal elimination, MSRV-1.80-compatible clause selection, trying `false` first for minimal witnesses, `MAX_SOLVER_STEPS = 65_536`). Raised `MAX_SOLVER_FEATURES` to `64` while keeping `MAX_SOLVER_FEATURES + 1` fail-closed (`d06_review_adversarial::solver_fails_closed_above_max_solver_features` passes unchanged). Added `expand_relevant_features` for transitive `enables` closure and replaced `2^n` monotonicity checking with a two-copy DPLL query (`S <= T`, `cond(S) && !cond(T)`).
- **`crates/slime-cli/src/commands/size/conditions.rs`:** replaced `linked_bytes: None` on active inline `when_expr` and active `mod`/`trait`/`type`/`test`/file-level `module` entries with real `ByteLedger` byte sums (keeping `0` when inactive or erased). Added exact length-prefixed mangled module-symbol matching (`matches_mangled_module_tail` for `__module_<len>_<seg>...`) so active `mod` members resolve real binary sizes without suffix aliasing. Threaded `ledger` into `StmtKind::Item`.
- **`crates/slime-cli/tests/d06_cli_and_size_ledger.rs`:** updated lines 294–305, which previously asserted `"linked_bytes":null` for active `when_expr`, to assert non-null `"linked_bytes":` and absence of `"linked_bytes":null` — directly reflecting the removal of the old `None` placeholder while preserving all inactive `0`-byte checks.
- **New tests:** `d06_target_conditions::dpll_solver_handles_24_and_64_features_with_transitive_enables_and_conflicts` and `p08_d06_graph_and_solver::size_ledger_attributes_non_null_bytes_for_active_mod_and_when_expr`.

### Measured Commands & Results

```sh
cargo test --locked --offline -p slime-syntax --test d06_target_conditions --test d06_review_adversarial --no-fail-fast
# d06_review_adversarial: 3 passed; 0 failed (0.00s)
# d06_target_conditions: 6 passed; 0 failed (0.01s, incl. 24- and 64-feature DPLL queries)

cargo test --locked --offline -p slime-pkg --test d06_multi_target_and_features --test d06_review_adversarial --no-fail-fast
# d06_multi_target_and_features: 11 passed; 0 failed (0.58s)
# d06_review_adversarial: 6 passed; 0 failed (0.15s)

cargo test --locked --offline -p slime-cli --test d06_cli_and_size_ledger --test d06_review_adversarial --test p08_d06_graph_and_solver --no-fail-fast
# d06_cli_and_size_ledger: 2 passed; 0 failed (5.41s)
# d06_review_adversarial: 2 passed; 0 failed (0.45s)
# p08_d06_graph_and_solver: 2 passed; 0 failed

cargo clippy --locked --offline --no-deps -p slime-syntax --lib --test d06_target_conditions --test d06_review_adversarial -- -D warnings
cargo clippy --locked --offline --no-deps -p slime-cli --bin slime --test p08_d06_graph_and_solver --test d06_cli_and_size_ledger --test d06_review_adversarial -- -D warnings
# 0 warnings, 0 errors
```

Real `slime size mod_bytes.wasm --ledger --source <pkg> --target-triple wasm32-unknown-unknown --json` attribution (`raw_bytes: 262`, `gzip_bytes: 198`):
- `web_mod` (`mod`, `active: true`): `linked_bytes: 32` (matches `__module_9_mod_bytes_7_web_mod_10_web_helper`: `32 B`).
- `web_helper` (`fn`, `active: true`): `linked_bytes: 32`.
- `main` (`when_expr`, `active: true`): `linked_bytes: 32`.
- `WebTrait` (`trait`, `active: true`), `WebInt` (`type`, `active: true`): `linked_bytes: 0` (erased types, zero code bytes).
- `dead_mod` (`mod`, `active: false`), `dead_helper` (`fn`, `active: false`): `linked_bytes: 0`.

### Honest Finding / Still Open

- While capturing `mod_bytes.wasm`, `ByteLedger` reported `__module_9_mod_bytes_8_dead_mod_11_dead_helper` (`33 B`) inside the compiled Wasm module even though `dead_mod` carries `@when(target.os == "none")`. Top-level `@when(target.os == "none") pub fn` still emits `0 B` (`d06_cli_and_size_ledger` passes); pruning items inside inactive inline `@when(...) mod { ... }` blocks is a separate pre-existing lowering bug left out of this PR and reported for follow-up.
- Cross-OS native linking/execution across non-macOS targets and hardware remains open as recorded above.

## Wave 1A Addendum — Inline `@when mod` Pruning & Module-Path Ledger Scoping

- Propagated and conjoined (`BinaryOp::And`) enclosing `@when(...)` attributes onto every flattened inner item in both `crates/slime-hir/src/forms/everyday/mod.rs` (standalone files) and `crates/slime-pkg/src/linked_source.rs` (packages) so inactive inline `@when(...) mod { ... }` blocks prune to `0 B` without triggering `E0218` duplicate `@when` errors on nested `@when` items.
- Replaced suffix-only `matches_mangled_module_tail` with full module-path matching (`matches_mangled_module_path`) and threaded `mod_path` through `sum_item_bytes`, `collect_item_conditions`, and `matched_bytes_scoped` in `crates/slime-cli/src/commands/size/conditions.rs` to eliminate sibling-module suffix aliasing.
- Verified with `crates/slime-cli/tests/d06_dead_mod_when.rs`, `commands::size::conditions::tests::mangled_module_path_rejects_sibling_suffix_aliasing`, `d06_cli_and_size_ledger`, and `d06_review_adversarial`.
