# F01 · Write the Dispatch Live oracle first

- **Status:** submitted for independent review
- **Author:** builder `vale`
- **Base:** `v0.1.0/next` at `be386d0b9dade3ce6c16d885163c08ee14a66008`
- **Work branch:** `v0.1.0/work/F01-write-the-dispatch-live-oracle-first`
- **Implementation commit:** `f9aa46ff6911f55900fedc3386bb8d4d40ea4988`
- **Proof-first commit (failing tests only):** `af07ac21`
- **Review round 2 repair commits:** failing strict-type tests `c3c67bc1`; strict validation fix `046318fe99a0ec3bb729a6c60e6d6ff927fb0d3e`
- **Evidence commit:** the commit containing this file (`swarm.py submit --commit HEAD`)

## What changed

1. **Flagship contract** — `apps/dispatch/live/CONTRACT.md` and machine-readable
   `apps/dispatch/live/contract.toml` define the shared formats for:
   input locations, snapshots, queries, ticks and events; scoring, tie order
   and top-eight selection; occupancy, reservation, cancellation, generations,
   versions and exact canonical receipt bytes; observations and durable ledger
   events; render frame records with separate logical exactness and registered
   raster tolerance profiles; canonical failure bodies and codes; canonical
   JSON rules; and the frozen fixture generator format. Canonical examples are
   in `apps/dispatch/live/examples.json`. `apps/dispatch/README.md` links to the
   contract; the existing Dispatch application, `packages/dispatch_score`, its
   replay contract and its 100,003-point workload are untouched.
2. **Separate wide-integer scalar oracle** — `bench/v008/oracle/live_oracle.py`
   validates types/ranges/duplicates before arithmetic, evaluates exact Python
   wide-integer squared distances and ticks, implements triangular reflection
   over `0..32767`, checks selection/frame results, and generates deterministic
   SplitMix64 fixtures. It imports only Python standard-library modules.
3. **Independent receipt checker** — `bench/v008/oracle/live_receipt.py`
   replays the durable state machine, exact canonical response bytes, ordered
   intermediate observations, ledger events and final observations. It imports
   only the standard library and the separate oracle module; it never imports
   production kernels, server code or app packages.
4. **Frozen seeds and sealed holdouts outside production code** —
   `bench/v008/oracle/live_public_seeds.json` freezes 11 public seeds covering
   counts 0 through 7, 17, 100003 and the flagship 1048579 with SHA-256 fixture
   digests. `bench/v008/oracle/live_holdouts/` contains six hash-pinned cases
   (selection ties, wide boundary, ticks, frame/tolerance rejection, receipt
   trace faults) with `manifest.json` marked `sealed: true`, custodian
   `independent-review`, SHA-256 digests for every case, and no public seed.
   `bench/v008/oracle/freeze_live_fixtures.py` regenerates all frozen files
   deterministically.

Changed files (17): `apps/dispatch/README.md`, `apps/dispatch/live/{CONTRACT.md,contract.toml,examples.json}`,
`bench/v008/oracle/{README.md,live_oracle.py,live_receipt.py,freeze_live_fixtures.py,test_live_oracle.py,live_public_seeds.json}`,
`bench/v008/oracle/live_holdouts/{manifest.json,h01_selection_ties.json,h02_selection_boundary.json,h03_ticks.json,h04_frame.json,h05_receipt_trace.json,h06_receipt_stale.json}`,
plus this evidence file. No compiler, runtime, package or existing production
file was changed.

## Machine and tool versions

- Host: macOS 27.3 (Darwin 27.3.0 arm64), Apple silicon (`arm64`)
- Python: 3.14.6
- Rust: 1.99.1 (`rustc 1.99.1 (58cf8f9c3 2026-10-13)`), Node: v25.6.1
- Build/test environment: the repository swarm environment script selecting
  the shared scratch build volume (`LLVM 23` first on `PATH`,
  `CARGO_BUILD_JOBS=2`, `SLIME_ENFORCE_TIMING=0`).
- No Rust build was needed for the new Python-only oracle/contract checks.

## Before: failing proof-first control

At proof-first commit `af07ac21` the acceptance suite was committed before any
implementation:

```sh
python3 -B bench/v008/oracle/test_live_oracle.py -v
```

Observed: nonzero exit with `ModuleNotFoundError: No module named 'live_oracle'`
at the import of the missing reference module. Log SHA-256 (temporary log, not
in Git): `5bc9df2526b160dbeb44baf367da677ee1fa196f2a489dfe1669f17c0aa07e76`.

## After: passing controls and mutation catches

Command:

```sh
python3 -B bench/v008/oracle/test_live_oracle.py -v
```

Observed on the round-2 repair tree (`c3c67bc1` tests + `046318fe` fix):
exit 0, `Ran 21 tests`, `OK` (about 17 s elapsed, peak RSS ~33.8 MB). Log
SHA-256 (temporary log, not in Git):
`c974eaa4d9a976614ada94e222b959e74e39d9b41e44ccc31e182214413c9b5e`.
The original round-1 run at `f9aa46ff` was exit 0 with 18 tests (log SHA-256
`9e3a2666277c67d3b4144b682d22804ccb51544913be5fcd7fc9dbcd4ea1ba4e`).

All 21 tests pass, including:

- `ContractTests`: contract constants match the oracle channels and examples
  follow contract formats.
- `OracleFormatTests`: tiny roadmap example returns `[7,11]` in both input
  orders; ID `0` and `4294967295` are representable with no sentinel; maximum
  legal squared distance `2147352578` is exact at radius `46340`; malformed
  coordinates, duplicate IDs, booleans, extra/missing fields rejected before
  arithmetic; top-eight cap; reflection period/boundaries and atomic tick
  failures; frame logical/raster/tolerance checks.
- `ExhaustiveZeroToSevenTests`: all `2^7` subsets of the seven-location
  alphabet, every input permutation (13,700 total permutations), and eight
  boundary/tie/occupancy queries — **109,600** ranked cases — agree with a
  separately written literal selection definition and direct property check.
  All 128 subsets also pass exhaustive tick movement/reflection checks.
- `ReceiptTests`: reserve/cancel/idempotent retry/stale/unknown/malformed
  behavior; accepted passing traces; repeated and truncated tick rejection.
- `SeedAndHoldoutTests`: every public seed digest (including the 1,048,579
  flagship digest) recomputes; every sealed holdout file hash and expected
  oracle/checker result verifies; AST inspection proves the oracle and receipt
  modules import only standard-library modules plus each other, and production
  files do not reference oracle/holdout files.
- `StrictCanonicalTypeTests` (added in round 2): noncanonical floats/booleans
  and malformed embedded fields are rejected in `check_selection` query/header/
  result rows and `check_frame` query/selected_ids/frame fields/raster
  (including explicit `raster: null`), and all format validators reject
  non-integer numbers consistently.

### Review round 2 repair (strict canonical field types)

Reviewer `ivory` returned F01 because `check_selection` and `check_frame` used
Python equality (`1.0 == 1`, `True == 1`) for embedded `query` and
`selected_ids`. Proof-first failing tests were committed at `c3c67bc1`:

```sh
python3 -B bench/v008/oracle/test_live_oracle.py StrictCanonicalTypeTests -v
```

Before the fix (`c3c67bc1`): exit 1, `Ran 3 tests`, `FAILED (failures=15)`
(floats/booleans in embedded query/selected_ids and explicit `raster: null`
were accepted). Log SHA-256 (temporary): `ee86e53f870f4f611644e0fae51f935f324318f33f078992af7ec5a99983e061`.
After `046318fe`: exit 0, `Ran 3 tests`, `OK` (log SHA-256 temporary:
`9e65e238e777a5bfdb1b4bb0dcd9ee925a26fcceb3e3c4c8b5bcdadbfed4ba9e`).
The reviewer's exact reproduction now prints `selection rejected: MALFORMED_RESULT`
and `frame rejected: LOGICAL_FRAME_MISMATCH` instead of accepting both.

The fix validates strict `type(value) is int` ranges before equality everywhere:
strict query normalization in `check_selection` header, u64 generation/tick_seq
range checks, result distance bound `0..2147352578` and u32 ID bounds; strict
frame query, frame numeric/hex fields, `selected_ids` list length `0..8` with
strict u32 elements, explicit null/non-object raster rejection, raster mode/
profile string type guards; non-string object keys rejected in format helpers;
trace value comparison keeps exact-type checks. No valid behavior or limit was
weakened.

### Proof mutant matrix

| Planted fault | Exact detection | Passing control |
| --- | --- | --- |
| Tie reversal (higher ID first at equal distance) | `check_selection` raises `TIE_ORDER` on reversed `[11,7]` | Correct `[7,11]` passes |
| Missing tail lane (lane width 4 drops the remainder and the omitted tail wins) | `check_selection` raises `MISSING_RESULT` (omits eligible ID 14) | Oracle selection with all locations passes |
| Double reservation (two buyers take the last slot) | `check_trace` raises `DOUBLE_RESERVATION` at the second 201 response | Correct trace returns 409 on second buyer and passes |
| Stale generation accepted | `check_trace` raises `STALE_GENERATION_ACCEPTED` when a stale request gets 201 | Correct trace returns canonical 409 `stale_generation` and passes |
| Wrong intermediate update with correct response/final bytes | Responses and final observation are byte-identical to the good trace, yet `check_trace` raises `INTERMEDIATE_STATE_MISMATCH` at the first wrong version observation | Good trace passes; final-state-only comparison would be fooled |

Additional frozen recheck:

```sh
python3 -B bench/v008/oracle/freeze_live_fixtures.py
```

Re-running on the implementation commit produced byte-identical
`live_public_seeds.json`, `live_holdouts/*`, `examples.json` and manifest
(compared SHA-256 before/after: identical). `python3 -m py_compile` on all four
new Python modules exited 0; `git diff --check` was clean.

## Scorecard rows selected for F01

F01 is the contract/oracle foundation; it does not claim finished product or
hardware results. Stricter inherited limits are preserved; no limit was
lowered or removed.

| Row | Applicability in F01 | Result / open part |
| --- | --- | --- |
| A01 Correctness | Applicable: independent oracle/checker correctness, malformed/failure behavior, no unresolved defects in this scope | 21/21 checks pass; strict canonical field types enforced in round 2; no wrong result/trap in oracle scope; full compiler/runtime row remains with later orders |
| A12 Dispatch Live | Applicable contract slice: exact top eight, tie/eligibility, durable ledger at every checkpoint, canonical frame format | Contract, exhaustive small-case validation and wrong-intermediate detection verified; 1,048,579 moving frames, p99 ≤16.67 ms, ≤64 B readback and physical GPU measurements remain for F02–F04/hardware |
| A21 Portability and adoption | Applicable: portable Python reference with no production imports; formats shared across planned hosts | Local macOS arm64 Python 3.14 verified; other host installs/consumers remain later |
| A24 Application breadth | Applicable: independent reference implementation separated from production package/server | Independent oracle + checker + fixtures exist; full second implementation/docs remain F02–F04 |
| A10, A11, A16, A22 | Input/render/receipt/failure formats and measurement boundaries are defined here | No GPU latency, placement ratio, artifact size or 7,200 s endurance measurement is claimed by F01; those remain open |

## Cost

- New implementation/data footprint: `apps/dispatch/live` ~32 KiB,
  `bench/v008/oracle/live_oracle.py` ~22 KiB, `live_receipt.py` ~14 KiB,
  `test_live_oracle.py` ~48 KiB, holdouts ~64 KiB, public seeds ~4 KiB,
  freeze script ~16 KiB (du on macOS).
- Verification cost: ~17 s wall, ~4.0 s user CPU, peak RSS ~33.8 MB for the
  21-test suite including recomputing the 1,048,579-point seed digest; no Rust
  or network access used.

## What is still not true / open

- **F01 is not the product implementation.** F02 scalar product, F03
  multi-path execution and F04 independent repeat demonstration are not done
  here; no Slime package/server/browser code was added.
- **No physical device or performance claims.** A10/A11/A12/A16/A22 latency,
  readback, placement, size, energy and endurance targets are not measured by
  F01; physical reference GPUs, Linux/Windows/other hosts and long endurance
  remain external/open for later orders.
- **Holdout secrecy is structural, not cryptographic.** Holdout files are
  outside production code, hash-pinned in a sealed manifest with independent
  custodian label and never imported by production; because this repository is
  public, readers of the repo can inspect the files. True blind custody needs an
  external custodian/key not available to this worker.
- **Full `bash tools/ci.sh` was not run.** This change adds isolated Python
  oracle/contract/fixture files and docs only, touches no compiler/runtime or
  package code, and the base has known red tests documented in the 0.0.10
  audit. Focused oracle/checker tests and deterministic fixture checks were run
  instead; a reviewer may run the full gate on the merged base.
- **Docs/source formatting:** `tools/check_docs_codeblocks.sh` checks only
  `skills/slime/SKILL.md` and `docs/spec/*.md`; none changed. The new contract
  Markdown uses only JSON and text fences, and `git diff --check` was clean.

## Reproduce

From a clean checkout at the submitted commit:

```sh
python3 -B bench/v008/oracle/test_live_oracle.py -v
python3 -B bench/v008/oracle/freeze_live_fixtures.py  # deterministic; no diff
git status --short   # clean after regenerate
```

Reviewer checks: rerun the suite from a clean worktree, inspect the contract
and oracle/checker for hidden production imports or weakened checks, and try a
new case not present in this evidence.
