# Core Slime semantics (H03)

This directory holds the written meaning of Core Slime, an independent
reference interpreter, a Lean 4 statement of the same rules, and the
differential proof harness for H03.

| Path | Purpose |
| --- | --- |
| [CORE-SLIME.md](CORE-SLIME.md) | Core Slime v1 rules R1–R11 and the Core ↔ Slime mapping |
| [core_ast.py](core_ast.py) | S-expression syntax, AST, parser and printer |
| [core_check.py](core_check.py) | Static rules: types, moves, loans, effects, tasks |
| [core_interp.py](core_interp.py) | Plain slow interpreter; no compiler code |
| [oracle.py](oracle.py) | Independent arithmetic evaluator for generated pure expressions |
| [generate.py](generate.py) | Typed program generator (accept and planted-error reject modes) |
| [slime_translate.py](slime_translate.py) | Direct Core Slime → Slime source translator and exact i32 comparison |
| [runner.py](runner.py) | Hand/reject fixtures, generated corpus, backends and controls |
| [lean/CoreSlime.lean](lean/CoreSlime.lean) | Lean 4 rules, definitions and proved lemmas |
| [lean/Eval.lean](lean/Eval.lean) | Lean 4 executable operational semantics |
| [lean_bridge.py](lean_bridge.py) | Runs a corpus through Lean's evaluator and compares results |
| [features.json](features.json) | Core Slime feature rows for the H04 feature table |
| [h04_bridge.py](h04_bridge.py) | Checks the H04 table, backend cells and reviewed source inventories |
| [h04_features.py](h04_features.py) | Replays all feature witnesses, rejection checks and repairs |
| [h04_library.py](h04_library.py) | Replays the finite library observations and host admission checks |
| [h07_bridge.py](h07_bridge.py) | Cross-checks H07 task projections against its independent answers |
| [campaign.py](campaign.py) | Reconciles four complete backend runs with the interpreter and uniqueness audit |
| [run_proof.sh](run_proof.sh) | Reproducible full proof command sequence |
| [tests/hand](tests/hand) | Hand-written Core Slime value and trap programs |
| [tests/reject](tests/reject) | Hand-written planted-error programs |
| [wasm_probe.mjs](wasm_probe.mjs) | Calls `probe()` once in a Node Wasm instance |

## Run

Build the CLI once, then:

```sh
cargo build --locked --release -p slime-cli
SLIME="${SLIME:-${CARGO_TARGET_DIR:-target}/release/slime}" \
OUT="$(mktemp -d)" bash formal/semantics/run_proof.sh
```

Individual commands are listed in the H03 evidence file.  Quick checks:

```sh
python3 formal/semantics/runner.py controls --json-out "$OUT/controls.json"
python3 formal/semantics/runner.py hand --slime "$SLIME" --out "$OUT/hand" --json-out "$OUT/hand.json"
python3 formal/semantics/runner.py generated --out "$OUT/interp" --count 1000000 --workers 6 --json-out "$OUT/interp.json"
python3 formal/semantics/generate.py --seed 0 --family views
```

`lean_bridge.py` finds Lean 4 on `PATH`, through `$LEAN`, or in the standard
`~/.elan/toolchains` directory.  It compiles `CoreSlime.lean` and
`Eval.lean` to `.olean` files in its `--work-dir` (ignored by git) and runs
the generated corpus.  No Mathlib or extra Lean package is required.

For large backend runs, `runner.py bulk-backend` partitions a seed
range across worker processes and batches every non-trapping value program.
The Slime module compares each i32 result against the independently supplied
oracle value. A zero aggregate requires all 32 bits to match in every case.
`runner.py uniqueness` hashes rendered ASTs after removing the trace-only
seed wrapper. It counts distinct nontrapping bodies separately from traps.
`campaign.py` requires at least one million distinct nontrapping bodies,
checks that the interpreter and diversity audit cover the same range, and
reconciles the non-trap count with contiguous checkpoints from all four
backends.

## Design boundaries

- Core Slime is a small language, not a parser-compatible subset of Slime.
  The translator is intentionally direct; the generated Slime source is
  checked and run by the ordinary CLI on VM, JIT, native and Wasm.
- The interpreter and translator import only the Python standard library and
  sibling files under `formal/semantics/`.  They share no code with
  `crates/` or the runtime.
- The Lean file proves the helper rules listed in CORE-SLIME.md without
  `sorry`.  A full progress/preservation proof, extracted checker and
  ten-million comparison are C02's scope; H03 states the rules and supplies
  the executable semantics and initial proofs.

## Results and limits

Exact results are in `docs/v0.1.0/evidence/orders/H03/README.md`.  Known
limits at this revision:

- [Conformance reductions](CONFORMANCE.md) describes each class of H04
  observation, the H07 task projection and the boundaries of both.
- Every generated AST carries a seed literal in a zero-add wrapper for
  tracing. The diversity audit removes it before hashing, so repeated
  generated bodies count as duplicates. Different bodies can still compute
  the same value. Bulk comparisons cover non-trapping programs; the hand
  and trap suites exercise traps separately.
- The generated task model is sequential/deterministic with order-independent
  sums; blocking channel waits, scheduler races and full interleaving proofs
  are outside Core Slime v1 (S01 owns the full task contract).
- Wasm reports all traps as `unreachable`, so trap category comparison is
  exact on VM/JIT/native and occurrence-only on Wasm.
