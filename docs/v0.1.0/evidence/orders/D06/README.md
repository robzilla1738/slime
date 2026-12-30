# D06 Evidence · Build one source for many targets

- **Order:** `D06` ([work/D06.md](../../work/D06.md))
- **Branch:** `v0.1.0/work/D06-build-one-source-for-many-targets`
- **Base revision:** `a90e9757` (`origin/v0.1.0/integration` after P08 merge; clean `merge-tree` checked against latest `origin/v0.1.0/integration` `caa3d2ef`)
- **Submitted commit:** recorded on the PR and `v0.1.0/ledger`
- **Verification host:** macOS `27.3.1` (`Darwin 27.3.0 arm64`), `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Apple clang version 21.0.0 (clang-2100.5.3.3)` (`CARGO_BUILD_JOBS=2 nice -n 10`, serialized Mac Slot #30)

## Scope & Implementation

Diff size: `79` modified tracked files (`+1235 / -124`) plus `10` new files (`3737` lines), zero new crate dependencies, zero `runtime/` edits, zero `Cargo.*` edits, zero file overlap with `a90e9757..caa3d2ef`.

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

## Verification Commands & Observed Results

```text
CARGO_BUILD_JOBS=2 nice -n 10 cargo test --locked --offline -p slime-syntax --test d06_target_conditions
  -> test result: ok. 4 passed; 0 failed; 0 ignored; finished in 0.00s

CARGO_BUILD_JOBS=2 nice -n 10 cargo test --locked --offline -p slime-pkg --test d06_multi_target_and_features --test p01_resolution
  -> d06_multi_target_and_features: ok. 5 passed; 0 failed; 0 ignored; finished in 0.31s
  -> p01_resolution:                ok. 11 passed; 0 failed; 0 ignored; finished in 0.14s

CARGO_BUILD_JOBS=2 nice -n 10 cargo test --locked --offline -p slime-cli --test d06_cli_and_size_ledger --test cli_registry_contract
  -> d06_cli_and_size_ledger: ok. 2 passed; 0 failed; 0 ignored; finished in 0.47s
  -> cli_registry_contract:   ok. 3 passed; 0 failed; 0 ignored; finished in 3.60s

CARGO_BUILD_JOBS=2 nice -n 10 cargo test --locked --offline -p slime-hir --lib
  -> ok. 2 passed; 0 failed; 0 ignored; finished in 0.00s

CARGO_BUILD_JOBS=2 nice -n 10 cargo test --locked --offline -p slime-check --lib
  -> ok. 24 passed; 0 failed; 0 ignored; finished in 0.01s

CARGO_BUILD_JOBS=2 nice -n 10 cargo test --locked --offline -p slime-lower --lib
  -> ok. 5 passed; 0 failed; 0 ignored; finished in 0.01s

CARGO_BUILD_JOBS=2 nice -n 10 cargo test --locked --offline -p slime-db --lib
  -> ok. 12 passed; 0 failed; 0 ignored; finished in 0.01s

CARGO_BUILD_JOBS=2 nice -n 10 cargo clippy --locked --offline --keep-going -p slime-syntax -p slime-hir -p slime-check -p slime-lower -p slime-db -p slime-pkg -p slime-cli --no-deps --all-targets -- -D warnings
  -> slime-syntax, slime-hir, slime-check, slime-lower, slime-db, slime-pkg: 0 warnings, 0 errors
  -> slime-cli: 0 warnings/errors in all D06 files (1 pre-existing untouched lint: crates/slime-cli/src/v05_cli.rs:416 collapsible_match on rustc 1.100.1)

bash tools/check_docs_codeblocks.sh
  -> OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)
```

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
| A01 | Partial | Zero D06 defects across 68 passing tests listed above and 0 D06 clippy lints; full cross-OS native linking/execution remains unrun on this macOS ARM64 host. |
| A21 | Open | Physical/cross-OS clean-machine execution for Linux, Windows, Wasm runtimes, and bare-metal hardware is not run on this macOS-only slot. |
| A38 | Partial | Both sides parsed/type-checked, exact finite solver over 29 profiles × non-conflicting features (≤ 12 features), additive-only enforcement, and size-ledger condition attribution implemented and tested. |

## Costs & Remaining Risks / Honest Unrun Gaps

- **Compile/runtime cost:** `d06_target_conditions` runs in `0.00s`; 420 full package compiles in `d06_multi_target_and_features` complete in `0.31s`; modules without conditional items take the fast path (`hir.cond_groups` empty).
- **Exact solver feature limit:** `solver.rs` enumerates `2^k` feature assignments up to `MAX_SOLVER_FEATURES = 12` (4,096 assignments × 29 profiles). Beyond 12 referenced features in a single check, solver calls return conservative results rather than hanging.
- **Unrun on this macOS ARM64 slot (no cross-sysroots/emulators/hardware; `boat.dev` prohibited):**
  - End-to-end native executable linking and execution of Linux, Windows, and bare-metal (`riscv32-none-elf`, `thumbv7em-none-eabihf`, etc.) targets were not run; multi-target proof covers parsing, checking, MIR lowering, CLI `slime check --target-triple`, and Wasm `--release` artifact emission + size ledger on macOS ARM64.
  - Full workspace `cargo test` was not run in Slot #30 (targeted suites listed above ran).
  - Pre-existing untouched `crates/slime-cli/src/v05_cli.rs:416` `collapsible_match` lint on `rustc 1.100.1` remains outside D06 scope.
  - Conditional compilation syntax is explicitly documented as proposed syntax in `docs/target-conditions.md`.
- **Clean-up:** `target/` and `.slime/` deleted from `/Users/rcourson/Documents/Vibe/slime-v100-D06` prior to releasing Mac Slot #30.
