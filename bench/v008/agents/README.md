# Agent trial protocol

This tool creates assignments and analyzes independent review records. It does not contact providers. No live model observations ship here. Keep the private task text, acceptance suites, reviewer logs and raw evidence outside the candidate sandbox. Approve cost and access before any paid run.

1. Create a private JSON plan with integer `version` 1, positive integer `seed`, `timeout_ms` and `token_budget`. Pin the compiler, shared context, CLI tools, structured tools and reviewer criteria by lowercase SHA-256 under `compiler`, `context`, `cli_tools`, `structured_tools` and `criteria`. Give `models` two entries each containing a provider name and immutable version. Each of 60 `tasks` needs a unique ID in `id`, a `family` and distinct SHA-256 values in `issue` and `oracle`. Include durability, effects, handles, device, cache, packages and performance.
2. Freeze the order and save its digest outside the experiment. Use fresh contexts for each arm, with identical source access and budgets. An independent operator chooses the real cases and controls the oracle. Never expose one arm's attempts or results to the other.
3. Submit one JSON line per assignment in order. Include all four assignment keys and the frozen study digest in `frozen`, the task's oracle digest in `oracle` and a unique digest of the raw evidence in `evidence`. Use booleans for `proposed_pass`, independent `accepted`, `first_pass` and `timeout`. Record integer `elapsed_ms`, `model_ms`, `tool_ms`, `tokens`, `reviewer_interventions` and `cost_microusd`. Record exhausted timeouts at the budget or longer. Count every failure. Verify raw observations independently before analysis.
4. Compare paired rates within each provider. Re-sample 60 whole tasks with replacement 5,000 times, preserving all paired repeats. The conservative win test requires the lower 95% bound to reach 2×, no success-rate loss and no false acceptances. If any resample has zero baseline successes the ratio interval is unavailable. A false acceptance on either arm of either provider blocks both win flags. Report the two providers separately.

Use integer or nonempty text task IDs. Keep those types identical in each
assignment. Provider names must differ after case folding. An oracle digest
must never appear among the visible issues. Duplicate JSON keys are an
error, including in nested objects. A different provider label cannot
establish independence by itself. The operator still checks the providers,
hidden suites and raw records.

```fish
python3 -B bench/v008/agents/test_trial.py
python3 -B bench/v008/agents/trial.py plan.json > assignments.json
python3 -B bench/v008/agents/trial.py plan.json --results reviewed.jsonl --frozen $frozen
```

The unit controls use invented durations only to test arithmetic. The separate [0.0.7 decoy suite](../../v007/agent_bench/) is public and cannot stand in for a held-out provider trial.
