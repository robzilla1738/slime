# Q08 · Change-to-result trials (`slime`, `rust`, `blood`)

Reproducible end-to-end edit-to-verified-result harness comparing matched complete order-pricing & deployment ledger services across Slime (`projects/slime_svc`), Rust (`projects/rust_svc`), and Blood (`projects/blood_svc`).

## Scenarios

1. `private_edit` — private `compute_fee_bps` fee schedule change plus updated tests.
2. `public_api_change` — `evaluate_order` adds `tax_bps` (verifies un-updated callers fail check, then repairs callers/tests).
3. `ownership_repair` — injects a real use-after-move on non-`Copy` `Order { items: Vec<LineItem>, .. }` (verifies compiler rejection, then repairs ownership).
4. `deployment_change` — updates `deploy_version`, `deploy_port`, `max_total_cents`, and `deploy.json` manifest (order 3 flips `accepted=false` to `accepted=true`).
5. `incident_repair` — removes upper clamp on `cap_discount_bps` (verifies incident repro test fails on negative total, then restores clamp).

## Run & Verify

```sh
python3 -B bench/v010/q08/run_q08.py --slime "$SLIME_BIN" --out "$OUT" --rounds 3
python3 -B bench/v010/q08/verify_q08.py "$OUT/results.json" --controls
```

Each warm trial runs `check -> test -> build -> execute` and then cross-checks exact byte parity against a fresh clean build with an empty cache/target directory. `verify_q08.py --controls` rejects parity mismatches, hash mismatches, premature advantage claims (`paired_rounds < 30` or non-quiet host), missing trials, and tampered source hashes.

## Scale & Raised Bar (95k / 100k / 1M lines, 100k random edits)

Run the repository's incremental DB and live Cranelift swap harnesses in `--release` on the exact same commit:

```sh
cargo test --locked --offline --release -p slime-cranelift --test b04_dev_engine -- --nocapture
cargo test --locked --offline --release -p slime-db --test v05_proof_first v05_stage_breakdown_100k -- --ignored --nocapture
cargo test --locked --offline --release -p slime-db --test v05_proof_first v05_cold_scaling_and_4m_benchmark -- --ignored --nocapture
```
