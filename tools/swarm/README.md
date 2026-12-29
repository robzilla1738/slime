# Swarm merge queue and shared-file writer

Tools in this directory implement the busy-swarm machinery requested by order
H01 on top of the existing assignment ledger and claim rules in
`docs/v0.1.0/swarm.py`. They use only the Python standard library and real
`git`, Cargo and Slime commands. The queue needs Git 2.38 or newer for
`git merge-tree --write-tree`.

## Files

| Path | Purpose |
| --- | --- |
| `merge_queue.py` | Serialized, crash-safe merge queue with rebase, gate, one-at-a-time landing, automatic batch bisection and owner failure hand-off |
| `shared_files.py` | Deterministic writer for Rust module lists, Cargo workspace members, `Cargo.lock` and `slime.lock` |
| `simulate.py` | 200-agent discrete-event simulation using the real `swarm.py` activation/claim/accept rules, real git objects and the real queue and writer |
| `controls.py` | Failing controls (deliberately broken queue/claims must be caught) and passing control |
| `tests/` | `unittest` suite covering every path above |

## Merge queue

```sh
python3 tools/swarm/merge_queue.py --repo "$REPO" --base v0.1.0/integration \
  --gate "bash tools/ci.sh" --remote origin process
python3 tools/swarm/merge_queue.py --repo "$REPO" enqueue \
  --order H08 --owner alice --branch v0.1.0/work/H08-... --commit SHA \
  --base v0.1.0/integration --requests request.json
python3 tools/swarm/merge_queue.py --repo "$REPO" status --json
python3 tools/swarm/merge_queue.py --repo "$REPO" failures --owner alice --json
python3 tools/swarm/merge_queue.py --repo "$REPO" acknowledge ENTRY_ID
```

Behavior:

- One queue lock (`fcntl.flock` on `<git-common-dir>/swarm-queue/queue.lock`)
  serializes all state changes and processing; a killed process releases it.
- State lives in `<git-common-dir>/swarm-queue/state.json` and is written with
  `fsync` + atomic replace. Entries are `queued`, `landing`, `landed` or
  `failed`.
- For each queued entry, the queue applies the candidate branch's diff from
  its merge base onto the latest base branch with `git merge-tree --write-tree`
  (a conflict is reported as stage `rebase-conflict`), applies declarative
  shared-file requests (`SharedFileWriter`) on the resulting tree, and commits
  it on top of the base. This is the rebased merged result.
- The configured gate runs inside a scratch worktree on the exact tree being
  tested. The gate's tree result is cached by tree SHA. Every batch prefix is
  also gated so every landed commit's tree is green before it reaches the base.
- A red batch is bisected with delta debugging over the gate result. The
  smallest failing subset is found, its last entry in queue order is blamed
  (for a one-entry failure, that entry; for an interaction, the change that
  introduced the red combination), and a failure report with the gate log tail
  and interacting order IDs is stored and handed to the owner. The rest of the
  batch continues; `queue.failures(owner=...)` returns pending reports until
  acknowledged. The queue does not impersonate the independent reviewer: the
  coordinator/reviewer uses the report to run `swarm.py return` and notify the
  owner, as the simulation does.
- Landing is one entry at a time via compare-and-swap on the base ref (local
  `update-ref` with expected old value, or fast-forward `git push` when
  `--remote` is set; a rejected push refreshes the base and retries the batch).
  A moved base causes a re-queue, never a force push.
- Landing commits are merge commits whose tree is the gated rebased tree, whose
  first parent is the previous base tip (linear first-parent history) and whose
  second parent is the submitted commit. This preserves the submitted commit
  for the assignment ledger's non-squash acceptance rule while still landing
  the rebased tree. Every landing commit carries `Swarm-Queue-Entry: <id>`.
- If the process dies between updating the base ref and saving state, the next
  run scans the base branch for the entry marker of `landing` entries and marks
  the landing recovered without duplicating it. Orphan scratch worktrees left
  by a crash are removed on the next run.
- Gate commands get the parent environment plus optional `gate_env`; a timeout
  kills the gate's process group and hands a `gate` failure back to the owner.

## Shared-file writer

Orders do not edit shared registration lists or lock files by hand. They attach
a JSON request to a queue entry (`--requests FILE`) or call:

```sh
python3 tools/swarm/shared_files.py apply --worktree "$REPO" --request request.json
```

Supported operations (all idempotent and transactional):

- `add_mod` / `remove_mod`: sorted Rust top-level module declaration in
  `lib.rs`, `mod.rs` or `main.rs`; preserves attached attributes/doc comments,
  refuses visibility conflicts and requires the module source to exist.
- `add_workspace_member` / `remove_workspace_member`: sorted `[workspace]
  members` in a `Cargo.toml`, preserving single-line or multiline style and
  validating the result with `tomllib`.
- `refresh_cargo_lock`: runs real `cargo metadata --format-version 1` to
  regenerate `Cargo.lock`.
- `refresh_slime_lock`: runs real `slime build <package> --lib --out <tmp>` to
  regenerate `slime.lock`.

On any error every file touched by the request is restored to its previous
contents. Queue application happens under the queue lock on top of the latest
base tree so concurrent orders never conflict over shared files.

## Simulation proof

```sh
python3 tools/swarm/simulate.py --agents 200 --seed 20261228 --orders 30 --plan random
python3 tools/swarm/simulate.py --agents 200 --seed 20261228 --orders 12 --plan random --json
```

The simulator drives 200 agents against real git repositories and the actual
`docs/v0.1.0/swarm.py` `act`/`check_state`/`overlap`/`pick`/`allowed` rule code.
Ledger JSON transport is an in-memory replica of the same state schema (so the
200-agent schedule is deterministic and fast); a separate test exercises the
real git ledger transport with `MergeQueue` landing and `swarm.py accept`, and
every queue landing and base update is real git. The random plan generator
creates dense random lock and path overlaps and a dependency DAG. The schedule
includes random claims, crashes before prepare/after prepare/after submit,
abandoned claims, claim expiry, stale branches, injected gate-failing commits,
shared writer requests and a real gate script.

An independent verifier checks after every event and at the end:

- no two live (non-expired) claims overlap by lock or path prefix;
- every handed-out claim was ready (all prerequisites accepted/provisional) and
  not done/in review;
- every commit ever added to the first-parent history of each base branch is
  extracted and passes the gate command (no red main line);
- base updates are fast-forwards (no history rewrite);
- every injected defect is reported to the right owner with no green commit
  blamed, and every failure is handed to its owner and eventually fixed.

Finished condition: zero violations, all orders accepted, and every required
scenario category exercised.

## Controls

```sh
python3 tools/swarm/controls.py all
python3 tools/swarm/controls.py broken-queue-no-gate
python3 tools/swarm/controls.py broken-overlap
python3 tools/swarm/controls.py broken-unready
python3 tools/swarm/controls.py valid
```

`broken-queue-no-gate` swaps in a queue that skips the gate; the independent
verifier must catch red first-parent commits on the main line. `broken-overlap`
and `broken-unready` feed deliberately invalid ledger states to the independent
claim/readiness verifier and must be caught. `valid` is the passing control.

## Tests

```sh
python3 -m unittest discover -s tools/swarm/tests -v
```

The suite includes real-git queue tests (rebase, gate, bisection, interaction
bisection, conflict hand-off, moved base, marker crash recovery, kill -9 during
gate, timeout, concurrent processors), shared writer tests including a real
Cargo lock regeneration, the 200-agent simulation test, a real `swarm.py` git
ledger acceptance test, and the control tests.

The real `slime.lock` regeneration path needs a built Slime binary and is
checked separately:

```sh
python3 tools/swarm/tests/check_slime_lock.py target/release/slime
```
