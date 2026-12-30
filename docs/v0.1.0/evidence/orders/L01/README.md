# L01 — Publish one semantic contract per function

**Agent:** `l01-builder` (resuming prior `wren` WIP `8bb14336` after reviewer `linden` returned `76409900`)
**Base:** `v0.1.0/integration` at `5fae826d6a5c680af65fed8fd093e129a6f3facd` (original branch start `d65964ff`; merged synced integration `5fae826d` containing `H01`–`H04`, `H06`–`H07`, `H14`, `E01`–`E09`, `F01`, `Q01`)
**Work branch:** `v0.1.0/work/L01-publish-one-semantic-contract-per-functi`
**Code commit measured:** `50970e0cb50a3cb7ead5de10fcba436425592707`
(prior `76409900`, WIP `8bb14336`, root-cause fix `13902519`, merge `50970e0c`)
**Host/toolchain:** Apple Silicon arm64 (`Darwin BGM-D9NM7V4QQX 27.3.0`, `RELEASE_ARM64_T6050`), `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Python 3.15.3`.

## Return defects from `76409900` and root-cause fixes

Reviewer `linden` returned `76409900` for two classes of defects:

1. **Published HIR contracts failed independent MIR verification.** `pure_add`, `touch`, and `assert_pos` disagreed on local writes/reads/consumed places, `transfer_obligations` detail formatting (`"i32"` vs `"I32"`), `IntegerOverflow`/`DivideByZero` traps, and `mut` parameter writes; the mutation control previously mutated a MIR-inferred contract instead of the published HIR contract; `target_availability` mutations were unchecked.
2. **`FunctionContract::specialize` wrongly marked non-Send concrete `Holder { p: Ptr<i32> }` as `Satisfied`.**

Root-cause fixes landed across `8bb14336` + `13902519`:

- **Canonical contracts and provenance (`crates/slime-mir/src/semantics.rs`, `ops/function.rs`, `ops/module.rs`, `lib.rs`).**
  - Fixed the WIP borrow error in `FunctionContract::specialize` by extracting `type_transfer_status(&type_transfer, ...)`.
  - Added `TypeTransferFact`, `Module::target`, `Function::param_takes`, and `Function::carried_transfer`.
  - `type_transfer_status` resolves nominal types against `type_transfer`, distinguishes `Send` vs `Sync` (immutable `str`, `view T`, `dyn T`, `&T`, `[T]` are `Sync` but not `Send`; `Chan<T>` and `Lock<T>` require `Send` even under `Sync`), covers `Map`, `AtomicU64`, `AtomicBool`, `IoError`, `DbError`, `FmtError`, rejects `Ptr<`/`MutPtr<`/`mut `/`&mut `/`FnMut`/`FnOnce`/`fn(`/ `Box<dyn`/`ColumnsView`/`MapEntry`/`WaitEvent` for both, and returns `None` (`TransferStatus::Unknown`) for unknown nominal types instead of falsely marking them `Satisfied`.
  - `substitute_words` and `erase_type_wrapper` now respect identifier boundaries so substituting `T` never corrupts `Table<T>` and erasing `Secret` never corrupts `MySecret<i32>`.
  - `specialize` leaves unsubstituted `Required` obligations as `Required`, and selects `detail` when non-empty and not `param:*` so wrapped types such as `Chan<T>` are checked intact.
  - `MirContractScan` in `infer_mir_contracts` now tracks only `param:` places (matching contract docs and HIR), resolves `Projection::Field(idx)` to `.{field.name}` via `Module::structs`, unwraps `Projection::Deref`, emits `[]` for `Projection::Index`, only marks `Operand::Move` as `consumed` for non-`Copy` types, derives `consumed` for `Function::param_takes`, and computes `disjointness` across distinct single-level `param:` fields.
  - `mir_direct_contract` consumes `Function::carried_transfer` when populated (preserving `Send`/`Sync` across type erasure such as `Ptr<T>` -> `Type::U64`), while still overriding a false `Satisfied` if MIR directly proves a violation (`Func`, `@linear`, mutable borrow inside a value). When `carried_transfer` is empty, `mir_transfer_status` falls back using requirement-aware `Send`/`Sync` checks.
  - `infer_mir_contracts` now propagates `Certainty::Unknown` in `trap_behavior` across direct call edges (previously skipped `"unknown"`).
  - `verify_semantic_contracts` verifies `target_availability` against `Module::target` when `Some(...)`, rejects empty target labels even when `None`, normalizes `__pkg_<pkg>__` prefixes only when matching demangled package interface details, and rejects any `type_transfer` claiming `Satisfied` when MIR proves the matching struct/enum is non-Send/non-Sync.
- **Checker exports and HIR inference (`crates/slime-check/src/lib.rs`, `checker.rs`, `output.rs`).**
  - Exported `infer_hir_contracts_with_check` and `transfer_obligations_for_hir_fn`.
  - Aligned `Send` -> `Boundary::Transfer` and `Sync` -> `Boundary::Scoped` in both `transfer_obligations_for_hir_fn` and `infer_type_transfer` (matching `crates/slime-check/src/t12.rs`), deduplicated the struct/enum loop in `infer_type_transfer`, handled `p.is_self` when `p.ty` is `None`, and emitted `Unknown` for `Ty::Error`/`Ty::Infer(_)`.
  - Fixed `Boundary::Scoped` -> `Boundary::Transfer` escalation for generic containers such as `Chan<T>`/`Lock<T>`: `transfer_obligations_for_hir_fn` now honors the callback's `req_boundary` and emits `param:ch: Sync Required Chan<T>` so specializing `publish<str>` marks `Chan<str>` as `Sync: Violated`.
  - Removed the speculative `ParamMode::Mut` whole-param write in `HirContractScan::new` (writes reflect actual body accesses).
  - Fixed `HirStmtKind::Assign` to emit `IntegerOverflow` (and `DivideByZero` for `/=`/`%=`) on integer compound assignments (`+=`, `-=`, `*=`, `/=`, `%=`, `<<=`, `>>=`), and narrowed `checked_mul` to `IntegerOverflow` (adding `checked_add`/`checked_sub`/`checked_neg`).
- **Lowering and cache keys (`crates/slime-lower/src/core/types.rs`, `mir_lower.rs`, `crates/slime-cli/src/native_reuse.rs`, `crates/slime-llvm/src/runtime/table_retain.rs`, `crates/slime-lower/tests/{math_parity,trap_diagnostics}.rs`).**
  - Populated `param_takes` and `carried_transfer` in `build_fn_header`.
  - Populated specialized functions' `carried_transfer` and `param_takes` from `MirLowerCtx::specializations` in `mir_lower.rs::attach_specialization_contracts` (zero overlap with `B01`'s `crates/slime-lower/src/calls/specialize.rs`). Replaced `std::iter::repeat_n` with `Vec::resize` to keep MSRV 1.80 Clippy clean.
  - Updated `registered_function_contract_matches` to compare `param_takes` and `carried_transfer`, updated `native_reuse.rs`'s exhaustive `Module` hash macro to include `target`, and initialized the two new `Function` fields in the 4 existing manual struct literals in tests.
- **Package boundary isolation and demangling (`crates/slime-pkg/src/linked_source.rs`, `compile.rs`, `iface.rs`).**
  - Recorded `package_files: BTreeMap<String, BTreeSet<FileId>>` in `LinkedSource::resolve` and passed it into `PackageInterface::from_graph`.
  - Scoped `contract.type_transfer` to files owned by `pkg` and its transitive dependencies, and demangled `__pkg_<name>__` identifiers inside `type_transfer` and `transfer_obligations.detail` so standalone and consumer-compiled interfaces for `dep` stay byte-identical even when `app` defines extra types (`AppOnly`).
  - Set `mir.target = Some(graph.target.as_str().to_owned())` in `compile.rs` so MIR independently checks `target_availability`.

## Corrected test expectation

In `crates/slime-pkg/tests/l01_contracts.rs`, `ownership_facts_record_reads_writes_consumed_escaping_and_disjointness` previously asserted `edit.reads.contains("param:p.a")` for plain assignment `p.a = 1i32`. A plain overwrite does not read the previous value in HIR or MIR (`Statement::Assign { place: p*.f0, rvalue: Use(Const(1)) }`). The test now asserts `!edit.reads.contains("param:p.a")`, uses `p.b += 2i32`, and asserts `edit.reads.contains("param:p.b")` alongside proven writes on both fields.

## Failing and passing controls

Baseline failing control (no semantic contract existed at `d65964ff`):

```sh
git show d65964ff145dfcee8b9cc24b965c3e9c686fdc95:crates/slime-pkg/src/iface.rs \
  | grep -q 'semantic_contract'; echo $?
```

Observed before fix: exit `1` (absent at base). Passing control at `50970e0c`:

```sh
grep -q 'semantic_contract' crates/slime-pkg/src/iface.rs; echo $?
```

Observed: exit `0`.

Defects caught and fixed during this run (each reproduced as a test failure before its root-cause fix):

1. WIP `8bb14336` failed to compile (`E0502` on `out.type_status` inside `&mut out.transfer_obligations` loop in `crates/slime-mir/src/semantics.rs:915`). Fixed by factoring `type_transfer_status`.
2. `publish.specialize("publish_str", {"T": "str"})` missed `Chan<str>` being non-`Sync` because `output.rs` discarded `req_boundary` from `transfer_error`. Fixed; now asserted in `non_send_holder_survives_erasure_and_specialization_and_package_type_isolation`.
3. `edit_pair` (`p.b += 2i32`) failed independent MIR verification (`E_CONTRACT_MISMATCH` `"none"` / `E_CONTRACT_UNDERAPPROX` `"IntegerOverflow"`) because `HirStmtKind::Assign` omitted compound-assignment trap inference. Fixed; now verified end-to-end.
4. `compiled_dep.interfaces["dep"] == compiled_app.interfaces["dep"]` failed because `from_graph` leaked `__pkg_dep__Holder` into `type_transfer` and `transfer_obligations.detail`. Fixed via `package_files` scoping and `demangle_words`.

Mutation controls run directly on the **unmutated published HIR contracts** (`iface.functions[...].contract`, not `infer_mir_contract`):

- `pure_add`, `touch`, `assert_pos`, `maybe_wait`, `render`, `take_holder`, and `edit_pair` all verify cleanly against `compiled.mir` via `verify_semantic_contracts`.
- Rejects mutated `allocation` (`E_CONTRACT_MISMATCH`), removed `Clock` (`E_CONTRACT_UNDERAPPROX`), invented `Ghost` (`E_CONTRACT_MISMATCH`), flipped `suspension` (`E_CONTRACT_MISMATCH`), invented `Panic` (`E_CONTRACT_MISMATCH`), removed `AssertFailed` (`E_CONTRACT_UNDERAPPROX`), removed `IntegerOverflow` (`E_CONTRACT_UNDERAPPROX`), invented `param:ghost` read (`E_CONTRACT_MISMATCH`), mutated `transfer_obligations` status including forging `Satisfied` on erased `Holder` (`E_CONTRACT_MISMATCH`), flipped `target_availability` `native: true -> false` / `web: false -> true` / extra `gpu` / missing `web` (`E_CONTRACT_MISMATCH` / `E_CONTRACT_UNDERAPPROX`), dropped `disjointness` / dropped `take` `consumed`, and mutated contract `version` (`E_CONTRACT_VERSION`).
- `Holder` specialized with `type_transfer` is `Violated`; `Holder` or `UnknownExternal` without `type_transfer` stays `Unknown` (never `Satisfied`); direct caller of an indirect callee propagates `trap_behavior: unknown` and rejects claiming `"none"`.
- `take_gen<Holder>` monomorphized MIR (`__take_gen_mono_*`) retains `param_takes == [true]` and `carried_transfer` with `Send: Violated`.

## Commands and results at `50970e0cb50a3cb7ead5de10fcba436425592707`

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 cargo test --locked -p slime-mir
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 cargo test --locked -p slime-pkg
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 cargo test --locked --lib -p slime-check -p slime-lower
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 cargo test --locked -p slime-lower --test math_parity --test trap_diagnostics
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 cargo test --locked -p slime-llvm --lib table_retain
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 cargo test --locked -p slime-cli --bin slime native_reuse
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
git diff --check origin/v0.1.0/integration...HEAD
```

Observed results on `50970e0cb50a3cb7ead5de10fcba436425592707`:

| Command | Result | Wall |
| --- | --- | ---: |
| `cargo test --locked -p slime-mir` | 44 passed, 0 failed (`lib` 17, `l01_contracts` 3, `passes` 18, `r04_edge_alloc` 1, `r04_sparse_cfg` 1, `r18_ownership_order` 2, `semantics_matrix` 2) | 2.07 s |
| `cargo test --locked -p slime-pkg` | 77 passed, 0 failed (`lib` 3, `constant_imports` 1, `cpu_gpu` 1, `l01_contracts` 10, `modules` 19, `p01_registry` 3, `p01_resolution` 11, `p01_review_sorrel` 1, `pkg_suite` 15, `source_roots` 1, `t23_pkg_trust` 4, `upgrade` 8) | 28.26 s |
| `cargo test --locked --lib -p slime-check -p slime-lower` | 26 passed, 0 failed (`slime-check` 23, `slime-lower` 3) | 5.98 s |
| `cargo test --locked -p slime-lower --test math_parity --test trap_diagnostics` | 6 passed, 0 failed (`math_parity` 2, `trap_diagnostics` 4) | 8.44 s |
| `cargo test --locked -p slime-llvm --lib table_retain` | 3 passed, 0 failed | 2.59 s |
| `cargo test --locked -p slime-cli --bin slime native_reuse` | 1 passed, 0 failed | 13.50 s |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | exit 0, 0 warnings | 21.86 s |
| `bash tools/check_docs_codeblocks.sh` | exit 0 (`71` blocks: `check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0`) | — |
| `git diff --check origin/v0.1.0/integration...HEAD` | exit 0, clean | — |

## Diff summary vs `origin/v0.1.0/integration` (`5fae826d`)

21 files changed, 5,114 insertions(+), 14 deletions(-) (including prior L01 commits `497f9f33`, `b5f1edeb`, `76409900`, `8bb14336`, `13902519`, and this evidence file update). Zero changes to `tools/ci_perf_baseline.json`, `docs/v0.1.0/plan.json`, `crates/slime-lower/src/calls/specialize.rs` (owned by `B01`), or any test budget/limit.

## Applicable scorecard rows

| Row | L01 evidence | Inherited stricter limit / open item |
| --- | --- | --- |
| A01 | Published HIR contracts for `pure_add`, `touch`, `assert_pos`, `maybe_wait`, `render`, `take_holder`, and `edit_pair` verify against independent MIR; workspace strict Clippy and docs codeblocks pass. | Full historical defect ledger remains owned by R19. |
| A02 | Parameter-rooted reads, writes, `take` consumption, escaping return loans, and disjoint single-level field pairs match between HIR and MIR; dropping disjointness or `consumed` fails MIR verification. | Full 1,167 historical cases / 100,000 edits not rerun here. |
| A03 | Canonical facts survive package boundary (with `AppOnly` isolation and `__pkg_<name>__` demangling), inlining, specialization (including `Holder` and `Chan<str>`), erasure (`Secret<Ptr<i32>>`, `MySecret<i32>`), and watch edit; indirect unknowns propagate and stay unknown. | Full 100,000 accepted / 10,000 rejected conformance sweep not rerun here. |
| A04 | Full `slime-pkg` suite (77/77) passes including `upgrade`, `modules`, `p01_*`, and `l01_contracts`. | Sealed 40/40 everyday tasks remain owned by A04. |
| A14 | Published `@no_alloc` `render` HIR contract verifies `no_alloc` and `no_suspend` against MIR. | Real 48 kHz / 128-sample p99.99 callback measurement remains inherited. |
| A17 | `facts_survive_inlining_and_watch_edit` passes with relocated spans; no diagnostic or watch budget relaxed. | Full 100k-line F100 and one-million-line budgets remain inherited. |

## Costs, risks, and remaining gaps

- **Artifact/memory cost:** `.slime.iface.json` grows with per-function `semantic_contract` and package-scoped `type_transfer`. `Function` gains `param_takes: Vec<bool>` and `carried_transfer: Vec<Fact<TransferObligation>>`; `Module` gains `target: Option<String>` (hashed in `native_reuse.rs`). No runtime codegen change is emitted. Paired Linux release binary size and `slime check` latency were not remeasured locally on macOS; CI runs the Linux performance comparison on PR.
- **Unwired default paths (follow-up):** `verify_semantic_contracts` is exposed and tested directly on compiled packages and MIR, and is not yet called inside the default `compile_graph_inner` path. `UpgradeReport` still relies on existing `requires`/`effect`/`capabilities` checks rather than all new `contract_widens` facets (follow-up for L02/L04).
- **Cross-package `dep.Type` detail matching:** `verify_semantic_contracts` strips `__pkg_<pkg>__` mangling prefixes when comparing demangled package-local details against MIR; qualified cross-package spellings (`dep.Holder` inside a consumer's interface) are not yet normalized against `__pkg_dep__Holder` in `verify_semantic_contracts`.
- **Generic nominal structs:** `type_transfer` records `Required` for uninstantiated generic structs/enums rather than per-type-parameter variance; instantiations such as `Wrap<i32>` stay conservatively `Unknown` unless expanded by lowering's `transfer_obligations_for_hir_fn`.
- **Platform scope:** All commands above ran on macOS arm64. Linux/Windows CI jobs run on the PR.
- **No publication/no weakening:** Zero existing limits, baselines, or budgets were weakened. No merge to `main`, tag, or release.
