# Start the Slime v0.1.0 swarm

**One plan, one line of work.** v0.1.0 starts from [cdc18ee3](https://github.com/robzilla1738/slime/commit/cdc18ee3c36aed33e01f7665327025b71faa9d04), the head of `v0.0.10/integration`. Everything planned as 0.0.10 is stage 1 here, and there is no separate 0.0.10 release. No release, tag, distribution or outside message is authorized by this plan.

- **Current checkpoint:** [handoff and live R19 status](CURRENT-STATE.md)
- **The plan:** [roadmap](ROADMAP.md), [all 177 orders](INDEX.md) and [scorecard](SCORECARD.md)
- **Why it looks this way:** [product brief](VISION.md), [coverage check](COVERAGE.md) and [what changed in the merge](CHANGES.md)
- **For the project owner:** [prompt for the swarm](PROMPT.md) and [what needs people, hardware or money](OWNER-LIST.md)
- **What is broken today:** [the audit](evidence/0.0.10/README.md)

Read [AGENTS.md](../../AGENTS.md) before anything else. It holds the rules on nerfs, branches, tests and review.

## The coordinator's loop

Run these from the repository root. Python 3.11 and Git 2.38 or newer are enough.

```sh
python3 docs/v0.1.0/swarm.py verify
python3 docs/v0.1.0/swarm.py init      # once, creates the shared branches and the ledger
python3 docs/v0.1.0/swarm.py status
python3 docs/v0.1.0/swarm.py batch     # orders that can run side by side now
```

1. **Fill every free seat.** Start one agent for each order in `batch`, up to about one builder for every four processor cores and 15 GB of free disk for each. About 30 orders can run together at the start, so more agents than that would only wait. Give reviewers seats too, about one for every two builders. A queue of unreviewed work blocks everything behind it.
2. **Give each agent** a fixed name, its own clone and this line: "Clone with `git clone -b v0.1.0/integration https://github.com/robzilla1738/slime`. Read AGENTS.md, then claim an order with `python3 docs/v0.1.0/swarm.py claim next`, finish it and submit it."
3. **Send each submitted order to a reviewer** with a different name. The best reviewer has never seen the author's reasoning.
4. **Merge one accepted change at a time** into the branch the tool names. Wait for its checks before the next.
5. **Look at `status` after each merge.** Free claims that expired, reuse their branch, and hand out what just opened.
6. **Never wait on one order.** If something is stuck, record why with `release --reason`, move the agent on and come back with a fresh one.
7. **Keep going** until `status` prints `FINISHED` or `AGENTS FINISHED`.

**Resuming after an interruption** needs nothing special. The ledger and the branches hold everything. Run `status`, then go back to step 1.

### First hour

- **Freeze and judge.** [R01](work/R01.md) records the baseline and checks. [R02](work/R02.md) owns the failure corpus. [Q01](work/Q01.md) registers comparisons and [F01](work/F01.md) the product's expected answers. Give these to agents that won't build.
- **Protect data.** [R03](work/R03.md) follows views through writes and moves. [R04](work/R04.md) fixes valid reborrows. [R05](work/R05.md) keeps temporary text alive. [R07](work/R07.md) handles rejected database rows. [R12](work/R12.md) protects documents.
- **Restore programs and progress.** [R06](work/R06.md), [R08](work/R08.md) and [R09](work/R09.md) repair HTTP and the native and JIT stalls.
- **Repair the rest.** [R11](work/R11.md) numbers and printing, [R13](work/R13.md) the editor, [R14](work/R14.md) and [R15](work/R15.md) named failures and packages, [R16](work/R16.md) network delays, [R17](work/R17.md) silent syntax errors and [D01](work/D01.md) slow sorting. [R10](work/R10.md) and [R18](work/R18.md) follow.
- **Freeze the exam.** [H05](work/H05.md) must be frozen before R19 can pass.
- **Beside them,** the groundwork H01 to H04, H06 and H07 and the nine experiments E01 to E09 run on `v0.1.0/next`.
- **Then [R19](work/R19.md)** qualifies the repaired base. Feature work starts from there.

## One order

```sh
python3 docs/v0.1.0/swarm.py claim next --agent maple
python3 docs/v0.1.0/swarm.py show R05
git fetch origin && git switch -c v0.1.0/work/R05-keep-temporary-text-alive origin/v0.1.0/integration
# build it, prove it, write docs/v0.1.0/evidence/orders/R05/README.md, push, open the pull request
python3 docs/v0.1.0/swarm.py submit R05 --agent maple --commit HEAD --evidence docs/v0.1.0/evidence/orders/R05/README.md
```

`claim` prints the exact branch name and where to start from. `submit` checks that the commit is pushed, that the evidence file is in it and that every changed file belongs to the claim. A claim lasts 12 hours. `renew` extends it, and an expired one can be taken over.

**If the brief is too big for one agent,** split it by backend, system or fixture inside the claimed files. The order stays open until every part has evidence.

## One review

```sh
git fetch origin
# in a clean clone: rerun the proof, read the change, attack it, merge it, push the base branch
python3 docs/v0.1.0/swarm.py accept R05 --reviewer cedar --commit MERGED-COMMIT --evidence docs/v0.1.0/evidence/orders/R05/README.md
python3 docs/v0.1.0/swarm.py return R05 --reviewer cedar --reason "native split() still traps on an empty string"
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
