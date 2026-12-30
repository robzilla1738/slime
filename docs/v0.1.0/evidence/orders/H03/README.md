# H03 evidence — Core Slime meaning, interpreter and Lean rules

[Call argument loan review and compiler repair](call-loans.md) records the
independent controls added after H04 landed. The complete generated proof
was rerun after the integration-to-next sync.
[Canonical diversity audit](canonical-diversity.md) corrects the earlier
wrapper-only uniqueness claim. The canonical audit found 1,033,009 distinct
nontrapping bodies among 1,034,302 value executions.

## Post-sync qualification, 2026-12-29

**Result: pass.** This is the result to use for H03 review. The compiler
was built from `ff8d94cf` after H04 and the R10/R15 integration sync;
its release binary SHA-256 is
`51935733325ac309f024263bd29abbeb86b693c8738e59e5b842bbbd4182268f`.
The canonical audit and campaign verifier were corrected at `5a8c1795`.
Those changes touched only `formal/semantics/` and did not change the
generated programs, backend comparison, or compiler source. The first
wrapper-only uniqueness line in the long run log was superseded by a full
canonical audit over the same seed range before campaign reconciliation.

The Apple M5 Max host used macOS 27.3.1, Rust 1.100.1, LLVM/Clang/LLD
23.1.8, Node 24.24.0, Python 3.15.3, and Lean 4.33.1. Exact reports are
in [results](results), with their bytes checked by
[`post-sync-SHA256SUMS`](results/post-sync-SHA256SUMS). The deterministic
archive [`post-sync-blocks.tar.gz`](results/post-sync-blocks.tar.gz)
contains all 440 raw block reports; the campaign JSON records their
canonical aggregate hash
`f1bc49a499ecdb33bb7c21cf6a37e4120204bdc2566a4e0522cb7d1fb8d1cb0f`.

| Gate | Observed |
| --- | --- |
| H04 | 1,048 mapped rows; 70 features, 75 executable checks; 978 library projections, none unmapped |
| H07 | 32 generated projections, 160 backend/check rows, no failures |
| Hand and controls | 29 Core cases, 52 rejects, 226 rows; 8/8 controls |
| Generator | 1,100,000 oracle/interpreter agreements; 10,000 Core rejects; 1,000 value samples per engine, 40 isolated trap rows, 10,000 compiler rejects |
| Diversity | 1,034,302 value executions, **1,033,009 distinct canonical nontrapping bodies**; 46,669 repeated bodies counted across values and traps |
| Full backend | 1,034,302 exact i32 values on each of VM, JIT, native and Wasm; 110 contiguous blocks per engine, no mismatch |
| Lean | 1,029/1,029 evaluator agreements, no failure |

The full backend run used ten bulk workers. Summed worker seconds were
413.480 VM, 2,687.824 JIT, 3,872.448 native, and 13,055.074 Wasm.
Each of VM/JIT/native compiled 1,100 batches; Wasm compiled 2,090.
The four-engine campaign used 1,100,000 seeds, of which 65,698 were
dynamic traps excluded from value bulk. Forty isolated trap rows checked
kind and occurrence. The strict H04
map, compiler SHA, canonical audit, block partitions, value counts and
per-block zero-XOR results are enforced by the reproducible commands below.

```sh
export PATH="/opt/homebrew/opt/node@24/bin:/opt/homebrew/opt/llvm/bin:/opt/homebrew/opt/lld/bin:/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:/opt/homebrew/bin:$PATH"
export SLIME="$PWD/target/release/slime"
export H03_FUZZ=/Users/rcourson/Documents/Vibe/slime-v100-alder-h07/target/release/slime-fuzz
export LEAN="$PWD/target/h03/lean-4.33.1-darwin_aarch64/bin/lean"
export LEAN_NUM_THREADS=1 H04_ROOT="$PWD" H03_BULK_WORKERS=10
export OUT="$PWD/target/h03/post-sync-full-10"
CARGO_BUILD_JOBS=2 cargo build --offline --locked --release -p slime-cli
nice -n 12 bash formal/semantics/run_proof.sh
python3 -B formal/semantics/runner.py uniqueness --count 1100000 \
  --workers 2 --json-out "$OUT/uniqueness.json"
python3 -B formal/semantics/campaign.py --blocks "$OUT/blocks" \
  --interpreter "$OUT/interp.json" --unique "$OUT/uniqueness.json" \
  --slime "$SLIME" --json-out "$OUT/campaign.json"
(cd docs/v0.1.0/evidence/orders/H03/results && shasum -a 256 -c post-sync-SHA256SUMS)
```

The first full run began before the canonical verifier correction and
continued through its unchanged backend generator. The canonical audit
was rerun after the fix, then the campaign verified the completed blocks.
The independent review's controls and findings are described in
[`call-loans.md`](call-loans.md) and
[`canonical-diversity.md`](canonical-diversity.md). The boundaries of
Core Slime and the still open C02 progress/preservation proof are stated
below. H03 does not claim full language semantics beyond its documented
subset.

## Historical handoff before the post-sync result

**Submitted for independent review.** The returned H03 revision now
rejects owner reads during a live exclusive view, propagates declared
effects, preserves argument order, checks all 1,048 H04 examples and
compares every result bit across four engines. The compiler is the
locked release build of `e1e96348` for macOS arm64. The exact comparison
began at `f74a97c6`. All H03 commits affect the proof and semantics only.
At `d38c62a7` the exact path became mandatory. The old optional
`--exact` flag is no longer needed. Before and after this cleanup,
concatenating the emitted Slime modules for value seeds in three
1,000-seed intervals starting at 0, 500,000 and 1,099,000 gave SHA-256
`5e380556c117d54cddb1eed77e7cfc08d65e0dea1153d4dcc6180465f3be4d0c`.
All 24 focused tests and both sign-bit controls on all four engines
passed on that revision.

[Controls, tool versions, costs and limits](conformance-and-controls.md)
include the before and after results, H04 source revisions, the H07
generator and the boundary between Core and concrete Slime.
[Focused results and raw report hashes](results/core-recheck.json)
also preserve the earlier digest run. Its 31-bit comparison missed a
sign-bit change, so it does not count toward the H03 target.

### Exact agreement

The interpreter and independent generator oracle agreed on all
1,100,000 seed executions from 0 through 1,099,999. The later canonical
audit above gives the distinct-body counts.
The 65,698 dynamic traps were excluded from the value campaign.
All **1,034,302 non-trapping programs** then matched on each of VM,
JIT, native and release WebAssembly. Each generated program is called
once per engine. Within a batch, the bitwise OR of the individual
actual XOR expected values must be zero. A mismatch cannot cancel
another one. The formal interpreter shares no compiler code.
[Checkpoint reconciliation](results/exact-campaign.json) checks
all 440 engine and seed blocks against the compiler SHA-256,
the interpreter and the separate uniqueness audit.

| Engine | Matched values | Compiled batches | Worker seconds |
| --- | ---: | ---: | ---: |
| VM | 1,034,302 | 1,100 | 391.656 |
| JIT | 1,034,302 | 1,100 | 2,434.440 |
| Native | 1,034,302 | 1,100 | 3,446.533 |
| WebAssembly | 1,034,302 | 2,090 | 10,898.423 |

Each engine scans the same 110 intervals of 10,000 seeds. Each block
uses one process with up to 1,000 value cases per module or 500 for
WebAssembly. Worker seconds are summed across blocks. The observed
wall interval was 13:30–15:05 UTC with two workers initially and
four later, including a pause between blocks for an unrelated timing
check. The prior digest campaign finished separately at 14:06 UTC.
A local smoke test of a deliberately short 15-seed campaign passed
the engines and failed the coverage gate as expected.

### Reproduction

Run in Bash from the checkout. Set `LEAN` to the Lean 4.33.1 executable.
Use fresh output directories. The H04 table and example files are unchanged
at `8f4f043d` relative to the pinned input below. For the H07 generator,
point `H03_FUZZ` at a locked release build of `slime-fuzz` at
`2b7f98c0`. The commands use the recorded compiler checkout and the
current independent proof files on this branch.

```sh
set -eu
export OUT="$(mktemp -d)"
export H04_ROOT="$OUT/h04"
mkdir -p "$H04_ROOT"
git archive 3d679af4 conformance/table.toml conformance/cases/{feature,library,op} |
  tar xf - -C "$H04_ROOT"
CARGO_BUILD_JOBS=2 cargo build --locked --release -p slime-cli
export SLIME="$PWD/target/release/slime"
export LEAN_NUM_THREADS=1
nice -n 12 bash formal/semantics/run_proof.sh
python3 -B formal/semantics/campaign.py --blocks "$OUT/blocks" \
  --interpreter "$OUT/interp.json" --unique "$OUT/uniqueness.json" \
  --slime "$SLIME" --json-out "$OUT/verified.json"
```

The measured runs used the component commands in this script, with
the independent interpreter, Lean, H04, H07, controls and bulk work
scheduled separately. The 10,000 Slime rejection checks also ran
separately. H04 reductions model the observations of the pinned
examples. They do not replace execution of the original programs
or model general host providers. The hand and sampled trap suites
remain separate from the non-trapping million. The integrator owns
workspace CI, historical failures and release qualification.

---

## Historical submission before the current review

The earlier results and limits below are retained for comparison.
The current handoff above supersedes their status and coverage claims.

**Status:** resubmitted for independent review after reviewer hemlock's
return.  **Work branch:**
`v0.1.0/work/H03-write-down-exactly-what-a-slime-program` (base
`v0.1.0/next`).
**Commits on this branch:**
- `bbfe7bb138407f3090f3a0b06fa4170e73d4a8eb` — Core Slime interpreter,
  checker, Lean rules and initial proof harness.
- `52594de9...` — failing regression tests added first for task capture and
  declared effect uses (see `results/failing-first.json`).
- `e17028dfa6ab4e67c2a50219e167cb277ff9fbd4` — fixes for task captures,
  declared `uses`, Lean evaluator scope state, generator uniqueness, H04
  TOML bridge and report/run harness.
- This evidence commit records all final reruns.
**Base compiler revision:** `b71417c030327348e55ed2d733eb75e1fa88218d`
(`v0.1.0/next` when H03 started; `formal/semantics/` is new and changes no
compiler source).

## Machine and tools

- macOS ARM64 (Apple silicon), host date 2026-12-29.
- Rust 1.99.1 (`rustc 1.99.1 (58cf8f9c0 2026-10-13)`), CLI built with
  `cargo build --locked --release -p slime-cli` and the builder environment
  setting `CARGO_TARGET_DIR` on the external build disk (build took 9m59
  this round).
- LLVM/Clang/LLD 23.1.8, Node v25.6.1, Python 3.14.6, Lean 4.33.1
  (`Lean (version 4.33.1, arm64-apple-darwin24.6.0, commit
  819816b2e0a3bf405af45ae5c7af2491d8f5bee6, Release)`, core library only;
  no Mathlib, no installation).
- Built CLI: SHA-256
  `008247c073305b19be2add0321bd2f69328f6d9fdafbab9ec5e9ec7405f187c6`,
  32,828,496 bytes.  Rebuilt deterministically from the same base source.
  All Slime checks and backend measurements below use this exact binary;
  the Core interpreter, oracle, generator and Lean bridge use no compiler
  code.

## Reviewer findings and fixes

### 1. Task children reading an outer `Buf` owner

The reviewer's example and variants now work end to end:

- `tests/hand/tasks_outer_len.core` — exact reviewer example
  (`(fn mk () -> Buf (buf))`, probe `let v (call mk)` then
  `(tasks (spawn (len v)))`), Core interpreter value 0, VM/JIT/native/Wasm
  value 0.
- `tests/hand/tasks_outer_get.core` — child `len` and `get` on an outer
  immutable `Buf` (including a `Buf` returned through a `Let`/`move`).
- `tests/hand/tasks_outer_view.core` — child creates `(view v)` and reads it.
- `tests/hand/tasks_outer_helper.core` — child passes outer `Buf` to a
  read-only helper.
- `tests/hand/tasks_outer_mutate.core` — mutable owner read in children,
  parent push after join.

Translator changes (`slime_translate.py`):
- Read-only `Buf` parameters translate to `[i32]` slice views (calling with
  a `Vec<i32>` still works through Slime's coercion; `(view x)` on a slice
  parameter emits the slice directly).  Helper calls in tasks therefore pass
  a safe slice view instead of owning a `Vec`.
- Before each `tasks` statement, every outer `Buf` binding read (never
  moved or mutated) by a child gets a pre-tasks shared alias
  `let __core_cap_N_bid: [i32] = v.as_slice()`; child `len/get/view` and
  read-helper arguments use that alias.  Children that move or mutate an
  outer binding are not aliased, so the existing rejected fixtures still
  produce the expected `E0421`/`E0409` diagnostics.
- Aliasing is keyed by resolved Core binding ids, so shadowed locals and
  nested tasks are handled correctly.

The generator (`gen_tasks`) now has an `outer_buf` mode covering child
`len`, child `get`, child-created view, read-helper call and outer scalar
combination on an immutable owner.

### 2. `C0302` and declared `uses` in translation

- Explicit empty `(uses)` now translates to `uses { }` on a `pub fn`, so
  Slime reports `E0315` for the underdeclared private helper instead of
  inferring effects and accepting it.
- Functions with any explicit `(uses ...)` (including empty) are emitted
  `pub fn` in Slime so the declared boundary rule is checked; functions
  without an explicit row stay private and infer as before.
- `Emitter.scan` sets `need_clock` when a function declares `(uses Clock)`,
  not only when a literal `(clock)` node exists.  The probe receives
  `with { Clock.Fixed(0.25f32) }` in the accepted declared-only case.
- New hand fixtures:
  - `tests/hand/uses_declared_clock.core` (accepted, value 1 on all four
    backends);
  - `tests/reject/uses_underdeclared.core` (Core `C0302`, Slime `E0315`).
- Generator covers both: `gen_effects` has a declared-only variant with no
  literal Clock node (tag `declared_uses`), and reject mode has a new
  `underdeclared_uses` variant (`C0302`/`E0315`).
- One diagnostic mapping changed for a rejected case: moving a read-only
  `Buf` parameter (now a slice view) is refused by Slime as `E0301` type
  mismatch instead of `E_MOVE_OUT_OF_BORROW`; `C0104` now documents this
  alternative (`tests/reject/move_borrowed_param.core`, features row
  `core.reject.move_borrowed`).  It remains a rejection.

### 3. Lean evaluator agreement

The new outer-owner task fixtures exposed a state-loss bug in
`lean/Eval.lean`: `popOutcome` discarded the state returned by a `let` body,
which freed a returned `Buf` too early and made task children report
`TaskPanic`.  `popOutcome` now pops the lexical scope of the actual outcome
state.  Lean agreement now covers **1,022 cases** (all 22 hand fixtures + 1,000
generated programs) with zero failures, and `CoreSlime.lean` still has no
`sorry`, `admit` or axioms.

### 4. H04 bridge against the actual schema

`h04_bridge.py` now:
- parses H04's actual `conformance/table.toml` TOML schema
  (`schema = "slime-conformance-table/1"`, `[[rows]]` with `kind`,
  `spec`, `[rows.cells.*]`), using Python's standard `tomllib`;
- supports `--table` for dry runs and `--strict` for CI;
- uses an explicit `h04_map.json` (H04 row id → Core Slime row ids);
- reports `present`, `schema`, `rows`, `feature_rows`, `library_rows`,
  `cells`, `mapped_rows`, `unmapped_rows`, samples of unmapped rows, parse
  errors and `complete=false`; it no longer reports success when the table
  is absent or has no parsed rows.

Results in `results/`:
- `h04-absent.json`: `conformance/table.toml` is absent on this base;
  `present=false`, `status="waiting_for_H04"`, `complete=false`.
- `h04-sample.json`: local schema fixture with 2 rows / 8 cells; parser
  reports 1 mapped (`feature.ownership_move_copy`), 1 unmapped library row,
  `complete=false`.
- `h04-dryrun-330bdd0.json`: dry run against H04 work-branch snapshot
  `330bdd0b` (H04 itself is returned/in rework and **not accepted**; its
  branch is not on our base).  It parses 1,048 rows (70 feature, 978
  library), 4,192 cells, schema `slime-conformance-table/1`, maps 9 feature
  rows, leaves 1,039 rows unmapped (61 feature, 978 library),
  `complete=false`, `status="incomplete_unmapped_rows"`.  No row is
  silently counted as mapped.

What remains: H04 must be accepted (or its reworked table made the base
input) and remaining H04 rows mapped before the H03 "every H04 row
translates to Core Slime" finished-when check can pass.  The parser,
schema validation, mapping table and explicit failure report are ready.

### 5. Historical wrapper-only uniqueness claim

Every generated program (accept and reject) has an AST wrapper:
`(let __core_seed <seed> (add <probe-body> (sub __core_seed __core_seed)))`.
The seed literal is unique for seeds `0..1,100,000`, so a hash of the
wrapped program cannot detect repeated generated bodies. The original
probe body still runs first, preserving trap order and values. The
following old result is retained as a failing control. The canonical
audit above supersedes its diversity claim.

- `results/uniqueness.json`: 1,100,000/1,100,000 rendered ASTs have unique
  SHA-256-based blake2b digests, **0 duplicates**, 56.805 s on 6 workers.
- The regression specifically covers seeds 0–19,999 (previously 226
  duplicate ASTs): 0 duplicates.

### 6. Backend coverage and measured bottleneck

`runner.py bulk-backend` partitions a seed range across worker processes,
regenerates every non-trapping value program, translates batches of 1,000
into one Slime module with the batch digest probe, runs the backend, and
deletes temporary sources.  Results are linked to the exact CLI SHA-256
above:

| Backend | Seeds scanned | Non-trap value programs agreed | Batches | Workers | Wall | Throughput |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| VM (`bulk-vm.json`) | 1,100,000 | **1,034,302** | 1,038 | 6 | 243.441 s | 0.235 ms/program |
| JIT (`bulk-jit.json`) | 20,000 | **18,845** | 20 | 4 | 84.940 s | 4.51 ms/program |
| native (`bulk-native.json`) | 20,000 | **18,845** | 20 | 4 | 92.956 s | 4.93 ms/program |
| Wasm (`bulk-wasm.json`) | 20,000 | **18,845** | 20 | 4 | 590.048 s | 31.3 ms/program |

All batches returned their exact expected digest.  The interpreter suite was
run on the same seed range: seeds 0–999,999 (`interp.json`, 1,000,000
checked) plus seeds 1,000,000–1,099,999 (`interp-extra.json`, 100,000
checked), so every program in the VM seed range was also compared with the
independent oracle through the interpreter (1,100,000 total interpreter
agreements, zero mismatches).

Exact measured bottleneck: the 1,000-case batch compile cost on this host
under the shared builder load is ~4.5 ms/program JIT, ~4.9 ms/program
native and ~31 ms/program Wasm wall with 4 workers.  Extrapolating the
measured throughput to one million distinct programs gives ~75 minutes JIT,
~82 minutes native and ~8.7 hours Wasm (before trap isolation).  VM is
~0.235 ms/program and all 1,034,302 non-trapping value programs in the
1.1M seed range were run on VM.  Trapping programs cannot share a batch
because a Slime trap terminates the process; 2 programs per trap kind ×
5 kinds × 4 backends were run isolated (40/40 rows), in addition to hand
trap programs on all four engines.  This is the exact reason the full
million was not compiled through native/Wasm; the target is not lowered
and the bottleneck is measured rather than assumed.

## Commands and final results

From the worktree root after sourcing the builder environment
(`CARGO_TARGET_DIR` and LLVM on `PATH`; `SLIME="$CARGO_TARGET_DIR/release/slime"`):

```sh
cargo build --locked --release -p slime-cli
python3 formal/semantics/runner.py controls --json-out "$OUT/controls.json"
python3 formal/semantics/runner.py hand --slime "$SLIME" --out "$OUT/hand" \
  --json-out "$OUT/hand.json"
python3 formal/semantics/runner.py uniqueness --count 1100000 --workers 6 \
  --json-out "$OUT/uniqueness.json"
python3 formal/semantics/runner.py generated --out "$OUT/interp" \
  --count 1000000 --workers 4 --seed-start 0 --json-out "$OUT/interp.json"
python3 formal/semantics/runner.py generated --out "$OUT/interp-extra" \
  --count 100000 --workers 4 --seed-start 1000000 --json-out "$OUT/interp-extra.json"
python3 formal/semantics/runner.py generated --mode reject --count 10000 \
  --workers 4 --out "$OUT/reject" --json-out "$OUT/reject.json"
python3 formal/semantics/runner.py bulk-backend --slime "$SLIME" --backend vm \
  --seed-start 0 --seed-end 1100000 --batch-size 1000 --workers 6 \
  --out "$OUT/bulk-vm" --json-out "$OUT/bulk-vm.json"
for B in jit native wasm; do
  python3 formal/semantics/runner.py bulk-backend --slime "$SLIME" --backend "$B" \
    --seed-start 0 --seed-end 20000 --batch-size 1000 --workers 4 \
    --out "$OUT/bulk-$B" --json-out "$OUT/bulk-$B.json"
done
python3 formal/semantics/runner.py generated --slime "$SLIME" --out "$OUT/traps" \
  --count 0 --backend-cases 0 --trap-per-kind 2 --reject-slime-samples 150 \
  --json-out "$OUT/traps-rejects.json"
python3 formal/semantics/lean_bridge.py verify --include-hand --generated 1000 \
  --work-dir "$OUT/lean_work" --json-out "$OUT/lean.json"
python3 formal/semantics/h04_bridge.py --json-out "$OUT/h04-absent.json"
python3 formal/semantics/h04_bridge.py --table conformance/table.toml \
  --json-out "$OUT/h04-absent.json" # present only after H04 lands
bash formal/semantics/run_proof.sh   # reproduces the same sequence
```

Final result files are in `docs/v0.1.0/evidence/orders/H03/results/` with
full SHA-256 checksums in `results/SHA256SUMS`; none contain host paths.

| Result | Observed result | Wall time |
| --- | --- | ---: |
| `controls.json` | 8/8 controls pass | — |
| `hand.json` | **158/158 rows pass**: 22 hand value/trap cases × (Core, Slime check, VM, JIT, native, Wasm) + 13 reject × (Core + Slime check) | 39.204 s |
| `uniqueness.json` | **1,100,000 rendered ASTs, 1,100,000 unique, 0 duplicates** | 56.805 s |
| `interp.json` | **1,000,000/1,000,000** generated programs agree with independent oracle/interpreter; 0 mismatches; digest `a104366f469e592a502120d1f82ae9a7` | 193.154 s (4 workers, concurrent load) |
| `interp-extra.json` | **100,000/100,000** extra seeds agree; 0 mismatches; digest `db82b9239d09490764bb12ec11eb5a45` | 13.489 s |
| `reject.json` | **10,000/10,000** generated rejects caught by Core checker in expected families; 16 variants × 625; `C0302` present 625 times | 1.573 s |
| `bulk-vm.json` | **1,034,302** non-trap value programs from 1.1M seeds agree on VM, 1,038/1,038 batches | 243.441 s |
| `bulk-jit.json` | **18,845** value programs agree on JIT, 20/20 batches | 84.940 s |
| `bulk-native.json` | **18,845** value programs agree on native, 20/20 batches | 92.956 s |
| `bulk-wasm.json` | **18,845** value programs agree on Wasm, 20/20 batches | 590.048 s |
| `traps-rejects.json` | 10 generated trap programs × 4 backends = 40/40 rows; 150/150 generated reject samples rejected by Slime with expected families | 13.221 s |
| `lean.json` | **1,022/1,022** Lean evaluator agreements (22 hand + 1,000 generated); 0 failures; no `sorry` | 58.791 s |
| `h04-absent.json` | H04 table absent: `present=false`, `status="waiting_for_H04"`, `complete=false` | — |
| `h04-dryrun-330bdd0.json` | H04 branch snapshot (not accepted): 1,048 rows, 4,192 cells parsed; 9 mapped, 1,039 unmapped; `complete=false` | — |
| `h04-sample.json` | Local schema fixture: 2 rows, 8 cells parsed; 1 mapped, 1 unmapped; `complete=false` | — |
| `failing-first.json` | Before fixes (commit `52594de9`): 6 failures — `tasks_outer_len` Slime `E0323`; `uses_declared_clock` Slime `E0315`; `reject/uses_underdeclared` Slime rc 0 (false accept); three `mk2` `C0104` returned-Buf checker faults | pre-fix baseline |

The interpreter corpus distribution (seeds 0–999,999) is preserved in
`interp.json`: pure 279,357; views 180,076; moves 160,450; tasks 129,974;
effects 100,598; mixed 89,809; trap 59,736; status value 940,230, trap
59,770 (TaskPanic 10,057; Overflow 20,016; AssertFailed 9,765; DivByZero
9,912; Bounds 10,020).

### Controls (failing and passing)

`controls.json`: 8/8 pass.  Passing: literal hand answer 30, arithmetic
oracle overflow control.  Failing controls: wrong expected value and missing
expected trap are rejected by the comparator; unchecked execution of
use-after-move, stale-view-after-mutation, stale-view-after-move and
write-through-shared-view programs traps (`UseAfterMove`, `StaleView`,
`StaleView`, `Exclusivity`) while the static checker rejects them.
`uniqueness.json` adds the 0-duplicate regression; `failing-first.json`
records the pre-fix failures.

## Before vs after

- **Before reviewer return / before fixes:** 22 hand cases were added in
  commit `52594de9`; `failing-first.json` shows the exact mismatches:
  task children reading an outer `Buf` translated to direct owned captures
  (`E0323`), declared-only `uses Clock` failed to wrap the provider
  (`E0315`), and an explicit empty `uses` was dropped so Slime accepted a
  program Core rejected (`C0302`).  Three new `mk2` fixtures also exposed
  a Core checker `produces_owned` gap for `Let`/`Do` returning a moved
  `Buf`.
- **After fixes (`e17028df` + this evidence commit):** all 158 hand rows
  pass on Core and all four backends; 10,000 generated rejects pass;
  1,100,000 unique rendered programs; 1.1M interpreter/oracle agreements;
  1,034,302 VM value-program agreements and 18,845 each on JIT/native/Wasm;
  Lean 1,022/1,022 with scope-state fix; H04 bridge parsed the real TOML
  schema and reports the open mapping honestly.

## Costs

- Build CLI: 9m59 (cargo release, shared disk).  No compiler changes.
- Final runs: hand 39.2 s; uniqueness 56.8 s; interpreter 1M 193.2 s plus
  extra 100k 13.5 s; reject-core 1.6 s; VM bulk 243.4 s; JIT bulk 84.9 s;
  native bulk 93.0 s; Wasm bulk 590.0 s; traps/reject samples 13.2 s;
  Lean 58.8 s (including compiling Lean sources/cases once).  Peak memory
  was not instrumented; generator workers held one 1,000-case batch each.

## What is still not true / open items

1. **H04 finished-when check is open.**  H04 was returned for rework and is
   not accepted on `v0.1.0/next`; its `conformance/table.toml` is absent on
   this base.  `h04_bridge.py` now parses the real
   `slime-conformance-table/1` schema and reports absent tables as
   `complete=false`, and on the remote H04 work snapshot
   `330bdd0b` parses 1,048 rows / 4,192 cells with 9 mapped and 1,039
   unmapped.  Completing the row-by-row mapping requires H04 to be accepted
   and `h04_map.json` extended; no rows are silently claimed mapped.
2. **Generated backend scale.**  One million generated programs (plus
   100,000 additional seeds) were checked through the interpreter/oracle;
   1,034,302 non-trap value programs were run on VM; 18,845 value programs
   were run on each of JIT, native and Wasm; traps were isolated and sampled
   (10 programs × 4 backends) because each trap terminates its process.
   The full one-million distinct programs were not compiled through
   JIT/native/Wasm; measured per-program batch costs and extrapolated hours
   are above.  GPU is not applicable to Core Slime v1.
3. **Lean proof scope.**  `CoreSlime.lean` proves the arithmetic, move,
   view invalidation, loan, effect-subset and task-scope lemmas with no
   `sorry`; `Eval.lean` agrees on 1,022 cases.  Full progress/preservation,
   extracted checker and 10M planted-error comparison remain C02 work.
4. **Core Slime v1 scope/approximations.**  Excludes closures,
   generics/traits, collections beyond owned `Buf`, GPU, and blocking
   channel/task interleavings.  Loan checking uses conservative
   source-order path-insensitive intervals.  Tasks use a sequential
   deterministic join model with order-independent sums.  Returned views
   require a direct `(from p)` parameter view.  Read-only `Buf` parameters
   translate to Slice `[i32]` views, so an invalid move of one is refused as
   `E0301` rather than `E_MOVE_OUT_OF_BORROW` (still a rejection).
   Wasm reports traps as generic `unreachable`, so trap kind comparison is
   exact on VM/JIT/native and occurrence-only on Wasm.  `Clock` is the
   only effect operation.
5. **A01/A03/A34 selection.**  A01: no compiler difference appeared in the
   exercised Core Slime corpus; this is not a full rerun of audit failures.
   A03: 1.1M unique generated interpreter/oracle agreements (1M primary +
   100k extra), 1,034,302 VM value-program agreements, 18,845 each on
   JIT/native/Wasm, 10,000 generated rejects plus 150 Slime-checked samples,
   and all hand fixtures on all engines; not 100,000 programs through every
   engine.  A34: zero unproved steps in the stated Lean lemmas and no
   `sorry`, but the full ownership proof/extraction is H03→C02.
