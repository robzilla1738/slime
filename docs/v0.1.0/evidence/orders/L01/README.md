# L01 — Publish one semantic contract per function

**Agent:** wren
**Base:** `v0.1.0/integration` at `d65964ff145dfcee8b9cc24b965c3e9c686fdc95`
**Work branch:** `v0.1.0/work/L01-publish-one-semantic-contract-per-functi`
**Code commit measured:** `b5f1edeb45dc5f2296085a7277026bb1dda3e800`
(work commit `497f9f33`; merged base `fa68a068`; audio control `b5f1edeb`)
**Host/toolchain:** Apple M5 Max arm64, Darwin 27.3.0, macOS 27.3,
Rust/Cargo 1.100.1, Python 3.15.3.

## Change

- **Canonical versioned contract.** `crates/slime-mir/src/semantics.rs` defines
  `SEMANTIC_CONTRACT_VERSION = 1` and `FunctionContract`, a canonical summary
  of `reads`, `writes`, `consumed`, `escaping_origins`, `disjointness`,
  `effects`, `allocation`, `possible_suspension`, `trap_behavior`,
  `target_availability`, and `transfer_obligations`. Every fact is a
  `Fact<T>` with a source `span`, `certainty` (`proven`, `inferred`,
  `unknown`), and `origin` (`declared`, `body`, `private_inference`,
  `public_inference`, `call_summary`, `specialization`, `erasure`, `inline`,
  `unknown`). Facts sort and deduplicate canonically; `canonical_json()` and a
  stable FNV-1a `fingerprint()` are deterministic.
- **HIR inference and cycle checks.** `crates/slime-check/src/output.rs`
  infers private and public facts from checked HIR, including parameter
  reads/writes, `take` consumption, return-loan escaping origins, static field
  disjointness, capability effects, allocation, suspension, traps, and
  `Send`/`Sync` obligations. Direct call edges are propagated over a
  fixed-point loop, so recursive and mutually recursive cycles converge or
  become `unknown`. Unknown indirect calls leave allocation, suspension, trap,
  and write facts unknown. Private facts propagate into public contracts across
  the package boundary.
- **Erasure and specialization.** `FunctionContract::specialize` preserves
  `Send`/`Sync` requirements while discharging generic obligations against
  concrete type arguments; `FunctionContract::erase_wrapper` strips erasing
  wrappers such as `Secret<T>` while keeping the obligation and status.
- **Package publication.** `crates/slime-pkg/src/iface.rs` adds
  `IfaceFn::contract` and serializes it under `"semantic_contract"` in
  `.slime.iface.json`, including `target_availability` bound to the package
  manifest target table.
- **Independent MIR check.** `infer_mir_contracts` and
  `verify_semantic_contracts` re-derive facts from MIR bodies and the call
  graph without trusting the HIR contract. A mutated, missing, or invented
  known fact fails with `E_CONTRACT_MISMATCH` or
  `E_CONTRACT_UNDERAPPROX`. Facts whose declared certainty is `unknown` remain
  unknown and are not rejected. `contract_widens` reports effect, trap,
  allocation, suspension, and transfer-obligation widening.
- **Controls.** New suites:
  - `crates/slime-pkg/tests/l01_contracts.rs` (9 tests): canonical facts and
    provenance, recursive cycles, unknown facts, package boundary equality,
    inlining, watch edit, widening effects/allocation/suspension, consumer
    invalidation, generic/erasure transfer obligations, reads/writes/consumed/
    escaping/disjointness, target availability, JSON validity, mutation
    rejection on real lowered MIR, and `@no_alloc` audio-callback facts.
  - `crates/slime-mir/tests/l01_contracts.rs` (2 tests): manual MIR unknown
    indirect calls and single-fact mutation rejection independent of source
    checking.
- No existing test, benchmark, budget, or acceptance limit was weakened.

## Failing and passing controls

Measured on `b5f1edeb45dc5f2296085a7277026bb1dda3e800`.

Before/failing control at the integration base:

```sh
git show d65964ff145dfcee8b9cc24b965c3e9c686fdc95:crates/slime-pkg/src/iface.rs \
  | grep -q 'semantic_contract'; echo $?
# observed: 1 (no semantic contract existed at base)
```

Mutation/rejection controls (expected failure; tests pass only because each
mutation is rejected):

```sh
cargo test --offline --locked -p slime-mir --test l01_contracts \
  mutating_one_declared_fact_requires_independent_mir_rejection -- --exact
cargo test --offline --locked -p slime-pkg --test l01_contracts \
  facts_survive_package_boundary_and_mir_rejects_mutated_facts -- --exact
```

Observed: base inferred contract verifies; changing allocation from `no_alloc`
to `may_alloc`, removing `Clock`, adding `Ghost`, adding `Panic`, flipping
suspension, inventing `param:ghost`, changing a transfer status, changing the
contract version, or changing a target label each returns an error from
`verify_semantic_contracts`. An `unknown` allocation claim is accepted and
stays unknown.

Widened-consumer control:

```sh
cargo test --offline --locked -p slime-pkg --test l01_contracts \
  widened_body_invalidates_consumer_and_keeps_stricter_limit -- --exact
```

Observed: old consumer compiles; widened dependency adds `Clock` and `io`
effects plus allocation and removes `@no_alloc`; `contract_widens` reports
`effect \`Clock\`` and `allocation`; `compare_upgrade` reports breaking
`requires`/`effect`/`capabilities` changes and the consumer fails with
`E0315 public function \`run\` requires explicit \`uses { Clock }\` at package
boundary`.

Passing control after the change:

```sh
grep -q 'semantic_contract' crates/slime-pkg/src/iface.rs; echo $?
# observed: 0
```

## Commands and results at `b5f1edeb45dc5f2296085a7277026bb1dda3e800`

| Command | Result | Wall |
| --- | --- | ---: |
| `cargo test --offline --locked -p slime-pkg --test l01_contracts` | 9 passed, 0 failed | 0.66 s |
| `cargo test --offline --locked -p slime-mir --test l01_contracts` | 2 passed, 0 failed | 0.04 s |
| `cargo test --offline --locked -p slime-pkg` | 76 passed, 0 failed across all binaries | 10.19 s |
| `cargo test --offline --locked -p slime-mir` | 43 passed, 0 failed across all binaries | 0.66 s |
| `cargo test --offline --locked -p slime-check --lib` | 23 passed, 0 failed | 2.91 s |
| `cargo test --offline --locked -p slime-mir --test semantics_matrix` | 2 passed, 0 failed | 0.62 s |
| `cargo clippy --offline --locked --workspace --all-targets -- -D warnings` | exit 0 | 4.24 s |
| `git diff --check d65964ff145dfcee8b9cc24b965c3e9c686fdc95...HEAD` | exit 0, clean | — |
| `cargo test --offline --locked -p slime-pkg --test l01_contracts facts_survive_inlining_and_watch_edit -- --exact` | 1 passed | 0.38 s |

The full package suite covers `pkg_suite` (15), `upgrade` (8), `modules` (19),
`t23_pkg_trust` (4), `l01_contracts` (9), and the remaining package tests; none
were skipped or loosened. `slime-mir` includes all existing ownership/no_alloc/
passes/matrix suites.

## Applicable scorecard rows

| Row | L01 evidence | Inherited stricter limit / open item |
| --- | --- | --- |
| A01 | Focused contract/mutation/package/checker/MIR suites and workspace strict Clippy pass; no existing tests changed or skipped. | Full historical defect ledger remains owned by R19; not closed by this order. |
| A02 | Ownership facts record reads, writes, consumed places, escaping origins, and disjoint field pairs; existing ownership suites and independent MIR mutation rejection pass. | Full 1,167 historical cases / 100,000 edits not rerun here; existing ownership limits preserved unchanged. |
| A03 | Canonical facts survive package boundary, inlining, specialization/erasure, and watch edit; unknown facts stay unknown; mutation rejection is independent of the checker. | Full 100,000 accepted / 10,000 rejected conformance sweep not rerun here. |
| A04 | Every package test binary passes (76 tests), including all upgrade/consumer and interface JSON tests. | Sealed 40/40 everyday tasks remain owned by A04; not rerun here. |
| A14 | `audio_callback_contract_declares_no_allocation_or_suspension` publishes and MIR-verifies `no_alloc` and `no_suspend` for an `@no_alloc` render function. | Real 48 kHz / 128-sample p99.99 callback measurement remains inherited; no allocation/suspension/blocking limits were loosened. |
| A17 | `facts_survive_inlining_and_watch_edit` passes in 0.00 s test time (0.38 s process wall); no diagnostic or watch budget was relaxed; contract facts relocate with source spans. | Full 100k-line F100 and one-million-line budgets remain inherited; not independently remeasured by L01. |

All measurements above are tied to code commit
`b5f1edeb45dc5f2296085a7277026bb1dda3e800`. The evidence-only commit that adds
this file does not change compiler code.

## Costs and risks

- `.slime.iface.json` grows with per-function facts; canonical deduplication and
  sorting keep output deterministic, but interface files are larger than the
  previous schema. `PACKAGE_IFACE_VERSION` remains 1 and the new field is
  additive at the function object level.
- Fixed-point inference is conservative: unresolved methods, indirect calls,
  and provider/capability calls produce `unknown` facts rather than guessed
  values. This is intentional and covered by controls.
- `crates/slime-pkg/src/upgrade.rs` was held by P01 for the duration of this
  order, so existing upgrade detection was not modified; effect/capability and
  `@no_alloc` widening already invalidate consumers through that path, and the
  new `contract_widens` API covers all new fact classes. Wiring the remaining
  contract aspect into `UpgradeReport` is the main follow-up for L02/L04.
- MIR contract verification is exposed as `verify_semantic_contracts` and is
  not yet wired into the default compile path; source-checked builds publish
  contracts and the independent rejection control proves the verifier works on
  lowered MIR. Wiring it into compile/lowering without overlapping P01/H14 paths
  is a follow-up.

## Reproduce

```sh
git checkout b5f1edeb45dc5f2296085a7277026bb1dda3e800
cargo test --offline --locked -p slime-pkg --test l01_contracts
cargo test --offline --locked -p slime-mir --test l01_contracts
cargo test --offline --locked -p slime-pkg
cargo test --offline --locked -p slime-mir
cargo test --offline --locked -p slime-check --lib
cargo clippy --offline --locked --workspace --all-targets -- -D warnings
git diff --check d65964ff145dfcee8b9cc24b965c3e9c686fdc95...HEAD
```
