# Checking closed Slime examples in Core

The H04 table describes closed programs as well as expected execution or
refusal on each engine. H03 checks what a particular example observes. A
reviewed reduction is valid for those exact source bytes. Changing even a
literal requires reviewing the reduction and the source fingerprint. H04
runs the original examples. H03 separately runs the translated terms.

## Reproduce

Use a checkout containing H04 or point `H04_ROOT` at a separate checkout.
Set `SLIME` to an absolute path to the Slime executable. The full proof
also needs Lean 4, Node and `H03_FUZZ`, the H07 `slime-fuzz` executable.
From the repository root the focused checks are

```sh
python3 -B -m unittest discover -s formal/semantics/tests -p 'test_*.py'
python3 -B formal/semantics/h04_bridge.py --strict --root "$H04_ROOT" \
  --table "$H04_ROOT/conformance/table.toml" --json-out "$OUT/inventory.json"
python3 -B formal/semantics/h04_features.py --root "$H04_ROOT" \
  --slime "$SLIME" --lean --out "$OUT/features"
python3 -B formal/semantics/h04_library.py --root "$H04_ROOT" \
  --slime "$SLIME" --lean --strict --out "$OUT/library"
"$H03_FUZZ" check --slime "$SLIME" --dir "$OUT/h07-check" --seed 20261229 --count 16
"$H03_FUZZ" generate --seed 20261229 --count 16 --out "$OUT/positive"
python3 -B formal/semantics/h07_bridge.py --slime "$SLIME" \
  --dir "$OUT/positive" --out "$OUT/h07-core"
```

The strict inventory checks table structure, source digests, backend
expectations and the Core checker and interpreter. It rejects omitted and
unexpected rows. A metadata-only check with `--table` and no root can
only consult the older rule cross-references in `h04_map.json`. Each
replay directory contains readable Core files named after their H04 IDs.
`results.json` indexes their scope, source and Core digests, reports
backend results, and records Lean matches when `--lean` is supplied.

## Feature cases

| Module | Meaning retained by each hand translation |
| --- | --- |
| [h04_language.py](h04_language.py) | Resolve spelling and precedence, specialize closed generic calls, reduce scalar conversions and branching. |
| [h04_state.py](h04_state.py) | Keep owner identity, moves, borrows and joins. Represent table handles, generations and projected fields in buffers. |
| [h04_runtime.py](h04_runtime.py) | Model fixed Clock observations, provider results and the host-visible values of shader, tooling and replay examples. |
| [h04_refusals.py](h04_refusals.py) | Reproduce the three native Core static errors. Encode each of the other eight as a legality predicate on the bad inputs and a legal repair. |

There are 59 positive cases and 11 refusals. Every refusal also checks the
diagnostic on the original source with `slime check`. Three cases fail the
Core checker and therefore have no executable term. Eight yield zero for
the invalid premise and one for its repair. Together with the 59 positives
this gives 75 executable Core programs. An example of a static premise is
32 arriving lanes with 64 active lanes at a barrier. A repair admits all
64. No actual GPU workgroup is dispatched by this predicate.

## Library cases

Each of the 978 examples has its own source digest and backend admission
checks. Each successfully reduced Core program must return zero. Lean
evaluates them individually. The backend replay calls at most 32 per
module and asserts every return value separately.

- [h04_numeric.py](h04_numeric.py) interprets a small expression grammar
  with an explicit operation list. Integer operations retain their widths.
  Closed floating-point and vector examples use Python math and rescale
  the comparison into integer operands. This tests the fixture's tolerance
  and comparison, without claiming general floating-point semantics.
- [h04_collections.py](h04_collections.py) and
  [h04_values.py](h04_values.py) implement finite observations of arrays,
  slices, sequences, options, results, UTF-8 bytes and cells. A mutable
  slice takes an exclusive loan. For a sort whose sole assertion is the
  first element, observing the minimum suffices. This does not prove a
  sorting implementation.
- [h04_providers.py](h04_providers.py), [h04_protocols.py](h04_protocols.py)
  and [h04_external.py](h04_external.py) check the concrete admission,
  handle, length, payload or ordering observations. For example, the SQL
  projection counts the two selected columns separately from the five
  inserted bindings. A handle has to be open at every use and closed at
  the end. Provider successes are explicit premises. Core performs no
  operating-system I/O, TLS, GPU dispatch, rendering or database queries.

## H07 task cases

[h07_bridge.py](h07_bridge.py) recognizes two task sections in each generated
positive source. It checks the surrounding source fingerprint with only
the listed operands removed, extracts the operands and constructs the Core
programs before comparing with the generator's separate expected answers.
A new source shape or missing answer fails the check. The two projections
cover scoped readers, bounded messages, counter additions, locked updates
and finite parallel reductions. They do not model races, unbounded waits or
the rest of the generated program. The independent H07 whole-program run
covers the original inputs on the four engines and the GPU oracle.
