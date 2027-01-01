# S05 Evidence — Finish the network library

- **Work order:** S05 (`docs/v0.1.0/work/S05.md`)
- **Branch:** `v0.1.0/work/S05-finish-the-network-library`
- **Base / merged `origin/v0.1.0/integration`:** branched from `3782d51a252614b444c7e8deb9d1a4a8e3266633`; merged `71b29391` (`D07`), `2b17d2c2` (`S06`), `d2bf0d13` (PR #113 `std/crypto_native` -> `native/crypto_openssl`), `ecedcf18`/`cddde599` (`P05`), `4d2f9165` (`G11`), and `6fea81c6` (`M01`).
- **Commits (Round 1 + Round 2):**
  - `3cc00a771b2b50c3ad012170f1b5772820cee143` — proof-first failing tests (HTTP/1.1, WS, HTTP/2, FFI, TLS)
  - `e6edbf3a` — Round 1 implementation & E2E fixes
  - `015c4958` — single-pass `scan_head_meta` compaction in `std/http.slime` (`2,006 -> 1,808`, `-198` lines)
  - `2105eb61` — Round 1 submission (`PR #117`)
  - `72be5ac3` — Round 2 fixes for all 8 Round 1 blind-review defects + targeted hardening
  - `c98fe201` — merge of `origin/v0.1.0/integration` @ `6fea81c6` (`G11` + `M01`)

## Environment & Tool Versions

- **macOS ARM64 host:** Apple Silicon (`M5 Max`), `rustc 1.100.1`, Homebrew `clang 23.1.8`, `OpenSSL 4.1.1`.
- **Linux x86-64 sandbox (`boat.dev --from slime-v010-base`, deleted after verification):** Ubuntu 24.04 (`Linux 7.0.0-44-generic x86_64`, 8 vCPU, 15 GiB RAM), `rustc 1.101.0 (4fe83d837 2026-12-22)`, `clang 23.1.8`, `OpenSSL 3.0.13`, `Python 3.12.3`.

## Scope & Changes

Claimed paths only (`-46` net C lines across `runtime/` vs `3782d51a`: `slime_cap_tls.c` `387 -> 328`, `02_openssl_transport.inc` `743 -> 754`, `slime_cap_http.c` `626 -> 628`; total `1,756 -> 1,710`; zero edits to `runtime/contracts/check_contracts.py` or `crates/slime-mir/src/trusted/mod.rs`):

- `crates/slime-net/src/http1.rs`:
  - RFC 9110 `trim_ows` (`b' ' | b'\t'` only — NBSP `0xC2 0xA0` is never stripped), `trim_end_ows`, shared `parse_transfer_encoding` (rejects duplicate `chunked`, `chunked` before `identity`, empty tokens, unsupported codings; accepts `identity, chunked`).
  - `Http1Request::expects_continue()` requires `HTTP/1.1`; **Round 2:** `Http1ConnReader::next_request` now reuses `req.expects_continue()`.
  - `Http1Request::has_host()` requires non-empty printable ASCII non-space bytes (`0x21..=0x7e`, rejecting NBSP-only `Host`).
  - `parse_inner` and `parse_for_request` reject duplicate `Host` (requests), duplicate `Content-Length`, and **Round 2:** any `Transfer-Encoding` (including `identity`) combined with `Content-Length` (RFC 9112 §6.3).
  - `Http1Response::encode_checked` rejects caller-supplied `Content-Length` / `Transfer-Encoding`.
  - Added `Http1Response::parse_for_request(buf, cfg, is_head, eof)` (`HEAD` ignores body framing and skips `max_body_bytes` cap while validating framing headers).
  - `decode_chunked_with_limits` rejects CTL/NUL in chunk size lines (incl. extensions) and leading/trailing whitespace without `;`.
- `crates/slime-net/src/ws.rs`:
  - Reuses `http1::{has_ctl_or_nul, is_valid_header_name, trim_ows}` across handshake parsing/verification.
  - Rejects CTL/NUL, invalid target chars, invalid header names, empty/duplicate `Sec-WebSocket-Key`, duplicate `Sec-WebSocket-Version`, duplicate `Sec-WebSocket-Accept`, and `"HTTP/1.1 1010 Evil"` status spoof.
  - `WsReassembler::push_frame` rejects fragmented control frames even when called directly; **Round 2:** tracks `utf8_valid_up_to` cursor for O(n) incremental UTF-8 validation across fragmented `Text` frames (incl. split multi-byte sequences).
- `crates/slime-net/src/http2.rs`:
  - Clamps peer `SETTINGS_HEADER_TABLE_SIZE` to `MAX_ENCODER_TABLE_SIZE` (`64 KiB`).
  - `send_headers` rejects `stream_id == 0` and `HalfClosedLocal | Closed`; ignores `WINDOW_UPDATE` on `Closed` streams (still rejects increment `0`); client rejects server-initiated `HEADERS` on unknown streams and trailer `HEADERS` without `END_STREAM`.
  - **Round 2:** tracks `got_final_headers: bool` on `H2Stream` so informational `1xx` (`END_STREAM=0`) followed by final `200` (`END_STREAM=0`) + `DATA` succeeds (and rejects `1xx` with `END_STREAM=1`), while post-final `HEADERS` without `END_STREAM` still fail as trailers.
  - **Round 2:** `RST_STREAM` only ignores evicted `h.stream_id <= self.last_stream_id` when `(h.stream_id & 1) == 1` (since push is disabled, idle even stream `2` returns `PROTOCOL_ERROR`).
  - **Round 2:** `validate_h2_headers` validates lowercase RFC 9110 `tchar` names (no `:`, space, non-ASCII, delimiters), rejects all CTL bytes except HTAB plus leading/trailing SP/HTAB in values, rejects misplaced/unknown/duplicate pseudo-headers, connection-specific headers, `te != "trailers"`, and enforces required pseudo-headers (`:method`, and `:scheme`/`:path` unless `CONNECT`, on server; 3-digit `100..=599` `:status` on client).
- `runtime/slime-rt-tls/slime_cap_tls.c` (`387 -> 328`, `-59` lines):
  - Fixed `dup_cstr` `UINT64_MAX` overflow and (**Round 2**) rejected embedded `'\0'` bytes via `memchr` across all cert/key/CA/ALPN/SNI inputs.
  - Per-slot `in_flight`/`closing` refcounting across `s_srv`/`s_cli`/`s_stm`, heap-allocated `tls_stm_t` `alpn[128]` surviving slot table `realloc`, `realloc` overflow guard, and (**Round 2**) `shutdown(fd, SHUT_RDWR)` on non-Windows when closing a stream with an in-flight blocked `read()` so it wakes promptly without waiting for timeout.
- `runtime/slime-rt-tls/parts/slime_tls/02_openssl_transport.inc` (`743 -> 754`, `+11` lines) + regenerated `runtime/slime-rt-tls/slime_tls.c`:
  - Rejects `<= 0x20 || == 0x7f` in `server_name`; defense-in-depth `SSL_get1_peer_certificate` non-NULL and `SSL_version >= min_proto` checks; preserves `SSL_R_UNEXPECTED_EOF_WHILE_READING` -> `SLIME_TLS_OK` with `*out_read = 0` (`tls-eof-fin`).
- `runtime/slime-rt-io/slime_cap_http.c` (`626 -> 628`, `+2` lines):
  - `raw_len > (uint64_t)SIZE_MAX` guards, trailing OWS trimming in `parse_extra_headers`, and (**Round 2**) rejects `status < 100u || status > 599u` before `(uint16_t)status` truncation (`65736` -> `SLIME_HTTP_V1_ERR_MALFORMED`).
- `std/ws.slime`: rejects 1-byte `Close` frames (`WsFrameError.InvalidCloseLength`) + test.
- `std/http.slime` (`1,561 -> 1,868` lines after Round 2):
  - `HttpBinaryPage`, `request_bytes`, `get_bytes*`, `post_bytes*`, `head*` (keeping `get`/`post`/`HttpPage` backwards-compatible).
  - UTF-8 path preservation in `parse_url`, `strip_sensitive_headers`, and (**Round 2**) `resolve_redirect_url` (replacing `push_ascii_slice` with `bytes_to_utf8_strict`); non-ASCII host rejection.
  - O(n) cached `head_end` + single-pass `scan_head_meta` + `http_body_ready`; **Round 2:** proper hex chunk walker in `chunked_ready` supporting terminating chunk extensions (`0;fin=1\r\n\r\n`) and trailers (and eliminating false `\r\n0\r\n` binary matches), comma-tokenized `Transfer-Encoding` parsing with `trim_ows` (supporting `identity,chunked`, `identity , chunked`, `identity, identity`, multi-line TE, rejecting duplicate `chunked`/bad codings), strict printable ASCII non-space `Host` check (rejecting NBSP-only `Host`), and pre-`100 Continue` head/header/TE/CL validation (immediately returning `400` instead of emitting `100 Continue` on invalid `Transfer-Encoding: gzip`).
  - Missing/duplicate `Host` -> `400` after `Http.parse_request` succeeds (preserving `431`/`413` priority); chunked `max_raw` sizing.
- Tests:
  - `crates/slime-net/tests/s05_proof_first.rs` (expanded with `s05_round2_regressions_http1_http2_and_ws`)
  - `crates/slime-net/tests/net_suite.rs` & `tls_suite.rs` (updated abbreviated test request headers to include required RFC 9113 `:scheme` / `:path`)
  - `crates/slime-net/ffi/tests/s05_ffi_proof_first.c` (added `CL + TE: identity` check)
  - `runtime/slime-rt-tls/tests/s05_tls_concurrency_proof.c` (added embedded-NUL SNI/ALPN checks + `< 1000 ms` `close()` wake on 2000 ms blocked `read()`)
  - `crates/slime-cli/tests/s05_network_e2e.rs` (added `0;fin=1` chunk extension client+server, `HEAD` `Transfer-Encoding: identity,chunked`, NBSP-only `Host` -> `400`, `Expect: 100-continue` + `Transfer-Encoding: gzip` -> immediate `400` with no `100 Continue`)

## Round 1 Defect Resolution Checklist

| # | Finding | Fix | Regression |
| --- | --- | --- | --- |
| 1 | `Http1ConnReader::next_request` `HTTP/1.0` `expects_continue` | Reuse `req.expects_continue()` (`http1.rs`) | `s05_round2_regressions_http1_http2_and_ws` |
| 2 | `validate_h2_headers` CTL / OWS / `:` / non-ASCII / missing pseudos | Full `tchar` + CTL/OWS + required pseudo checks (`http2.rs`) | `s05_round2_regressions_http1_http2_and_ws` |
| 3 | H2 client `100` -> `200` (`END_STREAM=0`) rejected as trailer | Track `got_final_headers: bool` on `H2Stream` (`http2.rs`) | `s05_round2_regressions_http1_http2_and_ws` |
| 4 | H2 server `RST_STREAM` on idle even stream `2` ignored | Require `(h.stream_id & 1) == 1` on evicted ID check (`http2.rs`) | `s05_round2_regressions_http1_http2_and_ws` |
| 5 | `chunked_ready` hangs on `0;fin=1\r\n\r\n` | Exact hex chunk-size walker (`std/http.slime`) | `s05_network_e2e` (client + server) |
| 6 | `HEAD` `Transfer-Encoding: identity,chunked` rejected | Comma-tokenized `trim_ows` TE validation (`std/http.slime`) | `s05_network_e2e` |
| 7 | NBSP-only `Host` accepted; `100 Continue` emitted on `TE: gzip` | ASCII `Host` check + pre-`100` head/TE/CL validation (`std/http.slime`) | `s05_network_e2e` |
| 8 | Embedded `\0` in SNI accepted by `slime_cap_tls` | `memchr(p, '\0', len)` rejection in `dup_cstr` (`slime_cap_tls.c`) | `s05_tls_concurrency_proof.c` |

## Proof-First Failing Controls (`3cc00a77`)

- `crates/slime-net/tests/s05_proof_first.rs`: failed `1 passed; 4 failed`. Now **6/6 PASS** on macOS and Linux.
- `crates/slime-net/ffi/tests/s05_ffi_proof_first.c`: failed `Assertion failed: (hdrs[0].value.len == 6)` (exit 134). Now **PASS** on macOS `-O2` and Linux `-O2` + ASan+LSan+UBSan.
- `runtime/slime-rt-tls/tests/s05_tls_concurrency_proof.c`: failed ASan `negative-size-param: (size=-1)` in `dup_cstr` (exit 134). Now **PASS** under ASan+LSan+UBSan and TSan on both macOS and Linux.

## Reproducible Verification Commands

```sh
# slime-net unit, conformance, fuzz, and #![no_std] check
cargo check --offline --locked -p slime-net --no-default-features
cargo test --offline --locked -p slime-net
cargo test --offline --locked --release -p slime-net --test ticket21_http_fuzz -- --nocapture

# #![no_std] + alloc FFI library build & C ABI tests
cargo build --offline --locked --manifest-path crates/slime-net/ffi/Cargo.toml --release
clang -O2 -Wall -Wextra -Werror -Iruntime/slime-rt-io -Icrates/slime-net/ffi/include \
  crates/slime-net/ffi/tests/s05_ffi_proof_first.c \
  crates/slime-net/ffi/target/release/libslime_net_ffi.a -o /tmp/s05_ffi_proof_first && /tmp/s05_ffi_proof_first

# TLS concurrency & interop (OpenSSL, curl, Python ssl, slime_tls)
clang -O1 -g -fsanitize=address,undefined -fno-omit-frame-pointer -DSLIME_USE_OPENSSL \
  -Iruntime/slime-rt-tls -Iruntime/slime-rt-abi/include -Iruntime/slime-rt-io -Iruntime/slime-rt-c \
  runtime/slime-rt-tls/tls_interop_server.c runtime/slime-rt-tls/slime_tls.c \
  -lssl -lcrypto -lpthread -o /tmp/tls_interop_server_asan
python3 runtime/slime-rt-tls/verify_tls_interop.py /tmp/tls_interop_server_asan

# Stdlib, E2E, and workspace gates
cargo build --offline --locked --release -p slime-cli --bin slime
target/release/slime test std/http.slime
target/release/slime test std/ws.slime
target/release/slime test apps/slime_shop --locked --offline
cargo test --offline --locked -p slime-cli --test s05_network_e2e --test fix_http_run_and_empty_replies \
  --test r06_http_imports --test r08_native_net_wait_progress --test ticket20_net_security \
  --test ticket21_http --test ticket27_net_wait
cargo clippy --offline --locked --workspace --all-targets -- -D warnings
SLIME_BIN_PREBUILT=1 bash tools/check_docs_codeblocks.sh
python3 runtime/tools/amalgamate.py --check
git diff --check origin/v0.1.0/integration...HEAD
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

## Round 2 Results Summary (`c98fe201`)

### `slime-net-ffi` (`#![no_std]` + `alloc`, release)

| Platform | Artifact | Base (`3782d51a` mac / `6fea81c6` Linux) | S05 | Delta |
| --- | --- | ---: | ---: | ---: |
| macOS ARM64 (R1) | `libslime_net_ffi.a` (`strip -S -x`) | `472,008 B` | `472,816 B` | `+808 B` (`+0.171%`) |
| macOS ARM64 (R1) | `libslime_net_ffi.dylib` | `67,744 B` | `67,744 B` | `+0 B` (`+0.000%`) |
| Linux x86-64 (R2) | `libslime_net_ffi.a` (raw) | `5,152,180 B` | `5,152,946 B` | `+766 B` (`+0.015%`) |
| Linux x86-64 (R2) | `libslime_net_ffi.a` (`llvm-strip --strip-debug`) | `2,537,204 B` | `2,537,970 B` | `+766 B` (`+0.030%`) |
| Linux x86-64 (R2) | `libslime_net_ffi.so` (raw) | `36,592 B` | `36,768 B` | `+176 B` (`+0.481%`) |
| Linux x86-64 (R2) | `libslime_net_ffi.so` (`llvm-strip`) | `36,328 B` | `36,504 B` | `+176 B` (`+0.484%`) |

Undefined dynamic symbols (`nm -D -u` Linux): `abort`, `bcmp`, `free`, `malloc`, `memcpy`, `memset`, `realloc` (+ weak glibc CRT stubs).

### Test Matrix

- **`slime-net`:** **26/26 PASS** on both macOS ARM64 and Linux x86-64 (`net_suite` 7 incl. `h2spec_conformance_suite`, `autobahn_ws_conformance_suite`, `order_service_39_scenarios`; `review_no_std_adversarial` 4; `s05_proof_first` 6; `ticket21_http_fuzz` 1 [`1,000,000` HTTP/1.1 requests+replies, `0.10 s` release Linux]; `tls_suite` 5; `v007_transport` 3). `--no-default-features` check **PASS**.
- **C FFI tests (`s05_ffi_proof_first`, `ffi_adversarial` 200k, `review_bugfix_sweep`, `review_ffi_stress`, `test_slime_http_v1`, `cap_http_status_overflow`):** **6/6 PASS** on macOS `-O2` and Linux `-O2` + ASan+LSan+UBSan; `review_ffi_stress` TSan **PASS**.
- **TLS C tests:** `test_slime_tls` Linux ASan+LSan+UBSan **PASS**; `s05_tls_concurrency_proof` (40 TLS 1.3 pairs, `realloc` ALPN stability, embedded-NUL SNI/ALPN, `<1000 ms` `close()` wake on blocked 2000 ms `read()`) ASan+LSan+UBSan & TSan **PASS** on both macOS and Linux; `verify_tls_interop.py` ASan+LSan+UBSan **ALL PASS** on Linux (and Round 1 macOS).
- **Independent Python 3.12 HTTP interop (Round 1 Linux):** `http.server.ThreadingHTTPServer` vs Slime `vm`/`jit`/`native` **3/3 PASS**; Python `urllib` + raw missing/dup `Host` + `100-continue` vs native `std.http.serve` **PASS**.
- **Stdlib & CLI E2E (Round 2, both macOS ARM64 & Linux x86-64):** `std/http.slime` **3/3**, `std/ws.slime` **2/2**, `apps/slime_shop` **11/11**, `s05_network_e2e` **2/2** (**15 MiB CL+chunked+upload byte-exact roundtrip: Linux `445.77 ms`**; Round 1 macOS `387.38 ms`), `fix_http_run_and_empty_replies` **3/3** (1 ignored internet), `r06_http_imports` **16/16**, `r08_native_net_wait_progress` **1/1**, `ticket20_net_security` **6/6**, `ticket21_http` **5/5**, `ticket27_net_wait` **2/2**.
- **Workspace gates (`c98fe201`, macOS ARM64):** `cargo clippy --offline --locked --workspace --all-targets -- -D warnings` **0 warnings** (after test-only `.clone()` removal in `s05_proof_first.rs:320`, re-verified `s05_proof_first` **6/6**), `SLIME_BIN_PREBUILT=1 bash tools/check_docs_codeblocks.sh` **95/95**, `runtime/tools/amalgamate.py --check` (`10 files fresh`), `git diff --check origin/v0.1.0/integration...HEAD` **clean**, `swarm.py verify --against origin/v0.1.0/integration` **clean**.
- **Equal-length Linux `ci_perf_guard.py` (`6fea81c6` vs `c98fe201`, `/home/user/wbase` vs `/home/user/whead`, no `SLIME_PERF_OVERRIDE`, `tools/ci_perf_baseline.json` untouched):**
  - `compiler_bytes`: `42,446,968 -> 42,467,128` (`+20,160 B`, `+0.05%`)
  - `hello.binary_bytes`: `4,816 -> 4,816` (`+0.00%`)
  - `dispatch.binary_bytes`: `117,936 -> 118,144` (`+208 B`, `+0.18%`), `cache_bytes`: `35,737 -> 35,737` (`+0.00%`)
  - `shop.binary_bytes`: `150,080 -> 150,272` (`+192 B`, `+0.13%`), `cache_bytes`: `50,324 -> 50,318` (`-6 B`, `-0.01%`)
  - `order_service.binary_bytes`: `313,064 -> 313,144` (`+80 B`, `+0.03%`), `cache_bytes`: `191,319 -> 191,319` (`+0.00%`)
  - **30-block alternating `slime check` timing (Linux x86-64):**
    - `dispatch`: `min 18.59 -> 17.29 ms (-6.99%)`, `med 23.54 -> 23.14 ms`, `gm_ratio=0.9716 [0.9238, 1.0214]`
    - `shop`: `med 28.58 -> 27.87 ms`, `gm_ratio=1.0155 [0.9490, 1.0913]`
    - `order_service`: `min 42.78 -> 38.67 ms (-9.60%)`, `gm_ratio=1.0499 [0.9671, 1.1400]`

## Open Items & Honest Disclosures

- **Pre-existing integration `check_contracts.py` ratchet failure:** `origin/v0.1.0/integration` (`6fea81c6`, after `M01` added `runtime/gpu-tests/`) fails `check_contracts.py --trusted-only` with `full runtime C lines (45398) grew past ratchet (44062)`. `S05` is **`-46` net C lines** in `runtime/` and leaves `check_contracts.py` / `trusted/mod.rs` untouched per coordinator ruling `#734` (`P07` holds the ratchet slot).
- **`TcpStream.peer_addr()`:** deferred due to active claims on `runtime/slime-rt-io/parts/slime_net_v1/06_wait_reactor.inc`, `slime_io_v1.h`, `slime_cap_net.c` (`S04`), and `contracts/v007_ops.toml` / `cap_providers.rs` (`D08`). `bench/v008/cases/w5_peers.py` uses `peer.port()` from `listener.accept(...)`.
- **Minor non-blocking notes from Round 1:** `slime_cap_tls_tlsstream_alpn` returns `&o->alpn` directly per C ABI contract (valid while caller holds an open handle); `slime_tls_conn_t` `read_timeout_ms`/`write_timeout_ms` and concurrent `read`+`write` rely on caller serialization; `strip_sensitive_headers` drops non-UTF-8 header lines; `ws_parse_server_handshake_borrowed` does not enforce `Host` or 16-byte decoded base64 key length.
- **Raised-bar items not implemented/executed here:** HTTP/3 and QUIC (client and server) are not implemented in safe Slime; connection pooling, explicit streaming-request body iterator API, and DNS-specific deadline configuration in `std/http.slime` remain follow-on work; **1 billion fuzz runs** NOT executed (`ticket21_http_fuzz` = `1,000,000`, `ticket21_http` = `1,000,000` native parse + `forall`, `ffi_adversarial` = `200,000`, `review_ffi_stress` = `100,000`); C05 trap-freedom proofs and >= leading Rust server throughput across four server tests remain open; `live_https_sites_vm_jit_native_parity` stays `#[ignore]`; Wasm, Windows x86-64, Linux ARM64, macOS x86-64, and full scorecard campaigns (`A01, A02, A03, A05, A06, A07, A08, A09, A19, A22`) remain outside this single-order PR run.

## Closure Pass (`v0.1.0/opt-s05-closure`)

- **Base branch:** `origin/v0.1.0/integration` @ `f60105e5` (merged cleanly with `origin/v0.1.0/integration` @ `b853159b` in Round 2; clean `merge-tree` vs latest `fea53599` before Round 2 push).
- **Strict scope:** `std/http.slime`, `crates/slime-net/src/http1.rs`, `crates/slime-net/tests/s05_proof_first.rs`, `crates/slime-net/tests/s05_protocol_fuzz.rs`, and `docs/v0.1.0/evidence/orders/S05/README.md`. Zero edits to `runtime/slime-rt-io/**`, `runtime/slime-rt-tls/**`, `runtime/contracts/check_contracts.py`, `crates/slime-mir/src/trusted/mod.rs`, `tools/ci_perf_baseline.json`, `Cargo.toml`, or `Cargo.lock`. Zero `SLIME_PERF_OVERRIDE` use.
- **Verification host:** Linux x86-64 `boat.dev` (`--from slime-v010-base`, Ubuntu 24.04, 8 vCPU, 15 GiB RAM, `rustc 1.101.0`, `clang 23.1.8`, `OpenSSL 3.0.13`, `Python 3.12.3`). Zero heavy local macOS builds per `#840`.

### What Closed

1. **`std/http.slime` — DNS deadline field, keep-alive connection pool, and streaming-request iterator:**
   - Added `dns_timeout_ms: u64` to `HttpClientOptions` (default `5000u64`) and `effective_connect_timeout_ms(dns_timeout_ms, connect_timeout_ms)` threaded into TCP and TLS connect helpers (clamped `u32` TLS handshake timeout).
   - Added `HttpPoolOptions`, `default_pool_options()` (`max_idle=32`, `max_idle_per_host=8`, `idle_timeout_ms=30000`, `enable_tls_pooling=false`), and implicitly linear `HttpConnPool` (holds `TcpStream`/`TlsStream` handles; `new`, `with_limits`, `idle_len`, `evict_expired`, `close(take self)`, `request_bytes`, `get_bytes`, `post_bytes`, `head`, `get`, `post`, `request_stream`, `post_stream`).
     - LIFO reuse, lowercase-host pool keys, **CA-bundle isolation** in TLS keys (`https://<host>:<port>|<ca_pem_path>`), `max_idle` and `max_idle_per_host` caps, idle TTL eviction, `TcpStream.poll_ready(1u32, 0u64)` staleness check on acquire and release, `trailing_clean` guard (`!eof && consumed == raw.len()`), `Connection: close` / `101 Switching Protocols` exclusion, saturating timeout conversion (`ms_to_ns_sat` / `deadline_after_ms_sat`), and single transparent retry on stale zero-byte EOF/write error for idempotent methods (`GET`, `HEAD`, `OPTIONS`, `PUT`, `DELETE`).
     - **Safe-by-default TLS pooling (`#1020`):** `enable_tls_pooling` defaults to `false` because `TlsStream` lacks `poll_ready` in `runtime/slime-rt-tls`, so idle TLS sockets cannot detect unsolicited late records or `close_notify` before reuse. Opt-in `enable_tls_pooling: true` keeps TLS 1.3 reuse + CA-bundle isolation available for trusted peers until `TlsStream.poll_ready` lands.
   - Added `ByteChunkIter` trait, `VecChunkIter`, `encode_chunk_frame`, `build_stream_request_head` (rejecting caller-supplied `Content-Length`/`Transfer-Encoding`), `request_stream`, `post_stream`, and pooled `request_stream`/`post_stream`. Skips empty chunks (never emits premature `0\r\n\r\n`), enforces checked `max_body_bytes` cap (`HttpError.BodyLimit`), refreshes per-chunk write deadline, and rejects non-rewindable `307`/`308` redirects (`HttpError.Malformed`).
   - Added zero-copy `write_response_to_stream` validating status (`100..=599`), `Content-Type`, and `extra_headers` (rejecting CRLF injection and caller-supplied `Content-Length`/`Transfer-Encoding`), combining header + body into a single `write` for `<= 2 KiB` bodies and issuing zero-copy header + body writes for `> 2 KiB` bodies. Uses `hdr` (not `head`) to avoid `slime-hir` `std_pruning` matching top-level `pub fn head` and pulling the client into server binaries. Bumped server read chunk from `4 KiB` to `16 KiB` and pre-allocated connection buffer (`4 KiB`).
2. **`crates/slime-net/src/http1.rs` — zero-`unsafe` hot-path optimization:**
   - Specialized `find_crlf` / `find_crlf_crlf` byte scanners (skipping up to 4 bytes per step when byte `+3` is neither `\r` nor `\n`), `const TCHAR_TABLE: [bool; 256]` lookup, header-length dispatch (`4`/`10`/`14`/`17`) before `eq_ignore_ascii_case`, `try_reserve(min(16, max_headers))` + `+8` growth for headers, and checked upfront capacity reservation in `encode`/`encode_into_fallible`.
3. **`crates/slime-net/tests/s05_protocol_fuzz.rs` — `1,101,000,000` (1.101B) multi-protocol fuzz campaign:**
   - Added deterministic seeded grammar + mutation + roundtrip multi-protocol fuzzer covering HTTP/1.1 requests & responses (`is_head` x `eof`), `Http1ConnReader` arbitrary splits, chunked framing/trailers, HTTP/2 frame decode + `H2Connection` state machine, HPACK `decode_int`/Huffman/`HpackDecoder`, WebSocket handshake/`WsFrame`/`WsReassembler`/`WsSession`, TLS record framing/SNI/ALPN, and `RpcEnvelope::decode_binary`.
   - Default `cargo test` runs `80,000` debug execs (`1.65 s`); `#[ignore]` target runs `1,000,000,000` wire execs in parallel release mode.

### Round 2 Fixes (`#1019` / `#1020`)

| # | Finding | Root-Cause Fix | Verification |
| --- | --- | --- | --- |
| 1 | `101 Switching Protocols` socket pooled without `Connection: close` | Set `keep_alive = false` on `status == 101` in `Http1Response::parse_for_request` (`crates/slime-net/src/http1.rs`) and guard `status != 101u32` at all 4 pool release sites (`exchange_plain`, `exchange_tls`, pooled `request_stream` TCP/TLS in `std/http.slime`) | `s05_closure_round2_101_and_eof_disable_keep_alive`, `s05_r2_e2e` (`DBG_101 status=101 ka=false idle=0`) |
| 2 | EOF-framed HTTP/1.1 response kept `keep_alive = true` and entered TLS pool | Set `keep_alive = false` in `else if eof` branch of `parse_for_request` (`http1.rs`) and `r.trailing_clean = !eof && raw_len == consumed` in `try_consume_response` (`std/http.slime`) | `s05_closure_round2_101_and_eof_disable_keep_alive`, `s05_r2_e2e` (`eof_tcp=(1,1)`, `eof_tls=(1,1)`, `ka=false`, `idle=0`) |
| 3 | Delayed unsolicited records on idle TLS pool socket (`R1=good, R2=evil`) | Added `HttpPoolOptions.enable_tls_pooling: bool` defaulting to `false` (`default_pool_options()`) with explicit doc warning; gated `take_tls` and `put_tls` on `self.opts.enable_tls_pooling` (per `#1020`) | `std/http.slime` unit test (`!po.enable_tls_pooling`), `s05_r2_e2e` (`smuggle=(2,2)` fresh on default; opt-in `enable_tls_pooling=true` `tls_reuse=(2,2)` with CA isolation) |
| 4 | Unchecked `ms * 1000000u64` trapped with `IntegerOverflow` | Added `@no_alloc fn ms_to_ns_sat(ms: u64) -> u64` and `fn deadline_after_ms_sat(ms: u64) -> u64` replacing all 26 timeout multiplication sites (`Clock.deadline_after_ns` saturates at `u64::MAX`) | `std/http.slime` unit test (`0`, `5`, `18446744073709`, `u64::MAX`), `s05_r2_e2e` (`r2_huge_timeouts_no_trap` with `u64::MAX`) |
| Minor | `put_tcp`/`put_tls` cloned key vectors; fresh-conn read error returned `StaleZero -> Malformed`; stale "`@linear`" README wording | Count matching pool keys in place without `.clone()`; added `is_reused: bool` to `read_{plain,tls}_response_outcome`; corrected README to implicitly linear | `s05_r2_e2e` (`r2_fresh_rst_io_error` -> `ConnectFailed`, not `Malformed`) |

*(Pre-existing non-blocking notes left untouched outside Round 2 scope: `append_request_head` only rejects caller-supplied `Content-Length`/`Transfer-Encoding` when `chunked == true`; `write_response_to_stream` emits `Content-Length: 0` on `1xx`/`204`/`304`.)*

### Measured Results (Linux x86-64 `boat.dev`, 8 vCPU, `rustc 1.101.0`)

#### Multi-Protocol Fuzz Campaign (`0` crashes, `0` panics, `0` hangs; Round 2 re-run on merged `b853159b` + R2 fixes)

| Command / Target | Threads | Executions | Wall Time | Throughput | Breakdown |
| --- | ---: | ---: | ---: | ---: | --- |
| `s05_protocol_fuzz::one_billion_multi_protocol_wire_fuzz --ignored --release` | 8 | **`1,000,000,000`** | `6.106 s` | `163,778,786 exec/s` | `http1_req=250M`, `http1_resp=250M`, `chunked=125M`, `h2_hdr=125M`, `ws_frame=125M`, `tls_hpack_int=125M` |
| `s05_protocol_fuzz::multi_protocol_fuzz_never_crashes_or_hangs --release` (`SLIME_NET_FUZZ_THREADS=8 SLIME_NET_FUZZ_ITERS=100000000`) | 8 | **`100,000,000`** | `10.637 s` | `9,401,047 exec/s` | `12.5M` each across 8 families; `valid_hits=1,273,790` |
| `ticket21_http_fuzz --release` | 1 | **`1,000,000`** | `0.13 s` | — | HTTP/1.1 request + reply + CRLF injection |

*(Default smoke run of `multi_protocol_fuzz_never_crashes_or_hangs --release` also passed: `8,000,000` execs, 1t, `5.513 s`, `1,451,187 exec/s`, `valid_hits=101,962`. Round 1 measured `10.519 s` / `21.646 s` / `0.25 s`.)*

#### 4-Test HTTP/1.1 Server Benchmark vs `hyper 1.13.1 + tokio 1.55.1` (Round 2 re-run, median of 3 rounds x 3 s, `err=0`)

| Test | `hyper 1.13.1 + tokio 1.55.1` | `slime-net` (pure safe Rust) | vs `hyper` | `std.http.serve` (Slime native) | vs `hyper` |
| --- | ---: | ---: | ---: | ---: | ---: |
| `GET /plaintext` (32c) | `106,325 req/s` (`p50 223 us`, `p99 1,552 us`) | **`389,941 req/s`** (`p50 42 us`, `p99 474 us`) | **`3.67x`** | `93,929 req/s` (`p50 13 us`, `p99 7,533 us`) | `0.88x` |
| `GET /json` (32c, `37 B`) | `97,591 req/s` (`p50 225 us`, `p99 1,902 us`) | **`371,809 req/s`** (`p50 42 us`, `p99 433 us`) | **`3.81x`** | `85,201 req/s` (`p50 14 us`, `p99 6,823 us`) | `0.87x` |
| `GET /large` (16c, `64 KiB`) | `49,862 req/s` (`3,116.4 MiB/s`, `p50 197 us`, `p99 2,258 us`) | **`198,171 req/s`** (`12,385.7 MiB/s`, `p50 49 us`, `p99 432 us`) | **`3.97x`** | **`51,226 req/s`** (`3,201.6 MiB/s`, `p50 61 us`, `p99 6,221 us`) | **`1.03x`** |
| `POST /echo` (16c, `4 KiB`) | `45,791 req/s` (`178.9 MiB/s`, `p50 177 us`, `p99 2,877 us`) | **`384,045 req/s`** (`1,500.2 MiB/s`, `p50 25 us`, `p99 187 us`) | **`8.39x`** | **`71,339 req/s`** (`278.7 MiB/s`, `p50 38 us`, `p99 5,536 us`) | **`1.56x`** |

- **Benchmark methodology note:** Standalone temp harness (`/tmp/s05_bench`, zero Slime `Cargo.toml` changes; `bench_stdsrv` release ELF `151,728 B` / `148.17 KiB`). `bench_slime_net` uses thread-per-connection (`TCP_NODELAY`), whereas `hyper` uses Tokio's multi-threaded epoll runtime and emits a `Date` header; `std.http.serve` uses Slime's cooperative task runtime without `TCP_NODELAY` or bulk `Vec.extend_from_slice` (explaining its `5.5–7.5 ms` p99 tail and `0.87x–0.88x` small-response gap vs `hyper` even while beating `hyper` on `/large` and `/echo`). Round 1 on an earlier sandbox/commit (`1e5859b2`) measured `hyper` `75.7k / 70.3k / 31.5k / 61.6k`, `slime-net` `299.8k / 307.4k / 133.7k / 283.5k`, `std.http.serve` `138.2k / 133.8k / 12.9k / 52.4k`.
- **FFI archive size (`libslime_net_ffi.a`, Linux x86-64 release):** raw `5,154,004 B`, `llvm-strip --strip-debug` `2,539,028 B` (`+1,058 B` vs Round 2 S05 base `5,152,946 B` / `2,537,970 B`).

#### Verification Matrix (Closure Pass — Round 2)

- **Standalone Slime native loopback E2E (`s05_r2_e2e`, `247,592 B` release ELF via `--grant-net`, Python 3.12 + OpenSSL TLS 1.3 peer, run with `CARGO_TARGET_DIR` outside the base checkout so `slime` compiles this worktree's `crates/slime-net/ffi`):** **11/11 PASS** — `pool_reuse`, `pool_stale_retry` (`stale=(2,2)`), `pool_ttl`, `pool_junk` (`junk=(1,1)`), `stream` (`stream=(3,3)`), `r2_101_not_pooled` (`DBG_101 status=101 ka=false idle=0`, `s101=(1,1)`), `r2_eof_not_pooled` (`eof_tcp=(1,1)`, `eof_tls=(1,1)`), `r2_tls_default_no_smuggle` (`smuggle=(2,2)`), `r2_tls_optin_reuse_and_ca_iso` (`tls_reuse=(2,2)`), `r2_huge_timeouts_no_trap` (`u64::MAX`), `r2_fresh_rst_io_error` (`ConnectFailed`, not `Malformed`).
- **`slime-net`:** `--no-default-features` check **PASS**; **35/35 tests PASS** (`net_suite` 7, `review_no_std_adversarial` 4, `s05_proof_first` 7 [incl. `s05_closure_round2_101_and_eof_disable_keep_alive`], `s05_protocol_fuzz` 1 [+ 1 ignored `1B`], `s05_review_adversarial` 7, `ticket21_http_fuzz` 1, `tls_suite` 5, `v007_transport` 3).
- **`slime-net-ffi` C ABI tests (`-O2` + ASan+UBSan):** **5/5 PASS** (`ffi_adversarial` 200k, `review_bugfix_sweep`, `review_ffi_stress`, `s05_ffi_proof_first`, `s05_review_ffi_adversarial`).
- **Stdlib, pruning & docs:** `std/http.slime` **4/4**, `std/ws.slime` **2/2**, `apps/slime_shop --offline` **11/11** (*note:* `--locked` reports pre-existing `E0221` hash mismatch `33737796...` vs `3aaaf040...` on `origin/v0.1.0/integration` after `Y02` added `web/`; untouched by `S05`), `slime-stdlib::stdlib_check` **5/5**, `slime-hir::std_pruning` **9/9**, `tools/check_docs_codeblocks.sh` **95/95**.
- **`slime-cli` network E2E suites:** `fix_http_run_and_empty_replies` **3/3** (1 ignored internet), `r06_http_imports` **16/16**, `r08_native_net_wait_progress` **1/1**, `s05_network_e2e` **2/2**, `s05_review_network_e2e` **2/2**, `ticket20_net_security` **6/6**, `ticket21_http` **5/5**, `ticket27_net_wait` **2/2**.
- **Workspace clippy:** `cargo clippy --offline --locked --workspace --all-targets -- -D warnings` — **0 warnings**.

### Remaining Blocked Items & Concrete Follow-On Scope Plan

- **`TcpStream.peer_addr()`:** blocked on `runtime/slime-rt-io/**` (`D08`/`S04`).
- **Separate two-phase DNS vs TCP connect deadline:** `HttpClientOptions.dns_timeout_ms` caps the single combined deadline passed to `Net.tcp_connect_host` in pure Slime; giving TCP connect its own fresh budget after DNS finishes requires exposing `Net.resolve_host` in `runtime/slime-rt-io/**` (`D08`/`S04`).
- **`C05` parser trap-freedom proofs:** `C05` (`01c9feb5`) landed on `origin/v0.1.0/integration`; formal trap-freedom proofs over `std/http.slime` and `crates/slime-net` parsers remain a dedicated follow-on PR.
- **`TlsStream.poll_ready` (TLS idle pooling default-off):** `HttpPoolOptions.enable_tls_pooling` defaults to `false` until `runtime/slime-rt-tls/**` exposes non-blocking `poll_ready` to detect late unsolicited TLS records or `close_notify`.
- **`std.http.serve` `plaintext`/`json` & `p99` tail gap vs `hyper` (`0.87x–0.88x`, `p99 5.5–7.5 ms`):** closing the remaining copy/syscall and tail-latency overhead requires `TCP_NODELAY` and zero-copy bulk slice read/write/append primitives in `runtime/slime-rt-io/**` (outside this PR's owned paths).
- **HTTP/3 (RFC 9114) & QUIC (RFC 9000/9001/9002/9204) concrete scope plan (not stubbed or faked):**
  - **Runtime blockers:** (1) non-blocking `UdpSocket` (send/recv/poll + capability grant) in `runtime/slime-rt-io/**` (`D08`/`S04`); (2) QUIC TLS 1.3 record/key-schedule API (`SSL_provide_quic_data` / OpenSSL 3.5+ or BoringSSL — current Linux sandbox image ships OpenSSL `3.0.13`) in `runtime/slime-rt-tls/**` (`c01-g-tls`).
  - **Planned modules once unblocked:** `crates/slime-net/src/quic.rs` (varint, packet headers, CRYPTO/STREAM/ACK/flow-control frames, loss detection & congestion control), `crates/slime-net/src/qpack.rs` (RFC 9204 static/dynamic tables), `crates/slime-net/src/http3.rs` (RFC 9114 control/QPACK/request streams, `SETTINGS`, `GOAWAY`), and `std/http.slime` `Alt-Svc`/`h3` negotiation.
- **Unchanged external/ignored items:** `live_https_sites_vm_jit_native_parity` stays `#[ignore]`; Wasm/Windows/Linux-ARM64/macOS-x86-64 and `A01-A03/A05-A09/A19/A22` scorecard campaigns remain outside this PR; macOS local builds paused per `#840`.

## Wave 1G addendum — unified protocol facade (`crates/slime-net/src/unified.rs`, `std/http.slime`)

- **Added:** `crates/slime-net/src/unified.rs` (gated under `#[cfg(feature = "std")]` so `#![no_std]` stays intact) exporting `ProtocolVersion { Http1, Http2, Http3 }`, `UnifiedError`, `negotiate_protocol`, `encode_http1_request`, `decode_http1_request`, `decode_http1_response`, `h2_feed_bytes`, `h2_encode_frame`, `h3_encode_request`, `h3_decode_request`, `quic_encode_varint`, `quic_decode_varint`, `ws_encode_frame`, and `ws_decode_frame`, re-exported from `crates/slime-net/src/lib.rs` alongside `http3`, `qpack`, and `quic` items.
- **Added:** pure-Slime `@no_alloc`-compatible helpers in `std/http.slime`: `ProtocolVersion`, `protocol_alpn`, `parse_protocol_alpn`, and `validate_ws_frame_header`.
- **Added:** `crates/slime-net/tests/w1g_unified_protocols.rs` (2/2) covering ALPN negotiation + HTTP/1.1, HTTP/2, HTTP/3+QPACK, QUIC varint, and WS frame round-trips plus randomized/boundary malformed-frame trap-free coverage across all 6 parsers.
- **Verification (macOS ARM64, `rustc` stable, LLVM 23):**
  - `cargo check --locked --offline -p slime-net --no-default-features`: **PASS**.
  - `cargo test --locked --offline -p slime-net`: **75 passed, 0 failed, 1 ignored** (`one_billion_multi_protocol_wire_fuzz`), incl. `w1g_unified_protocols` **2/2**.
  - `cargo test --locked --offline -p slime-stdlib --test stdlib_check`: **5/5 PASS** (including `std/http.slime` parse/format/type-check and bundled tests).
  - `cargo clippy --locked --offline --no-deps -p slime-net -p slime-interop -- -D warnings`: **0 warnings, 0 errors**.
- **Honestly remaining outside Wave 1G ownership:** `std/net.slime` does not exist in this repository (`TcpStream` lives in `std/io.slime`, backed by `runtime/slime-rt-io/`). Exposing `TcpStream.peer_addr()` and `Net.resolve_host` requires touching `std/io.slime` and `runtime/slime-rt-io/`, both outside Wave 1G exclusive ownership.

## Addendum — Wave 2C (`v0.1.0/feat/w2c-s05-w03-b05-q04`)

- **Not modified in `std/io.slime` (honest blocker verification):**
  - `crates/slime-stdlib/tests/stdlib_check.rs:207-228` enforces that Layer 1 Freestanding `std/io.slime` functions declare zero host capabilities (`f.needs.is_empty()`) and carry `@no_alloc`. Only `std/http.slime` and `std/io_stream.slime` may depend on `Net`.
  - `slime_cap_net_tcpstream_peer_addr` exists (`runtime/slime-rt-io/slime_cap_net.c:140`, `crates/slime-llvm/src/calls/cap_symbols.rs:46`), whereas `TcpStream.peer_addr(&self)` as a builtin handle method requires edits to `crates/slime-check/src/builtin_table.rs` / `slime-llvm` / `slime-cli` (outside Wave 2C ownership).
  - `slime_cap_net_resolve_host` does not exist in `runtime/slime-rt-io/slime_cap_net.c`, `crates/slime-mir/src/trusted/audit.rs`, `crates/slime-llvm/src/calls/cap_symbols.rs`, or `crates/slime-cli/src/cap_providers.rs` (`call_net_handle` only exposes `tcp_connect_host` / `tcp_connect_host_phased`). Adding it requires a follow-on PR owning `runtime/slime-rt-io/`, `crates/slime-mir/`, `crates/slime-llvm/`, `crates/slime-cli/`, and `std/io_stream.slime` (or `std/http.slime`).


## Wave 2G addendum — `Net.resolve_host` and `TcpStream.peer_addr` end-to-end

- **Added `Net.resolve_host(host: str) -> Result<SockAddr, IoError>`** (port `0`) across `contracts/v007_ops.toml`, `crates/slime-mir/src/trusted/{audit.rs,inventory.tsv,inventory.tsv.gz}`, `crates/slime-llvm/src/calls/{cap_symbols.rs,cap_call.rs}`, `crates/slime-io/src/{grant.rs,os.rs,memory.rs}`, `crates/slime-cli/src/cap_providers.rs`, `runtime/slime-rt-io/{slime_io_v1.h,parts/slime_net_v1/04_listen_accept_connect.inc,slime_net_v1.c,slime_cap_net.c,test_slime_caps.c}`, `runtime/slime_runtime_contracts.h`, and `runtime/slime-rt-bindings/src/lib.slime`.
- Enforces `SLIME_GRANT_NET` / `NetGrant` strictly (loopback `"localhost"` / `"127.0.0.1"` allowed only when granted; ungranted hosts return `PermissionDenied`; non-global resolved IPs rejected; TLS RPC mode returns honest `NotSupported`).
- Confirmed `TcpStream.peer_addr(self) -> Result<SockAddr, IoError>` is wired end-to-end across contracts, VM, JIT, native, and `slime-rt-io`.
- **Verification (macOS ARM64):** `crates/slime-cli/tests/w2g_s05_r12_y05_e2e.rs::s05_resolve_host_and_peer_addr_vm_jit_native` **PASS** across **VM, JIT, and native** (`127.0.0.1`, `localhost`, `ungranted.invalid -> IoError.PermissionDenied`, and loopback `peer_addr()` port match); `runtime/contracts/check_contracts.py` **OK** (`710` exported functions).
