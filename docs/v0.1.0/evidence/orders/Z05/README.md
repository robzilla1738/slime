# Z05 — Move a whole real product

- **Order:** `Z05`
- **Agent:** `helium-x08`
- **Work branch:** `v0.1.0/work/Z05-move-a-whole-real-product`
- **Base branch:** `v0.1.0/integration` (started from `f0a2cbfc`; updated by merging latest `origin/v0.1.0/integration` prior to submission)
- **Host:** `Darwin 27.3.0 arm64` (`Apple M5 Max`, macOS ARM64; concurrent swarm load avg `33.97–36.38`)
- **Toolchains:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, `Python 3.15.3`, `Node v26.15.1`, `slime 0.0.10` (release build used read-only; zero Rust compiler/runtime changes)
- **Compiler/runtime delta:** `0 B` (`0` edits outside `migrations/` and this evidence README). Cost: `$0.00`, `0` paid calls.

## What was delivered

A complete, reproducible, piece-by-piece live strangler-fig migration of the standalone durable Rust order service (`bench/v007/rust_order`, SQLite WAL + `synchronous=FULL`, untouched baseline) into Slime under `migrations/rust_order_to_slime/`, using only public Slime CLI tools and docs (`slime test`, `slime audit`, `slime build --lib --target c|rust|web --release`, `slime upgrade-diff`):

1. **`policy_slime/`, `policy_slime_v2/`, `policy_slime_bad/`** — pure `@no_alloc`, zero-capability Slime library packages exporting C-ABI symbols (`z05_policy_version`, `z05_is_valid_req_id`, `z05_parse_csv_line`, `z05_decide_row`, plus additive `z05_is_valid_order_id` in `v0.2.0`), with `policy_slime_bad` as a deliberate semantic regression negative control (accepting negative cents as `1` instead of `3`).
2. **`stage1_hybrid/`** — copies `bench/v007/rust_order/src/` and replaces `http::is_valid_req_id`, `validate` CSV parsing, and `db` row decision/overflow checks with safe bindings (`src/slime_policy.rs`) over `libz05_policy.a`, controlled at runtime by `Z05_POLICY=rust|shadow|slime` (instant in-process rollback + live shadow mismatch counter).
3. **`verify_migration.py`** — live HTTP strangler-fig proxy switching traffic continuously across **Stage 0 (`rust_order`) -> Stage 1a (`hybrid v1 shadow`) -> Stage 1b (`hybrid v1 slime`) -> Stage 2 (`hybrid v2 slime`) -> Stage 3 (`slime_order`, pure Slime) -> Rollback (Stage 0 `rust_order`)** on the **exact same SQLite WAL+FULL database**, plus separate-DB negative control (`policy_slime_bad` in `shadow` mode) and read-only `sqlite3` reconciliation.
4. **`RUNBOOK.md`** — step-by-step reproducible guide for a second team using only public CLI commands and docs.
5. **`REASONS-TO-KEEP-RUST.md`** — unvarnished comparison of measured deltas and concrete reasons to keep Rust today.

## Artifact sizes & hashes (macOS ARM64, `--release`)

| Artifact | Raw (B) | Gzip-9 (B) | SHA-256 |
| --- | ---: | ---: | --- |
| `s0/rust_order` (untouched Rust baseline) | `540,680` | `230,152` | `fc2f1b8cbef1ea19e49823918366341839644f3613268780d0535723ccedeb07` |
| `s1/rust_order_hybrid` (Rust + Slime v1) | `541,360` | `232,766` | `70600140436174cda56f475156d829d03e0a4015bcdda7dea95332b190b04128` |
| `s2/rust_order_hybrid` (Rust + Slime v2) | `541,360` | `232,781` | `7537bca706edfb26d72257d0c5d839e3714a18aee3861874608b324cbabe607c` |
| `s3/slime_order` (100% pure Slime) | `308,040` | `140,898` | `20422e1f3d6feb22f1f6d14fb40ffdd48be743b6731c1f789c9c17e7872628ed` |
| `policy/libz05_policy.a` (`1,820 B` code) | `4,536` | `2,198` | `53c34bdb00c9ca037bfee4ba1efd2e9876f95a66ec584909cea5e3e3804b1248` |

`slime_order` is **`-43.0%` raw** and **`-38.8%` gzip-9** vs `rust_order`. `slime build --lib --target rust --release` also cleanly generated `Cargo.toml`, `build.rs`, `src/lib.rs`, `libz05_policy.a`, and `z05_policy.h`.

## Commands and observed results

```sh
export SLIME=/path/to/release/slime
export OUT=.slime-local/targets/Z05-out
mkdir -p "$OUT/s0" "$OUT/s1" "$OUT/s2" "$OUT/bad" "$OUT/s3" "$OUT/s3_fi" "$OUT/wasm_v1" "$OUT/rust_crate"

"$SLIME" test migrations/rust_order_to_slime/policy_slime --offline --no-record
"$SLIME" test migrations/rust_order_to_slime/policy_slime_v2 --offline --no-record
"$SLIME" audit migrations/rust_order_to_slime/policy_slime --json
bash bench/v007/rust_order/build.sh "$OUT/s0"
bash migrations/rust_order_to_slime/stage1_hybrid/build.sh migrations/rust_order_to_slime/policy_slime "$OUT/s1"
bash migrations/rust_order_to_slime/stage1_hybrid/build.sh migrations/rust_order_to_slime/policy_slime_v2 "$OUT/s2"
bash migrations/rust_order_to_slime/stage1_hybrid/build.sh migrations/rust_order_to_slime/policy_slime_bad "$OUT/bad"
bash apps/order_service/slime_native/build.sh "$OUT/s3"
SLIME_ORDER_FAULT_INJECT=1 bash apps/order_service/slime_native/build.sh "$OUT/s3_fi"
"$SLIME" build migrations/rust_order_to_slime/policy_slime --lib --target rust --release --offline --out "$OUT/rust_crate"
"$SLIME" build migrations/rust_order_to_slime/policy_slime --lib --target web --release --offline --out "$OUT/wasm_v1"
"$SLIME" upgrade-diff migrations/rust_order_to_slime/policy_slime_v2 --baseline "$OUT/wasm_v1/z05_policy.wasm" --json
"$SLIME" upgrade-diff migrations/rust_order_to_slime/policy_slime_bad --baseline "$OUT/wasm_v1/z05_policy.wasm" --json

python3 -Bu migrations/rust_order_to_slime/verify_migration.py \
  --rust-order "$OUT/s0/rust_order" --hybrid-v1 "$OUT/s1/rust_order_hybrid" \
  --hybrid-v2 "$OUT/s2/rust_order_hybrid" --hybrid-bad "$OUT/bad/rust_order_hybrid" \
  --slime-order "$OUT/s3/slime_order"

node bench/v007/w5/harness.mjs --server-cmd "$OUT/s0/rust_order --db {db} --port {port} --fault {fault} --capacity 64 --max-connections 128 --timeout-ms 2000" --mode full
Z05_POLICY=slime node bench/v007/w5/harness.mjs --server-cmd "$OUT/s1/rust_order_hybrid --db {db} --port {port} --fault {fault} --capacity 64 --max-connections 128 --timeout-ms 2000" --mode full
node bench/v007/w5/harness.mjs --server-cmd "$OUT/slime_order_fi_wrap.sh --db {db} --port {port} --fault {fault} --capacity 64 --max-connections 128 --timeout-ms 2000" --mode full
node bench/v007/paired_bench/run_w5_paired.mjs --slime-bin "$OUT/s3/slime_order" --rust-bin "$OUT/s0/rust_order" --quick
```

- **Unit tests & audit:** `policy_slime` `4/4 passed`, `policy_slime_v2` `2/2 passed`; `slime audit`: `trusted_package_count: 0`, `total_raw_ptr_count: 0`, `overall_fidelity: "value_logged"`.
- **Live migration verifier (`verify_migration.py`):** `all_passed: true`:
  - `stage0_rust_baseline`: `PASS`
  - `stage1_hybrid_v1_shadow`: `version=1, checks=25, mismatches=0`
  - `stage1_hybrid_v1_slime`: `PASS` (Slime authoritative)
  - `stage2_hybrid_v2_slime`: `version=2, PASS`
  - `stage3_pure_slime_order`: `PASS` (byte-exact replay of all prior receipts on same DB)
  - `rollback_to_stage0_rust`: `PASS` (byte-exact replay of Slime-committed receipts under untouched Rust)
  - `shadow_negative_control` (`policy_slime_bad`): `checks=3, mismatches=2` (caught live while Rust kept returning `3`)
  - `sqlite_audit`: `integrity="ok"`, `order_count=8`, `request_count=7`, `ledger_total_cents=4750`
  - `live_health_checks_ok=9`, `live_traffic_errors=0`.
- **Original W5 contract suite (`bench/v007/w5/harness.mjs --mode full`):**
  - Stage 0 (`rust_order`): **4/4 PASS** (`model`, `protocol_and_limits`, `overload_429_503` `200:64/429:16`, `lost_reply_and_kill`)
  - Stage 1 (`rust_order_hybrid`, `Z05_POLICY=slime`): **4/4 PASS**
  - Stage 3 (`slime_order`, `SLIME_ORDER_FAULT_INJECT=1` + `SLIME_GRANT_DB`/`SLIME_GRANT_FS_ROOT`/`SLIME_GRANT_NET`): **4/4 PASS**
  - (Default uninstrumented `slime_order` passed `model` + `protocol_and_limits`, timed out on `queue64.pause.paused` as expected without `SLIME_ORDER_FAULT_INJECT=1` and `SLIME_GRANT_FS_ROOT`.)
- **`slime upgrade-diff --baseline z05_policy.wasm`:**
  - `v1 -> v2`: `compatible: true`, `2,051 -> 2,803 B` raw (`+752 B`), `1,108 -> 1,408 B` gzip (`+300 B`).
  - `v1 -> bad`: `compatible: true`, `2,051 -> 1,019 B` raw (`-1,032 B`) — ABI check alone does **not** catch semantic regressions; shadow comparison and tests are mandatory.
- **Paired quick bench (`run_w5_paired.mjs --quick`, busy host `load1=33.97–36.38`, `n=1`, `PAIRED_RC=1`):**
  - `c=1`: `slime_order` `1,950.28 req/s`, `p99=1.093 ms`, `cpu=0.4374 ms/req`, **`4.469 MiB` RSS**, **`13.72 ms` startup** vs `rust_order` `4,148.40 req/s`, `p99=0.680 ms`, `cpu=0.0904 ms/req`, `4.969 MiB` RSS, `78.51 ms` startup (`0.470x` goodput, `4.84x` CPU/req, `-10.1%` RSS).
  - `c=4`: `slime_order` `2,980.65 req/s`, `p99=4.155 ms`, `cpu=0.4830 ms/req`, **`5.500 MiB` RSS** vs `rust_order` `14,479.94 req/s`, `p99=1.160 ms`, `cpu=0.0632 ms/req`, `10.578 MiB` RSS (`0.206x` goodput, `7.64x` CPU/req, `-48.0%` RSS).
  - `0` unexpected errors and `0` unacknowledged commits on both.

## Applicable scorecard rows

- **A01 (Correctness):** All 3 stages pass `bench/v007/w5/harness.mjs --mode full` (4/4), live migration passes byte-exact replay across forward cutover, upgrade, and rollback, `sqlite3` `integrity_check == ok`, and `policy_slime_bad` is caught in shadow mode.
- **A19 (Rust and Blood):** Full paired comparison recorded honestly (`REASONS-TO-KEEP-RUST.md`): Slime wins binary size (`-43.0%` raw), RSS (`-10.1%`/`-48.0%`), and cold start (`5.7x`), while trailing Rust on W5 goodput (`0.470x`/`0.206x`) and CPU/req (`4.84x`/`7.64x`) on this busy-host quick run.
- **A25 (Reason to switch):** Migration is proven reversible (Stage 3 -> Stage 0 on identical SQLite DB) and survives a v0.1.0 -> v0.2.0 upgrade; full two-product 20%-win interval claims remain separate (`Y12`).
- **A42 (Real code moves over):** Complete open-source durable Rust service (`bench/v007/rust_order`) migrated piece by piece using only public tools and docs, with reproducible `RUNBOOK.md`. Third-party real-user Rust service permission stays open below.

## Open external checks & remaining risks

1. **`people: permission and access for one real Rust service that people use. An open source service stands in until then`** (`OWNER-LIST.md`): Remains **open**; `bench/v007/rust_order` stood in for this migration.
2. **W5 throughput & CPU/req parity (`A07`/`A19`):** `slime_order` remains behind `rust_order` (`0.470x`/`0.206x` goodput, `4.84x`/`7.64x` CPU/req on `--quick`, busy host `load1=33.97–36.38`). Full quiet-host 5×30s campaign and optimization remain separate (`S06`/W5).
3. **`slime upgrade-diff` scope:** Verifies ABI compatibility and size deltas, not semantic equivalence; always pair with `shadow` mode and behavioral contract suites.
4. **Platforms not rerun:** Linux x86-64 and Windows x86-64 were not rerun in this session.
5. **Independent second-team repeat (`Z05.md` Prove):** Ready for an independent reviewer to execute `RUNBOOK.md` from a clean clone.

## Round 2 review fixes

- **`stage1_hybrid/src/slime_policy.rs` + `src/main.rs`:** Replaced per-call fail-open `Z05_POLICY` matching (`_ => PolicyMode::Slime`) with `OnceLock` startup validation via `slime_policy::init()`. Unset/`""` defaults to `slime`; `"rust"`, `"shadow"`, and `"slime"` are accepted; any other value (including `"shdow"`, `"RUST"`, `"rust "`, or non-UTF-8) exits `2` with `Z05_POLICY` in stderr.
- **`stage1_hybrid/src/db.rs`:** Routed `*cents < 0` through the same `match code` block (still skipping `stmts.get_ord` for negative cents) so a buggy policy returning `1` or `5` cannot bypass insert/overflow handling (`policy_slime_bad` under `Z05_POLICY=slime` now visibly writes `[("1", 1)]` / `ledger=1` instead of silently returning `decisions=[1]` with an empty table).
- **`RUNBOOK.md` & `verify_migration.py`:** Step 6 removes generated `policy_slime/slime.lock`; `verify_migration.py` stops the rollback backend `prb` only after `traffic_stop.set()` and `bg.join()`, and asserts fail-closed exit `2` for `"shdow"`, `"RUST"`, and `"rust "` (`invalid_policy_mode_rejected: true`, `live_health_checks_ok: 42`, `live_traffic_errors: 0`, `all_passed: true`).
