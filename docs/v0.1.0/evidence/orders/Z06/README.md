# Order Z06 Evidence — Drive every stretch target

## Summary

- **Order:** `Z06` (*Drive every stretch target*, unlocks `Q09 -> Q10`)
- **Base branch:** `v0.1.0/integration` at `c0dd7eca48c5c3cf84fe0f8c5941c8eca104c70b`
- **Ledger snapshot:** `origin/v0.1.0/ledger` at `63c82086fe9074c8e7f25e9458069dcbdf719b1c` (`94` accepted, `80` provisional, `1` active = `Z06`)
- **Work branch:** `v0.1.0/work/Z06-drive-every-stretch-target`
- **Scope:** `bench/v010/moonshot/` and `docs/v0.1.0/evidence/orders/Z06/` (zero edits to `crates/`, `runtime/`, `Cargo.*`, `packages/`, `apps/`, or `docs/spec/generated/`).
- **Host:** `Darwin 27.3.0 arm64 (single-host macOS ARM64)`
- **Toolchain:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Python 3.15.3`
- **Compiler/runtime size & speed delta:** `0 B` / `+0.00%` (zero compiler or runtime changes; `$0.00` spent).

## Deliverables (`bench/v010/moonshot/`)

1. **`protocol.py`** — strict fail-closed validator (`slime.moonshot.report.v1`):
   - `loads_strict_json` rejects duplicate JSON keys and bare `NaN`/`Infinity`/`-Infinity`.
   - Enforces verbatim `A01`–`A45` row coverage against `docs/v0.1.0/plan.json` (`metric`, `required`, `moonshot` cannot be dropped, renamed, moved, or relabelled).
   - Forbids marking any row `"met"` unless `independent_verified == true`, `external_decision_required == false`, and `owner_blockers == []`.
   - Forbids `overall_moonshot_column_passed == true` while any row is not `"met"` or awaits owner decision; forbids fabricated `owner_decision_approved == true`.
   - Enforces distinct-agent counting (`distinct_attempt_agents` recomputed from `attempts`), forbids `dedicated_three_attempts_complete == true` with `<3` distinct agents, requires `missing_attempts_count > 0` whenever `dedicated_three_attempts_complete == false`, rejects duplicate `linked_orders`, rejects `accepted + provisional > len(linked_orders)`, rejects `bool` in integer fields, and recomputes every `summary` rollup count from `rows[]`.
   - Scans all strings for personal paths (`/Users/`, `/home/<user>/`, `C:\Users\`, `C:/Users/`), emails, and secret tokens (`ghp_`, `github_pat_`, `sk-`, `AKIA`), and rejects absolute/`..`/backslash paths.
2. **`build_moonshot_report.py`** — deterministic generator reading live `docs/v0.1.0/plan.json`, `origin/v0.1.0/ledger:ledger.json`, and real repository evidence files (zero fabricated commits, agents, or measurements) to produce:
   - `results-macos-arm64.json` (`sha256: b1c52c77db73d0bd0bcd57e486a8a511449c71784d9b0c2541f00296e6239f91`)
   - `OWNER-DECISION-DOSSIER.md` (`sha256: 90baf3cbc94cf202eaf82765c0e6c191e1b988c38577dce7076bf573da9c2006`)
   - `manifest.json` (`sha256: b019f33c4cc1ae99486acc8c4bb5618e01d1618a0cfe73690e27bb1a687b2ea0`)
3. **`verify_moonshot.py`** — independent fail-closed verifier checking `manifest.json` exact file set (6 required files, zero stray files, zero symlinks checked before ignoring `*.pyc`/`__pycache__`, exact SHA-256 digests), verbatim `plan.json` 45-gate match, live `git cat-file -e` existence for all `70` cited commits, safe repo-relative existence (no symlink/escape) for all cited evidence files, exact per-row cross-check of `OWNER-DECISION-DOSSIER.md` (`metric`, `status`, `acc/prov`, `distinct_attempt_agents`, `measured_commit[:8]`), and both `overall_moonshot_column_passed == false` and `owner_decision_approved == false`.
4. **`test_moonshot.py`** — `12/12` unit and adversarial negative-control tests (dropped/renamed rows, relabelled `moonshot`/`required`, spoofed `met`/`overall_moonshot_column_passed`/`owner_decision_approved`, duplicate agent inflation, `missing_attempts_count == 0`, duplicate `linked_orders`, `accepted+provisional` overflow, rollup tampering, `bool`-as-`int`, duplicate JSON keys, `NaN`/`Infinity`, trailing-`\n` SHA, case-insensitive PII/secret/traversal leaks including `c:\users\...`, symlinked `*.pyc`, spoofed dossier row status with refreshed manifest, stray files, tampered manifest, fake 40-hex commit SHA).

## Commands

```sh
python3 -B bench/v010/moonshot/build_moonshot_report.py
python3 -B bench/v010/moonshot/verify_moonshot.py
python3 -B -m unittest -v bench/v010/moonshot/test_moonshot.py
python3 -B bench/v010/y12/verify_y12.py
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

## Observed Results

- **`build_moonshot_report.py`:** `Z06_BUILT rows=45 files=6`
- **`verify_moonshot.py`:**
  ```json
  {"blocked_external": 9, "commits_verified": 70, "files_verified": 6, "met": 0, "not_met": 1, "overall_moonshot_column_passed": false, "owner_decision_approved": false, "owner_decision_required": 45, "partial": 35, "rows_dedicated_three_attempts_complete": 0, "rows_with_three_distinct_linked_agents": 38, "total_rows": 45}
  ```
- **`test_moonshot.py`:** `Ran 12 tests in 1.807s — OK` (exit `0`; includes Round 2 regressions for trailing-`\n` SHA, lowercase PII paths, symlinked `evil.pyc`, and dossier status spoofing; `A15` attribution updated to separate `X09 gpu.wasm` and `X06 orbit.wasm`).
- **`verify_y12.py`:** `Y12_VERIFIED` (`files_verified: 6`, `blood_passed: false`, `rust_passed: false`, `adoption_gate_passed: false`, `loss_count: 9`, `prerequisites_checked: 18`, `journeys_checked: 12`, `blood_version_skew: true`).
- **`swarm.py verify --against origin/v0.1.0/integration`:** clean (`177 work orders, 45 gates and 28 inherited tickets`).

### Rollup Across All 45 Scorecard Moonshot Rows (`A01`–`A45`)

- `met`: **0**
- `partial`: **35** (real floor/partial evidence landed; stretch threshold not yet reached or unverified across required quiet dual-host/fleet setups)
- `not_met`: **1** (`A25` — `Y12` reports `adoption_gate_passed=false`, `blood_passed=false`, `rust_passed=false`, `9` owned losses)
- `blocked_external`: **9** (`A20`, `A22`, `A23`, `A26`, `A31`, `A32`, `A35`, `A36`, `A44`)
- Rows with `>= 3` distinct linked roadmap authors (real commits/deliverables mined from `ledger.json`): **38 / 45**
- Rows with `3` **dedicated** post-Required moonshot code-change sprints completed: **0 / 45** (disclosed honestly — linked roadmap orders are not relabelled as dedicated moonshot iterations)
- `overall_moonshot_column_passed`: **`false`**
- `owner_decision_approved`: **`false`**

## Honest Open Items & Project Owner Decision Needed

- **External owner-list item (`plan.json`):** `people: the project owner's decision on any stretch target the evidence says can't be reached` — see [`bench/v010/moonshot/OWNER-DECISION-DOSSIER.md`](../../../../bench/v010/moonshot/OWNER-DECISION-DOSSIER.md).
- **Non-external gaps disclosed honestly (`--missed` candidate):**
  - `0 / 45` Moonshot rows meet their full stretch bar (`35` partial, `1` not_met [`A25`], `9` blocked_external).
  - `0 / 45` rows have 3 dedicated post-Required moonshot code-change optimization iterations (though `38 / 45` have `>= 3` distinct linked roadmap authors recorded with verified commits).
  - Hardware/budget/human-study blockers remain open across non-Apple GPU vendors (`A32`), 64-core server (`A36`), 1M-line/10M-task quiet hosts (`A17`, `A27`–`A29`, `A31`), paid agent evaluations (`A20`, `A35`, `A44`), 20-person human study (`A23`), 7,200 s combined endurance run (`A22`), and independent external teams (`A21`, `A24`, `A25`, `A26`).
  - Applicable fleet-wide `A01` and `A25` gates remain open pending `Q09`/`Q10` and owner decisions.
