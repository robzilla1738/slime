# Slime Shop End-to-End Product (`X08`)

`apps/slime_shop/product` composes ordinary Slime packages into one complete, capability-scoped service while keeping the reference `apps/slime_shop/server/main.slime` (Shop `A08`/`A16` baseline) and `apps/slime_shop/web/server` (`Y02` reference) untouched.

## Packages composed

| Package | Capabilities | Role |
| --- | --- | --- |
| `packages/web` | `[]` | Escaping, routing, sessions/CSRF/Origin, ETag/304, OpenAPI 3.1.0, security headers |
| `packages/ops` | `[]` | W3C `traceparent` child spans, readiness/liveness phase machine, sensitive-key redaction |
| `packages/db` | `[]` | Provider semantics (`transactional_ddl`), `fnv1a_32` migration checksums, plan validation |
| `packages/db_sqlite` | `["Db"]` | SQLite WAL + `synchronous=FULL` execution and schema version reader |
| `packages/rate_limiter` | `[]` | `TokenBucket` overload budget (`429 Retry-After: 1`) |
| `std/crypto` | `[]` | SHA-256 digests and constant-time `ct_eq_bytes` |
| `apps/slime_shop/web/shared` | `[]` | Order validation/pricing shared verbatim with browser Wasm (`243 B` raw) |
| `apps/slime_shop/catalog` & `payments` | `[]` | Catalog SKU, opening stock, overflow-checked charges |

## Build and run

```sh
slime build apps/slime_shop/web/shared/src/lib.slime --lib --target web --release --out out/wasm
cp out/wasm/lib.wasm out/static/shop_web.wasm
cp runtime/slime-rt-web/slime_web.mjs out/static/slime_web.mjs
cp apps/slime_shop/web/static/boot.mjs out/static/boot.mjs
slime build apps/slime_shop/product --target native --release -o out/product

env SLIME_GRANT_NET=loopback \
    SLIME_GRANT_DB="$PWD/out/shop.db" \
    SLIME_GRANT_FS_ROOT="$PWD/out/static" \
    SLIME_WEB_SECRET="<64-non-zero-hex-chars>" \
    SLIME_ADMIN_TOKEN="<operator-token-min-16-bytes>" \
    SLIME_TENANT_A_TOKEN="<optional-tenant-a-token>" \
    SLIME_TENANT_B_TOKEN="<optional-tenant-b-token>" \
    SLIME_VIEWER_TOKEN="<optional-readonly-token>" \
    out/product/shop_product --db "$PWD/out/shop.db" --port 8080 --static-dir .
```

## Verify

```sh
python3 -Bu apps/slime_shop/product/tests/verify_x08_e2e.py out/product/shop_product --static-dir out/static
node apps/slime_shop/product/tests/verify_x08_browser.mjs --binary out/product/shop_product --static-dir out/static
```

## Boundaries

- Default build binds loopback HTTP only; terminate TLS externally and pass `--secure-cookies`.
- SQLite runs single-host WAL + `synchronous=FULL`; concurrent writers serialize cleanly through a bounded `Chan<u8>` write token.
- No secrets, tokens, or personal paths are stored in plaintext in SQLite (`principals` stores SHA-256 hex digests) or logs.
