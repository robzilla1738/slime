# S05 Complete HTTP/3 Follow-Up — Chains, Deadlines, Shared Admission & Linux Packaging

- **Order:** S05 (`docs/v0.1.0/work/S05.md`)
- **Author:** `helium-s05-h3`
- **Branch:** `v0.1.0/fix/helium-s05-h3` (based on `origin/v0.1.0/fix/jan-progress` @ `634950548f00b1a75051a50ae13572c17ab45ad7`)
- **Commits:**
  - `f8be6eb8` — proof-first tests (`crates/slime-net/tests/s05_h3_complete.rs`, `crates/slime-net/ffi/tests/s05_h3_complete_ffi.c`)
  - `f3140861` — implementation (`crates/slime-net/src/admission.rs`, `lib.rs`, `secure_h3.rs`, `secure_h3/grant.rs`, `secure_h3/provider.rs`, `rpc/transport.rs`, `ffi/src/h3.rs`, `std/http.slime`)

## Environment & Tool Versions

- **macOS ARM64 host:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, Homebrew `clang 23.1.8`, `llvm-strip` (LLVM 23).
- **Linux x86-64 E2B sandbox (`slime-linux-x64-v2`, auto-killed after run):** `Linux 6.1.190+ x86_64`, 4 vCPU, `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`, Ubuntu `clang 23.1.8`, `llvm-strip`, `Python 3.12.3`.

## Summary of Changes (Strictly Within Owned Paths)

1. **`TcpStream.peer_addr()` verification:** Confirmed `std/net.slime` does not exist in this repository; `TcpStream.peer_addr(self) -> Result<SockAddr, IoError>` is a built-in handle op in `contracts/v007_ops.toml` already wired end-to-end across VM, JIT, native, `crates/slime-io`, and `runtime/slime-rt-io`. Verified live via `w2g_s05_r12_y05_e2e::s05_resolve_host_and_peer_addr_vm_jit_native` (VM, JIT, and native).
2. **Multi-certificate chains & multiple trust anchors:**
   - Added strict ASN.1 DER `SEQUENCE` splitter `parse_der_cert_sequence` (1..=`MAX_CERT_CHAIN_LEN` = 16 certs; rejects empty, non-`0x30`, indefinite BER length, non-minimal lengths, length overflow, truncated certs, and trailing bytes) in `crates/slime-net/src/secure_h3.rs`.
   - Enforced `MAX_CERT_CHAIN_LEN` and non-empty individual anchor entries in `Client::new` / `Server::new`.
   - Added `Provider::listen_chain` and `Provider::connect_anchors`; updated `Provider::listen` and `Provider::connect` to check `NetGrant` **before** parsing concatenated DER chains/trust-anchor bundles (preserving `PermissionDenied` on ungranted calls with empty/garbage DER).
   - Added `H3DerBundle` builder (+ bundled unit test) in `std/http.slime` matching `H3Fields` and documented concatenated DER chains/anchor bundles on `H3Listener.listen` and `H3Client.connect`.
3. **Configurable HTTP/3 stream deadlines (fail-closed):**
   - Exported `DEFAULT_TIMEOUT` (`30s`), `Limits::duration`/`headers`/`body`, and validated `deadline_from_timeout` (replacing unchecked `Instant::now() + self.limits.duration`).
   - Added `ClientSession::open_with_deadline`, `ClientSession::request_with_deadline`, and `ServerSession::open_with_deadline` (rejecting already-expired `Instant` with `TimedOut`).
   - Added `Provider::open_with_deadline` and `Provider::receive_with_deadline` (rejecting zero/overflow/invalid `Duration` with `InvalidInput`).
   - Replaced hardcoded `Duration::from_secs(30)` in `crates/slime-net/ffi/src/h3.rs` with `configured_deadline()` (default `DEFAULT_TIMEOUT`, optional strict digit-only `SLIME_H3_DEADLINE_MS` env var failing closed on invalid/zero/overflow values) and exported `slime_cap_net_h3_open_deadline` and `slime_cap_net_h3_receive_deadline`.
4. **Shared TCP+UDP admission & worker accounting:**
   - Added lock-free `#![forbid(unsafe_code)]` `crates/slime-net/src/admission.rs` (`#[cfg(feature = "std")]`, keeping default `#![no_std]` parser archive unaffected) providing `AdmissionBudget`, `AdmissionSnapshot`, `TransportKind::{Tcp, Udp}`, `ConnectionLease`, and `WorkerLease`.
   - Wired `Network::with_budget` and `Provider::with_budget` to reserve `TransportKind::Udp` connection slots capped by `budget.max_connections.min(grant.max_connections)` (a larger shared budget can never widen a narrower `NetGrant`), and reserve `WorkerLease` alongside `ConnectionLease` for blocking DNS lookups (both retained until the OS call exits).
   - Wired `TcpRpcServer::bind_with_budget` and `RpcV2Client::with_budget` in `crates/slime-net/src/rpc/transport.rs` to reserve `TransportKind::Tcp` connection slots (and worker slots per accepted TCP connection before spawning its thread).

Zero edits were made to `crates/slime-interop/`, `runtime/`, `contracts/`, `crates/slime-llvm/`, `crates/slime-cli/`, `crates/slime-io/`, or `tools/toolchain/`.

## Reproducible Commands

### macOS ARM64

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo check --offline --locked -p slime-net --no-default-features
cargo test --offline --locked -p slime-net
cargo clippy --offline --locked -p slime-net --all-targets --no-deps -- -D warnings
cargo clippy --offline --locked --manifest-path crates/slime-net/ffi/Cargo.toml --no-deps -- -D warnings
cargo clippy --offline --locked --manifest-path crates/slime-net/ffi/Cargo.toml --features secure-h3 --no-deps -- -D warnings
cargo test --offline --locked -p slime-stdlib --test stdlib_check all_std_modules_parse_format_roundtrip_and_type_check
cargo build --offline --locked -p slime-cli
export SLIME_BIN="$CARGO_TARGET_DIR/debug/slime"
"$SLIME_BIN" test std/http.slime --offline
python3 -B crates/slime-cli/tests/h3/loopback.py
python3 -B crates/slime-cli/tests/h3/review_multiplex.py "$SLIME_BIN"
SDK="$CARGO_TARGET_DIR/test-sdk"
mkdir -p "$SDK/bin" && cp "$SLIME_BIN" "$SDK/bin/slime"
SLIME_STANDALONE_TARGET_DIR="$CARGO_TARGET_DIR/sdk-ffi" bash tools/dist/stage-runtime.sh --features http "$SDK/share/slime"
SLIME_BIN="$SDK/bin/slime" python3 -B crates/slime-cli/tests/h3/native.py
SLIME_BIN="$SDK/bin/slime" python3 -B crates/slime-cli/tests/h3/missing_archive.py
cargo test --offline --locked -p slime-cli --test w2g_s05_r12_y05_e2e s05_resolve_host_and_peer_addr_vm_jit_native
clang -O2 -Wall -Wextra -Werror crates/slime-net/ffi/tests/s05_h3_complete_ffi.c \
  "$CARGO_TARGET_DIR/ffi-h3/release/libslime_net_ffi.a" -framework Security -framework CoreFoundation -o "$CARGO_TARGET_DIR/s05_h3_complete_ffi"
"$CARGO_TARGET_DIR/s05_h3_complete_ffi"
SLIME_H3_DEADLINE_MS=0 "$CARGO_TARGET_DIR/s05_h3_complete_ffi"    # expects abort (134)
SLIME_H3_DEADLINE_MS=abc "$CARGO_TARGET_DIR/s05_h3_complete_ffi"  # expects abort (134)
SLIME_H3_DEADLINE_MS=5000 "$CARGO_TARGET_DIR/s05_h3_complete_ffi"
python3 -B tools/gen_v007_api_docs.py --check
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

### Linux x86-64 E2B (`slime-linux-x64-v2`)

Staged via a tarball of `crates/slime-net`, `crates/slime-io`, `runtime/slime-rt-{c,native,io}`, `std/http.slime`, `skills/slime/SKILL.md`, `contracts/v007_ops.toml`, and `tools/dist/stage-runtime.sh` with a temporary 2-member workspace `Cargo.toml` (`slime-io`, `slime-net`):

```sh
cargo fetch --locked --manifest-path crates/slime-net/ffi/Cargo.toml
SLIME_STANDALONE_TARGET_DIR=/tmp/s05-h3-ffi-target bash tools/dist/stage-runtime.sh --features http /tmp/s05-h3-sdk/share/slime
clang -O2 -Wall -Wextra -Werror crates/slime-net/ffi/tests/s05_h3_complete_ffi.c \
  /tmp/s05-h3-sdk/share/slime/lib/libslime_net_h3_ffi.a -lpthread -ldl -lm -o /tmp/s05_h3_complete_ffi
/tmp/s05_h3_complete_ffi
SLIME_H3_DEADLINE_MS=0 /tmp/s05_h3_complete_ffi    # rejected (134)
SLIME_H3_DEADLINE_MS=abc /tmp/s05_h3_complete_ffi  # rejected (134)
SLIME_H3_DEADLINE_MS=5000 /tmp/s05_h3_complete_ffi
clang -O2 -Wall -Wextra -Werror crates/slime-net/ffi/tests/review_h3_outputs.c \
  /tmp/s05-h3-sdk/share/slime/lib/libslime_net_h3_ffi.a -lpthread -ldl -lm -o /tmp/review_h3_outputs
/tmp/review_h3_outputs
clang -O2 -Wall -Wextra -Werror -Iruntime/slime-rt-io -Icrates/slime-net/ffi/include \
  crates/slime-net/ffi/tests/s05_ffi_proof_first.c \
  /tmp/s05-h3-sdk/share/slime/lib/libslime_net_ffi.a -o /tmp/s05_ffi_proof_first
/tmp/s05_ffi_proof_first
cargo test --manifest-path "$WORK/Cargo.toml" -p slime-net \
  --test s05_h3_complete --test s05_h3_provider --test s05_granted_h3 --test s05_secure_h3 --test s05_provider_parallel
```

## Results Before & After

### Baseline Controls (at `63495054`)

- `s05_granted_h3`: 3/3 PASS (`0.03s`)
- `s05_h3_provider`: 2/2 PASS (`0.11s`)
- `s05_provider_parallel`: 1/1 PASS (`0.11s`)
- `s05_secure_h3`: 7/7 PASS (`0.38s`)

### After Fixes (`f3140861`)

- **`slime-net` `--no-default-features` check (macOS):** PASS (`1.05s`)
- **`slime-net` full suite (macOS):** **99 passed, 0 failed, 2 ignored** (`one_billion_multi_protocol_wire_fuzz`, doctest `ProviderEndpoint`), including `s05_h3_complete` **6/6 PASS** (`0.31s`) covering DER sequence parsing/rejection, `Root -> Intermediate -> Leaf` chains, `[unrelated_ca, root]` multiple anchors, broken chain, wrong hostname, untrusted issuer, expired leaf, not-yet-valid leaf, empty anchor, explicit/expired/short stream deadlines, shared TCP+UDP connection admission (`4/4` saturation, `Overloaded` with `max_attempts=1` and `RetryExhausted { attempts: 3 }` with default retries), non-widening narrow `NetGrant`, and worker lease limits.
- **Strict Clippy (`-D warnings`, macOS):** `slime-net` (`--all-targets`), `slime-net-ffi` (default `#![no_std]`), and `slime-net-ffi` (`--features secure-h3`): **0 warnings, 0 errors**.
- **macOS C ABI tests:** `s05_h3_complete_ffi` PASS, `review_h3_outputs` PASS, `s05_ffi_proof_first` PASS; `SLIME_H3_DEADLINE_MS=0` aborted (`134`), `SLIME_H3_DEADLINE_MS=abc` aborted (`134`), `SLIME_H3_DEADLINE_MS=5000` PASS.
- **macOS stdlib, CLI & staged SDK:**
  - `slime-stdlib::stdlib_check::all_std_modules_parse_format_roundtrip_and_type_check`: PASS (`0.59s`)
  - `slime test std/http.slime --offline`: **5/5 PASS** (`116.34 ms`, including `H3DerBundle`)
  - `crates/slime-cli/tests/h3/loopback.py`: **4/4 PASS** (vm/jit raw + typed)
  - `crates/slime-cli/tests/h3/review_multiplex.py`: **2/2 PASS** (vm/jit overlapping reverse-order)
  - `crates/slime-cli/tests/h3/native.py`: **3/3 PASS** (native+vm, jit+native, native+native)
  - `crates/slime-cli/tests/h3/missing_archive.py`: PASS
  - `w2g_s05_r12_y05_e2e::s05_resolve_host_and_peer_addr_vm_jit_native`: PASS (`7.53s`)
  - `tools/gen_v007_api_docs.py --check`: OK
  - `swarm.py verify --against origin/v0.1.0/integration`: clean
- **Linux x86-64 E2B (`slime-linux-x64-v2`):**
  - `tools/dist/stage-runtime.sh --features http`: PASS (`llvm-strip --strip-debug --enable-deterministic-archives` verified on Linux)
  - `s05_h3_complete_ffi`: PASS; `SLIME_H3_DEADLINE_MS=0` rejected (`134`); `SLIME_H3_DEADLINE_MS=abc` rejected (`134`); `SLIME_H3_DEADLINE_MS=5000` PASS
  - `review_h3_outputs`: PASS; `s05_ffi_proof_first`: PASS
  - `s05_granted_h3` **3/3**, `s05_h3_complete` **6/6**, `s05_h3_provider` **2/2**, `s05_provider_parallel` **1/1**, `s05_secure_h3` **7/7**

## Archive Sizes & Path-Leak Check

| Platform | Archive | Baseline (`native-h3.md` / `README.md`) | This Change | Delta | Home-Path Leaks |
| --- | --- | ---: | ---: | ---: | ---: |
| macOS ARM64 | `libslime_net_ffi.a` (stripped `#![no_std]`) | `473,400 B` | `473,400 B` | `+0 B` (`+0.000%`) | `0` |
| macOS ARM64 | `libslime_net_h3_ffi.a` (stripped `secure-h3`) | `8,335,640 B` | `8,344,512 B` | `+8,872 B` (`+0.106%`) | `0` |
| Linux x86-64 | `libslime_net_ffi.a` (stripped `#![no_std]`) | `2,539,028 B` (R2 `rustc 1.101.0` w/ `strip`) | `2,606,044 B` (`strip --strip-debug --discard-locals` via `stage-runtime.sh`) | `+67,016 B` (toolchain/dep delta vs R2; `#![no_std]` crate untouched) | `0` |
| Linux x86-64 | `libslime_net_h3_ffi.a` (stripped `secure-h3`) | not previously recorded on Linux | `12,394,994 B` | baseline established | `0` |

## Open Items & Honest Disclosures

- **Pre-existing `tools/spec_facts.py --check` failure on `63495054`:** reports stale generated docs (`57` vs `58` stdlib modules). Not touched here because no stdlib module was added and those docs are outside S05 scope.
- **Cross-crate `slime-io::OsNet` / `runtime/slime-rt-io` shared counter:** `AdmissionBudget` shares connection and worker accounting across `crates/slime-net` transports (`Network`, `Provider`, `TcpRpcServer`, `RpcV2Client`), whereas `slime-io`'s `OsNet` and C `slime-rt-io` retain separate handle tables because `crates/slime-io` and `runtime/` are outside this order's write scope.
- **Surface Slime `H3Client.open_with_deadline` / `H3Server.receive_with_deadline`:** exposed in Rust (`ClientSession`, `ServerSession`, `Provider`) and C ABI (`slime_cap_net_h3_open_deadline`, `slime_cap_net_h3_receive_deadline`, `SLIME_H3_DEADLINE_MS`), not yet wired into `contracts/v007_ops.toml` / `crates/slime-llvm` / `crates/slime-cli` (outside this order's write scope).
- **Remaining cross-OS / perf / campaign items:** Windows x86-64, Linux ARM64, macOS x86-64, full Linux `slime-cli` native H3 E2E, full `ci.sh`, external client-side curl/nghttp3 interop against updated chains, `C05` parser trap-freedom proofs, `>= hyper` throughput parity on `std.http.serve`, and scorecard rows `A01, A02, A03, A05, A06, A07, A08, A09, A19, A22` remain open.
