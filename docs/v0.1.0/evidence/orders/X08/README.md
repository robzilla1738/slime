# X08 · Serve an end-to-end product — Evidence

- **Order:** `X08` (`docs/v0.1.0/work/X08.md`)
- **Branch:** `v0.1.0/work/X08-serve-an-end-to-end-product`
- **Integration base:** `706a95cc2dcc63e234681e77aa4a4ed1f7420807` (`origin/v0.1.0/integration`)
- **Claimed anchor:** `shop` (`apps/slime_shop/product/` added; reference `apps/slime_shop/server/main.slime`, `apps/slime_shop/web/server/`, and `apps/order_service/slime_native/` left untouched with zero byte growth)
- **Zero edits to** `Cargo.toml`, `Cargo.lock`, `crates/`, `runtime/`, `packages/`, or `tools/ci_perf_baseline.json`.
- **Zero `SLIME_PERF_OVERRIDE`. Zero new third-party dependencies. Zero personal paths or secrets committed.**

## Environment & Tool Versions

- **Host:** `Darwin 27.3.0 arm64` (`Apple M5 Max`, `18` logical CPUs; concurrent swarm host load averages `37.69–51.29` during timing runs — disclosed explicitly below)
- **Toolchain:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `LLVM/Clang 23.1.8`, `Node v26.15.1`, `Python 3.15.3`, `sqlite3 3.54.0`
- **Browser:** headless Google Chrome driven over zero-dependency Node CDP WebSocket

## Deliverables (`apps/slime_shop/product/`)

Built `shop_product` composing ordinary Slime packages (every pure package declares `capabilities = []`; only `db_sqlite` declares `["Db"]`, and runtime enforces `SLIME_GRANT_NET`, `SLIME_GRANT_DB`, and `SLIME_GRANT_FS_ROOT`):

1. **`apps/slime_shop/product/slime.toml` + `slime.lock`:** composes `packages/web`, `packages/ops`, `packages/db`, `packages/db_sqlite`, `packages/rate_limiter`, `std/crypto`, `apps/slime_shop/web/shared`, `apps/slime_shop/catalog`, and `apps/slime_shop/payments`.
2. **`apps/slime_shop/product/src/repo.slime`:** typed SQLite repository layer (parameterized queries only; typed `BalanceRow`, `OrderRow`, `PrincipalRow`, `SessionRow`, `EventRow`, `TraceRow`, `MigrationStatus`), versioned transactional DDL migrations (`v1` -> `v2`) verified via `db.fnv1a_32` and `db.validate_migration_plan` + `db.ProviderSemantics.for_dialect(.Sqlite).transactional_ddl` + `db_sqlite.read_schema_version`, checksum tamper fail-closed check, `--fail-migration` atomic rollback path, durable `pending_work` table, idempotent startup recovery (`recover_pending_work`), and `request_traces` correlation store.
3. **`apps/slime_shop/product/src/main.slime`:**
   - HTTP/1.1 service (`tasks(max: 64)`, bounded `Chan<u8>` write serializer eliminating `SQLITE_BUSY` storms across 32 concurrent clients), security headers, ETag/304 static serving with `safe_static_path`, OpenAPI 3.1.0 (`/openapi.json`), streaming chunked SSR storefront (`/`), and progressive-enhancement browser Wasm island (`shop_web.wasm`, `243 B` raw / `217 B` CLI gzip / `226 B` `gzip -9 -c`).
   - Shared validation/pricing (`shop_web_shared`) compiled identically into both native server and browser Wasm.
   - Auth, RBAC, and tenant isolation: fail-closed `SLIME_WEB_SECRET` and `SLIME_ADMIN_TOKEN`, SHA-256 hashed principals checked with constant-time `crypto.ct_eq_bytes`, session cookie + HMAC CSRF + same-origin checks, `401` unauthenticated, `403` readonly writes, `403` cross-tenant `GET /orders/:id` IDOR, `403` operator-only `/metrics`/`/diagnostics`/`/state`, and tenant-filtered SSE (`/events` + `Last-Event-ID`).
   - Transactional outbox + WebSocket (`/ws` Origin+session+CSRF gated, pushing live committed order events in addition to initial balance).
   - Idempotency by both `id` and tenant-scoped `Idempotency-Key` (`UNIQUE(tenant_id, idemp_key)` + SHA-256 payload hash -> `200` exact-byte replay, `409` payload/tenant conflict).
   - Overload budgets: `rate_limiter.TokenBucket` -> `429 Too Many Requests` (`Retry-After: 1`) and `--max-inflight` -> `503 Service Unavailable` (`Retry-After: 1`).
   - Request-to-task correlation: W3C `traceparent` (`ops.parse_traceparent` -> `child_span` -> `format_traceparent`), `X-Request-Id`, `X-Task-Id` echoed on responses, logged as redacted JSON to stderr (`ops.is_sensitive_key`), and queryable via `/diagnostics` and `/diagnostics/requests/:id`.
   - Graceful `SIGTERM`/`SIGINT` drain: `/ready` transitions to `503` via `ops.evaluate_readiness` while `/health` stays `200` via `ops.liveness_http_status`, SSE/WS exit promptly, active tasks drain via `tasks(max: 64)`, and structured shutdown JSON logs `drained`.
   - Cancellation before commit (`499` half-close, `504` deadline -> rollback with zero DB mutation) and crash after commit (`SIGKILL` at `after_commit` leaves `pending_work='pending'` -> restart recovers exactly once and replays exact original receipt).
4. **`apps/slime_shop/product/tests/verify_x08_e2e.py`:** end-to-end HTTP/SQLite/fault/concurrency/upgrade verifier with independent read-only `sqlite3` ledger reconciliation.
5. **`apps/slime_shop/product/tests/verify_x08_browser.mjs`:** zero-dependency headless Google Chrome CDP verifier driving live SSR + Wasm island hydration + live quote + authenticated form checkout + SSE stock push (`7 -> 5`) + correlation headers.
6. **`apps/slime_shop/product/README.md`:** build, run, and boundary documentation.

## Bugs Found & Fixed During Development

1. **`charge_units` semantics in `shop_product/src/main.slime`:** `apps/slime_shop/payments` `charge_units(qty, price, balance)` returns the single-order charge (`qty * price`) after overflow checking, not `balance + charge`. Independent reconciliation in `verify_x08_e2e.py` caught order #3 computing `ledger=3000` instead of `7500` on the first run; fixed to compute `new_ledger = bal.ledger + charge` with checked `i64::MAX` bound.
2. **32-client SQLite write contention:** initial `shop_product` let all 32 concurrent `POST /orders` tasks call `conn.begin_tx(dl)` concurrently, triggering `SQLITE_BUSY` storms (`201=0, 409=0`, all `503`/`504`). Fixed at root cause with a bounded `writer_lock: Chan<u8>` token serializing write transactions (`commit_order_tx` and `record_request_trace`) while reads, HTTP parsing, auth, validation, SSE, and static serving stay concurrent -> `201=10, 409=22`, zero oversell, exact reconciliation.
3. **TCP `RST` on immediate overload close:** rejecting with `429`/`503` and immediately calling `close()` without reading the incoming request caused `ConnectionResetError: [Errno 54]` on macOS loopback. Fixed by draining up to 4 KiB with a 50 ms deadline before sending `429`/`503` (`Retry-After: 1`) and closing cleanly.

## Artifact Sizes & Linked Libraries (macOS ARM64, `--release`)

| Artifact | Raw (B) | Gzip-9 (B) | Code (B) | SHA-256 | Linked Libraries |
| --- | ---: | ---: | ---: | --- | --- |
| `shop_product` (new X08 product) | `622,496` | `299,678` | `535,532` | `fee8c774d3337aab9823159fffdaa0b3df76bae4111a0c51190f252553f2e83d` | `libSystem.B.dylib`, `libsqlite3.dylib` |
| `slime_shop` (untouched A08/A16 ref) | `172,696` | `64,014` (`64,003` stripped scorecard) | `103,992` | `f208a6ff43cd56b6de0a4b94d1d39cd844ab8315ca4622de7a9e3a6076c2dd20` | `libSystem.B.dylib`, `libsqlite3.dylib` |
| `slime_order` (untouched W5 ref) | `308,040` | `140,898` | `245,700` | `20422e1f3d6feb22f1f6d14fb40ffdd48be743b6731c1f789c9c17e7872628ed` | `libSystem.B.dylib`, `libsqlite3.dylib` |
| `rust_order` (W5 peer ref) | `540,680` | `230,152` | — | `444c45af667a65289cdbd1f5552edf47d3719d411037a9d2a0748566cc22eaaa` | `libsqlite3.dylib`, `libSystem.B.dylib` |
| `shop_web_server` (untouched Y02 ref) | `489,888` | `234,754` | `405,288` | `016db0ff6d69739eab7f04531b04f61081a53341d7f46d09ae8dcf96c9cb1ebd` | `libSystem.B.dylib`, `libsqlite3.dylib` |
| `shop_web_shared` (`lib.wasm`) | `243` | `217` (CLI) / `226` (`gzip -9 -c`) | `88` | — | browser Wasm |
| `interactive.html` (single-file offline checkout) | `21,337` | `7,701` (`6,752` br) | — | — | `< 10,000 B` gzip budget PASS |

Comparison vs prior checked-in `bench/v007/shop/scorecard_slime_native.json` (`508,728 B` raw / `201,788 B` gzip-9 / `392,976 B` stripped): untouched `slime_shop` is **`-66.1%` raw** and **`-68.3%` gzip-9** (strictly within `A16` `<= +2%` growth). `slime_order` is **`-43.0%` raw** and **`-38.8%` gzip-9** smaller than `rust_order`.

## Reproduce

```sh
export PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:/opt/homebrew/opt/llvm/bin:/opt/homebrew/opt/lld/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR="$PWD/.slime-local/targets/X08"
SLIME="$CARGO_TARGET_DIR/release/slime"
OUT="$CARGO_TARGET_DIR/x08_out"

cargo build --locked --offline --release -p slime-cli --bin slime
mkdir -p "$OUT/static" "$OUT/wasm" "$OUT/product" "$OUT/shop_native" "$OUT/slime_order" "$OUT/rust_order"

# Package unit tests (all 7 suites)
for p in packages/web packages/ops packages/db packages/db_sqlite packages/rate_limiter apps/slime_shop/web/shared apps/slime_shop; do
  "$SLIME" test "$p" --offline
done

# Build shared Wasm, <10 KB interactive bundle, shop_product, and reference binaries
"$SLIME" build apps/slime_shop/web/shared/src/lib.slime --lib --target web --release --out "$OUT/wasm"
cp "$OUT/wasm/lib.wasm" "$OUT/static/shop_web.wasm"
cp runtime/slime-rt-web/slime_web.mjs "$OUT/static/slime_web.mjs"
cp apps/slime_shop/web/static/boot.mjs "$OUT/static/boot.mjs"
node tools/slime_web.mjs bundle --wasm "$OUT/wasm/lib.wasm" \
  --html apps/slime_shop/web/interactive/index.html \
  --css apps/slime_shop/web/interactive/style.css \
  --app apps/slime_shop/web/interactive/app.mjs \
  --minify --gzip-budget-bytes 10000 --json --out "$OUT/interactive.html"
"$SLIME" check apps/slime_shop/product
"$SLIME" build apps/slime_shop/product --target native --release -o "$OUT/product"
SLIME_BIN="$SLIME" bash apps/slime_shop/build_native.sh "$OUT/shop_native" default
SLIME="$SLIME" bash apps/order_service/slime_native/build.sh "$OUT/slime_order"
bash bench/v007/rust_order/build.sh "$OUT/rust_order"

# X08 end-to-end product & Chrome CDP verification
python3 -Bu apps/slime_shop/product/tests/verify_x08_e2e.py "$OUT/product/shop_product" --static-dir "$OUT/static" --json-out "$OUT/x08_e2e.json"
node apps/slime_shop/product/tests/verify_x08_browser.mjs --binary "$OUT/product/shop_product" --static-dir "$OUT/static"

# Untouched Shop harness, S06 proofs, statement reuse, and 100/1000 scorecard
python3 -B bench/v007/shop/verify.py --server-cmd "env SLIME_GRANT_NET=loopback SLIME_GRANT_DB={db} $OUT/shop_native/slime_shop --db {db} --port {port} --timeout {timeout} --stop {stop} --recovery-stop {recovery_stop}"
python3 -B apps/slime_shop/tests/s06_proof_first.py "$OUT/shop_native/slime_shop"
python3 -B apps/slime_shop/tests/checkout_reuse.py "$OUT/shop_native/slime_shop"
python3 -B bench/v007/shop/scorecard.py --server-cmd "env SLIME_GRANT_NET=loopback SLIME_GRANT_DB={db} $OUT/shop_native/slime_shop --db {db} --port {port} --timeout {timeout}" --launches 100 --warm-requests 1000 --inventory "$OUT/shop_native/slime_shop" --out "$OUT/shop_scorecard_x08.json"

# Operations & W5 quick paired bench
node --test apps/order_service/ops/ops.test.mjs
python3 -m unittest tools/dist/test_y05_ops.py
node bench/v007/paired_bench/run_w5_paired.mjs --quick --slime-bin "$OUT/slime_order/slime_order" --rust-bin "$OUT/rust_order/rust_order" --out "$OUT/w5_quick_x08.json"
```

## Observed Results

- **Slime package tests (7/7 PASS):** `packages/web` `5/5`, `packages/ops` `3/3`, `packages/db` `3/3`, `packages/db_sqlite` `1/1`, `packages/rate_limiter` `2/2`, `shop_web_shared` `1/1`, `apps/slime_shop` `11/11`.
- **`slime check apps/slime_shop/product`:** `ok: package shop_product (10 package(s) checked, 0 errors)`.
- **`verify_x08_e2e.py` (7/7 PASS, `all_passed: true`):**
  - `scoped_capabilities_and_fail_closed_secrets`: PASS
  - `failed_upgrade_rollback_preserves_v1`: PASS (exit `11`, `migration_v2_failed_rolled_back`, DB remained at v1 with zero partial DDL and served existing/new v1 orders)
  - `schema_evolution_auth_idempotency_correlation_sse_drain`: PASS (v1->v2 replay byte-exact, `Idempotency-Key` replay `200` + conflict `409`, `401`/`403` RBAC + cross-tenant IDOR, W3C `traceparent` child span + `X-Request-Id` + `X-Task-Id` in `/diagnostics/requests/:id`, zero secret leaks in `/diagnostics` or stderr, tenant-filtered SSE, graceful `SIGTERM` drain log)
  - `cancel_before_commit_crash_after_commit_and_pending_recovery`: PASS (`before_commit` half-close `499` + deadline `504` rollback with `0` rows; `SIGKILL` at `after_commit` leaves `pending_work='pending'` -> restart recovers exactly once, `recovered_pending=1, pending_work=0`, exact replay `200`)
  - `concurrent_reservations_32_clients`: PASS (`201=10, 409=22`, zero oversell, exact SQLite reconciliation)
  - `overload_token_bucket_429_and_inflight_503`: PASS (`429 Retry-After: 1` and `503 Retry-After: 1`)
  - `static_openapi_prg_websocket_and_checksum_tamper`: PASS (traversal blocked, ETag `304`, OpenAPI `3.1`, no-JS PRG flash across reload, WS cross-origin `403` + live order push, tampered `_slime_migrations.checksum` fails closed exit `11`)
- **`verify_x08_browser.mjs` (Google Chrome headless CDP):** PASS (`wasm_hydrated: true`, `quote_text: "Total: $45.00 (7 left)"`, browser form checkout `Order #7`, live SSE stock push `"7 -> 5"`, `traceparent`/`X-Request-Id`/`X-Task-Id` present).
- **`slime upgrade-diff` failed app upgrade check (`shop_web_shared`):**
  - Breaking change (`q * SHOP_PRICE_CENTS` -> `q * 1u64`): **exit `3`**, `toml_preserved: True` (consumer untouched).
  - Compatible change (`0.1.0 -> 0.2.0`): **exit `0`**, applied cleanly, `--restore <digest>` **exit `0`**, `byte_exact: True`.
- **`bench/v007/shop/verify.py` (untouched `slime_shop`):** ALL PASS (`before_begin`, `after_begin`, `after_receipt`, `before_commit`, `after_commit`, `crash_during_recovery`, `concurrent_48`, `fragmentation_and_validation`, `aborts_499_504`). Note: `--also-controls` is `--library`-only and was not run on `--server-cmd`.
- **`s06_proof_first.py` & `checkout_reuse.py`:** ALL PASS (`metrics.rejected == 5`, `DROP TABLE receipts` -> `503` on `/orders/1` & `/state`, statement reuse after schema change/ignored writes/abort/conflict/retry).
- **`apps/order_service/ops/ops.test.mjs` & `tools/dist/test_y05_ops.py`:** `5/5` PASS and `9/9` PASS (`2.019 s`).
- **`bench/v007/shop/scorecard.py` (untouched `slime_shop`, host load avg `42.20 / 51.29 / 38.28`):**
  - Cold launch + first durable commit (`n=100`): p50 `12.689 ms`, **p95 `28.793 ms`**, p99 `34.552 ms` (target `<= 50 ms`: **PASS**; vs prior `19.157 ms` idle)
  - Warm durable commit (`n=1,000`): p50 `0.532 ms`, **p95 `0.693 ms`**, p99 `7.628 ms` (target `<= 5 ms`: **PASS**, moonshot `<= 2 ms` met; vs prior `3.187 ms`)
  - Warm receipt replay (`n=1,000`): p50 `0.367 ms`, **p95 `0.472 ms`**, p99 `0.542 ms` (target `<= 2 ms`: **PASS**, moonshot `<= 1 ms` met; vs prior `2.479 ms`)
  - 32-client peak process-tree RSS: **`2.656 MiB`** (`2,785,280 B`, target `<= 64 MiB`: **PASS**; vs prior `3.078 MiB`)
  - Compressed download (`gzip -9`): **`64,003 B`** (target `<= 5 MiB`: **PASS**, moonshot `<= 200 KiB` met)
  - `target_checks`: **5/5 `true`**
- **`bench/v007/paired_bench/run_w5_paired.mjs --quick` (single trial, `c=1,4`, host load avg `37.69–39.58`):**
  - `slime_native c=1`: `1,885.97 req/s`, p50 `0.38 ms`, p95 `0.579 ms`, p99 `1.171 ms`, CPU `0.4559 ms/req`, RSS `4.375 MiB`, `0` errors, `eligible: true`
  - `rust_native c=1`: `2,769.40 req/s` (`slime/rust = 0.681x`), p99 `1.336 ms` (`slime/rust = 0.877x`), CPU `0.1462 ms/req` (`slime/rust = 3.117x`), RSS `4.406 MiB`, `0` errors, `eligible: true`
  - `slime_native c=4`: `2,724.02 req/s`, p50 `1.007 ms`, p95 `1.366 ms`, p99 `3.768 ms`, CPU `0.5284 ms/req`, RSS `5.250 MiB`, `0` errors, `eligible: true`
  - `rust_native c=4`: `8,102.47 req/s` (`slime/rust = 0.336x`), p99 `2.402 ms` (`slime/rust = 1.569x`), CPU `0.0944 ms/req` (`slime/rust = 5.598x`), RSS `7.688 MiB` (`slime/rust = 0.683x`), `0` errors, `eligible: true`
  - `100` idle clients: `slime_native` **`0 ms` CPU (`0.0%` of one core, `< 0.5%` PASS)**; `rust_native` `0 ms` CPU.
  - **`verdict: "fail"`** — **missed targets preserved honestly** (`rps_ge_rust: false`, `cpu_per_req_le_1_2x_rust: false`, matching the existing `S06` W5 parity backlog; `all_eligible: true`, `idle_cpu_lt_0_5_pct: true`).

## Applicable Scorecard Rows & Honest Open/Missed Items

| Row | Status in `X08` | Notes |
| --- | --- | --- |
| `A01` Correctness | Partial (X08 scope green) | All 7 package suites, `verify_x08_e2e.py`, `verify_x08_browser.mjs`, `bench/v007/shop/verify.py`, `s06_proof_first.py`, `checkout_reuse.py`, and `upgrade-diff` passed; 3 bugs caught and fixed at root cause. |
| `A05` Task progress | Partial (X08 scope green) | 32-client concurrent reservations (`10x201, 22x409`), 48-client Shop wave, cancellation `499`/`504`, graceful `SIGTERM` drain, SSE cap all pass. Multi-worker 100k/200k/40k sweep belongs to `S07`/`Q02`. |
| `A07` Durable service W5 | **MISSED (parity gap, matches `S06`)** | `--quick` (`c=1,4`, busy host load `38–40`): `0` errors, `p99 <= 3.77 ms`, idle `0.0%` CPU, lower RSS at `c=4`, **but** `slime/rust` goodput `0.681x` (`c=1`) / `0.336x` (`c=4`) and CPU/req `3.12x` / `5.60x` (`> 1.20x`). Quiet-host full 5×30s × 1/4 cores × 1/4/16/32 clients campaign remains open. |
| `A08` Shop and storage | **PASS (macOS ARM64)** | Cold p95 `28.793 ms` (`<=50`), warm commit p95 `0.693 ms` (`<=5`), warm retry p95 `0.472 ms` (`<=2`), 32-client RSS `2.656 MiB` (`<=64`), gzip `64,003 B` (`<=5 MiB`). Linux x86-64 rerun and physical power cuts remain separate (`S06`). |
| `A09` Recording and replay | Partial (offline upgrade replay) | `slime upgrade-diff` blocked breaking `shop_web_shared` upgrade (exit `3`) and restored compatible upgrade byte-exact. Sustained recording overhead belongs to `T02`/A30. |
| `A15`/`A16` Artifact size & growth | PASS (Shop/W5 refs) | Untouched `slime_shop` `-66.1%` raw / `-68.3%` gzip-9 vs locked reference; `slime_order` `-43.0%` raw vs `rust_order`; `shop_web_shared` `243 B` raw / `217 B` gzip; `interactive.html` `7,701 B` gzip (`<10 KB`); `shop_product` `622,496 B` raw / `299,611 B` gzip. |
| `A24` Application breadth | Partial (Shop product green) | Complete end-to-end product built solely with ordinary Slime packages and scoped runtime grants, verified in real Chrome CDP + Python independent SQLite reconciliation. All 9 journeys together belong to `Q06`/`Q09`. |
| `A13`, `A14`, `A18`, `A19`, `A21`, `A22` | Separate orders / open | Orbit/Notes (`A13`), real-time audio (`A14`), F100/Studio/CI (`A18`), full 7-family Rust/Blood suite (`A19`), external consumers & multi-OS hosts (`A21`), and 7,200 s endurance (`A22`) are outside single-order `X08` scope. |

## Round 2 review fixes (returned by `helium-cedar`)

All 3 bugs returned in review of `674a94e2` (PR #497) were fixed at root cause, rebuilt byte-for-byte on raw size (`622,496 B`, `+67 B` gzip-9 to `299,678 B`, SHA-256 `fee8c774d3337aab9823159fffdaa0b3df76bae4111a0c51190f252553f2e83d`), and verified with regressions:

1. **Anonymous session tenant isolation (`apps/slime_shop/product/src/main.slime`, `repo.slime`):** `create_session` now assigns each anonymous storefront session its own isolated tenant (`anon-<sid>`, role `guest`) instead of `tenant-a`/`customer`, and `lookup_session` rejects empty `tenant_id`/`role` instead of falling back to `tenant-a`/`customer`. Anonymous cookies get `403` on `tenant-a` orders, do not see `tenant-a` orders on `/`, and do not receive `tenant-a` events on `/events` or `/ws`.
2. **`Idempotency-Key` includes order ID (`apps/slime_shop/product/src/repo.slime`, `main.slime`):** `hash_order_payload(order_id, sku, qty)` now hashes `{order_id}:{sku}:{qty}` so reusing an `Idempotency-Key` with a different order `id` returns `409 Conflict` without creating the second order or replaying the first order's receipt (matching the IETF `Idempotency-Key` draft).
3. **Startup token revocation (`apps/slime_shop/product/src/repo.slime`):** `upsert_principal` now executes `DELETE FROM principals WHERE principal_id = ?` when the env token is empty, so restarting without `SLIME_TENANT_B_TOKEN` immediately revokes the prior token (`401`).
4. **Test corrections (why changed, per `AGENTS.md`):**
   - `verify_x08_e2e.py`: updated `Idempotency-Key` check from expecting `200` on distinct `id: 99` to expecting `409` (and `404` on `/orders/99`), while confirming identical `{id: 3, sku: 101, qty: 2}` replay still returns `200` with exact bytes; added anonymous cookie isolation (`/`, `403` on `/orders/3`, no `tenant-a` SSE leak) and restart revocation (`401` when `SLIME_TENANT_B_TOKEN` is unset); updated `/ws` test to assert `tenant-a` order #5 is not pushed to a guest WS session while the guest's own CSRF-protected order #6 is pushed.
   - `verify_x08_browser.mjs`: updated post-checkout check to assert guest cookie gets `403` on `tenant-a` order #8 and does not list it on `/` while still showing its own order #7 and updated public catalog stock `5` on reload. Also waits for Chrome exit before `rmSync` cleanup.
5. **Re-verified on rebuilt `shop_product` (`622,496 B` raw / `299,678 B` gzip-9):**
   - `slime check --offline --locked apps/slime_shop/product`: `ok: package shop_product (10 package(s) checked, 0 errors)`.
   - `verify_x08_e2e.py`: **7/7 PASS** (`all_passed: true`, including `concurrent_reservations_32_clients`: `201=10, 409=22`).
   - `verify_x08_browser.mjs`: **PASS** (`wasm_hydrated: true`, `quote_text: "Total: $45.00 (7 left)"`, `guest_isolated_from_tenant_a: true`).
6. **Non-external proof target still open (`--missed` + `--second`):** A07 W5 parity (goodput `0.681x`/`0.336x`, CPU/req `3.12x`/`5.60x` vs `rust_order`) remains unchanged and honestly disclosed from Round 1.

## Remaining Risks & Open Items

- **W5 Rust parity (`A07`):** `slime_order` remains behind `rust_order` on goodput (`0.681x` at `c=1`, `0.336x` at `c=4`) and CPU/req (`3.12x` / `5.60x`) on `--quick`; requires dedicated `S06`/W5 architectural optimization and a quiet-host 5×30s campaign (1 and 4 cores, 1/4/16/32 clients).
- **Single-host macOS ARM64 run:** Linux x86-64, Windows x86-64, and quiet-host re-measurements were not run in this session (also note concurrent swarm load average `37.69–51.29` during timing runs).
- **Browser matrix:** verified in headless Google Chrome via CDP; Safari/WebKit and Firefox reruns on `shop_product` remain open (Playwright package not installed in this environment).
- **No TLS termination or external payment processor built in:** `shop_product` binds loopback HTTP only and simulates local payment arithmetic (`apps/slime_shop/payments`).
- **Source-level `shop_product` `with` / typed SQL macros:** `shop_product` uses `uses { ... }` declarations, pure `capabilities = []` library manifests, runtime `SLIME_GRANT_*` scoping, and a typed `src/repo.slime` repository wrapper over parameterized `DbConn` statements.
