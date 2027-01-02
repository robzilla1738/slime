# S05 Complete — Surface H3 Deadlines, Shared `slime-io` AdmissionBudget & Linux Native H3 E2E

- **Order:** S05 (`docs/v0.1.0/work/S05.md`)
- **Author:** `helium-s05-h3`
- **Branch:** `v0.1.0/fix/helium-s05-complete` (based on `origin/v0.1.0/fix/jan-progress` @ `8e17be57c82b2a7d3c94e1e52fac732a9bb8f7bb`)
- **Commits:**
  - `b42e8387` — proof-first tests (`crates/slime-io/tests/s05_shared_admission.rs`, `crates/slime-net/tests/s05_io_shared_budget.rs`, `crates/slime-cli/tests/h3/{deadline.py,deadline_client.slime,deadline_server.slime}`)
  - `e0a13c98` — implementation (`contracts/v007_ops.toml`, `docs/v0.0.7-api-reference.md`, `std/http.slime`, `crates/slime-io/src/{admission.rs,lib.rs,os.rs}`, `crates/slime-net/{Cargo.toml,src/admission.rs}`, `crates/slime-mir/src/trusted/audit.rs`, `crates/slime-llvm/src/{calls/cap_symbols.rs,driver.rs}`, `crates/slime-cli/src/{cap_providers.rs,cap_providers/h3.rs}`, plus deterministic test fixes in `s05_shared_admission.rs`, `s05_io_shared_budget.rs`, and `deadline_server.slime`)

## Environment & Tool Versions

- **macOS ARM64 host:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, Homebrew `clang 23.1.8`, `llvm-strip` (LLVM 23).
- **Linux x86-64 E2B sandbox (`slime-linux-x64-v2`, auto-killed):** `Linux 6.1.190+ x86_64`, 4 vCPU, `rustc 1.101.0`, Ubuntu `clang 23.1.8`, `llvm-strip`, `Python 3.12.3`.

## Summary of Changes

Zero edits to `runtime/` (`runtime/slime-rt-io/` untouched; `slime-rt-c 4151 / 8000`, `FULL_RUNTIME_RATCHET_LINES = 46_397` untouched), zero `unsafe` in `slime-io` or `slime-net` (`#![forbid(unsafe_code)]`), root checkout untouched:

1. **Surface Slime `H3Client.open_with_deadline` & `H3Server.receive_with_deadline`:**
   - Registered `Net.h3_open_deadline(connection: u64, method: str, path: str, fields: [u8], timeout_ms: u64) -> Result<u64, IoError>` and `Net.h3_receive_deadline(connection: u64, timeout_ms: u64) -> Result<u64, IoError>` in `contracts/v007_ops.toml` (regenerated `docs/v0.0.7-api-reference.md`: `943 -> 945` built-ins, `97` ops).
   - Added both methods under `slime_net_ffi_exports` in `crates/slime-mir/src/trusted/audit.rs`.
   - Wired VM & JIT dispatch in `crates/slime-cli/src/cap_providers/h3.rs`, validating `timeout_ms` via `Limits::new(Duration::from_millis(timeout_ms), 1, 1)` to match native C ABI `InvalidInput` on `0` or overflow.
   - Wired native LLVM lowering in `crates/slime-llvm/src/calls/cap_symbols.rs` to existing `slime_cap_net_h3_open_deadline` / `slime_cap_net_h3_receive_deadline` exports (`cap_call.rs::emit_h3_call` already consumes `h3_signature`).
   - Added `H3Server.receive_with_deadline(self, timeout_ms: u64)` and `H3Client.open_with_deadline(self, method: str, path: str, fields: H3Fields, timeout_ms: u64)` in `std/http.slime`.
2. **Cross-crate `AdmissionBudget` across `slime-io::os::OsNet` and `slime-net`:**
   - Moved lock-free `AdmissionBudget`, `AdmissionSnapshot`, `ConnectionLease`, `TransportKind`, and `WorkerLease` into zero-dependency `crates/slime-io/src/admission.rs`, re-exported from `crates/slime-net/src/admission.rs` (moving `slime-io` to optional `[dependencies]` under `std = ["dep:slime-io"]`, keeping `--no-default-features` `#![no_std]` intact).
   - Added `OsNet::with_grant_and_budget` and `OsNet::budget` in `crates/slime-io/src/os.rs`, accounting `TcpListener` handles, `TcpStream` handles, legacy `NetCap` TCP/UDP sockets, and timed DNS worker threads (retaining `WorkerLease` until blocking DNS returns) capped by `grant.max_connections`.
   - Updated `crates/slime-cli/src/cap_providers.rs` (`IoMode::Os`) and `cap_providers/h3.rs` (`Http3::with_budget`) to construct one shared `AdmissionBudget::new(grant.max_connections, grant.max_connections.min(4))` for both `OsNet` and `Provider`.
3. **Real Linux native H3 linker fix (`crates/slime-llvm/src/driver.rs`):**
   - E2B Linux native H3 compilation caught an `undefined reference to pow` linker failure in `libslime_net_h3_ffi.a` (`tokio::runtime::scheduler::multi_thread::stats`) because `-lm` was omitted when `needs_libm` was false and emitted before `cap_link_args`.
   - Appended `-lm` after `libslime_net_h3_ffi.a` for `uses_h3 && !is_win` (plus `-lpthread -ldl` on `!is_apple`).

## Reproducible Commands

### macOS ARM64

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo check --locked --offline -p slime-net --no-default-features
cargo test --locked --offline -p slime-io --test s05_shared_admission --test s03_dns_deadline --test ticket20_net_security --test conformance_v007
cargo test --locked --offline -p slime-net --test s05_io_shared_budget --test s05_h3_complete --test s05_review_helium_adversarial --test s05_h3_provider --test s05_granted_h3 --test s05_secure_h3
cargo test --locked --offline -p slime-stdlib --test stdlib_check all_std_modules_parse_format_roundtrip_and_type_check
cargo build --locked --offline -p slime-cli
export SLIME_BIN="$CARGO_TARGET_DIR/debug/slime"
"$SLIME_BIN" test std/http.slime --offline
python3 -B crates/slime-cli/tests/h3/loopback.py
python3 -B crates/slime-cli/tests/h3/review_multiplex.py "$SLIME_BIN"
SDK="$CARGO_TARGET_DIR/test-sdk"
mkdir -p "$SDK/bin" && cp "$SLIME_BIN" "$SDK/bin/slime"
SLIME_STANDALONE_TARGET_DIR="$CARGO_TARGET_DIR/sdk-ffi" bash tools/dist/stage-runtime.sh --features http "$SDK/share/slime"
SLIME_BIN="$SDK/bin/slime" python3 -B crates/slime-cli/tests/h3/native.py
SLIME_BIN="$SDK/bin/slime" python3 -B crates/slime-cli/tests/h3/deadline.py
SLIME_BIN="$SDK/bin/slime" python3 -B crates/slime-cli/tests/h3/missing_archive.py
cargo clippy --locked --offline --no-deps -p slime-io -p slime-net -p slime-llvm -p slime-mir -p slime-cli --all-targets -- -D warnings
python3 -B tools/gen_v007_api_docs.py --check
python3 -B runtime/contracts/check_contracts.py
python3 -B runtime/tools/amalgamate.py --check
```

### Linux x86-64 E2B (`slime-linux-x64-v2`, auto-killed)

```sh
cargo fetch --locked --quiet
cargo fetch --locked --quiet --manifest-path crates/slime-net/ffi/Cargo.toml
cargo check --locked --offline -p slime-net --no-default-features
cargo build --locked --offline -p slime-cli
SLIME_STANDALONE_TARGET_DIR=/tmp/s05-complete-ffi-target bash tools/dist/stage-runtime.sh --features http /tmp/s05-complete-sdk/share/slime
/tmp/helium-s05-complete/target/debug/slime test std/http.slime --offline
python3 -B crates/slime-cli/tests/h3/loopback.py
python3 -B crates/slime-cli/tests/h3/review_multiplex.py /tmp/helium-s05-complete/target/debug/slime
SLIME_BIN=/tmp/s05-complete-sdk/bin/slime python3 -B crates/slime-cli/tests/h3/native.py
SLIME_BIN=/tmp/s05-complete-sdk/bin/slime python3 -B crates/slime-cli/tests/h3/deadline.py
SLIME_BIN=/tmp/s05-complete-sdk/bin/slime python3 -B crates/slime-cli/tests/h3/missing_archive.py
cargo test --locked --offline -p slime-io --test s05_shared_admission
cargo test --locked --offline -p slime-net --test s05_io_shared_budget --test s05_h3_complete --test s05_review_helium_adversarial
```

## Results

### macOS ARM64 (`rustc 1.100.1`, Homebrew Clang `23.1.8`)

- `slime-net --no-default-features`: PASS (`8.70s`).
- `slime-io`: `conformance_v007` **7/7** (`0.12s`), `s03_dns_deadline` **3/3** (`0.45s`), `s05_shared_admission` **2/2** (`0.01s`), `ticket20_net_security` **5/5** (`0.00s`).
- `slime-net`: `s05_granted_h3` **3/3** (`0.04s`), `s05_h3_complete` **6/6** (`0.32s`), `s05_h3_provider` **2/2** (`0.11s`), `s05_io_shared_budget` **1/1** (`0.11s`), `s05_review_helium_adversarial` **7/7** (`0.48s`), `s05_secure_h3` **7/7** (`0.38s`).
- `slime-stdlib::stdlib_check`: PASS (`0.68s`).
- `slime test std/http.slime --offline`: **5/5 PASS** (`115.14 ms`).
- `loopback.py`: **4/4 PASS** (`vm->jit`, `jit->vm`, raw + typed).
- `review_multiplex.py`: **2/2 PASS** (`vm`, `jit` overlapping reverse-order).
- `native.py`: **3/3 PASS** (`native->vm`, `jit->native`, `native->native`).
- `deadline.py`: **5/5 PASS** (`vm->jit`, `jit->vm`, `native->vm`, `jit->native`, `native->native`; validates `0` -> `InvalidInput`, `u64::MAX` -> `InvalidInput`, `5000ms` echo, and `150ms` silent-peer `TimedOut` while client awaits response).
- `missing_archive.py`: **PASS**.
- Strict Clippy (`-D warnings`) on `slime-io`, `slime-net`, `slime-llvm`, `slime-mir`, `slime-cli` (`--all-targets`): **exit 0** (0 warnings).
- `tools/gen_v007_api_docs.py --check`: **OK** (`945` built-ins, `97` ops).
- `runtime/contracts/check_contracts.py`: **OK** (`714` exports across 11 services; `slime-rt-c 4151 / 8000 lines`).
- `runtime/tools/amalgamate.py --check`: **OK** (`10` files fresh).

### Linux x86-64 E2B (`slime-linux-x64-v2`, `rustc 1.101.0`, Ubuntu Clang `23.1.8`)

- **Before `driver.rs` fix (sandbox `ibjnnjin68qlczpjovunw`, auto-killed):** `std/http.slime` 5/5, `loopback.py` 4/4, `review_multiplex.py` 2/2 passed; `native.py` failed with `undefined reference to 'pow'` from `libslime_net_h3_ffi.a`.
- **After `driver.rs` fix (sandbox `ip58x6pjlggyq4eqensoy`, auto-killed, `E2B_EXIT=0`):**
  - `slime-net --no-default-features`: **PASS** (`1.78s`).
  - `slime test std/http.slime --offline`: **5/5 PASS** (`245.00 ms`).
  - `loopback.py`: **4/4 PASS**.
  - `review_multiplex.py`: **2/2 PASS**.
  - `native.py`: **3/3 PASS**.
  - `deadline.py`: **5/5 PASS**.
  - `missing_archive.py`: **PASS**.
  - `slime-io::s05_shared_admission`: **2/2 PASS** (`0.00s`).
  - `slime-net::s05_h3_complete`: **6/6 PASS** (`0.32s`), `s05_io_shared_budget`: **1/1 PASS** (`0.10s`), `s05_review_helium_adversarial`: **7/7 PASS** (`0.48s`).

## Archive Sizes & Home-Path Leaks

| Platform | Archive | Prior (`complete-h3.md`) | This Change | Delta | Home Leaks |
| --- | --- | ---: | ---: | ---: | ---: |
| macOS ARM64 | `libslime_net_ffi.a` | `473,400 B` | `473,392 B` | `-8 B` (`-0.002%`) | `0` |
| macOS ARM64 | `libslime_net_h3_ffi.a` | `8,344,512 B` | `8,346,264 B` | `+1,752 B` (`+0.021%`) | `0` |
| Linux x86-64 | `libslime_net_ffi.a` | `2,606,044 B` | `2,606,044 B` | `+0 B` (`+0.000%`) | `0` |
| Linux x86-64 | `libslime_net_h3_ffi.a` | `12,394,994 B` | `12,391,498 B` | `-3,496 B` (`-0.028%`) | `0` |

## Open Items & Honest Disclosures

- **C runtime `runtime/slime-rt-io/`:** Intentionally left untouched (`@build-s04-net` owns `runtime/slime-rt-io/` in this wave). Native standalone C programs using `slime-rt-io` sockets and `libslime_net_h3_ffi.a` separately still keep distinct C vs Rust handle counters.
- **Standalone `slime-net-ffi` process budget:** `crates/slime-net/ffi/src/h3.rs` keeps its single process-wide `Provider` budget configured via `SLIME_GRANT_NET` and `SLIME_H3_DEADLINE_MS`.
- **Cross-OS / perf / external qualification:** Windows x86-64, Linux ARM64, macOS x86-64, external curl/nghttp3 interop against multi-cert chains, `C05` parser trap-freedom proofs, `>= hyper` throughput parity on `std.http.serve`, and full `tools/ci.sh` remain open.
