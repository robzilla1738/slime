# Resume the Slime v0.1.0 swarm

Read [AGENTS.md](../../AGENTS.md) and the [current handoff](HANDOFF.md) on `v0.1.0/development`. The [feature tracker](FEATURES.md) and [qualification backlog](QUALIFICATION-BACKLOG.md) answer different questions. Check the live ledger before taking work.

**One plan, one line of work.** v0.1.0 starts from [cdc18ee3](https://github.com/robzilla1738/slime/commit/cdc18ee3c36aed33e01f7665327025b71faa9d04), the head of `v0.0.10/integration`. Everything planned as 0.0.10 is stage 1 here, and there is no separate 0.0.10 release. No release, tag, distribution or outside message is authorized by this plan.

- **The plan:** [roadmap](ROADMAP.md), [all 177 orders](INDEX.md) and [scorecard](SCORECARD.md)
- **Why it looks this way:** [product brief](VISION.md), [coverage check](COVERAGE.md) and [what changed in the merge](CHANGES.md)
- **For the project owner:** [prompt for the swarm](PROMPT.md) and [what needs people, hardware or money](OWNER-LIST.md)
- **Original baseline** · [the audit](evidence/0.0.10/README.md)

## The coordinator's loop

Run these from the repository root. Python 3.11 and Git 2.38 or newer are enough.

```sh
python3 docs/v0.1.0/swarm.py verify
python3 docs/v0.1.0/swarm.py status
python3 docs/v0.1.0/swarm.py batch     # orders that can run side by side now
```

1. **Check paused work first.** The default batch uses broad reservations and can be empty while explicit claims fit. Use the [verified scopes](HANDOFF.md#resume-these-three-in-parallel) to resume existing orders. Run independent work in parallel with about one builder per four cores and 15 GB free per builder. Reserve reviewer capacity.
2. **Keep one repository.** Give each worker a fixed name and one isolated worktree with a separate build directory. Keep the coordinator on development. Claim through `swarm.py`, use the assigned branch and base, and preserve existing checkpoint commits.
3. **Send each submitted order to a reviewer** with a different name. The best reviewer has never seen the author's reasoning.
4. **Merge one accepted change at a time** into the branch the tool names. Wait for its checks before the next.
5. **Look at `status` after each merge.** Free claims that expired, reuse their branch, and hand out what just opened.
6. **Never wait on one order.** If something is stuck, record why with `release --reason`, move the agent on and come back with a fresh one.
7. **Keep going** until `status` prints `FINISHED` or `AGENTS FINISHED`.

**After an interruption**, fetch the branch tips, check the live ledger and read the latest checkpoint evidence. Preserve every acceptance gate. Use focused checks for intermediate changes and reserve exhaustive verification for major integrations and final stabilization.

### Historical first-hour sequence

- **Freeze and judge.** [R01](work/R01.md) records the baseline and checks. [R02](work/R02.md) owns the failure corpus. [Q01](work/Q01.md) registers comparisons and [F01](work/F01.md) the product's expected answers. Give these to agents that won't build.
- **Protect data.** [R03](work/R03.md) follows views through writes and moves. [R04](work/R04.md) fixes valid reborrows. [R05](work/R05.md) keeps temporary text alive. [R07](work/R07.md) handles rejected database rows. [R12](work/R12.md) protects documents.
- **Restore programs and progress.** [R06](work/R06.md), [R08](work/R08.md) and [R09](work/R09.md) repair HTTP and the native and JIT stalls.
- **Repair the rest.** [R11](work/R11.md) numbers and printing, [R13](work/R13.md) the editor, [R14](work/R14.md) and [R15](work/R15.md) named failures and packages, [R16](work/R16.md) network delays, [R17](work/R17.md) silent syntax errors and [D01](work/D01.md) slow sorting. [R10](work/R10.md) and [R18](work/R18.md) follow.
- **Freeze the exam.** [H05](work/H05.md) must be frozen before R19 can pass.
- **Beside them,** the groundwork H01 to H04, H06 and H07 and the nine experiments E01 to E09 run on `v0.1.0/next`.
- **Then [R19](work/R19.md)** qualifies the repaired base. Feature work starts from there.

## One order

For a paused order, use the [scoped claim and worktree instructions](HANDOFF.md#resume-these-three-in-parallel). For a fresh order, claim it first, then read the printed branch and base. Continue an existing branch whenever one is available. Run the following submission steps in that order's worktree after committing the implementation and fenced evidence. This example uses G08 and its assigned integration base.

```fish
git fetch origin
git merge origin/v0.1.0/integration
# Check the combined change and resolve any conflicts before pushing.
git push -u origin HEAD
# Open or update the order PR into the assigned base before submission.
python3 -B docs/v0.1.0/swarm.py submit G08 --agent resume-g08 --commit HEAD --evidence docs/v0.1.0/evidence/orders/G08/README.md
```

`claim` prints the exact branch name and where to start from. `submit` checks that the commit is pushed, that the evidence file is in it and that every changed file belongs to the claim. A claim lasts 12 hours. `renew` extends it, and an expired one can be taken over.

**If the brief is too big for one agent,** split it by backend, system or fixture inside the claimed files. The order stays open until every part has evidence.

## One review

Pull the submitted branch in a clean worktree. Add cases only as new files in a `tests` directory. Return any other changes to the author. The following commands illustrate the two alternative decisions. Use only the one that applies.

```sh
git pull --ff-only
# Verify independently. Accept only after the actual merge reaches the assigned base.
python3 docs/v0.1.0/swarm.py accept G08 --reviewer cedar --commit MERGED-COMMIT --evidence docs/v0.1.0/evidence/orders/G08/README.md
# Or return the order instead of merging it.
python3 docs/v0.1.0/swarm.py return G08 --reviewer cedar --reason "Describe the failing case and include the evidence revision"
```

`accept` refuses an author who reviews their own work, a commit that isn't in the base branch and a merge that holds anything beyond the submitted work and the reviewer's new test files.

| Situation | What to do |
| --- | --- |
| All proof passed | `accept` |
| Only a named check for people, hardware or money is missing | `accept --open "iPhone run"`. It unlocks other work, never counts as passed and lands on the owner's list |
| A target was really tried and missed | `accept --missed "A27: 14 ms, target 10 ms" --second birch`. Two reviewers must agree that the attempt was honest. The target stays and the project owner decides |
| A proof is wrong or missing | `return` with the reason |
| Something accepted broke | `reopen --reason`. Orders built on it reopen too |
| The missing check was done later | `close --reviewer --evidence` |
| The project owner decided on a missed target | `close --reviewer --evidence --decision "their own words, and where they wrote them"` |

## When status says STUCK

Nothing runs, nothing waits for review and nothing can start, yet the plan isn't finished.

1. Run `verify`. If it fails, the last change to the plan broke it. Undo that change in its own pull request.
2. Run `ready`. An empty list means that some order is missing an acceptance. Open `show ID` for the orders after the last accepted ones and look for a prerequisite that isn't in the ledger.
3. If work was merged but never accepted, claim that order again, add its evidence in a new commit, submit it and have it reviewed.
4. If an order can't be done as written, use `accept --missed` with the evidence. Never edit the plan to get past it.
5. If none of this helps, tell the project owner which order blocks and why. Leave everything else as it is.

## Baseline commands for R01 and R02

Run each from the repository root on a clean checkout and keep the exit status and output. The starting commit has known failures, so some of these are red today.

```sh
git rev-parse HEAD
git status --short --branch
python3 docs/v0.1.0/swarm.py verify --source "$PWD"
cargo build --locked --release -p slime-cli
python3 -B docs/v0.1.0/evidence/0.0.10/check.py "$PWD/target/release/slime" "$PWD"
SLIME_ENFORCE_TIMING=0 cargo test --locked --workspace --no-fail-fast
cargo test --locked --manifest-path crates/slime-wasm/Cargo.toml
cargo clippy --locked --workspace --all-targets -- -D warnings
```

The reduced audit is a smoke test with a synthetic clipboard and doesn't prove full qualification. It exits with 1 on the starting commit. Run the strict timing checks alone on a quiet machine. Use one immutable candidate, identify every built program and preserve timeouts, retries, ignored cases and raw failures.

## When everything is done

[Q10](work/Q10.md) decides on one commit.

1. If every order is accepted, the reviewer uses `accept Q10`. `status` prints `FINISHED`.
2. If checks for people, hardware or money are still open, or a target was missed, the reviewer uses `hold Q10 --open "see OWNER-LIST.md"`. `status` prints `AGENTS FINISHED`. That is the normal end for agents alone. It passes nothing. Once the project owner's list is empty, `reopen Q10` and decide again.
3. Open **one draft pull request** from `v0.1.0/integration` to `main`. Put in it what was built, each scorecard row with its evidence, every missed target, the open checks from `swarm.py status`, known risks and how to try it. Don't merge it.
