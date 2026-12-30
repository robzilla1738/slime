# Y02 · Offer a full web application stack — Evidence

- **Agent:** `y02-builder`
- **Branch:** `v0.1.0/work/Y02-offer-a-full-web-application-stack`
- **Base commit (`origin/v0.1.0/integration`):** `26fc2736` (started from `1201c701296c784d73f0e0f99cfede5be64a6579`; Round 2 Linux suite + workspace `clippy` ran on `f60105e5` incl. `W04`/`C06`, then merged `ff6491cc` [`PR #131`] and `26fc2736` [`PR #134`] with zero file overlap)
- **Claimed write scope:** `packages/web`, `apps/slime_shop/web`, `runtime/slime-rt-web/slime_web.mjs`, `runtime/slime-rt-web/slime_web.d.mts`, `tools/slime_web.mjs`, `crates/slime-cli/tests/y02_web_stack.rs`, `docs/v0.1.0/evidence/orders/Y02`
- **Zero edits to** `std/http.slime`, `apps/slime_shop/src/lib.slime`, `apps/slime_shop/server/main.slime`, `crates/` compiler/runtime crates, C runtime files, or `tools/ci_perf_baseline.json`.
- **Zero `SLIME_PERF_OVERRIDE`. Zero new third-party Rust or JS dependencies. Zero hardcoded home-directory paths.**
- **Open external hardware check:** `hardware: a slow phone and an iPhone with Safari` (stays open until measured on physical hardware).

## Hosts and Toolchains

- **macOS ARM64 (`arm64-apple-darwin`):** `rustc 1.100.1`, LLVM 23 (`clang`/`llvm-config`), `Node v26.15.1`, `Python 3.15.3`, Playwright Chromium, Firefox (`firefox-1589`), WebKit.
- **Linux x86-64 (`boat.dev --from slime-v010-base`, Round 1 `bx_hkawjpbw` deleted; Round 2 `bx_mtkzvj7x` deleted):** `7.0.0-44-generic` x86_64, `rustc 1.101.0`, `cargo 1.101.0`, LLVM 23 (`/usr/lib/llvm-23/bin/clang`), `Node v24.22.1`, `Python 3.12.3`, `Google Chrome 151.0.7922.108` (`firefox` and `webkit` not installed in base image).

## Deliverable Summary

| Component | Path | Capability / Role |
| --- | --- | --- |
| Core web package | `packages/web/` | Pure capability-free Slime (`edition = "2026"`, dep `std/crypto` with `capabilities = []`): HTML/attr/JS/inline-JSON escaping, `HtmlBuf` blocking `on*` handlers, URL/redirect/header/SSE sanitization, HTTP chunk framing, typed routing (`:u32`/`:slug`/`:str`), percent-decoding, query parsing, `safe_static_path`, urlencoded + RFC 7578 multipart parsing, upload allowlist + PNG magic verification, HMAC-SHA256-PRF session IDs, constant-time session-bound CSRF tokens, duplicate-cookie shadowing defense, Origin/Referer checks, SHA-256 ETag/`If-None-Match`, security headers, OpenAPI 3.1.0 emitter |
| Shared validator/pricer | `apps/slime_shop/web/shared/` | Single Slime package (`shop_web_shared`) compiled to both native server binary and browser Wasm (`243 B` raw) |
| Progressive-enhancement runtime | `runtime/slime-rt-web/slime_web.mjs`, `slime_web.d.mts` | Zero-dep ESM + TS declarations: inert `<template>` sanitization (`innerHTML` used solely on `<template>` prior to `sanitizeSubtree`), keyed `morph()` preserving focus/selection/`<details open>`/dirty inputs/scroll, `hydrate()` islands, `enhance()` with `pushState`/`replaceState`/`popstate`, `aria-busy` + monotonic `navSeq` stale-response guard, `X-Slime-Fragment: 1`, `X-Slime-Redirect`, `loadWasm()` with JSPI (`WebAssembly.Suspending`/`promising`) and async fallback, `hasWorkers`/`hasWebGpu`/`probeWebGpu`, SSE (`connectEvents` with `pagehide` cleanup & backoff), same-origin WebSocket (`connectSocket` with bounded queue & backoff) |
| Tooling CLI | `tools/slime_web.mjs` | `bundle` (minify + raw/gzip/brotli budgets), `dev` (recursive watch, SSE `/__slime_reload`, CSS hot swap, ETag/304, pre-`URL` raw `%2e`/`%2f`/`%5c` traversal block), `gen-client` (OpenAPI 3.1.0 -> typed `client.mjs` + `client.d.mts` with field/integer validation, CSRF header + WS `?csrf=`), `gen-slime-types` (TS `.d.mts` -> `.slime` structs & JS host contracts, rejecting unsupported types loudly), `adapt` (`node`, `cloudflare`, `deno`, `docker`, `static`) |
| Standalone `< 10 KB` interactive island | `apps/slime_shop/web/interactive/` | Single-file offline/HTTP Shop checkout island compiled with `shop_web_shared` Wasm, reporting `engine`, `jspi`, `workers`, `webgpu` |
| Full-stack SSR Shop server | `apps/slime_shop/web/server/` | Chunked streaming SSR (`/` and `/orders/new`), fragment mode, `/health`, `/ready`, `/openapi.json` (ETag/304), `/items/:sku:u32`, `/orders/:id:u32` (HTML + JSON), `POST /orders` (urlencoded + strict JSON, Origin + CSRF, SQLite WAL+FULL parameterized queries, idempotent 200 replay, 409 conflict, PRG flash persistence across refresh with field-exact `aria-invalid`), `POST /orders/:id:u32/note` (64 KiB cap -> 413, allowlist + PNG magic -> 415, SHA-256 `store_key`, `Fs.mkdir_p` + `Fs.write_atomic`), `GET /attachments/:id:u32` (`attachment` + `nosniff`), `POST /session/rotate`, `GET /static/*`, `GET /events` (SSE + `Last-Event-ID` + `retry: 2000` + `Chan.bounded` `recv_wait` 250 ms heartbeat), `GET /ws` (Origin+session+CSRF pre-upgrade 403, `Ws.server_upgrade`, Ping/Pong, echo, Close, unmasked close), fail-closed on missing/invalid/all-zero `SLIME_WEB_SECRET`, `tasks(max: 64)` |
| Generated schemas & bindings | `apps/slime_shop/web/gen/` | `openapi.json`, `client.mjs`, `client.d.mts`, `browser_host.d.mts`, `browser_host.slime` (`slime check` 0 errors, 0 warnings; byte-exact regeneration verified on Linux) |
| Deployment adapters | `apps/slime_shop/web/adapters/` | `node`, `cloudflare`, `deno`, `docker`, `static` (note `*.wasm` is gitignored; run `slime_web.mjs adapt` to populate `app.wasm` before launching adapter targets) |
| Verification suites | `crates/slime-cli/tests/y02_web_stack.rs`, `apps/slime_shop/web/tests/verify_y02_browsers.mjs` | End-to-end Rust security/SSR/realtime/tooling integration suite + 3-browser Playwright harness |

## Artifact Sizes & `< 10 KB` Compressed Budget

All sizes measured directly from `slime build --release` and `node tools/slime_web.mjs bundle --minify --gzip-budget-bytes 10000 --json`:

| Artifact | Platform | Raw (B) | Gzip (B) | Brotli (B) | Code (B) | Budget |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| `lib.wasm` (`shop_web_shared`) | macOS ARM64 / Linux x86-64 | `243` | `217` (CLI) / `226` (`gzip -9 -c`) | `181` | `88` | `< 2,000 B` |
| `interactive.html` (single-file, Round 2 final) | Linux x86-64 (`Node v24.22.1`) | `20,888` | **`7,689`** | **`6,656`** | — | **`< 10,000 B` (23.1% under gz)** |
| `interactive.html` (pre-`aria-busy`/`navSeq` edit) | macOS ARM64 (`Node v26.15.1`) | `20,232` | `7,354` | `6,446` | — | `< 10,000 B` |
| `shop_web_server` ELF (Round 2 final) | Linux x86-64 | `496,704` | — | — | `438,378` | — |
| `shop_web_server` Mach-O (pre-Round-2 edits) | macOS ARM64 | `423,184` | — | — | `349,880` | — |

Final `interactive.html` asset breakdown (Linux x86-64, Round 2):

- `wasm`: `243 B` raw | `220 B` gzip | `181 B` brotli
- `runtime_js`: `15,001 B` raw | `5,124 B` gzip | `4,547 B` brotli
- `app_js`: `2,751 B` raw | `1,265 B` gzip | `1,080 B` brotli
- `css`: `1,140 B` raw | `565 B` gzip | `447 B` brotli

## Browser & Security Verification

### Failing Controls Caught & Fixed During Development

1. **Multipart final header line (`packages/web/src/forms.slime`):** failed when `\r\n` ended at `head_end`; fixed `line_end` boundary check (now 5/5 tests pass).
2. **SSE busy/EOF loop (`apps/slime_shop/web/server/src/main.slime`):** `Clock.sleep_until_ns` is non-blocking, sending 20 `: ping` lines in 2 ms and closing; fixed with `Chan.bounded(1).recv_wait(250 ms)`, `retry: 2000`, and `pagehide` cleanup in `slime_web.mjs`.
3. **Dev server `%2e%2e` normalization (`tools/slime_web.mjs`):** Node's `new URL()` normalized `/%2e%2e/index.html` to 200 before static containment; fixed by rejecting raw `%2e`, `%2f`, `%5c`, `\`, `\0`, `.`, and `..` prior to `new URL()`.
4. **WebKit rapid navigation / reload flash race (`runtime/slime-rt-web/slime_web.mjs` + `verify_y02_browsers.mjs`):** stress testing caught `verify_y02_browsers.mjs` line 240 failing when `waitForURL("/")` resolved before `onPop`'s `fetch("/")` finished `morph()`. Fixed at root cause by adding `aria-busy="true"` during `navigate()`/`onSubmit()` and a monotonic `navSeq` guard so stale responses can never `morph()` over newer navigations, plus waiting for `aria-busy !== "true"` in `verify_y02_browsers.mjs` and asserting `#f-id` value persists on refresh.
5. **Exact `aria-invalid` field targeting (`apps/slime_shop/web/server/src/main.slime`):** SSR previously marked `#f-id` `aria-invalid="true"` for any non-zero flash error; fixed to target `#f-id` (1/2), `#f-sku` (3), or `#f-qty` (4/5/6).
6. **Generated WS client CSRF & strict TS type rejection:** `gen-client` now appends `?csrf=` on CSRF-protected WebSocket operations; `gen-slime-types` rejects unsupported TypeScript types (e.g. `typeof fetch`) loudly rather than emitting `any`.
7. **Missing `uploads/` directory (`main.slime`):** `Fs.write_atomic` does not auto-create parent directories; added `Fs.mkdir_p(upload_dir)`.

### Round 2 Fixes (`#890` Blind Adversarial Review — all 12 defects fixed)

1. **`morph()` XSS hardening (`runtime/slime-rt-web/slime_web.mjs`):** uppercase tag normalization (`<svg><script>`, `<math><script>`), recursive `template.content` sanitization, stripping `STYLE`, `FOREIGNOBJECT`, `ANIMATE`, and `SET`, and adding `data` to `URL_ATTRS`.
2. **SSE `Last-Event-ID` panic DoS (`apps/slime_shop/web/server/src/main.slime`):** clamped `since_seq <= 9223372036854775807u64` before `.to_i64()`.
3. **Duplicate-cookie shadowing past entry 64 & multi-header `Cookie:` (`packages/web/src/security.slime`, `main.slime`):** `get_cookie` scans all entries directly without the 64-entry cap (failing closed on duplicate or `> 8192 B`); `read_request` joins all `Cookie:` header lines from `raw_head` and returns `400` on invalid UTF-8 / `> 8192 B` without falling back.
4. **Canonical `u32` client/adapter validation (`boot.mjs`, `interactive/app.mjs`, `tools/slime_web.mjs`):** validates `/^[1-9][0-9]{0,9}$/` and `<= 4294967295` before invoking Wasm (rejecting `"4294967297"`, `"1.5"`, `"01"`, `"0x65"`).
5. **`HtmlBuf` & `setAttr` guard bypasses (`packages/web/src/escape.slime`, `slime_web.mjs`):** `is_forbidden_attr` blocks `on*` and `srcdoc` across `attr`, `attr_bool`, and `attr_url`; `setAttr` blocks `on*` and `srcdoc`.
6. **CSP nonce / CRLF injection (`packages/web/src/security.slime`):** `is_valid_csp_nonce` enforces strict base64/base64url chars (`<= 128 B`), omitting invalid nonces.
7. **`connectEvents` `Last-Event-ID` preservation (`slime_web.mjs`):** avoids calling `es.close()` inside `onerror` unless `readyState === EventSource.CLOSED`, letting native `EventSource` preserve and resend `Last-Event-ID`.
8. **SSE saturation cap (`main.slime`):** bounded `sse_slots` channel (`MAX_SSE_CONNECTIONS = 16`, returning `503` when full), keeping 48 task slots open for `/health`, `/ready`, `/orders`, and SSR.
9. **Malformed hash `URIError` (`slime_web.mjs`):** `decodeURIComponent` wrapped in `try/catch` inside `swapFromResponse`.
10. **Docker/Fly/Caddy HTTPS alignment (`tools/slime_web.mjs`, `apps/slime_shop/web/adapters/docker/`):** `Dockerfile` adds `--secure-cookies`, `SLIME_GRANT_NET=loopback`, `SLIME_GRANT_DB=/data/shop.db`, and documents required `SLIME_WEB_SECRET` + loopback sidecar TLS topology.
11. **Multipart edge cases (`packages/web/src/forms.slime`):** accepts blank `filename=""` inputs and verifies `\r\n`/`--` immediately after boundary delimiters so `--B10` inside a `--B1` part is preserved.
12. **Tooling & hygiene (`tools/slime_web.mjs`, `gen/client.mjs`, `main.slime`):** strips `export\s+` before `minifyJs`; `gen-slime-types` validates `export type` aliases and rejects unions like `string | number`; removed trailing blank line at `client.mjs:26`; checked attachment metadata `INSERT` result (returns `503` on failure).

### Verification Results

```sh
slime test packages/web --offline
slime test apps/slime_shop/web/shared --offline
slime check apps/slime_shop/web/gen/browser_host.slime
node tools/slime_web.mjs bundle --wasm lib.wasm --html apps/slime_shop/web/interactive/index.html --css apps/slime_shop/web/interactive/style.css --app apps/slime_shop/web/interactive/app.mjs --minify --gzip-budget-bytes 10000 --json --out interactive.html
cargo test --locked -p slime-cli --test y02_web_stack -- --nocapture
bash tools/check_docs_codeblocks.sh
cargo clippy --locked --workspace --all-targets -- -D warnings
```

- **Linux x86-64 (`bx_mtkzvj7x` deleted, final Round 2 tree merged with `f60105e5`):**
  - `slime test packages/web --offline`: **5 passed; 0 failed (164.38 ms)** (includes Round 2 `HtmlBuf`, >64 cookies, CSP nonce/CRLF, blank multipart `filename=""`, `--B10` prefix regressions)
  - `slime test apps/slime_shop/web/shared --offline`: **1 passed; 0 failed (3.25 ms)**
  - `slime check apps/slime_shop/web/gen/browser_host.slime`: **0 errors, 0 warnings**
  - `gen-client` & `gen-slime-types` reproducibility: **byte-exact match** vs `apps/slime_shop/web/gen/{client.mjs,client.d.mts,browser_host.slime}`; `bundle --minify` emits zero `export ` keywords (`NO_EXPORTS_OK`)
  - All 5 `adapt` targets (`node`, `cloudflare`, `deno`, `docker`, `static`) generated cleanly; `DOCKER_OK` (`--secure-cookies`, `SLIME_GRANT_NET=loopback`); Node adapter Round 2 passed (`4294967397`, `01`, qty `4294967297`, `0x65`, `1.5` all return `400`; `101/3` returns `200` `"4500"`)
  - `y02_web_stack` (`y02_shop_web_ssr_security_realtime_and_tooling`): **1 passed; 0 failed (19.28 s)** (includes Round 2 `Last-Event-ID: 18446744073709551615`, >64 cookie shadowing, duplicate `Cookie:` headers, duplicate `Host` `400`, 16-slot SSE cap leaving 17th `503` and `/health` `200`, `bundle --minify` no `export `, `gen-slime-types` union rejection)
  - Headless **Google Chrome 151.0.7922.108** via CDP (Round 2 final): **`CHROME_R2_ALL_PASS`** (`ran: 0`, `<svg><script>`, `<math><script>`, `<template><script>`, `<style>`, `<foreignObject>`, `<animate>`, `srcdoc`, `onclick` all stripped; `/frag-ok#%ZZ` safe; `Last-Event-ID` preserved `[null, "1", "2"]` across SSE reconnect; client Wasm + `boot.mjs` reject non-canonical/`> u32::MAX` inputs identically to server; Wasm hydration sentinel `42` preserved across navigation)
  - `bash tools/check_docs_codeblocks.sh`: **95/95 OK** (`check=11, run=47, compile_fail=37, ignore=0`)
  - `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings**
- **macOS ARM64 (`arm64-apple-darwin`):**
  - `slime test packages/web --offline`: **5 passed; 0 failed (175.18 ms)**
  - `slime test apps/slime_shop/web/shared --offline`: **1 passed; 0 failed (125.52 ms)**
  - `slime check apps/slime_shop/web/gen/browser_host.slime`: **0 errors, 0 warnings**
  - `y02_web_stack`: **1 passed; 0 failed (35.41 s)** (pre-`aria-busy`/`navSeq` + `aria-invalid` edits)
  - `verify_y02_browsers.mjs` (pre-`aria-busy`/`navSeq` + `aria-invalid` edits): Chromium **PASS** (`jspi=yes`), Firefox **PASS** (`jspi=yes`), WebKit **PASS** (`jspi=yes`) — *disclosed:* local macOS re-run after the final 24-line `slime_web.mjs` + 6-line `main.slime` edits was paused under the host macOS memory throttle (`#840`); please re-run `verify_y02_browsers.mjs` across all 3 macOS browsers once the throttle lifts.

## Applicable Acceptance Rows (`A01, A23, A24, A25, A26`)

- **A01 (Correctness):** Zero known unresolved defects in the Y02 stack; fail-closed validation/secret/type-generation paths, real escaping/CSRF/SQLi/CSWSH/upload controls, and the WebKit navigation race fixed at root cause (`aria-busy` + `navSeq`). Honest gap: final macOS 3-browser re-run deferred under host memory throttle.
- **A23 (First-use success):** Pure capability-free `packages/web`, offline `< 10 KB` interactive checkout bundle, single-command `slime_web.mjs` codegen/bundle/dev/adapt workflows, and working no-JS SSR path. (Full 20-developer cohort study is outside Y02's single-order scope.)
- **A24 (Application breadth):** End-to-end Shop workflow implemented solely with ordinary Slime packages (`packages/web`, `apps/slime_shop/web/shared`, `std.http`, `std.crypto`) and standard browser APIs (DOM, `fetch`, History, `EventSource`, `WebSocket`, WebAssembly/JSPI, WebGPU probe).
- **A25 (Reason to switch):** Single shared Slime validation/pricing binary emits `243 B` Wasm (`217–226 B` gzip, `181 B` brotli) and a `7,689 B` gzipped (`6,656 B` brotli) zero-dependency interactive checkout page with bidirectional TS/Slime types.
- **A26 (Maintenance and trust):** Default-deny capability grants (`SLIME_GRANT_NET`, `SLIME_GRANT_DB`, `SLIME_GRANT_FS_ROOT`), pure capability-free `packages/web`, explicit `SLIME_WEB_SECRET` fail-closed startup, zero `unsafe`/C edits, and reproducible generated client/binding diffs.

## Remaining Risks & Open External Checks

- **Open external hardware check (stays open, never counted as passed):** `hardware: a slow phone and an iPhone with Safari`.
- **macOS re-run after final `aria-busy`/`navSeq` + `aria-invalid` edits:** paused under host macOS memory throttle (`#840`); Linux x86-64 Chrome CDP, `y02_web_stack`, `gen-*` diff, Node adapter, `check_docs_codeblocks.sh`, and workspace `clippy` ran on the final tree.
- **WebKit/Firefox on Linux:** not installed in `slime-v010-base`; verified on macOS ARM64 prior to the final `aria-busy`/`navSeq` edit.
- **Deployment adapters (`*.wasm`):** `.gitignore` ignores `*.wasm`; invoke `tools/slime_web.mjs adapt` with the built `lib.wasm` to populate `app.wasm` before running the Node/Cloudflare/Deno/Static adapters.
