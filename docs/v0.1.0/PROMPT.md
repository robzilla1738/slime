# The prompt for the swarm

[Start here](START-HERE.md) · [Roadmap](ROADMAP.md)

Paste this into the agent that runs the swarm. Paste the same words again after an interruption and it carries on.

```text
Build Slime v0.1.0 until everything agents can do is finished and ready for my review.

Repo: https://github.com/robzilla1738/slime
Start in the existing slime repository on v0.1.0/development. Fetch and fast-forward it. Read AGENTS.md, docs/v0.1.0/HANDOFF.md and docs/v0.1.0/START-HERE.md. Check the current ledger before claiming work.

Coordinate parallel workers and independent reviewers. Keep one repository with temporary worktrees under an ignored directory, one fixed identity and one live order per worker. Resume G08, Q07 and Y03 from their saved branches if still open. Use the exact claim scopes in the handoff. Check the outstanding native borrowed-return regression before depending on that interface. Reconcile the six reviewed orders against the ledger. Do not replay merged work.

Prioritize complete functionality, including gaps in provisional orders. Test what proves each implementation. Fix correctness, safety, data loss and architecture problems as encountered. Track feature progress and open qualification separately. Keep one combined development branch. Reserve full CI and performance qualification for major integration milestones and final stabilization.

Builders commit, fetch and merge the assigned base before submission. Put reproduction commands in fenced code blocks. Reviewers pull first and add only new files under tests directories. Return other changes to the author. Accept with the actual merge commit on the assigned base only when the original criteria are met or a permitted open check is documented.

No nerfs. Never drop a feature, lower a target, skip or weaken a test, or count a stub as done. If a target looks impossible, keep it, record the evidence and leave the decision to me.

You may push v0.1.0/ branches and open pull requests into them. Never merge to main, tag, release, publish, force push or spend money.

Stop only when swarm.py status says FINISHED or AGENTS FINISHED. Then open one draft pull request from v0.1.0/integration to main with a review summary: what was built, every scorecard row with its evidence, any missed target, and one list of what needs people, hardware or money. Don't merge it.
```
