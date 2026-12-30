# S05 Evidence — Finish the network library

- **Work order:** S05 (`docs/v0.1.0/work/S05.md`)
- **Branch:** `v0.1.0/work/S05-finish-the-network-library`
- **Base / merged `origin/v0.1.0/integration`:** branched from `3782d51a252614b444c7e8deb9d1a4a8e3266633`; merged `71b29391` (`D07`), `2b17d2c2` (`S06`), `d2bf0d13` (PR #113 `std/crypto_native` -> `native/crypto_openssl`), `ecedcf18` (`P05`), and `cddde599` (`P05` doc alignment).
- **Commits:**
  - `3cc00a771b2b50c3ad012170f1b5772820cee143` — proof-first failing tests (HTTP/1.1, WS, HTTP/2, FFI, TLS)
  - `e6edbf3a` — implementation & E2E fixes (`http1.rs`, `http2.rs`, `ws.rs`, `slime_cap_tls.c`, `02_openssl_transport.inc`/`slime_tls.c`, `slime_cap_http.c`, `std/http.slime`, `std/ws.slime`, `s05_network_e2e.rs`)
  - `015c4958` — single-pass `scan_head_meta` compaction in `std/http.slime` (`2,006 -> 1,808`, `-198` lines)
  - `bc7f2665` — merge of `origin/v0.1.0/integration` @ `ecedcf18`

## Environment & Tool Versions

- **macOS ARM64 host:** Apple Silicon (`M5 Max`), `rustc 1.100.1`, Homebrew `clang 23.1.8`, `OpenSSL 4.1.1`.
- **Linux x86-64 sandbox (`boat.dev --from slime-v010-base`, deleted after verification):** Ubuntu 24.04 (`Linux 7.0.0-44-generic x86_64`, 8 vCPU, 15 GiB RAM), `rustc 1.101.0 (4fe83d837 2026-12-22)`, `clang 23.1.8`, `OpenSSL 3.0.13`, `Python 3.12.3`.

## Scope & Changes

Claimed paths only (`-59` net C lines across `runtime/` — zero ratchet changes to `runtime/contracts/check_contracts.py` or `crates/slime-mir/src/trusted/mod.rs`):

- `crates/slime-net/src/http1.rs`:
  - Added `trim_ows` (`b' ' | b'\t'` only, RFC 9110 §5.6.3 — NBSP `0xC2 0xA0` is no longer stripped by `str::trim()`), `trim_end_ows`, and shared `parse_transfer_encoding` (rejects duplicate `chunked`, `chunked` before `identity`, empty tokens, unsupported codings; accepts `identity, chunked`).
  - `Http1Request::expects_continue()` requires `HTTP/1.1`; added `has_host()`; `parse_inner` rejects duplicate `Host` and duplicate `Content-Length` (even identical values). Missing `Host` is enforced in `std/http.slime` after `Http.parse_request` succeeds (so existing `ffi_adversarial.c` and `ticket21_http.rs:764` `413` behavior are preserved).
  - `Http1Response::encode_checked` rejects caller-supplied `Content-Length` / `Transfer-Encoding`.
  - Added `Http1Response::parse_for_request(buf, cfg, is_head, eof)` (`parse_with_eof` delegates with `is_head = false`); `HEAD` ignores body framing and skips `max_body_bytes` cap while preserving framing header validation.
  - `decode_chunked_with_limits` rejects CTL/NUL in chunk size lines (incl. extensions) and leading/trailing whitespace without `;`.
- `crates/slime-net/src/ws.rs`:
  - Reuses `http1::{has_ctl_or_nul, is_valid_header_name, trim_ows}` across handshake parsing/verification.
  - Server handshake rejects CTL/NUL, invalid target chars (`<= 0x20 || == 0x7f`), invalid header names, empty/duplicate `Sec-WebSocket-Key`, and duplicate `Sec-WebSocket-Version`.
  - Client handshake fixes `starts_with("HTTP/1.1 101")` spoof (rejects `"HTTP/1.1 1010 Evil"`), rejects CTL/NUL, invalid header names, and duplicate `Sec-WebSocket-Accept`.
  - `WsReassembler::push_frame` rejects fragmented control frames even when called directly and performs fail-fast incremental UTF-8 validation on fragmented `Text` frames.
- `crates/slime-net/src/http2.rs`:
  - Clamps peer `SETTINGS_HEADER_TABLE_SIZE` to `MAX_ENCODER_TABLE_SIZE` (`64 KiB`).
  - `send_headers` rejects `stream_id == 0` and `HalfClosedLocal | Closed` streams; ignores `WINDOW_UPDATE` on `Closed` streams (still rejects increment `0`) and `RST_STREAM` on evicted closed streams; client rejects server-initiated `HEADERS` on unknown streams and trailer `HEADERS` without `END_STREAM`.
  - Added `validate_h2_headers` (rejects empty/uppercase/CTL names, `0x00/\r/\n/0x0b/0x0c/0x7f` values, misplaced/unknown/duplicate pseudo-headers, connection-specific headers, and `te != "trailers"`).
- `runtime/slime-rt-tls/slime_cap_tls.c` (`387 -> 316`, `-71` lines):
  - Fixed `dup_cstr` `UINT64_MAX` overflow (`len >= (uint64_t)SIZE_MAX`).
  - Added per-slot `in_flight`/`closing` refcounting across `s_srv`/`s_cli`/`s_stm` to prevent concurrent free/close UAF.
  - Moved `alpn[128]` into heap-allocated `tls_stm_t` so slot table `realloc` never dangles ALPN pointers; guarded `realloc` overflow.
- `runtime/slime-rt-tls/parts/slime_tls/02_openssl_transport.inc` (`743 -> 754`, `+11` lines) + regenerated `runtime/slime-rt-tls/slime_tls.c`:
  - Rejects `<= 0x20 || == 0x7f` in `server_name`; adds defense-in-depth `SSL_get1_peer_certificate` non-NULL and `SSL_version >= min_proto` checks.
  - Preserves `SSL_R_UNEXPECTED_EOF_WHILE_READING` -> `SLIME_TLS_OK` with `*out_read = 0` as required by `fix_http_run_and_empty_replies` (`tls-eof-fin`).
- `runtime/slime-rt-io/slime_cap_http.c` (`626 -> 627`, `+1` line):
  - Added `raw_len > (uint64_t)SIZE_MAX` guards and trailing OWS trimming in `parse_extra_headers`.
- `std/ws.slime`: added `WsFrameError.InvalidCloseLength` and rejected 1-byte `Close` frames in `parse_frame_header` + test.
- `std/http.slime` (`1,561 -> 1,808` lines after `015c4958` compaction from `2,006`):
  - Added `HttpBinaryPage`, `request_bytes`, `get_bytes`/`get_bytes_with`, `post_bytes`/`post_bytes_with`, `head`/`head_with` while keeping `get`/`post`/`HttpPage` backwards-compatible.
  - Fixed `parse_url` non-ASCII host rejection and UTF-8 path preservation; preserved UTF-8 in `strip_sensitive_headers`.
  - Fixed O(n^2) large-body reading via cached `head_end` + single-pass `scan_head_meta` (replacing five header scans and eliminating `has_duplicate_content_length`) + `http_body_ready`.
  - Added transparent `1xx` interim response skipping (`100..=199`, `!= 101`, max 8) on clients and `HTTP/1.1 100 Continue\r\n\r\n` emission on servers (after validating `Host` and skipping 100 when oversized CL triggers `413`).
  - Added `HEAD` response parsing (`parse_head_response_binary`, validating single CL/TE header and rejecting duplicate `Transfer-Encoding` before stripping framing headers for `Http.parse_response_eof`).
  - Added missing/duplicate `Host` -> `400 Bad Request` in `read_request_until` (checked after `Http.parse_request` succeeds so `431`/`413` fire first).
  - Sized `max_raw` for chunked uploads near `max_body_bytes` (`max_header_bytes + max_body_bytes + max_body_bytes/16 + 4096`).
- Tests:
  - `crates/slime-net/tests/s05_proof_first.rs`
  - `crates/slime-net/ffi/tests/s05_ffi_proof_first.c`
  - `runtime/slime-rt-tls/tests/s05_tls_concurrency_proof.c`
  - `crates/slime-cli/tests/s05_network_e2e.rs`

## Proof-First Failing Controls (`3cc00a77`)

- `crates/slime-net/tests/s05_proof_first.rs`: failed `1 passed; 4 failed` (`control_valid_rfc_http1_ws_and_h2` passed; NBSP OWS, Host/CL/TE/Expect/HEAD, WS status spoof/reassembler, and HTTP/2 RFC 9113 checks failed). Now **5/5 PASS** on macOS and Linux.
- `crates/slime-net/ffi/tests/s05_ffi_proof_first.c`: failed `Assertion failed: (hdrs[0].value.len == 6)` (exit 134 — NBSP stripped). Now **PASS** on macOS `-O2` and Linux `-O2` + ASan+LSan+UBSan.
- `runtime/slime-rt-tls/tests/s05_tls_concurrency_proof.c`: failed ASan `negative-size-param: (size=-1)` in `dup_cstr` (`slime_cap_tls.c:102`, exit 134). Expanded to test 40 concurrent TLS 1.3 loopback pairs (forcing `s_stm` `realloc` while verifying first ALPN pointer stability) plus concurrent `read()` racing with `close()`. Now **PASS** under ASan+LSan+UBSan and TSan on both macOS and Linux.

## Tracked Follow-Up Resolution

1. **`slime-net/ffi/src/lib.rs:617-620` Unicode NBSP trim:** root cause was `str::trim()` in `crates/slime-net/src/http1.rs` and `ws.rs` (`ffi/src/lib.rs` already checked `b' ' | b'\t'`). Fixed and verified (`s05_ffi_proof_first.c` asserts exact `len=6` for `\xC2\xA0hi\xC2\xA0`).
2. **`w5_peers.py` / `TcpStream.peer_addr()`:** `bench/v008/cases/w5_peers.py:25-26` uses `peer.port()` from `listener.accept(...)`, not `TcpStream.peer_addr()`. Adding `TcpStream.peer_addr()` remains blocked/disjoint because `runtime/slime-rt-io/parts/slime_net_v1/06_wait_reactor.inc`, `slime_io_v1.h`, and `slime_cap_net.c` are held by active order `S04`, and `contracts/v007_ops.toml` + `cap_providers.rs` / `cap_call.rs` / `cap_symbols.rs` are held by active order `D08`. Disclosed honestly below.
3. **`D05` `std/crypto_native/`:** PR #113 (`d2bf0d13`) relocated it to `native/crypto_openssl/` and is merged into this branch.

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
python3 runtime/contracts/check_contracts.py --trusted-only
git diff --check origin/v0.1.0/integration...HEAD
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

## Results Summary

### `slime-net-ffi` (`#![no_std]` + `alloc`, release)

| Platform | Artifact | Base (`3782d51a` mac / `2b17d2c2` Linux) | S05 | Delta |
| --- | --- | ---: | ---: | ---: |
| macOS ARM64 | `libslime_net_ffi.a` (raw) | `3,962,360 B` | `3,963,184 B` | `+824 B` (`+0.021%`) |
| macOS ARM64 | `libslime_net_ffi.a` (`/usr/bin/strip -S -x`) | `472,008 B` | `472,816 B` | `+808 B` (`+0.171%`) |
| macOS ARM64 | `libslime_net_ffi.dylib` | `67,744 B` | `67,744 B` | `+0 B` (`+0.000%`) |
| Linux x86-64 | `libslime_net_ffi.a` (raw) | `5,152,180 B` | `5,152,930 B` | `+750 B` (`+0.015%`) |
| Linux x86-64 | `libslime_net_ffi.a` (`llvm-strip --strip-debug`) | `2,537,204 B` | `2,537,954 B` | `+750 B` (`+0.030%`) |
| Linux x86-64 | `libslime_net_ffi.so` (raw) | `36,592 B` | `36,768 B` | `+176 B` (`+0.481%`) |
| Linux x86-64 | `libslime_net_ffi.so` (`llvm-strip`) | `36,328 B` | `36,504 B` | `+176 B` (`+0.484%`) |

Undefined symbols (`nm -u` macOS): `_abort`, `_bzero`, `_free`, `_malloc`, `_memcmp`, `_memcpy`, `_realloc`, `dyld_stub_binder`.
Undefined dynamic symbols (`nm -D -u` Linux): `abort`, `bcmp`, `free`, `malloc`, `memcpy`, `memset`, `realloc` (plus weak glibc CRT hooks).

### Test Matrix

- **`slime-net` (`cargo test --offline --locked -p slime-net`):** **25/25 PASS** on macOS and Linux (`net_suite` 7 incl. `h2spec_conformance_suite`, `autobahn_ws_conformance_suite`, `order_service_39_scenarios`; `review_no_std_adversarial` 4; `s05_proof_first` 5; `ticket21_http_fuzz` 1 [1,000,000 HTTP/1.1 requests+replies, `0.14 s` release on Linux]; `tls_suite` 5; `v007_transport` 3). `--no-default-features` check **PASS**.
- **C FFI tests (`s05_ffi_proof_first`, `ffi_adversarial` 200k fuzz, `review_bugfix_sweep`, `review_ffi_stress`, `test_slime_http_v1`):**
  - macOS ARM64 (`-O2 -Wall -Wextra -Werror`): **5/5 PASS** (`review_bugfix_sweep` prints `len=4 bytes=c2 a0`).
  - Linux x86-64 (`-O2`, ASan+LSan+UBSan): **5/5 PASS**; `review_ffi_stress` TSan: **PASS**.
- **TLS C tests:**
  - `test_slime_tls.c`: Linux ASan+LSan+UBSan **PASS** (`backend=2`).
  - `s05_tls_concurrency_proof.c`: macOS & Linux ASan+LSan+UBSan **PASS**, TSan **PASS** (40 concurrent TLS 1.3 pairs, `realloc` ALPN stability, read/close race).
  - `verify_tls_interop.py` (OpenSSL, curl, Python `ssl`, `slime_tls`; TLS 1.2/1.3, valid, wrong host, untrusted CA, live rotation, failed rotation, expired): macOS & Linux ASan+LSan+UBSan **ALL PASS**.
- **Independent Python 3.12 HTTP interop (Linux x86-64):**
  - `http.server.ThreadingHTTPServer` vs Slime `head_with`/`get_bytes`/`post_bytes` (`vm`, `jit`, `native`): **3/3 PASS**.
  - Python `urllib` + raw sockets (GET, 256-byte binary POST, missing `Host` -> `400`, duplicate `Host` -> `400`, `Expect: 100-continue` -> `100` then `200`) vs native built `std.http.serve` (`136,936 B` ELF): **PASS**.
- **Slime stdlib & pruning:** `std/http.slime` **3/3**, `std/ws.slime` **2/2**, `apps/slime_shop` **11/11**, `slime-hir` `std_pruning` **7/7** + `std_prune_review_adversarial` **5/5**, `slime-pkg` `std_pruning` **3/3** + `std_prune_review_adversarial` **3/3**.
- **15 MiB byte-exact roundtrip (`s05_network_e2e`, GET CL + GET chunked + POST upload + server chunked upload):**
  - Post-`015c4958` compaction: macOS ARM64 **`387.38 ms`** (down from `550.98 ms`), Linux x86-64 **`530.80 ms`** (down from `574.21 ms`).
- **CLI E2E suites:** `s05_network_e2e` **2/2**, `fix_http_run_and_empty_replies` **3/3** (1 ignored outbound internet), `r06_http_imports` **16/16**, `r08_native_net_wait_progress` **1/1**, `ticket20_net_security` **6/6**, `ticket21_http` **5/5** (incl. 1,000 open slowloris conns, 1M native parse fuzz, TLS hostile certs), `ticket27_net_wait` **2/2** — **PASS** on both Linux x86-64 (`015c4958`) and macOS ARM64 (`bc7f2665`).
- **Workspace gates (`bc7f2665`, macOS ARM64):** `cargo clippy --offline --locked --workspace --all-targets -- -D warnings` **0 warnings**, `SLIME_BIN_PREBUILT=1 bash tools/check_docs_codeblocks.sh` **95/95** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`), `git diff --check origin/v0.1.0/integration...HEAD` **clean**, `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration` **clean**.
- **Runtime / amalgamation:** `runtime/tools/amalgamate.py --check` (`10 files fresh`), `runtime/contracts/check_contracts.py --trusted-only` (`slime-rt-c (4126 / 8000 lines)` OK; `-59` net C lines across S05).

### Equal-Length `ci_perf_guard.py` Comparisons (no `SLIME_PERF_OVERRIDE`, `tools/ci_perf_baseline.json` untouched)

- **macOS ARM64 (`2b17d2c2` vs `fb4563d7`, 44/45-char paths, pre-compaction):**
  - `compiler_bytes`: `32,308,336 -> 32,341,504` (`+0.10%`)
  - `hello.binary_bytes`: `33,528 -> 33,528` (`+0.00%`)
  - `dispatch.binary_bytes`: `138,712 -> 138,712` (`+0.00%`), `cache_bytes`: `29,033 -> 29,033` (`+0.00%`)
  - `shop.binary_bytes`: `155,704 -> 155,720` (`+16 B`, `+0.01%`), `cache_bytes`: `41,095 -> 41,119` (`+24 B`, `+0.06%`)
  - `order_service.binary_bytes`: `290,072 -> 290,088` (`+16 B`, `+0.01%`), `cache_bytes`: `159,635 -> 159,635` (`+0 B`, `+0.00%`)
- **Linux x86-64 (`2b17d2c2` vs `015c4958`, equal 16-char `/home/user/wbase` vs `/home/user/whead`, post-compaction):**
  - `compiler_bytes`: `42,156,384 -> 42,173,016` (`+16,632 B`, `+0.04%`)
  - `hello.binary_bytes`: `4,816 -> 4,816` (`+0.00%`)
  - `dispatch.binary_bytes`: `117,936 -> 118,096` (`+160 B`, `+0.14%`), `cache_bytes`: `35,737 -> 35,737` (`+0.00%`)
  - `shop.binary_bytes`: `150,080 -> 150,208` (`+128 B`, `+0.09%`), `cache_bytes`: `50,324 -> 50,318` (`-6 B`, `-0.01%`)
  - `order_service.binary_bytes`: `313,064 -> 313,144` (`+80 B`, `+0.03%`), `cache_bytes`: `191,319 -> 191,319` (`+0 B`, `+0.00%`)
  - **30-block alternating `slime check` timing (Linux x86-64, post-compaction vs pre-compaction):**
    - Pre-compaction (`fb4563d7`, `std/http.slime` 2,006 lines): `shop` `gm_ratio=1.1105 95%CI=[1.0592, 1.1623]`, `order_service` `gm_ratio=1.0136 [0.9611, 1.0697]`, `dispatch` `gm_ratio=1.0055 [0.9561, 1.0610]`.
    - Post-compaction (`015c4958`, `std/http.slime` 1,808 lines): `dispatch` `gm_ratio=1.0275 [0.9634, 1.0965]`, `shop` `min 28.73 -> 29.30 ms (+2.01%)` / `gm_ratio=1.0613 [0.9675, 1.1591]` (CI spans `1.00`), `order_service` `gm_ratio=0.9954 [0.9383, 1.0553]`.

## Open Items & Honest Disclosures

- **`TcpStream.peer_addr()`:** deferred due to active claims on `runtime/slime-rt-io/parts/slime_net_v1/06_wait_reactor.inc`, `slime_io_v1.h`, `slime_cap_net.c` (`S04`), and `contracts/v007_ops.toml` / `cap_providers.rs` (`D08`).
- **`shop.check_ms` point estimate:** even after `-198` lines of `std/http.slime` compaction (`2,006 -> 1,808`), the Linux 30-block `shop` check geometric-mean ratio is `1.0613` (`95%CI [0.9675, 1.1591]`, `min +2.01%`) while `order_service` is `0.9954` and `dispatch` is `1.0275`; splitting client helpers out of `std/http.slime` (outside S05's single-file claim) or trimming further would reduce `shop` parse/check cost if needed on quiet-host qualification.
- **Raised-bar items not implemented/executed in this PR:**
  - HTTP/3 and QUIC (client and server) are not implemented in safe Slime.
  - Connection pooling, explicit streaming-request body iterator API, and DNS-specific deadline configuration in `std/http.slime` (beyond existing `Net.tcp_connect_host` deadline) remain follow-on work (`slime-net` keeps bounded `Http1Pool` and HTTP/2/WS engines).
  - **1 billion fuzz runs:** NOT executed in this PR. Actual executed counts are: `ticket21_http_fuzz` = `1,000,000` HTTP/1.1 requests+replies (`0.14 s` release Linux + debug macOS/Linux), `ticket21_http` = `1,000,000` native parse fuzz + `forall` fuzz, `ffi_adversarial` = `200,000` C ABI fuzz iterations, `review_ffi_stress` = `100,000` byte-mutation + `SpinTable` iterations.
  - **C05 trap-freedom proofs** for parsers and **>= leading Rust server throughput across four server tests** were not completed/measured here.
  - **Multi-platform / scorecard campaigns:** `live_https_sites_vm_jit_native_parity` remained `#[ignore]` (requires outbound internet). Wasm, Windows x86-64, Linux ARM64, macOS x86-64, quiet-host benchmark blocks, and full scorecard campaigns (`A01, A02, A03, A05, A06, A07, A08, A09, A19, A22`) remain outside this single-order PR run.
