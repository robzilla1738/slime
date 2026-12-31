# Y12 Independent Switching & Upgrade-Survival Protocol

This protocol governs the two external requirements kept open in `docs/v0.1.0/work/Y12.md`:

1. **People.** An independent team for each switch (`blood` → Slime and `rust` → Slime).
2. **People.** Two outside teams that keep the moved part through an upgrade.

## Rules

- **Anonymized IDs only:** assign each participating team an opaque handle matching `^team-[a-z0-9][a-z0-9-]{1,40}$`. Never include names, emails, or host paths (`/Users/...`, `/home/...`, `C:\Users\...`).
- **Separate per-peer evaluation:** evaluate `blood` and `rust` independently. Never pool results across peers.
- **No aggregate masking:** any single correctness failure, parity mismatch, missing capability, unsupported claim, failed upgrade, or failed rollback blocks that peer's adoption gate even when aggregate runtime or workflow medians improve by ≥20%.
- **Own every loss:** every losing metric must include an `owner` and an executable repro/regression `case_id`.
- **Preserve reasons to stay:** each submission must record at least one honest reason a team would stay with its existing language.

## Reproducing the local rehearsal

```sh
python3 -B bench/v010/y12/run_y12.py --slime "$SLIME"
python3 -B bench/v010/y12/verify_y12.py
python3 -B -m unittest bench/v010/y12/test_y12.py
```

## External submission record shape (JSON)

Each independent team submits one anonymized JSON object checked by `protocol.validate_team_submission`:

```json
{
  "team_id": "team-rust-01",
  "peer": "rust",
  "project_id": "order-ledger",
  "acceptance_set_sha256": "<64 lowercase hex>",
  "parity_exact": true,
  "upgrade_survived": true,
  "rollback_verified": true,
  "capabilities_matched": true,
  "correctness_failures": 0,
  "missing_capabilities": [],
  "unsupported_claims": [],
  "reasons_to_stay": ["..."],
  "losses": [
    {
      "metric": "...",
      "peer": "rust",
      "owner": "...",
      "case_id": "...",
      "detail": "...",
      "measured_ratio": 1.15
    }
  ],
  "runtime_ratio_slime_over_peer": 0.78,
  "workflow_ratio_slime_over_peer": 0.74,
  "shipped_bytes_ratio_slime_over_peer": 0.08
}
```
