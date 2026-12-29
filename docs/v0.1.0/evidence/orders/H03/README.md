# H03 evidence — Core Slime meaning, interpreter and Lean rules

**Status:** submitted for independent review.  **Work branch:**
`v0.1.0/work/H03-write-down-exactly-what-a-slime-program` (base
`v0.1.0/next`).
**Implementation commit:** `bbfe7bb138407f3090f3a0b06fa4170e73d4a8eb`.
**Base compiler revision:** `b71417c030327348e55ed2d733eb75e1fa88218d`
(`v0.1.0/next` when this builder started; `formal/semantics/` is new and
changes no compiler source).

## Machine and tools

- macOS ARM64 (Apple silicon), host date 2026-12-29.
- Rust 1.99.1 (`rustc 1.99.1 (58cf8f9c0 2026-10-13)`), Cargo build
  `--locked --release -p slime-cli` with the builder environment setting
  `CARGO_TARGET_DIR` on the external build disk.
- LLVM/Clang/LLD 23.1.8 (Homebrew), Node v25.6.1, Python 3.14.6,
  Lean 4.33.1 (`Lean (version 4.33.1, arm64-apple-darwin24.6.0,
  commit 819816b2e0a3bf405af45ae5c7af2491d8f5bee6, Release)`, core library
  only; no Mathlib and no installation performed).
- Built CLI: SHA-256
  `008247c073305b19be2add0321bd2f69328f6d9fdafbab9ec5e9ec7405f187c6`,
  32,828,496 bytes.  All Slime checks and backend measurements below were
  linked to this exact binary.  The Core interpreter, oracle, generator and
  Lean bridge do not use the compiler binary at all.

## Deliverables (all under `formal/semantics/`)

- `CORE-SLIME.md` — Core Slime v1 rules R1–R10: moves, views, loans,
  exclusivity, effects, checked traps, scoped tasks, diagnostics and the
  Core-to-Slime translation table.
- `core_interp.py` — plain slow tree-walking reference interpreter with an
  explicit heap, move cells, view epochs, effects and tasks; imports only
  Python stdlib and sibling Core files (no compiler code).
- `core_check.py` — independent static rules with stable Core diagnostic
  codes mapped to Slime families.
- `core_ast.py`, `oracle.py`, `generate.py` — S-expression parser/printer,
  independent arithmetic oracle, and deterministic typed program generator
  in accept and planted-error reject modes.
- `slime_translate.py` — direct Core Slime → Slime source translator,
  including batch hash probes for generated corpora.
- `lean/CoreSlime.lean` — Lean 4 rules, definitions and proved lemmas;
  no `sorry`, `admit` or axioms (verified by `grep` and `lean`).
- `lean/Eval.lean` — executable operational semantics mirroring
  `core_interp.py` (view epochs, moves, effects, traps, task joins).
- `lean_bridge.py` — serializes Core ASTs to Lean, runs `lean --run`, and
  compares exact outcome tokens.
- `runner.py` — hand fixtures, controls, generated interpreter/oracle
  suite, backend batch runner, trap samples and generated rejection samples.
- `features.json`, `h04_bridge.py` — 24 Core Slime feature rows with rules,
  fixtures, generator tags and backend cells; validation and future H04
  row mapping.
- `tests/hand/*.core` (16 value/trap programs), `tests/reject/*.core`
  (12 planted-error programs), `tests/manifest.json` (literal expected
  answers), `wasm_probe.mjs`, `run_proof.sh`.

Size: 47 files, about 6,800 lines of Python, Lean, docs and fixtures;
`formal/semantics/` is 752 KiB including ignored `__pycache__` (tracked
sources are smaller).

## Commands and observed results

From the worktree root with `SLIME="$CARGO_TARGET_DIR/release/slime"`
(builder environment previously sourced `.swarm/env-ssd.sh`, which sets
`CARGO_TARGET_DIR`; use any built `slime-cli` release binary for reruns):

```sh
cargo build --locked --release -p slime-cli
python3 formal/semantics/runner.py controls \
  --json-out "$OUT/controls.json"
python3 formal/semantics/runner.py hand --slime "$SLIME" --out "$OUT/hand" \
  --json-out "$OUT/hand.json"
python3 formal/semantics/runner.py generated --out "$OUT/interp" \
  --count 1000000 --workers 6 --seed-start 0 \
  --json-out "$OUT/interp.json"
python3 formal/semantics/runner.py generated --mode reject --out "$OUT/reject" \
  --count 10000 --workers 4 --json-out "$OUT/reject.json"
python3 formal/semantics/runner.py generated --slime "$SLIME" \
  --out "$OUT/backends" --count 0 --backend-cases 1000 --batch-size 1000 \
  --trap-per-kind 2 --reject-slime-samples 150 \
  --json-out "$OUT/backends.json"
python3 formal/semantics/lean_bridge.py verify --include-hand \
  --generated 1000 --work-dir "$OUT/lean_work" \
  --json-out "$OUT/lean.json"
python3 formal/semantics/h04_bridge.py --json-out "$OUT/features.json"
bash formal/semantics/run_proof.sh   # same sequence, with env defaults
```

Result files are copied under
`docs/v0.1.0/evidence/orders/H03/results/` and contain no host paths:

| Result | Outcome | Wall time | SHA-256 |
| --- | --- | ---: | --- |
| `controls.json` | 8/8 controls pass | — | `cb4fc77…83078` |
| `hand.json` | 120/120 rows pass: 16 hand values/traps × (Core, Slime check, VM, JIT, native, Wasm) + 12 reject × (Core + Slime check) | 29.385 s | `10195dc…4acba` |
| `interpreter-1m.json` | 1,000,000/1,000,000 generated programs agree with independent expected outcomes; 0 mismatches | 107.703 s (6 workers) | `d637553…f983b` |
| `reject-core-10000.json` | 10,000/10,000 generated planted-error programs rejected by Core checker in expected families; 15 variants covered | 1.491 s | `2fc6e2c…33d18b` |
| `backends-generated.json` | 1,000 generated programs agree on every backend (VM 0.449 s, JIT 12.378 s, native 19.754 s, Wasm build+node 133.0 s); 10 generated trap programs × 4 backends (40/40 rows); 150 generated reject samples × Slime check (150/150) | 190.99 s total (includes selection/checks) | `3f7d3e2…f3063` |
| `lean-1016.json` | 1,016/1,016 cases match Lean evaluator: all 16 hand fixtures + 1,000 generated programs (values and traps); Lean 4.33.1, 0 failures | 65.77 s | `548dbbe…b754e` |
| `features.json` | 24 Core feature rows valid; H04 `conformance/` not present at base | — | `db5c6e6…86c3a` |

Actual full hashes are in `results/SHA256SUMS`; abbreviated suffixes above
are only for readability.  Raw transient logs stayed outside
Git (under a temporary working directory); the result JSONs above are the
complete records for these runs.

### Generated corpus detail (1,000,000 programs)

Every seed `0..999999` was generated deterministically, statically checked
by `core_check.py` (all accepted), interpreted by `core_interp.py`, and
compared with the generator's independent expected answer (`oracle.py` for
pure expressions; construction-tracked values for moves/views/effects/tasks;
planned trap kind for traps).  No compiler code or backend was used to
compute expected answers.  Observed distribution:

- families: pure 279,357; views 180,076; moves 160,450; tasks 129,974;
  effects 100,598; mixed 89,809; trap 59,736;
- status: 940,230 values, 59,770 traps:
  TaskPanic 10,057; Overflow 20,016; AssertFailed 9,765; DivByZero 9,912;
  Bounds 10,020;
- independent outcome digest (stable 64-bit mixing):
  `387f8aa1d5f7908b5de6f5018ad55172`.

The batch backend run used 1,000 value programs from seeds starting at 0,
in one 951,967-byte Slime module with an FNV-style i64 hash probe; all four
backends returned the expected digest `1275644723`.  Trap samples were
isolated per program because a trap terminates a Slime process; 10 programs
(two per trap kind) passed on VM, JIT, native and Wasm (40/40), including
`TaskPanic` -> `Panic` on host backends and any trap -> `unreachable` on
Wasm.

### Controls (failing and passing)

`controls.json`: 8/8 pass.
- Passing: `tests/hand/arith.core` matches its literal expected answer 30;
  the independent oracle traps on `2147483647 + 1`.
- Failing controls: the comparator rejects a deliberately wrong expected
  value (`1` vs `2`) and a missing expected trap; the dynamic
  ownership/use-after-free twins are rejected by the static checker and
  trap on unchecked interpretation (`UseAfterMove` for use after move,
  `StaleView` for a view after mutation or move, `Exclusivity` for a
  write through a shared view).  Nothing is read from freed or stale
  memory.

## Before vs after

- **Before** (`b71417c0` base): `formal/semantics/` did not exist; there
  was no Core Slime written meaning, no independent interpreter, no Lean
  statement and no generated-program oracle comparison.  The audit's
  reference snapshot had only the earlier hand-written semantics runner in
  `bench/v008/semantics`.
- **After** (`bbfe7bb1`): Core Slime R1–R10 exists and is executable in
  Python and Lean; 1,000,000 generated programs agree with the independent
  oracle through the independent interpreter; 10,000 generated rejects and
  12 hand rejects are caught by both checkers; 16 hand fixtures plus 10
  trap samples agree on every backend (VM, JIT, native, Wasm); delivered
  code compiles in Lean 4 without `sorry` and passes its evaluator
  agreement on 1,016 cases.

## Costs

- 1,000,000-program interpreter/oracle run: 107.703 s wall on 6 workers
  (~0.65 ms/program amortized); no large memory measurement was taken.
- Backend batch: 1,000 cases source 951,967 bytes; compile+run cost per
  backend as listed above (Wasm compile dominated at ~133 s under shared
  CPU load).  This explains why the full million distinct programs were not
  compiled through native/Wasm: linear extrapolation from the measured
  batch is >40 h of native/Wasm compilation on this host.
- Lean: 65.77 s for 1,016 cases including compiling `CoreSlime.lean`,
  `Eval.lean` and the generated case file once.
- No compiler source changed; no release/publish merge.

## What is still not true / open items

1. **H04 row mapping is not available yet.**  H04's `conformance/` feature
   table is a parallel order and is absent at this base revision.  The 24
   Core Slime rows in `features.json` are validated and `h04_bridge.py`
   reports `h04.present=false` with 0 H04 rows; the row-by-row "every H04
   row translates to Core Slime" check must be run when H04 lands.  No
   proof is claimed for H04 rows that do not exist yet.
2. **Backend scale.**  One million generated programs agree with the
   independent interpreter/oracle; the Slime backends were run on a
   stratified 1,000-program generated batch on each engine, all 16 hand
   programs and 10 trap samples per backend, not on all one million
   distinct programs (compiler compile-time cost recorded above).  GPU
   backends are not applicable to Core Slime v1 (no GPU features).
3. **Lean scope.**  The proved lemmas cover checked arithmetic, move
   invalidation, view invalidation, loan well-formedness, effect subset
   soundness and task join/trap cancellation; Lean's executable evaluator
   agrees with the Python interpreter on 1,016 cases.  A full
   progress/preservation theorem for all ownership and task interleavings,
   checker extraction and the ten-million planted-error comparison belong
   to C02 and are not claimed here.  No Lean tooling blocker was present;
   Lean 4.33.1 was already installed and used.
4. **Core Slime v1 scope/approximations.**  Core Slime intentionally
   excludes closures, generics/traits, collections beyond owned `Buf`,
   GPU, and blocking channel/task interleavings.  Its loan checker uses
   conservative path-insensitive source-order intervals (may reject some
   legal branchy Slime programs); tasks use a deterministic sequential
   join model with order-independent sums; returned views are limited to
   `(from p)` direct parameter views; Wasm trap comparison is
   occurrence-only because Wasm reports generic `unreachable`; `Clock` is
   the only effect operation.  These limits are written in
   `CORE-SLIME.md` and `README.md`.
5. **A01/A03/A34 selection.**  A01: no compiler differences were found in
   the exercised Core Slime runs; this is not a rerun of all historical
   audit failures.  A03: 1,000,000 unique generated programs agree with
   the independent oracle/interpreter, 10,000 generated rejects plus 150
   Slime-checked samples, with backend coverage as in item 2; not 100,000
   programs through every engine.  A34: zero unproved steps in the stated
   Lean lemmas and no `sorry`, but the full ownership proof is H03→C02
   work; no extracted checker or 10M comparison is claimed.
