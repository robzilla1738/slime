# E05 evidence — Can a machine prove the ownership rules?

- **Order:** E05
- **Agent:** xena
- **Base branch:** `v0.1.0/next`
- **Work branch:** `v0.1.0/work/E05-can-a-machine-prove-the-ownership-rules`
- **Code/experiment revision measured:** `b3466a9fa00a12691afe2e86aba11d2c544ccf63`
  (includes initial experiment `4987f13fa0a52932cdbd5ed42437cbd4a7d96399`,
  original evidence `d066bd4d35e1ee06e5cae750981c73449ce229a6`, failing
  regression tests `669b10accbb9663599969685ddebfc06e9bd3ba2`, and the
  fail-closed translation / Lean loan fix)
- **Evidence path:** `docs/v0.1.0/evidence/orders/E05/README.md`
- **Machine:** macOS ARM64 (`Darwin 27.3.0`, macOS 27.3, arm64)
- **Tool versions:** rustc 1.99.1, cargo 1.99.1, Homebrew clang 23.1.8,
  Python 3.14.6, Node v25.6.1, preinstalled Lean 4.33.1 (commit
  `819816b2e0a3bf405af45ae5c7af2491d8f5bee6`, Lake 5.0.0-src+819816b)
- **Measured CLI build:** `cargo build --locked --release -p slime-cli`,
  binary SHA-256 `b8b2cd589728787feab59da7f2aeb1184c3108163287a2497d0a84dd0b52272b`,
  32,828,496 bytes. Only files under `experiments/v010/e05/` and this order's
  evidence change; compiler, runtime, standard library and tests are untouched.

## Decision

**Yes for the studied core: moves, one shared view kind, generation-tagged
sources, active loans and view storage can be written in Lean 4 and proved.**
The proof builds from clean with no assumed steps (18 theorem declarations,
clean build, final audit reports only the standard Lean axioms). Checked
steps add/remove loans to match view bindings, moves bump the owner's
generation, `LoansMatch` is proved initial and invariant over every accepted
statement and whole program, and `move_blocked_by_live_view` plus the proved
and evaluated example `[.alloc 1 1, .borrow 2 1, .move 1 3, .readVar 2] = none`
close the reviewer finding. The experiment does **not** make the full C02
target true: branches, loops, mutable views, collections with owned children,
closures, tasks and races remain outside this proof core, and no extracted
checker exists yet.

The experiment also proves the rules bite today. A labelled reconstruction of
43 unsafe programs that the current Slime checker accepts (43/43) is refused by
the independent Core Slime model (43/43) and produces a concrete stale-view
fault in the model's memory interpreter (43/43). All 43 paired valid twins are
accepted by both the Slime checker and the model. Translation is fail-closed
for the two returned findings too: reviewer case `n13` with an interpolated
stale view is accepted by the real checker (exit 0, failing control) and is
now refused by the model with `E05_STALE_VIEW`; `pick(o.as_str())` followed by
mutation and a read is refused by both the real checker (E0409/E0404) and the
model (`E05_STALE_VIEW`), while the valid twin that reads before mutation
passes both. Unknown helpers and unsupported format specs raise
`TranslationError`.

**The historical 43 originals are not present.** `R02`'s inventory records
zero original cases present in the repository, reachable history or the
0.0.10 audit bundle; they are an external people check. The 43 fixtures here
are a labelled reconstruction of the documented accepted-today holes:

| Mechanism | Count |
| --- | ---: |
| `Vec.insert` stores a `str` view | 18 |
| `Vec` index assignment stores a `str` view | 15 |
| `Map.entry(..).or_insert` owner move while a stored split/lines view is live | 8 |
| `loop { break owner }` transfer while a stored split/lines view is live | 2 |
| **Total reconstructed unsafe programs** | **43** |

They are scored separately from the missing original 1,167-case Linux corpus
and from the historical 43 misses.

## What changed

All experiment writes are under `experiments/v010/e05/` (103 files, 6,389
inserted lines relative to the starting base) plus this evidence and its raw
results:

| Path | Purpose |
| --- | --- |
| `experiments/v010/e05/OwnershipCore.lean` | Lean 4 core (636 lines): `Memory` (`live`, `gen`), `Binding` (`unbound`/`owned`/`view` with `(region, generation)` sources), container `stored` sources, ghost `Loan`s, `setLoanFor`/`adjustLoans` per checked step, `staticGuard`, `checkStmt`, `execStmt`, 31 definitions and 18 theorems; `init` starts empty. Moves/free bump generation; loan invariant is proved. |
| `lakefile.lean`, `lean-toolchain`, `lake-manifest.json`, `verify_lean.sh` | Lean 4.33.1 build with no packages; `verify_lean.sh` fails closed if no toolchain, discovers an already-installed Lean 4.33.1 under `~/.elan/toolchains` without downloading/installing, forbids escape-hatch tokens, runs `lake clean && lake build`, audits axioms of all 18 theorem declarations, and evaluates the move+live-view regression to require rejection. |
| `model/core_model.py` | Independent executable model sharing no code with Slime: static Core checker, concrete memory interpreter, rule mutants, bounded enumerator. |
| `model/translate.py` | Parses actual fixture `.slime` source for the experiment subset and lowers it to Core statements; parses/interpolates format strings and preserves/ rejects view-returning helpers. Unsupported constructs, format specs, unknown helpers and unbindable returns raise `TranslationError` (fail closed). |
| `model/test_e05_regressions.py`, `tests/fixtures/` | Six regression tests and four check-only fixtures for n13 interpolation, helper-return views (fresh/stale/valid), unknown helpers and unsupported format specs. |
| `model/run_e05.py` | Reproducible harness for tooling/Lean probe, real checker, model, concrete interpreter, translator regressions, mutant controls, bounded enumeration and results. |
| `tools/make_corpus.py` | Committed generator for the 43 reconstructed unsafe fixtures and 43 valid twins. |
| `programs/manifest.json`, `programs/unsafe/`, `programs/valid/` | 86 check-only `.slime` fixtures and manifest. |
| `docs/v0.1.0/evidence/orders/E05/results/` | Raw results (56 KiB, 9 files, all committed; no large logs outside Git). |

The 18 audited theorem declarations are `checkStmt_sound`,
`checkProgram_sound`, `stale_read_rejected`, `storeView_extends`,
`mem_setLoanFor_self`, `mem_setLoanFor_of_ne`, `loansMatch_set`,
`loansMatch_set_two`, `loansMatch_init`, `checkStmt_loansMatch`,
`checkProgram_loansMatch`, `move_bumps_gen`, `move_blocked_by_loan`,
`move_blocked_by_live_view`, `mutate_blocked_by_loan`,
`free_blocked_by_loan`, `no_loan_means_no_view` and
`example_move_with_view_rejected`. Together they state that accepted steps
execute operationally, stale view reads are refused, storing a view extends
the receiver's stored sources, loans track view bindings initially and after
every accepted step/program, moves bump generation, moving/mutating/freeing an
owner is blocked while an active loan touches its region, a live view binding
blocks moving its owner, and the concrete move+view regression returns
`none`.

## Exact commands and results

Run from the repository root on the worktree. `$SLIME` is the release CLI built
above with the isolated SSD target environment; its SHA-256 is recorded above
and in `results/tooling.txt`.

```sh
. .swarm/env-ssd.sh
cargo build --locked --release -p slime-cli
sh experiments/v010/e05/verify_lean.sh
python3 experiments/v010/e05/tools/make_corpus.py
python3 experiments/v010/e05/model/test_e05_regressions.py
/usr/bin/time -l python3 experiments/v010/e05/model/run_e05.py \
  --slime "$SLIME" --max-len 8
```

Expected:

- Lean proof builds from clean with zero forbidden tokens, the audit reports
  18/18 theorem declarations using only standard Lean axioms, and the
  move+live-view evaluation reports REJECTED.
- All 86 fixture files are accepted by the current Slime checker (this is the
  failing control for the 43 unsafe ones; the 43 valid twins are the passing
  control).
- The model refuses all 43 unsafe, each concrete run faults; the model accepts
  all 43 valid and each concrete run succeeds.
- Translator regressions: 6/6 unit tests pass; n13's real checker accepts
  (failing control) while the model rejects `E05_STALE_VIEW`; helper-return
  cases agree with the real checker rejection; the valid helper-return twin
  passes both.
- Mutant and bounded-check controls behave as recorded below.

Observed (raw files in `docs/v0.1.0/evidence/orders/E05/results/`):

- **Lean proof:** `verify_lean.sh` exit 0; `Built OwnershipCore (1.9s)`,
  `Build completed successfully (3 jobs).`,
  `PASS: axiom audit verified 18/18 theorems (only standard Lean axioms).`,
  `PASS: Lean rejects move with live view and stale view read (REJECTED).`
  Forbidden-token matches: 0. `lean_verify.txt` SHA-256
  `2554aa63044b369b6bc12b1b9e52e159277c01e223e7d46afce12790c7f146cd`.
  [`results/lean_verify.txt`](results/lean_verify.txt).
- **Real Slime checker (check only, never run):** 43/43 unsafe accepted with
  exit 0 and `0 errors, 0 warnings`; 43/43 valid twins accepted with exit 0.
  [`results/compiler.tsv`](results/compiler.tsv) SHA-256
  `506fe0189a5f88bce36da383febe2095c531f5734259bbca23d42a256c249741`.
- **Independent model:** 43/43 unsafe rejected with `E05_STALE_VIEW`; concrete
  interpreter reports 43/43 faults (35 `CONCRETE_VIEW_AFTER_MUTATION`, 8
  `CONCRETE_USE_AFTER_FREE`). 43/43 valid accepted and concrete runs succeed;
  0 false accepts or rejects.
  [`results/model.tsv`](results/model.tsv) SHA-256
  `6bc11b87f89d806b5260105396ee9ef4bef7d192d1a5dbb975a9838a29ce7f53`.
- **Translator regressions (4 real/model cases, 6 unit tests):** unit tests
  exit 0, 6 passed.
  - `n13_interpolated_view`: real checker exit 0 (accepted, the failing
    control); model rejected `E05_STALE_VIEW`; concrete interpreter faulted.
  - `helper_return_view` and `helper_return_interp`: real checker exit 1
    (E0409/E0404); model rejected `E05_STALE_VIEW`; concrete faulted.
  - `helper_return_valid`: real checker exit 0; model accepted; concrete ok.
  [`results/regressions.tsv`](results/regressions.tsv) SHA-256
  `675774e87c6ede832991e6565bfeb18b7d5f056643a360ea8f51549bd92f1756`;
  [`results/regressions.txt`](results/regressions.txt) SHA-256
  `ba414f87c3a7a3f49476adea218082b84525b9d5009331cdb658e5f5cdc3bc97`.
- **Failing controls (mutant models dropping one rule):**
  - `no_store_transfer`: accepts 36/43 unsafe (the 33 `Vec` storage cases
    plus 3 map-entry cases that keep their split view in a `Vec`; 7 still
    rejected), rejects 0 valid.
  - `no_mutate_invalidation`: accepts 28/43 unsafe, rejects 0 valid.
  - `no_move_invalidation`: accepts 0/43 unsafe (all cases include a later
    mutation/clear, so the strict checker still rejects them for separate
    reasons).
  - `no_clear_children`: accepts 0/43 unsafe.
  - The strict model accepts 0/43 unsafe, so the two rule implementations are
    load-bearing on the reconstructed corpus.
  [`results/mutants.tsv`](results/mutants.tsv) SHA-256
  `8df97d9ec5869722e5e04dca0266e1d93dcdb30ad9827db0871554bb379c9cac`.
- **Bounded sequential core check (`max_len=8`):** 177,156 programs;
  63,090 accepted by the model; **0 accepted programs with a concrete fault**;
  114,066 rejected; 1,588 rejected programs where the concrete memory happened
  not to fault (conservative ownership refusals such as moving an owner while
  a view variable exists, expected from the rule).
  [`results/bounded_exhaustion.json`](results/bounded_exhaustion.json) SHA-256
  `ba4d61d184fa30bd37e0e263012869f1981f4a477fb57edf0fe26d019670b8fa`.
- **Tooling/staging summary:**
  [`results/tooling.txt`](results/tooling.txt) SHA-256
  `89de98fff6abf546f0ceffd9cf2d35e25db0ad60a2378096adb82d2afaa8d39e`;
  [`results/summary.json`](results/summary.json) SHA-256
  `6479c23915983a6d3383b5b02b388b58bdf441fcb0b28b10d3937514fd79a70e`.
  Fixtures together SHA-256
  `7c06646ef03c3d97bb07c98c64690c653df0565061e4a838b3819e20169af2e5`.

### Failing and passing controls

- **Failing control 1 (current Slime checker):** all 43 reconstructed unsafe
  programs pass `$SLIME check` with exit 0 and no diagnostics, and the new
  `n13` interpolated unsafe case also passes the current checker with exit 0.
  The fixture source is never executed; only `check` is run.
- **Failing control 2 (mutants):** disabling the storage-transfer rule accepts
  36/43 unsafe; disabling mutation invalidation accepts 28/43 unsafe.
- **Passing control 1 (Lean build):** clean `lake clean && lake build` with
  no escape hatches; 18/18 axiom audit only standard Lean axioms; the
  move+live-view evaluation rejects (`none`).
- **Passing control 2 (valid twins):** 43/43 valid twins pass the Slime
  checker, pass the model, and succeed in the concrete interpreter; all
  mutants reject 0 valid twins; the valid helper-return twin passes both
  real checker and model.
- **Passing control 3 (bounded exhaustion):** no accepted sequential core
  program among 63,090 accepted has a concrete stale-view fault.
- **Passing control 4 (translator agreement):** the model rejects n13 and
  the observed stale helper-return cases with `E05_STALE_VIEW` and concrete
  faults, while agreeing with the real checker on the valid helper-return
  twin; unknown helpers and unsupported format specs fail closed with
  `TranslationError`.

## Costs

- Harness wall time: 12.36 s real, 5.33 s user, 1.84 s sys
  (`/usr/bin/time -l`, includes the Lean clean build, 86 Slime `check`
  invocations, four regression checker invocations and bounded enumeration;
  bounded Python alone has a ~10 MB footprint). Peak memory footprint
  52,249,080 B; maximum resident set size 698,908,672 B (largest child
  included, corroborated by the Lean build step).
- Lean clean build: 1.9 s in the final run; 636-line proof source; 31
  definitions, 18 theorems.
- Fixture corpus: 43 pairs (86 `.slime` files) generated from
  `tools/make_corpus.py` plus four regression `.slime` fixtures; results
  directory 56 KiB, 9 files, all small and committed; no logs outside Git.
- Production compiler/runtime/size/performance cost: **0 bytes / 0%**; no
  production file was touched and no guarded program or binary changed.
- Focused build of the Slime CLI was performed once for this experiment; no
  workspace test suite or `tools/ci.sh` was run because the change contains
  only experiment fixtures, scripts and evidence.

## Later orders this changes

- **R03 (close borrowed text hole):** confirms the generic rule — any argument
  carrying a loan stored through any `mut` receiver extends the loan to that
  receiver — is essential: dropping it accepts 36/43 reconstructed unsafe
  programs. Use the storage rule and paired valid-twin shape in R03.
- **R04 / L02 (reborrow, place model, one MIR borrow checker):** the Core model
  and Lean core provide a small reference rule set for moves, shared views,
  stored sources and last-use; L02 still owns branches, loops, mutable views,
  closures, tasks, ranges and the MIR implementation, and should align its
  rule table with this core or record deviations before proving the full
  checker.
- **C02 (full Lean proof and extracted checker):** adopt the clean-build Lean
  gate (`verify_lean.sh`, Lean 4.33.1 pin, no packages, axiom audit), extend
  the proof core to branches/loops/collections/closures/tasks and link/extract
  the checker; link the executable model and translations as a differential
  check. C02 remains open; this experiment does not count as its feature.
- **R02 (failure corpus):** this confirms the original 1,167 cases and the
  historical 43 misses are still missing externally. Keep the reconstructed 43
  accepted-today set labelled separately; do not substitute it for the
  originals.
- **Q10 / owner list:** provision an approved Lean 4.33.1 toolchain in CI (it
  is preinstalled locally but not on `PATH` here); nothing was installed or
  downloaded. No publication, release or merge is requested by this
  experiment.

## What is still not true / open checks

1. **Not the feature.** No compiler checker fix (R03/R04), no `formal/ownership`
   C02 proof deliverable, no extracted checker, no CI wiring. The current Slime
   checker still accepts all 43 reconstructed unsafe fixtures.
2. **Historical 43 originals and original 1,167-case corpus are missing**
   (external people check, R02 inventory). The 43 reconstructed cases match
   documented mechanisms and are scored separately; we do not claim the
   original Linux 43 were tested.
3. **Lean proof scope is the sequential core only.** Branches, loops, mutable
   views, containers with owned children, closures, tasks, races and the full
   shipped language are not proved here. The Python model covers the fixture
   subset including branches/loops/helpers/storage, but it is not extracted
   from or formally linked to the Lean proof; C02 owns that. The translator is
   intentionally constrained and now fails closed on unknown helpers,
   unsupported format specs, unsupported helper return types and malformed
   interpolations rather than dropping safety; it is not the full Slime parser
   and does not support every interpolation/helper form.
4. **Lean toolchain is preinstalled locally, not on `PATH`, and not provisioned
   in CI.** `verify_lean.sh` discovers it under `~/.elan/toolchains`; no Lean
   install or download was done (owner approval would be required for an
   install). An independent reviewer or CI host without that toolchain will
   see `verify_lean.sh` fail closed with the tooling blocker.
5. **Only macOS ARM64 was run.** No Linux or other-host run; no VM/JIT/native/
   Wasm/GPU engine was touched or exercised by production tests.
6. **Check-only property:** every unsafe fixture was only passed to
   `$SLIME check`; none was executed by Slime. The concrete faults come from
   the independent Core model interpreter, not from running Slime programs.
7. **Independent re-review pending.** The draft PR has been updated with
   fixes for the returned findings and awaits the independent reviewer's
   recheck.
