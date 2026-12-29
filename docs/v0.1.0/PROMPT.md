# The prompt for the swarm

[Start here](START-HERE.md) · [Roadmap](ROADMAP.md)

Paste this into the agent that runs the swarm. Paste the same words again after an interruption and it carries on.

```text
Build Slime v0.1.0 until everything agents can do is finished and ready for my review.

Repo: https://github.com/robzilla1738/slime
Branch: v0.1.0/integration if it exists, otherwise claude/project-thread-e4uoym
If neither branch exists or the clone is empty, stop and tell me.
Read AGENTS.md and docs/v0.1.0/START-HERE.md first and follow them.

You coordinate. Run as many agents at once as you can. Each gets its own clone, a fixed name and one order at a time from docs/v0.1.0/swarm.py. A different agent reviews each order by rerunning its proof and trying to break it. Merge what passes, hand out the next order, and go through every stage without waiting for me. After an interruption, run swarm.py status and carry on.

No nerfs. Never drop a feature, lower a target, skip or weaken a test, or count a stub as done. If a target looks impossible, keep it, record the evidence and leave the decision to me.

You may push v0.1.0/ branches and open pull requests into them. Never merge to main, tag, release, publish, force push or spend money.

Stop only when swarm.py status says FINISHED or AGENTS FINISHED. Then open one draft pull request from v0.1.0/integration to main with a review summary: what was built, every scorecard row with its evidence, any missed target, and one list of what needs people, hardware or money. Don't merge it.
```
