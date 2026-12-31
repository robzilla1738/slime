# Y12 · Earn the switch from Blood and Rust — Evidence

## Summary

Built and executed a reproducible Blood-and-Rust switching rehearsal, upgrade-survival verifier, anonymized independent-team protocol, 18-prerequisite & 12-journey artifact audit, owned loss ledger, and fail-closed test suite under `bench/v010/y12/`.

- **Zero edits** to `crates/`, `runtime/`, `packages/`, `apps/`, `docs/spec/generated/`, or `Cargo.*`.
- **Exact base:** `ef314366397508a799e069f6ecd6c41ea1ee1538` (`origin/v0.1.0/integration`, merged PR #555 cleanly before execution).
- **Exact release compiler built for this run:** `slime 0.0.10` (`sha256: c859fd0c32f46cefdc0b3051d12a789e4be3669bbd975262f531ff0c6b334f2a`).
- **Overall adoption gate:** honestly **`adoption_gate_passed: false`**, **`blood_passed: false`**, **`rust_passed: false`**, because both external requirements in `plan.json` remain open (`external_switch_teams_completed: 0`, `external_upgrade_teams_completed: 0`).

## Environment & Tool Versions

- Host: macOS `Darwin arm64` (busy swarm host — timings marked `busy_host_indicative`)
- Slime: `slime 0.0.10` (`sha256: c859fd0c32f46cefdc0b3051d12a789e4be3669bbd975262f531ff0c6b334f2a`)
- Rust: `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`
- Blood: `blood 0.0.19 (#54f5e63e, store vintage #c0ae8ad1)` (**version skew honestly flagged**: `bench/evaluation/register.json` pins `0.0.22`)
- Python: `3.15.3`

## Files added

- `bench/v010/y12/protocol.py` — strict per-peer gate evaluator (`blood` and `rust` separate), duplicate-JSON-key rejection, anonymization/PII/host-path scanner, anti-aggregation checks, loss ownership & `case_id` enforcement, fake-external-claim rejection, and `lstat`-based bijective manifest verifier (rejects symlinks, non-regular files, stray files, and traversal paths)
- `bench/v010/y12/run_y12.py` — live 3-compiler switching & recovery rehearsal (reusing `bench/v010/q08/projects/{slime_svc,rust_svc,blood_svc}` in isolated temp copies), live `slime upgrade-diff` upgrade+rollback rehearsal (`apps/slime_importer` + `packages/order_policy 0.1.0 -> 0.1.1`), 18-prerequisite & 12-journey SHA-256 audit, owned loss ledger, stay-reasons preservation, and manifest sealing
- `bench/v010/y12/verify_y12.py` — independent verifier validating `results-macos-arm64.json`, manifest integrity, exact 3-way stdout parity, recovery/upgrade checks, Blood skew flag, and all 30 referenced repo artifact digests
- `bench/v010/y12/test_y12.py` — `unittest` suite (`12/12 OK`) covering passing controls and fail-closed adversarial negative controls
- `bench/v010/y12/SWITCHING-PROTOCOL.md` — anonymized submission protocol & JSON schema for the external switching and upgrade teams
- `bench/v010/y12/results-macos-arm64.json` — recorded live rehearsal output (`sha256: d13e1fd04215941d62194920bc2615945a4b11bdcc11912a9e4a06dfd9f1f9f7`)
- `bench/v010/y12/manifest.json` — bijective SHA-256 manifest sealing all 6 files (`sha256: f20df0270fa2907443e0821124ca2b92e5ddf9406ce3189179ff709784c37dd3`)
- `docs/v0.1.0/evidence/orders/Y12/README.md` — this evidence record

## Commands run

```sh
cargo build --locked --offline --release -p slime-cli
python3 -B bench/v010/y12/run_y12.py --slime "$SLIME" --blood "$HOME/.blood/toolchains/v0.0.19/blood" --runs 5
python3 -B bench/v010/y12/verify_y12.py
python3 -B -m unittest -v bench/v010/y12/test_y12.py
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

## Live Results (`ef314366`, exit 0)

### 1. Matched 3-Compiler Switching Experiment (`bench/v010/q08/projects/*`)

Exact 3-way stdout parity (`slime == rust == blood`, `sha256: e2c93ce6ce7675e246db80252777b1d6fc7f11f1aa3ec43413f0716d901ad21e`):

```text
deploy=v1 port=8080 max_total=500000
order=1 subtotal=5000 fee=47 total=4797 accepted=true
order=2 subtotal=12000 fee=324 total=11124 accepted=true
order=3 subtotal=600000 fee=6000 total=606000 accepted=false
```

| Peer | Build mode | Binary bytes | Gzip bytes | Check ms | Test ms | Compile ms | Runtime p50 ms (5 runs, busy host) | Mutation caught | Rollback restored |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | :---: | :---: |
| `slime` | `release_offline` | 33,744 | 6,616 | 11.689 | 9.082 | 358.305 | 4.369 | YES | YES |
| `rust` | `release_offline` | 454,272 | 173,516 | 306.475 | 518.901 | 287.648 | 4.422 | YES | YES |
| `blood` | `release` (`0.0.19` skew) | 169,002 | 61,676 | 193.887 | 765.052 | 396.616 | 4.590 | YES | YES |

Ratios (`Slime / Peer`, single busy-host snapshot — indicative only, no speed advantage claimed):
- vs **Rust:** `binary_bytes 0.0743x`, `binary_gzip_bytes 0.0381x`, `compile_ms 1.2456x` (slower), `runtime_p50_ms 0.988x`
- vs **Blood:** `binary_bytes 0.1997x`, `binary_gzip_bytes 0.1073x`, `compile_ms 0.9034x`, `runtime_p50_ms 0.9519x`

All three peers executed the identical pricing mutation (`else { 100 } -> else { 105 }` / `100i64 -> 105i64`), caught it in their native test command, and restored to green.

### 2. Live Upgrade-Survival & Rollback Rehearsal (`slime upgrade-diff`)

- Consumer / upgrade: `apps/slime_importer` consuming `packages/order_policy 0.1.0 -> 0.1.1` (additive `@no_alloc pub fn rejects_negative`)
- Baseline tests: `4 passed; 0 failed`
- `--plan --json`: non-mutating (`applied: false`, tracked files unchanged)
- `--apply --json`: `replay_tests: 8`, post-upgrade `4 passed; 0 failed`
- `--restore fd57ffc59f7acc5576f75bc31eb8f1b52e559f4a5c227e7d785fd4430593f422 --json`: exact byte-for-byte restoration of `slime.toml`, `slime.lock`, and `src/main.slime`, post-restore `4 passed; 0 failed`

### 3. Verifier & Negative Controls

- `verify_y12.py`: `Y12_VERIFIED`, `files_verified: 6`, `blood_passed: false`, `rust_passed: false`, `adoption_gate_passed: false`, `loss_count: 9`, `prerequisites_checked: 18`, `journeys_checked: 12`, `blood_version_skew: true`
- `test_y12.py`: **`11/11 OK`** (`0.014s`, 0 skipped) — verifies valid per-peer pass requires external teams, aggregate win cannot hide correctness failure / missing capability / unsupported claim, pooled peer rejected, loss requires `owner` and `case_id`, empty `reasons_to_stay` rejected, PII/emails and Unix/Windows host paths rejected, duplicate JSON key rejected, fake external pass claim rejected, stdout parity mismatch rejected, and manifest stray file / symlink escape / `..` traversal all rejected.
- `swarm.py verify --against origin/v0.1.0/integration`: clean (`177 work orders, 45 gates, 28 inherited tickets`).

### 4. Owned Losses & Reasons to Stay

Every known loss recorded in `results-macos-arm64.json` carries an explicit `owner` and `case_id`:
- **Stay with Rust:** faster `rustc` compile time (`Q03` `126–227 ms` vs `351–435 ms`, `1.2456x` here), faster steady-state runtime on `f7_biquad_dsp` (`2.703x`, owner `slime-llvm-codegen`), `f2_stable_filter_handles` (`1.102x`, owner `slime-mir-layout`), `f5_dijkstra_pq` (`1.074x`, owner `slime-stdlib-heap`), checked-arith `collatz` (`+33.31%` macOS / `+75.70%` Linux, owner `slime-opt-checked-arith`), unedited whole-crate migration `0/26` `SLIME-26` and `0/100` `OPEN-100` (owner `slime-migrate-lang`), and mature crates.io / `async` / proc-macro / `unsafe` ecosystem.
- **Stay with Blood:** content-addressed DB verdict cache hits make rollback checks faster (`ownership_repair` warm `38.5 ms` vs `371.9 ms`, `incident_repair` warm `139.0 ms` vs `407.5 ms` in `Q08`, owner `slime-cli-verdict-cache`), algebraic-effect handler ergonomics, and unresolved local Blood version skew (`0.0.19`/`0.0.27` installed vs `0.0.22` register pin, owner `slime-bench-pins`).

## Round 2 review fixes (`#491` by `helium-birch`)

- **`bench/v010/y12/verify_y12.py`:** cross-checks `expected_stdout == peers["slime"]["stdout"]` and every peer's `stdout_sha256`; validates finite positive floats (`runtime_min_ms <= runtime_p50_ms <= runtime_max_ms`, `check_ms`, `test_ms`, `compile_ms`) and positive ints (`binary_bytes`, `binary_gzip_bytes`, `runtime_runs`); recomputes and checks `ratios_slime_over_peer`; enforces strict `is True` / exact `int` checks on `upgrade_survival` (`baseline_tests_passed == 4`, `post_upgrade_tests_passed == 4`, `replay_tests > 0`); enforces exact keysets and exact non-symlink non-traversal repo paths against `EXPECTED_PREREQS` (18) and `EXPECTED_JOURNEYS` (12).
- **`bench/v010/y12/protocol.py`:** `loads_strict_json` rejects bare `NaN`/`Infinity`/`-Infinity` via `parse_constant`; `evaluate_peer_gate` rejects `bool` for external team counts; `evaluate_report` rejects `per_peer_gates[peer].gate_passed=true` when either `ext_switch == 0` OR `ext_upgrade == 0`.
- **`bench/v010/y12/test_y12.py`:** added `test_round2_verifier_and_protocol_hardening` (**12/12 OK**, 0 skipped). Re-sealed `bench/v010/y12/manifest.json` (`verify_y12.py` `Y12_VERIFIED`, `files_verified: 6`).

## Open External Checks & Honest Limits

Per `docs/v0.1.0/work/Y12.md` and `plan.json` (kept honestly open):

- **People:** `an independent team for each switch` (`external_switch_teams_completed: 0`)
- **People:** `two outside teams that keep the moved part through an upgrade` (`external_upgrade_teams_completed: 0`)

Additional honest limits:
- `per_peer_gates.blood.gate_passed` and `per_peer_gates.rust.gate_passed` are both **`false`** until independent external teams execute `SWITCHING-PROTOCOL.md` and satisfy `A25` (`>=20%` runtime/workflow gains on quiet hosts with intervals excluding parity) without correctness failures or missing capabilities.
- Single macOS `arm64` busy swarm host only; no Linux/Windows run of `run_y12.py`; `blood 0.0.19` used locally vs `0.0.22` pinned in `bench/evaluation/register.json`.
- Real Rust-service migration (`A42`) remains constrained by `Z01`'s `0/26` / `0/100` unedited whole-crate `slime check` baseline.
- `run_y12.py` compares the matched `order_pricing` service across compilers; full multi-month maintenance, dependency adoption, and 20-participant first-use studies (`A23`/`A25`/`A26`) remain open for external teams.
