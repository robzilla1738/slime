# Slime v0.0.7 Agent Repair Benchmark (`agent_bench`)

Frozen suite of **30 independent Slime repair tasks** (6 per category) covering:
1. `ownership` — `@linear` token drops, branch leaks, early-return leaks, double-move, rollback conservation, handle reuse.
2. `transaction` — duplicate-charge retries, payload conflict 409, unknown SKU 409, zero-qty 400, cancel reservation leak, stock underflow.
3. `diagnostics` — overflow midpoint, divide-by-zero, slice bounds off-by-one, unsigned underflow, non-exhaustive match, type mismatch.
4. `performance` — `@no_alloc` enforcement, O(n²) vs O(n) step budget, redundant copy elimination, invariant hoisting, early exit search, power-of-two shift.
5. `gpu_layout` — std140 `vec3` alignment padding, `[f32; 4]` 16-byte array stride, partial-workgroup dispatch ceiling, tail bounds guard, nested struct trailing padding, NaN-safe clamp.

Each task under `tasks/<id>/` contains:
- `task.json` — task ID, category, title, prompt, and optional `expected_broken_code`.
- `broken.slime` — failing baseline source.
- `wrong.slime` — plausible incorrect patch that must be rejected (zero false accepts).
- `fixed.slime` — reference repair.
- `verify.slime` — held-back independent verification test (integrity-pinned in `manifest.json`).

## Usage

Verify all 30 broken fixtures fail, all 30 wrong decoys fail (0 falsely accepted patches), and all 30 reference fixes pass:

```sh
python3 -B bench/v007/agent_bench/run.py --cli target/release/slime --mode self-test
```

Grade a candidate directory (`<task_id>.slime` files) under identical budgets with held-back tests kept outside the candidate's write scope:

```sh
python3 -B bench/v007/agent_bench/run.py --cli target/release/slime --mode eval --candidate-dir /path/to/candidates --out report.json
```

When studying structured vs unstructured tools (Roadmap F), hold model, time budget, test access, and retry budget identical across both arms and record success rate, false accepts, first actionable diagnostic, wall time, tool calls, tokens, and human interventions.
