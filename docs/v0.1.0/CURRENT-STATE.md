# v0.1.0 handoff: repaired base awaiting R19 qualification

This is the current checkpoint for agents resuming the roadmap. [START-HERE.md](START-HERE.md) explains the workflow, [ROADMAP.md](ROADMAP.md) and [INDEX.md](INDEX.md) define the work, and the remote `v0.1.0/ledger` branch records claims and acceptances. Read the [R19 diagnostic handoff](R19-HANDOFF.md) before taking over qualification.

## Branch and ledger checkpoint

On 2026-12-29, the repaired code tip of `v0.1.0/integration` was `da4e2773b6bac205cdc8b8e07aa64e386aaa518c`, `v0.1.0/next` was `c009ebe90f6ead26815e8a76cae200d5e6cbf6f1`, and the ledger was `dfa602aa92b970a5545078ce775f9ad6c079eaaa`. The ledger showed **32 of 177 orders accepted**, five accepted with open checks, no active claims and **R19 as the sole ready order**. R19 is **not accepted**. Its [draft PR 48](https://github.com/robzilla1738/slime/pull/48) at `8ce074e0920282d8a499ca39f74b3053536fbea9` holds the diagnostic candidate and [R19 evidence](https://github.com/robzilla1738/slime/blob/8ce074e0920282d8a499ca39f74b3053536fbea9/docs/v0.1.0/evidence/orders/R19/README.md); no complete same-commit qualification or reviewer merge has occurred. Run `swarm.py status` for the live state before assigning work.

The repaired base is on `v0.1.0/integration`. Work accepted in parallel on `v0.1.0/next` joins only after R19's review. Neither branch is `main`; no release, tag or publication has occurred. This team claimed no post-R19 order.

## Qualification and open checks

R19 still needs complete Linux, macOS ARM64, macOS Intel and Windows CI on one accepted merge commit, three times on each system, plus sustained Linux, fault and installer qualification. Windows diagnostics recorded 237 passed and 21 failed test lines before a channel wait stopped progress; those runs were cancelled and do not qualify. The causes, fixes awaiting hosted verification, and resume commands are in [R19-HANDOFF.md](R19-HANDOFF.md).

R18 remains accepted with an open 2% check-latency target: Dispatch measured 16.67 ms against a 15.6468 ms cap, and Shop measured 25.205 ms against a 21.4302 ms cap. These are measured misses, not relaxed limits. See [R18 evidence](evidence/orders/R18/README.md) and the ledger before treating performance as green.

Other accepted orders still have named open checks in the ledger:

- **R02:** The original 1,167 ownership cases and everyday task inputs, if the owner still has them. The rebuilt corpus is scored separately.
- **R12:** Physical keyboard paste and typing with a second input language on a Mac.
- **E01:** Physical graphics runs for NVIDIA, AMD, Intel, Qualcomm and ARM; only Apple M1 Pro has been measured.
- **E08:** A second GPU host and discrete or non-Apple GPU class.

These are open checks, not passing results. Use `swarm.py status` for their current exact wording and any subsequent owner decisions.

## Resume the swarm

Start from a fresh checkout of `v0.1.0/integration`. Read [AGENTS.md](../../AGENTS.md), the [start page](START-HERE.md), and the [R19 diagnostic handoff](R19-HANDOFF.md). Then run:

```sh
git fetch origin
python3 docs/v0.1.0/swarm.py verify
python3 docs/v0.1.0/swarm.py status
python3 docs/v0.1.0/swarm.py batch
```

Claim only an order printed by `batch`. Use the order's brief and scorecard rows. Before submission, commit, fetch and merge the newest `v0.1.0/integration` or `v0.1.0/next` into the work branch. Put exact commands in a fenced code block in each evidence page. Reviewers pull first, add independent cases only as new files inside a tests folder, and accept using the exact merge commit. Return an order if any other code needs a change. After R19 acceptance, join `next` into `integration` and run the whole gate as [AGENTS.md](../../AGENTS.md) requires. The remaining roadmap belongs to the next agent team.
