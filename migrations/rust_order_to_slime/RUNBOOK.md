# Runbook: Migrating `rust_order` to Slime Piece by Piece

This runbook uses **only** public Slime CLI commands and docs (`docs/spec/05-interop-and-budgets.md`, `docs/c-interop.md`). A separate engineering team can repeat the entire migration, upgrade, and rollback on a fresh clone with zero internal tools.

## Prerequisites

- Rust stable (`rustc` 1.80+, tested on `1.100.1`), LLVM/Clang/LLD 23, Node 24+, Python 3.11+, system `libsqlite3`, and the `slime` CLI binary on `PATH` (or via `SLIME=/path/to/slime`).
- Source service: `bench/v007/rust_order/` (untouched baseline, SQLite WAL + `synchronous=FULL`).
- Target pure-Slime service: `apps/order_service/slime_native/` (same SQLite schema: `orders`, `requests`, `ledger`, same `bench/v007/w5/contract.json` HTTP API).

## Migration Stages

| Stage | Binary | Authoritative logic | Instant rollback target |
| --- | --- | --- | --- |
| 0 | `rust_order` | Original Rust (`http.rs`, `validate.rs`, `db.rs`, `main.rs`) | — |
| 1a | `rust_order_hybrid` (`Z05_POLICY=shadow`) | Rust authoritative; Slime cartridge (`libz05_policy.a`) shadows every call | `Z05_POLICY=rust` or Stage 0 |
| 1b | `rust_order_hybrid` (`Z05_POLICY=slime`) | Slime authoritative for request-ID, CSV parsing, row decision & overflow; Rust owns HTTP + SQLite | `Z05_POLICY=rust` or Stage 0 |
| 2 | `rust_order_hybrid` v2 (`policy_slime_v2`) | Upgraded compatible `z05_policy` v0.2.0 cartridge | Stage 1b or Stage 0 |
| 3 | `slime_order` | 100% pure Slime HTTP + task scheduler + SQLite WAL+FULL | Stage 2, Stage 1b, or Stage 0 (same DB!) |

## Step-by-Step Commands

```sh
export SLIME=/path/to/slime
export OUT=target/z05-out
mkdir -p "$OUT/s0" "$OUT/s1" "$OUT/s2" "$OUT/bad" "$OUT/s3" "$OUT/wasm_v1"

# 1. Verify the pure Slime policy package and audit zero-trust boundaries
"$SLIME" test migrations/rust_order_to_slime/policy_slime --offline --no-record
"$SLIME" audit migrations/rust_order_to_slime/policy_slime --json

# 2. Build Stage 0 (baseline Rust, untouched)
bash bench/v007/rust_order/build.sh "$OUT/s0"

# 3. Build Stage 1 (hybrid Rust + Slime static library via --lib --target c --release)
#    Also supports --lib --target rust for Cargo callers using #![forbid(unsafe_code)].
bash migrations/rust_order_to_slime/stage1_hybrid/build.sh \
  migrations/rust_order_to_slime/policy_slime "$OUT/s1"

# 4. Build Stage 2 (compatible v0.2.0 upgrade) and negative control (policy_slime_bad)
bash migrations/rust_order_to_slime/stage1_hybrid/build.sh \
  migrations/rust_order_to_slime/policy_slime_v2 "$OUT/s2"
bash migrations/rust_order_to_slime/stage1_hybrid/build.sh \
  migrations/rust_order_to_slime/policy_slime_bad "$OUT/bad"

# 5. Build Stage 3 (full pure-Slime service)
bash apps/order_service/slime_native/build.sh "$OUT/s3"

# 6. Check ABI compatibility & size delta before upgrading v1 -> v2
"$SLIME" build migrations/rust_order_to_slime/policy_slime --lib --target web --release --offline --out "$OUT/wasm_v1"
rm -f migrations/rust_order_to_slime/policy_slime/slime.lock
"$SLIME" upgrade-diff migrations/rust_order_to_slime/policy_slime_v2 \
  --baseline "$OUT/wasm_v1/z05_policy.wasm" --json
```

> **Critical upgrade rule:** `slime upgrade-diff --baseline <wasm>` verifies ABI compatibility and size deltas; it does **not** detect semantic bugs that preserve identical signatures (for example, `policy_slime_bad` returning `1` instead of `3` on negative cents). Always pair `upgrade-diff` with `slime test`, `shadow` mode comparison, and downstream contract tests before switching live traffic.

## Verification & Rollback Gates

1. **Live zero-downtime cutover + upgrade + rollback proof:**
   ```sh
   python3 -Bu migrations/rust_order_to_slime/verify_migration.py \
     --rust-order "$OUT/s0/rust_order" \
     --hybrid-v1 "$OUT/s1/rust_order_hybrid" \
     --hybrid-v2 "$OUT/s2/rust_order_hybrid" \
     --hybrid-bad "$OUT/bad/rust_order_hybrid" \
     --slime-order "$OUT/s3/slime_order"
   ```
   Confirms zero dropped/5xx health checks across live proxy cutovers on the **same SQLite WAL+FULL database**, `z05_shadow_mismatches=0` on valid `v1`, `z05_shadow_mismatches>=1` on `policy_slime_bad`, byte-exact replay of Stage 0/1/2 receipts after Stage 3 cutover AND after rollback to Stage 0 `rust_order`, and read-only `sqlite3` `integrity_check == ok` + exact ledger sum.

2. **Original W5 contract & fault suite (`bench/v007/w5/harness.mjs --mode full`):**
   - Stage 0 (`rust_order`):
     ```sh
     node bench/v007/w5/harness.mjs \
       --server-cmd "$OUT/s0/rust_order --db {db} --port {port} --fault {fault} --capacity 64 --max-connections 128 --timeout-ms 2000" \
       --mode full
     ```
   - Stage 1 (`rust_order_hybrid` with Slime authoritative):
     ```sh
     Z05_POLICY=slime node bench/v007/w5/harness.mjs \
       --server-cmd "$OUT/s1/rust_order_hybrid --db {db} --port {port} --fault {fault} --capacity 64 --max-connections 128 --timeout-ms 2000" \
       --mode full
     ```
   - Stage 3 (`slime_order` requires explicit capability grants; Slime fails closed without them):
     Pass `SLIME_GRANT_DB=<db>` and `SLIME_GRANT_NET=loopback` (and `SLIME_GRANT_FS_ROOT=<db_dir>` when running `SLIME_ORDER_FAULT_INJECT=1` builds under `harness.mjs --mode full` so the `.paused` fault marker can be written).

3. **Rollback triggers (stop advancing and cut proxy back immediately):**
   - `z05_shadow_mismatches > 0` during Stage 1a (`shadow`).
   - Any non-zero HTTP 5xx spike or receipt byte mismatch on `POST /import` replay or `GET /requests/<id>`.
   - Any `PRAGMA integrity_check != ok` or `sum(orders.cents) != ledger.total`.
   - Instant in-process rollback from Stage 1b: restart with `Z05_POLICY=rust` (zero DB migration required).
   - Instant service rollback from Stage 3: switch proxy back to Stage 0 `rust_order` pointing at the exact same SQLite database file (both services share identical `orders`, `requests`, and `ledger` tables and canonical JSON receipts).

4. **Upgrade-diff history replay (`slime upgrade-diff OLD NEW --history FILE --json`):**
   Pass `--slime "$SLIME"` to `verify_migration.py` (or run standalone):
   ```sh
   python3 -B migrations/rust_order_to_slime/verify_migration.py \
     --slime "$SLIME" \
     --rust-order "$OUT/s0/rust_order" \
     --hybrid-v1 "$OUT/s1/rust_order_hybrid" \
     --hybrid-v2 "$OUT/s2/rust_order_hybrid" \
     --hybrid-bad "$OUT/sbad/rust_order_hybrid" \
     --slime-order "$OUT/s3/slime_order"
   ```
   Verifies `slime upgrade-diff` replays recorded `z05_policy` history (`z05_policy_version` `1 -> 2` caught with exit `3` / `breaking: true`, while additive `z05_is_valid_order_id` reports `breaking: false`).
