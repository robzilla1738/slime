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
| `OwnershipCore.lean` | Machine-checked Lean 4 core for unique ownership, moves, shared views with generation-tagged sources, and the rule that storing a view extends its loan to the receiver. 8 theorems, no escape hatches. |
| `lakefile.lean`, `lean-toolchain`, `lake-manifest.json` | Lean 4.33.1 build, no packages. The toolchain is already installed on the host; nothing is downloaded. |
| `verify_lean.sh` | Fail-closed clean build plus axiom audit. Discovers an already-installed Lean 4.33.1 under `~/.elan/toolchains` if `lean`/`lake` are not on `PATH`. |
| `model/core_model.py` | Independent executable model sharing no code with Slime. Static Core checker, concrete memory interpreter, rule mutants, bounded enumeration. |
| `model/translate.py` | Parses the actual `.slime` fixture source subset and lowers it to Core statements. It is a parser/translator, not a per-case lookup. Unsupported constructs raise an error. |
| `model/run_e05.py` | Runs the real Slime `check` (check only, never `run`) on 43 unsafe + 43 valid fixtures, the model, concrete interpreter, mutant controls, bounded check and Lean proof. |
| `tools/make_corpus.py` | Reproducible generator for the 43 reconstructed unsafe programs and their 43 valid twins. |
| `programs/manifest.json` | The 43 pairs, mechanisms and descriptions. |
| `programs/unsafe/`, `programs/valid/` | 86 `.slime` fixtures, all check-only. |
| `docs/v0.1.0/evidence/orders/E05/results/` | Raw tooling probe, compiler/model/mutant tables, bounded JSON, lean build log and summary. |

## Decision

**Yes for the studied core, with explicit scope.** Moves, one shared view
kind, generation-tagged sources and the storage-extension rule can be stated
and proved in Lean 4 from a clean build with no assumed steps: 8 theorems,
clean `lake build`, axiom audit showing only the standard Lean axioms.

Two independent executable checks support the core:

1. The local model refuses all 43 reconstructed unsafe programs that the
   current Slime checker accepts today (43/43), while accepting all 43 paired
   valid twins (43/43) and producing 0 accepted programs with a concrete
   stale-view fault over 177,156 bounded sequential Core programs.
2. The proof does not make the full C02 target true. The Lean core covers
   sequential moves, shared views, view storage and reads/mutations/frees;
   branches, loops, mutable views, collections with owned children, closures,
   tasks, races and the full shipped language stay open in C02. The executable
   model covers branches, loops, helpers and collection storage needed by the
   43 fixtures, but it is not extracted from the Lean proof.

**The historical 43 originals are missing.** R02's inventory records zero
original cases present in the repository or history (external people check).
The 43 fixtures here are a labelled reconstruction of the documented
accepted-today holes: 18 `Vec.insert` view stores, 15 `Vec` index-assignment
view stores, 8 `Map.entry(..).or_insert` owner moves with a stored view, and 2
`loop { break owner }` transfers with a stored view. They must be scored
separately from the missing original 1,167-case Linux corpus.

## What the Lean core states and proves

- `Memory` has `live : Region → Bool` and `gen : Region → Nat`.
- `Binding` is `unbound`, `owned r`, or `view sources` where each source is
  `(region, generation)` captured at view creation.
- `State` carries `env`, `mem`, container `stored` view sources and a ghost
  list of active `Loan`s.
- `checkStmt` admits a statement only when `staticGuard` finds no active loan
  on a moved/mutated/freed owner and the operational step `execStmt` does not
  read a stale view or dead owner.
- Theorems (all axiom-audited):
  - `checkStmt_sound` — every accepted single step executes operationally.
  - `checkProgram_sound` — every accepted program executes operationally.
  - `stale_read_rejected` — a stale view read is refused.
  - `storeView_extends` — storing a view in a container extends the
    receiver's stored sources by the view's sources.
  - `no_loan_means_no_view` — with matching loans, no active loan on a region
    means no live view binding mentions it.
  - `move_blocked_by_loan`, `mutate_blocked_by_loan`, `free_blocked_by_loan`
    — writers are refused while a loan touches the region.

## Reproduce

Requirements: a built Slime CLI from the experiment revision and the
already-installed Lean 4.33.1 toolchain (the verification script finds it;
nothing is installed). Run from the repository root:

```sh
sh experiments/v010/e05/verify_lean.sh
python3 experiments/v010/e05/tools/make_corpus.py
python3 experiments/v010/e05/model/run_e05.py --slime "$SLIME" --max-len 8
```

`run_e05.py` only calls `$SLIME check` on fixture files. It never runs an
unsafe fixture. Expected exit status is 0 with:

- `verify_lean.sh`: `Build completed successfully` and
  `PASS: axiom audit verified 8/8 theorems (only standard Lean axioms).`
- Slime checker: 43/43 unsafe accepted (this is the failing control showing
  the current hole) and 43/43 valid twins accepted.
- Independent model: 43/43 unsafe refused, 43/43 unsafe have a concrete
  stale-view fault, 43/43 valid accepted, 43/43 valid concrete runs succeed.
- Mutants: dropping the storage rule accepts 36/43 unsafe, dropping mutation
  invalidation accepts 28/43 unsafe; the strict model accepts none of them.
- Bounded enumeration: 177,156 programs, 63,090 accepted, 0 accepted with a
  concrete fault.

## Limits

- Not the feature: no Slime compiler change, no proof-integrated checker, no
  extracted verifier, no CI wiring. C02 owns those.
- Not the original historical 43 programs; the reconstruction is labelled and
  separately scored.
- Lean proof covers the sequential core only; model covers the fixture subset
  including branches/loops/helpers but is Python, not extracted from Lean.
- Lean 4.33.1 was already installed on this Mac but is not on `PATH`;
  `verify_lean.sh` discovers it under `~/.elan/toolchains`. CI provisioning
  and an owner-approved Lean pin remain external work.
- Only macOS ARM64 was run; no Linux/other host run in E05.
