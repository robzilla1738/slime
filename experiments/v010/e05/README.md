# E05 experiment: can a machine prove the ownership rules?

Question: can the rules that make Slime safe be written in Lean 4 and proved?
First experiment: prove moves and one kind of view, then try to break the proof
with the 43 unsafe programs accepted today. Fallback: prove the core and test
the translation into it, while C02 keeps the full target open.

This is an experiment, not the R03/R04/L02 fix and not the C02 feature. It
changes no compiler, runtime, standard-library or existing test file.

## Files

| Path | Purpose |
| --- | --- |
| `OwnershipCore.lean` | Machine-checked Lean 4 core for unique ownership, moves, shared views with generation-tagged sources, active view loans and the rule that storing a view extends its loan to the receiver. Ghost loans are added/removed by checked steps; moves bump the owner's generation; the loan invariant and move-blocked-by-live-view theorem are proved. 18 theorem declarations, no escape hatches. |
| `lakefile.lean`, `lean-toolchain`, `lake-manifest.json` | Lean 4.33.1 build, no packages. The toolchain is already installed on the host; nothing is downloaded. |
| `verify_lean.sh` | Fail-closed clean build plus axiom audit of all 18 theorem declarations. Also evaluates the move+live-view regression program in Lean and requires rejection. Discovers an already-installed Lean 4.33.1 under `~/.elan/toolchains` if `lean`/`lake` are not on `PATH`. |
| `model/core_model.py` | Independent executable model sharing no code with Slime. Static Core checker, concrete memory interpreter, rule mutants, bounded enumeration. |
| `model/translate.py` | Parses the actual `.slime` fixture source subset and lowers it to Core statements. Interpolated strings are parsed and translated; unknown helpers, unsupported format specs, and view-returning expressions that cannot be preserved raise `TranslationError` instead of dropping safety. |
| `model/run_e05.py` | Runs the real Slime `check` (check only, never `run`) on 43 unsafe + 43 valid fixtures plus the four translator regression cases, the model, concrete interpreter, regression unit tests, mutant controls, bounded check and Lean proof. |
| `model/test_e05_regressions.py` | Six translator/model regression tests (n13 interpolated view, helper-return view with/without interpolation, valid helper-return twin, unknown helper, unsupported format spec). |
| `tests/fixtures/` | Four check-only `.slime` regression fixtures (`n13.slime`, `helper_return.slime`, `helper_return_interp.slime`, `helper_return_valid.slime`). |
| `tools/make_corpus.py` | Reproducible generator for the 43 reconstructed unsafe programs and their 43 valid twins. |
| `programs/manifest.json` | The 43 pairs, mechanisms and descriptions. |
| `programs/unsafe/`, `programs/valid/` | 86 `.slime` fixtures, all check-only. |
| `docs/v0.1.0/evidence/orders/E05/results/` | Raw tooling probe, compiler/model/mutant tables, bounded JSON, Lean build log, regression results and summary. |

## Decision

**Yes for the studied core, with explicit scope.** Moves, one shared view
kind, generation-tagged sources, active loans and the storage-extension rule
can be stated and proved in Lean 4 from a clean build with no assumed steps:
18 theorem declarations, clean `lake build`, and the axiom audit reports only
the standard Lean axioms. The loan invariant (`LoansMatch`) is proved initial
and preserved by every checked statement and whole checked program; moves
bump the moved owner's generation; a live view binding blocks moving its
owner (`move_blocked_by_live_view`), and the exact regression program
`[.alloc 1 1, .borrow 2 1, .move 1 3, .readVar 2]` is proved and evaluated to
`none`.

Two independent executable checks support the core:

1. The local model refuses all 43 reconstructed unsafe programs that the
   current Slime checker accepts today (43/43), while accepting all 43 paired
   valid twins (43/43) and producing 0 accepted programs with a concrete
   stale-view fault over 177,156 bounded sequential Core programs.
2. Translation is fail-closed. Interpolated strings are parsed and every
   embedded expression is checked as a use: the reviewer case `n13`
   (`Vec.insert(0, s.as_str())`, `let x = v[0]`, `s.clear()`,
   `println("{x}")`) is accepted by the real Slime checker (exit 0) but the
   model now rejects it with `E05_STALE_VIEW` and its concrete run faults.
   Helper-return views are preserved instead of dropped: `pick(o.as_str())`
   followed by `o.clear()` and `println(x)` is rejected by both the real
   checker (E0409/E0404) and the model (`E05_STALE_VIEW`), while the valid
   twin that reads `x` before mutation is accepted by both. Unknown helpers
   and unsupported format specs raise `TranslationError`.
3. The proof does not make the full C02 target true. The Lean core covers
   sequential moves, shared views, view storage and reads/mutations/frees;
   branches, loops, mutable views, collections with owned children, closures,
   tasks, races and the full shipped language stay open in C02. The executable
   model covers branches, loops, helpers and collection storage needed by the
   43 fixtures and regression cases, but it is not extracted from the Lean
   proof.

**The historical 43 originals are missing.** R02's inventory records zero
original cases present in the repository or history (external people check).
The 43 fixtures here are a labelled reconstruction of the documented
accepted-today holes: 18 `Vec.insert` view stores, 15 `Vec` index-assignment
view stores, 8 `Map.entry(..).or_insert` owner moves with a stored view, and 2
`loop { break owner }` transfers with a stored view. They must be scored
separately from the missing original 1,167-case Linux corpus. The four `n13`
and helper-return fixtures are additional reviewer-driven translator
regressions, separate from the 43-case reconstruction.

## What the Lean core states and proves

- `Memory` has `live : Region → Bool` and `gen : Region → Nat`.
- `Binding` is `unbound`, `owned r`, or `view sources` where each source is
  `(region, generation)` captured at view creation.
- `State` carries `env`, `mem`, container `stored` view sources and a ghost
  list of active `Loan`s. `init` starts with an empty environment, dead
  regions at generation 0, no stored views and no loans.
- `setLoanFor` replaces the loan for a variable according to its binding;
  `adjustLoans` updates the ghost list for the bindings changed by a
  statement. `checkStmt` applies `staticGuard`, runs `execStmt`, and updates
  both memory and loans. `move` (and `free`) bumps the owner generation.
- Theorems (all 18 declarations are axiom-audited):
  - `checkStmt_sound` — every accepted single step executes operationally.
  - `checkProgram_sound` — every accepted program executes operationally.
  - `stale_read_rejected` — a stale view read is refused.
  - `storeView_extends` — storing a view in a container extends the
    receiver's stored sources by the view's sources.
  - `mem_setLoanFor_self`, `mem_setLoanFor_of_ne`, `loansMatch_set`,
    `loansMatch_set_two` — loan-list update lemmas.
  - `loansMatch_init`, `checkStmt_loansMatch`, `checkProgram_loansMatch` —
    the loan invariant holds initially and is preserved by every accepted
    statement and whole program.
  - `move_bumps_gen` — an operational move bumps the moved region's
    generation.
  - `no_loan_means_no_view` — with matching loans, no active loan on a region
    means no live view binding mentions it.
  - `move_blocked_by_loan`, `mutate_blocked_by_loan`, `free_blocked_by_loan`
    — writers are refused while a loan touches the region.
  - `move_blocked_by_live_view` — with the loan invariant, a live view
    binding whose source includes the owner region makes moving that owner
    return `none`.
  - `example_move_with_view_rejected` — `checkProgram init [.alloc 1 1,
    .borrow 2 1, .move 1 3, .readVar 2] = none`, also checked by the
    `#eval` regression in `verify_lean.sh`.

## Reproduce

Requirements: a built Slime CLI from the experiment revision and the
already-installed Lean 4.33.1 toolchain (the verification script finds it;
nothing is installed). Run from the repository root:

```sh
sh experiments/v010/e05/verify_lean.sh
python3 experiments/v010/e05/tools/make_corpus.py
python3 experiments/v010/e05/model/test_e05_regressions.py
python3 experiments/v010/e05/model/run_e05.py --slime "$SLIME" --max-len 8
```

`run_e05.py` only calls `$SLIME check` on fixture files. It never runs an
unsafe fixture. Expected exit status is 0 with:

- `verify_lean.sh`: `Build completed successfully`,
  `PASS: axiom audit verified 18/18 theorems (only standard Lean axioms).`
  and `PASS: Lean rejects move with live view and stale view read (REJECTED).`
- Slime checker: 43/43 unsafe accepted (this is the failing control showing
  the current hole) and 43/43 valid twins accepted.
- Independent model: 43/43 unsafe refused, 43/43 unsafe have a concrete
  stale-view fault, 43/43 valid accepted, 43/43 valid concrete runs succeed.
- Translator regressions: 6/6 unit tests pass; n13 real checker accepted
  (failing control), model rejected `E05_STALE_VIEW`, concrete fault;
  helper-return and helper-return-interpolated real checker rejected, model
  rejected `E05_STALE_VIEW`, concrete fault; valid helper-return twin
  accepted by both with concrete ok.
- Mutants: dropping the storage rule accepts 36/43 unsafe, dropping mutation
  invalidation accepts 28/43 unsafe; the strict model accepts none of them.
- Bounded enumeration: 177,156 programs, 63,090 accepted, 0 accepted with a
  concrete fault.

## Limits

- Not the feature: no Slime compiler change, no proof-integrated checker, no
  extracted verifier, no CI wiring. C02 owns those.
- Not the original historical 43 programs; the reconstruction is labelled and
  separately scored. The four n13/helper regression fixtures are separate
  translator checks.
- Lean proof covers the sequential core only; model covers the fixture subset
  including branches/loops/helpers but is Python, not extracted from Lean.
- The translator is intentionally a constrained parser for this experiment.
  It rejects unsupported format specs in interpolations, unknown helpers,
  helper return types other than straight-line views, and other unsupported
  constructs with `TranslationError`; it is not the full Slime parser.
- Lean 4.33.1 was already installed on this Mac but is not on `PATH`;
  `verify_lean.sh` discovers it under `~/.elan/toolchains`. CI provisioning
  and an owner-approved Lean pin remain external work.
- Only macOS ARM64 was run; no Linux/other host run in E05.
