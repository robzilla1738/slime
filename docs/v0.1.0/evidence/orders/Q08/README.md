# Q08 · Run change-to-result trials — Evidence

- **Order:** Q08 (`docs/v0.1.0/work/Q08.md`)
- **Branch:** `v0.1.0/work/Q08-run-change-to-result-trials`
- **Base commit measured:** `874cd87008e71ad26265d941e801525ec67dfdc9` (`origin/v0.1.0/integration`, post-`M04` / `F03` / `Y06`)
- **Write scope:** strictly `bench/v010/q08/` and `docs/v0.1.0/evidence/orders/Q08/README.md` (zero `crates/`, `runtime/`, `Cargo.toml`, or `Cargo.lock` edits)
- **Applicable scorecard rows:** `A01`, `A03`, `A07`, `A10`, `A17`, `A18`, `A19`, `A20`, `A21`, `A22`, `A23`, `A25`, `A26`, `A27`, `A29`, `A44` (measured developer-loop rows `A17`/`A18`/`A27`/`A29` and matched peer workflows `A19`/`A25` here; quiet-host 30-block multi-OS qualification & downstream trials remain open below).

## Host & Tool Versions

- **Host:** `Darwin 27.3.0 arm64` (Apple M5 Max, 18 CPUs, `quiet_host: false` — active multi-agent swarm host)
- **Slime:** `slime 0.0.10` built in `--release` from `874cd870` (`sha256: a89b5ac22280ad3155f3b27e6bd94b77e7e4868693daacc05551a3f29947675e`)
- **Rust:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`
- **Blood:** `blood 0.0.19 (#54f5e63e, store vintage #c0ae8ad1)` *(note: differs from Q01 register's pinned `0.0.22`; both `0.0.19` and `0.0.27` are present locally)*
- **Python:** `3.15.3`

## Deliverables

- **`bench/v010/q08/projects/{slime_svc,rust_svc,blood_svc}` + `deploy.json`:** matched complete order-pricing & deployment ledger services producing bit-identical stdout across Slime, Rust, and Blood (`Order { id, items: Vec<LineItem>, discount_bps, rush }`, `OrderSummary`, `evaluate_order`, `compute_fee_bps`, `cap_discount_bps`, banner/deploy config, CLI binary, and unit tests).
- **`bench/v010/q08/run_q08.py`:** rotates language order across rounds, pins cold (empty cache/target) and warm (incremental cache/`--reuse`) environments, runs negative diagnostic/incident checks before repairs on `public_api_change`, `ownership_repair`, and `incident_repair`, verifies exact byte parity against a fresh clean build after every warm trial, records per-phase timings + invalidation fanout + SHA-256 digests without personal paths, and enforces `advantage_claims_withheld: true` whenever `paired_rounds < 30` or `not quiet_host`.
- **`bench/v010/q08/verify_q08.py`:** independent verifier + 5 tamper controls (parity flag false, clean hash mismatch, premature advantage claim, missing trial, tampered source hash).
- **`bench/v010/q08/results-macos-arm64.json`:** committed 90-trial dataset (`3 languages × 5 scenarios × 2 modes × 3 rounds`, plus 45 warm-vs-clean parity builds).

## Commands & Observed Results

```sh
python3 -B bench/v010/q08/run_q08.py --slime "$SLIME_RELEASE" --out "$OUT" --rounds 3
python3 -B bench/v010/q08/verify_q08.py bench/v010/q08/results-macos-arm64.json --controls
cargo test --locked --offline --release -p slime-cranelift --test b04_dev_engine -- --nocapture
cargo test --locked --offline --release -p slime-db --test v05_proof_first v05_stage_breakdown_100k -- --ignored --nocapture
cargo test --locked --offline --release -p slime-db --test v05_proof_first v05_cold_scaling_and_4m_benchmark -- --ignored --nocapture
```

Observed results:
- `run_q08.py`: **`Q08_TRIALS_OK count=90 withheld=True out=results.json`** (exit `0`, 100% `clean_parity_exact: true`, all negative controls rejected before repair).
- `verify_q08.py --controls`: **`Q08_VERIFY_AND_CONTROLS_OK (14/14 tamper controls rejected)`** (exit `0`, duplicate JSON keys, cross-language/expected stdout SHA, `total_ms` phase sum, finiteness/positivity, `summary` recomputation, `(language, scenario, mode, round)` uniqueness/bijection, extra `source_hashes` keys, `manifest_sha256`, and Unix/Windows personal paths enforced).

### 5-Scenario Matched Trials (`results-macos-arm64.json`, exploratory, `withheld=True`)

*Note: `max_rss_bytes` uses `resource.getrusage(RUSAGE_CHILDREN).ru_maxrss`, which is a cumulative process-lifetime high-water mark: raw `trials` start at `71.8 MB` on trial 0 and `115.0 MB` on trial 1, and `summary` cells span `227.5–289.0 MB` in decimal MB across all 90 trials — not isolated per-language RSS.*

| Scenario | Mode | Slime p50/p95 ms | Rust p50/p95 ms | Blood p50/p95 ms |
| --- | --- | ---: | ---: | ---: |
| `private_edit` | cold | 521.1 / 662.3 | 1346.5 / 2400.0 | 2872.8 / 5341.9 |
| `private_edit` | warm | 563.8 / 751.3 | 1189.8 / 1436.9 | 979.4 / 1739.9 |
| `public_api_change` | cold | 378.8 / 400.8 | 979.5 / 1210.0 | 1785.4 / 2332.6 |
| `public_api_change` | warm | 358.1 / 377.9 | 964.3 / 1627.6 | 1007.8 / 1386.1 |
| `ownership_repair` | cold | 443.8 / 444.6 | 859.9 / 881.2 | 1522.0 / 1647.7 |
| `ownership_repair` | warm | 371.9 / 455.3 | 976.5 / 1236.3 | 38.5 / 39.7 |
| `deployment_change` | cold | 365.0 / 369.9 | 896.6 / 911.7 | 1538.7 / 1567.6 |
| `deployment_change` | warm | 346.3 / 488.2 | 1031.9 / 1126.4 | 1689.7 / 1689.9 |
| `incident_repair` | cold | 424.8 / 862.4 | 1071.5 / 1718.0 | 1266.7 / 2222.5 |
| `incident_repair` | warm | 407.5 / 603.3 | 1055.1 / 1262.8 | 139.0 / 150.0 |

Warm phase breakdown (p50 ms: `check` / `test` / `build` / `observe`):
- **Slime:** `check` `8.7–19.2 ms`, `test` `14.0–19.0 ms`, `build` `295.3–425.3 ms`, `observe` `26.2–43.1 ms`.
- **Rust:** `check` `159.1–244.9 ms`, `test` `529.0–654.2 ms`, `build` `167.2–190.7 ms`, `observe` `64.3–82.7 ms`.
- **Blood:** `check` `10.2–95.8 ms`, `test` `11.0–350.6 ms`, `build` `12.7–1136.4 ms`, `observe` `4.5–123.5 ms` *(Blood's content-addressed DB hits the exact pre-mutation baseline artifact on `ownership_repair` and `incident_repair` rollbacks — `38.5 ms` and `139.0 ms` total)*.

### Scale & Raised Bar (100k, 1M, and 95k Live Swap + 100k Random Edits, `--release` on `874cd870`)

- **100k-line incremental check (`v05_stage_breakdown_100k`, 1.00s):**
  - `cold_ms = 155.05 ms`
  - `core_leaf_us = 1241` (`1.24 ms`, fanout: `reused=2500, rechecked=1, mir_reused=2499`)
  - `app_leaf_us = 555` (`0.56 ms`, `reused=2499, rechecked=1`)
  - `body_same_us = 556` (`0.56 ms`, `reused=2499, rechecked=2, mir_reused=2498`)
  - `body_grow_1_us = 2520` (`2.52 ms`, `reused=2499, rechecked=2, mir_reused=2498`)
  - `break_core_us = 8161` (`8.16 ms`), `recover_core_us = 29387` (`29.39 ms`, `reused=2499, rechecked=2, mir_reused=2499`)
  - 250k single file: `parse_ms = 88.39`, `reparse_us = 300`, `db_leaf_us = 4672`, `head_same_us = 5397`, `head_grow_us = 18205` (`mir_reused=24998`)
- **1M-line scaling (`v05_cold_scaling_and_4m_benchmark`, `999,931` lines, 6.01s):**
  - `cold_ms`: `workers=1: 2687.16 ms`, **`workers=4: 1031.14 ms`** (`2.61×` speedup, `< 2 s`)
  - `core_leaf` `(p50, p95, max)`: `9.57 / 13.37 / 13.37 ms`
  - `body` `(p50, p95, max)`: `7.79 / 25.06 / 25.06 ms`
  - `app_leaf` `(p50, p95, max)`: `3.50 / 4.27 / 4.27 ms`
- **95,000-line live swap + 100,000 random edits (`b04_dev_engine` release):**
  - **`ninety_five_k_live_swap_under_40ms`: PASS** — `struct = 0.30 ms` (`verify=0.04ms compile=0.25ms`), `scalar = 0.03 ms` (`verify=0.01ms compile=0.02ms`) (`< 50 ms` `A29` target).
  - **`hundred_thousand_random_edits_match_clean_build`: PASS** — `100k EDITS: ok (structural_swaps=3974, rejected=5013, active_bundles=1)`, **0 differences vs clean build**.
  - `tiered_osr_mid_loop_switch_points_and_oracle_parity`: PASS; `parallel_compile_and_content_cache_reuse_and_invalidation`: PASS; `thousand_tests_isolation_and_single_private_method_rebuild_count`: PASS; `round2_shared_cache_type_intern_isolation_stats_and_tx_swap`: PASS.
  - `five_project_sizes_instant_start_and_steady_parity`: failed once under concurrent swarm load at line `600`, passed standalone immediately after (`funcs=1900 tiered_first_line=3.718ms`, `STEADY PARITY (50x 20k loop): jit=0.80ms tiered=0.80ms ratio=1.000x`, `0.04s`).

## Honest Open Limits (`--missed` / follow-on campaign items)

- **Advantage claims withheld (`advantage_claims_withheld: true`):** ran `paired_rounds = 3` on a busy swarm host (not the Q01 register's quiet-host 30 paired bootstrap blocks), so no Slime-beats-peer speed claim is made here.
- **Blood version skew:** installed host binary is `blood 0.0.19 (#54f5e63e)`, whereas `bench/evaluation/register.json` pins `blood 0.0.22`.
- **Single-OS execution & unrun campaign gates:** measured on macOS ARM64 (Apple M5 Max) only; Linux x86-64, Windows, full 1,000,000-edit external save-to-print `A27` campaign, end-to-end save-to-running CLI orchestration across external editors, isolated per-language RSS tracking (rather than cumulative `RUSAGE_CHILDREN`), and downstream developer/agent/adoption rows (`A07`/`A10`/`A20`–`A26`/`A44`) remain open for `Q10`/qualification.
