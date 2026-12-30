# D05 Evidence — Safe Cryptography by Default

- **Order:** D05 (`docs/v0.1.0/work/D05.md`)
- **Scorecard rows:** A01, A26 (plus inherited 2% perf / 1% size budgets; no `SLIME_PERF_OVERRIDE`)
- **Branch:** `v0.1.0/work/D05-safe-cryptography-by-default`
- **Base commit (claimed from):** `4e25d22dfea2667fbbc910dd8b1945ac6773f8aa`
- **Proof-first commit:** `7c5ed1df` (`test(D05): prove Secret<T> early-compare, branch, index, and record gaps`)
- **Paired perf/size baseline commit:** `d6a732feec3b6350dcb020aaf700aa536b2e006e` (`origin/v0.1.0/integration` after L10/G02)
- **Latest integration merge:** `640b6da7` (merged `origin/v0.1.0/integration` @ `f2bd76e6`, adding L08, D10, S03 with zero file overlap)
- **Open external item (`--open` on accept):** `money: an outside cryptography audit. Agents can only get it ready to start.`

## 1. Environment & Tool Versions

- **Primary host (macOS ARM64):** macOS `27.3.1`, `Darwin 27.3.0 arm64`, `Apple M5 Max`, `cntfrq=1000000000`
  - `rustc 1.100.1 (20ddd0171 2026-11-25)`
  - `cargo 1.100.1 (3acc79c0c 2026-11-05)`
  - `Homebrew clang version 23.1.8`
  - `Apple clang version 21.0.0 (clang-2100.5.3.3)`
  - `OpenSSL 4.1.1 1 Dec 2026 (Library: OpenSSL 4.1.1 1 Dec 2026)`
  - `Python 3.15.3`, `node v26.15.1`
- **Secondary host (Linux x86-64 via `boat.dev`):** `AMD EPYC`, `x86_64`, Ubuntu 24.04 (`bx_as2ugaj5`, deleted after run)
  - `cc (Ubuntu 13.3.0-6ubuntu2~24.04.1) 13.3.0`
  - `OpenSSL 3.0.13 30 Jan 2024 (Library: OpenSSL 3.0.13 30 Jan 2024)`

## 2. Deliverables & SHA-256 Digests

Owned paths claimed via `python3 docs/v0.1.0/swarm.py claim D05 --agent d05-builder --writes crates/slime-check/src/checker/incremental.rs,crates/slime-check/src/secret,std/crypto` (plus 1-line `mod secret;` registration in `crates/slime-check/src/lib.rs` and new test file `crates/slime-check/tests/d05_secret_semantics.rs`):

- **Static `Secret<T>` & constant-time checker** (`crates/slime-check/src/secret/{mod.rs,analyzer.rs,calls.rs}`, hooked into `crates/slime-check/src/checker/incremental.rs` and `crates/slime-check/src/lib.rs`):
  - Returns immediately when `!hir.has_secrets` (zero overhead on non-secret modules).
  - Interprocedural fixed-point summary (`param_to_ret`, `returns_taint`, `param_sinks`, `param_elem_sinks`, `param_to_mut`) plus field- and element-sensitive taint tracking (`field_taint` with `"[]"` element key).
  - Enforces `E0335` (early compare `==`/`!=`/`<`/`<=`/`>`/`>=` and prefix/search/cmp methods), `E0336` (secret control flow `if`/`while`/`for`/`match`/guard/`&&`/`||`/`assert`/`?`, variable-time `/`/`%`/variable shift/rotate, unchecked indirect function-pointer calls), `E0337` (secret indexing, slice range bounds, `Map`/`Set` keys), and `E0338` (recording/logging/tracing/IO caps and handle sinks). Existing unexposed `Secret<T>` print/interpolation rejection (`E0332`) and explicit `println(s.expose_secret())` with `uses { Console }` remain preserved.
- **Native OpenSSL `libcrypto` provider** (`std/crypto/native/`):
  - Fixed-width C11 API (`slime_crypto.h`), zero weak/legacy algorithms, monotone non-wrapping 96-bit nonce generator, FIPS 180-4 SHA-256/SHA-512, RFC 2104 HMAC-SHA256 with constant-time verify, RFC 5869 HKDF-SHA256 (capped at `8160` bytes), RFC 8439 ChaCha20-Poly1305 AEAD, RFC 7748 X25519 (rejects all-zero low-order shared secrets), RFC 8032 Ed25519 (enforces canonical `S < L`, `y < p`, rejects all 8 canonical small-order points and non-canonical forms), `RAND_bytes`, `CRYPTO_memcmp`, `OPENSSL_cleanse`.
- **Pure Slime `crypto` package** (`std/crypto/slime.toml`, `std/crypto/src/lib.slime`):
  - Portable `@no_alloc` RFC/FIPS implementations with `Key32`/`SecretKey32` wrapping `Secret<[u8; 32]>`, `NonceGen`, `CryptoError`, fixed-width types, `*_ct` branchless bit-returning APIs, 7 embedded KAT/misuse tests, and `d05_kat_parity_mask()` cross-backend parity driver.
- **Audit readiness packet** (`std/crypto/AUDIT.md`):
  - Provenance, allowed/forbidden algorithm surface, OpenSSL 4.1.1 finding, known limitations, and questions for the outside cryptography auditor.

```text
b1a3a4dbe684a652f0b3142df309814eb4ed20cf8c38ad4d581dbdac6b695383  crates/slime-check/src/secret/analyzer.rs
f01045f4471af348bc45e3c48b0a74de7ba5e476bea8d298d13086864f10055e  crates/slime-check/src/secret/calls.rs
c358a60a55010475b0c7390c3d92e292f1c5bbf26f4368bbcf0ff337783bb2b2  crates/slime-check/src/secret/mod.rs
5c3b85958600616579c9bfceb67a046821ae3dc8d6aa86a0f754ff96922338b4  crates/slime-check/tests/d05_secret_semantics.rs
077eaaab7b1641b97142033a5306852ee719650c2bf869ddcc0c0f0f98bdf083  std/crypto/AUDIT.md
4a188797e3cca4e13a4cc2c0df0b8d506af3fb8b3d6b84868e59c6bb493579a5  std/crypto/native/bench_d05_timing.c
92572a7e3e272c2c4533d9fe1d8dc5ea2e60b7d0fae0e34afa2cecf872f3c536  std/crypto/native/slime_crypto.h
bdeba38886d75fa383f7a02ba0f98de3cde1f729bedc31a039bc8d8f75f2d3a0  std/crypto/native/slime_crypto_openssl.c
e0d1e49f183523d153cd8bad978643e1d4f154ae4ca3e1eb8da0f5890133c430  std/crypto/native/test_slime_crypto_vectors.c
d38186ca3ba7aca2d10650d2ff196dbfffcedef2897f0304fee2fdb46124aafd  std/crypto/slime.toml
6155a02300954ff274989b5f5c7d45430a3d74e75570e9b4129ea2f827be9a2b  std/crypto/src/lib.slime
```

## 3. Proof-First Failing Controls (`4e25d22d`, commit `7c5ed1df`)

Before implementing `crates/slime-check/src/secret/`, `crates/slime-check/tests/d05_secret_semantics.rs` was executed against unmodified `4e25d22d`:

```bash
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-check --test d05_secret_semantics
```

Observed on unmodified `4e25d22d`: all 5 tests failed (4 misuse tests failed because `Secret<T>` lacked `E0335`–`E0338` enforcement — e.g. `record_cap_direct: expected E0338, got []`; `d05_controls_pass` initially failed on `E0315` because `log_explicitly` omitted `uses { Console }` under `Edition::V05`, fixed before finalizing controls).

After implementation (and post-merge `640b6da7` + clippy fixes):

```bash
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-check --test d05_secret_semantics --test h08_module_layout
```

Result:
- `d05_secret_semantics`: **6 passed; 0 failed** (`0.01s`) — includes `d05_controls_pass`, `d05_refuses_early_secret_comparison`, `d05_refuses_secret_control_flow_and_variable_time_ops`, `d05_refuses_secret_indexing_and_lookup`, `d05_refuses_secret_recording_and_io_sinks`, and `d05_adversarial_bypasses_and_field_precision`.
- `h08_module_layout`: **2 passed; 0 failed** (`0.02s`).
- Full `cargo test --locked -p slime-check --no-fail-fast` on `79d1c4cc`: **all 40 test binaries passed**.
- `cargo test --locked -p slime-lower --test t11_t12_t13_t14_t20_t21_parity` on `79d1c4cc`: **8 passed; 0 failed** (`8.32s`).

## 4. OpenSSL 4.1.1 Timing Leak Discovered & Fixed

Initial dudect-style timing verification on Apple M5 Max (`OpenSSL 4.1.1`) exposed a **~62–66 ns tag-validation timing leak** inside OpenSSL's `EVP_DecryptFinal_ex(EVP_chacha20_poly1305())`:

- Microbenchmark (verbatim): `EVP_DecryptFinal_ex valid=27.70 ns invalid=94.18 ns` (`CRYPTO_memcmp eq=0.01 ns neq=0.01 ns`).
- Initial `slime_aead_open_64B` (with conditional `OPENSSL_cleanse`): `mean0=366.97 mean1=431.21 |t_all|=219.079 |t_crop|=1101.804 cap=584 FAIL`.
- After replacing conditional cleanse with an unconditional `volatile` mask wipe (still calling `EVP_DecryptFinal_ex`): `mean0=397.21 mean1=459.44 |t_all|=156.018 |t_crop|=1042.307 cap=625 FAIL`.
- **Root-cause fix:** `slime_crypto_aead_open` now derives the Poly1305 one-time key with `EVP_chacha20()`, computes the tag via `EVP_MAC("POLY1305")`, compares with `CRYPTO_memcmp()`, decrypts unconditionally, and masks `out_pt` via an unconditional `volatile` byte loop (`keep_mask = 0 - ok`).
- Initial `slime_crypto_ct_eq_32` (`|t_crop|=12.444` then `4.631`) was also isolated from harness buffer-selection bias by using a single shared `rhs` buffer and branchless `rhs[0] ^= (uint8_t)cls;`.

## 5. Known-Answer Vectors, Sanitizers & 1,000,000-Sample Timing Results

### macOS ARM64 (`Apple M5 Max`, `Apple clang 21.0.0`, `OpenSSL 4.1.1`, `cntfrq=1000000000`)

```bash
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
/usr/bin/clang -std=c11 -O1 -g -Wall -Wextra -Werror -fsanitize=address,undefined \
  -I/opt/homebrew/opt/openssl/include -Istd/crypto/native \
  std/crypto/native/slime_crypto_openssl.c std/crypto/native/test_slime_crypto_vectors.c \
  -L/opt/homebrew/opt/openssl/lib -lcrypto -o "$TMP/test_kat_asan"
"$TMP/test_kat_asan"
/usr/bin/clang -std=c11 -O2 -Wall -Wextra -Werror \
  -I/opt/homebrew/opt/openssl/include -Istd/crypto/native \
  std/crypto/native/slime_crypto_openssl.c std/crypto/native/bench_d05_timing.c \
  -L/opt/homebrew/opt/openssl/lib -lcrypto -lm -o "$TMP/bench_d05_timing"
"$TMP/bench_d05_timing" --full
```

Observed (verbatim):

```text
backend=openssl version="OpenSSL 4.1.1 1 Dec 2026"
PASS: all D05 OpenSSL KAT vectors and misuse checks passed
d05_timing backend=openssl version="OpenSSL 4.1.1 1 Dec 2026" samples=1000000 x25519_samples=1000000 cntfrq=1000000000
naive_eq_control(expect>4.5) n=1000000 mean0=9.32 mean1=1024.73 |t_all|=1247.961 |t_crop|=16070.438 cap=2184 PASS
slime_crypto_ct_eq_32        n=1000000 mean0=11.97 mean1=11.99 |t_all|=0.518 |t_crop|=0.360 cap=42 PASS
slime_hmac_sha256_verify     n=1000000 mean0=384.05 mean1=384.03 |t_all|=0.427 |t_crop|=0.362 cap=500 PASS
slime_aead_open_64B          n=1000000 mean0=526.44 mean1=526.69 |t_all|=0.505 |t_crop|=2.777 cap=708 PASS
slime_x25519_agree           n=1000000 mean0=38190.70 mean1=38189.32 |t_all|=0.126 |t_crop|=0.107 cap=72135 PASS
```

### Linux x86-64 (`boat.dev`, `AMD EPYC`, `gcc 13.3.0`, `OpenSSL 3.0.13`, `cntfrq=0` / `lfence; rdtsc`)

Ran in sandbox `bx_as2ugaj5` (auto-deleted after verification): ASan+UBSan KAT vectors PASS, TSan KAT vectors PASS, and `-O2` timing bench (1,000,000 samples for `ct_eq_32`, `hmac_sha256_verify`, `aead_open_64B`; 100,000 samples for `x25519_agree`):

```text
backend=openssl version="OpenSSL 3.0.13 30 Jan 2024"
PASS: all D05 OpenSSL KAT vectors and misuse checks passed
backend=openssl version="OpenSSL 3.0.13 30 Jan 2024"
PASS: all D05 OpenSSL KAT vectors and misuse checks passed
d05_timing backend=openssl version="OpenSSL 3.0.13 30 Jan 2024" samples=1000000 x25519_samples=100000 cntfrq=0
naive_eq_control(expect>4.5) n=1000000 mean0=55.21 mean1=6540.06 |t_all|=1435.387 |t_crop|=3077.925 cap=7756 PASS
slime_crypto_ct_eq_32        n=1000000 mean0=89.52 mean1=89.52 |t_all|=1.377 |t_crop|=0.234 cap=129 PASS
slime_hmac_sha256_verify     n=1000000 mean0=3411.32 mean1=3410.56 |t_all|=0.731 |t_crop|=0.574 cap=5375 PASS
slime_aead_open_64B          n=1000000 mean0=4200.59 mean1=4200.74 |t_all|=0.453 |t_crop|=0.696 cap=4386 PASS
slime_x25519_agree           n=100000 mean0=195838.35 mean1=195902.60 |t_all|=0.263 |t_crop|=0.604 cap=244197 PASS
```

Note: `x25519_agree` ran `1,000,000` samples on macOS ARM64 (`--full`) and `100,000` samples on Linux x86-64 (default flag). Windows x86-64, Linux ARM64, macOS x86-64, Cortex-M, RISC-V, and Wasm JIT timing runs are not run here and are disclosed in `std/crypto/AUDIT.md`.

## 6. Pure Slime Package & Cross-Backend Parity (`std/crypto/src/lib.slime`)

Executed on merged `79d1c4cc` with `./target/release/slime`:

```bash
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"
./target/release/slime check std/crypto/src/lib.slime
./target/release/slime fmt --check std/crypto/src/lib.slime
./target/release/slime test std/crypto/src/lib.slime
./target/release/slime run std/crypto/src/lib.slime --fn d05_kat_parity_mask --backend vm
./target/release/slime run std/crypto/src/lib.slime --fn d05_kat_parity_mask --backend jit
./target/release/slime run std/crypto/src/lib.slime --fn d05_kat_parity_mask --backend native
```

Observed:
- `check`: `ok: package crypto (1 package(s) checked, 0 errors)`
- `fmt --check`: `ok: std/crypto/src/lib.slime is formatted`
- `test`: **7 passed; 0 failed** (`15676.01 ms`) — SHA-256 (`2.06 ms`), SHA-512 (`2.23 ms`), HMAC+HKDF (`20.16 ms`), ChaCha20-Poly1305 (`6.63 ms`), X25519 (`4559.68 ms`), Ed25519 (`11060.59 ms`), NonceGen (`0.04 ms`).
- `d05_kat_parity_mask`: VM = `127`, JIT = `127`, native = `127` (exact parity across all 7 bit flags).

## 7. Paired Equal-Length-Path Size & Perf Guard (`d6a732fe` vs `79d1c4cc`)

Measured with equal 45-char worktree paths (`slime-base-D05` vs `slime-v100-D05`), no `SLIME_PERF_OVERRIDE`, and untouched `tools/ci_perf_baseline.json`:

| Metric | Base (`d6a732fe`) | Current (`79d1c4cc` + D05) | Delta | Pct |
| --- | ---: | ---: | ---: | ---: |
| `compiler_bytes` | `32,109,280` | `32,203,056` | `+93,776` | **`+0.292%`** (limit `<= +1.0%`) |
| `hello.binary_bytes` | `33,528` | `33,528` | `+0` | `+0.000%` |
| `dispatch.binary_bytes` | `138,712` | `138,712` | `+0` | `+0.000%` |
| `shop.binary_bytes` | `172,312` | `172,312` | `+0` | `+0.000%` |
| `order_service.binary_bytes` | `290,072` | `290,072` | `+0` | `+0.000%` |
| `hello.cache_bytes` | `0` | `0` | `+0` | `+0.000%` |
| `dispatch.cache_bytes` | `29,033` | `29,033` | `+0` | `+0.000%` |
| `order_service.cache_bytes` | `158,364` | `158,364` | `+0` | `+0.000%` |
| `shop.cache_bytes` | `45,054` | `45,057` | `+3` | `+0.007%` (`object_bytes` identical) |
| `hello.check_ms` | `19.88` | `11.60` | `-8.28` | `-41.65%` |
| `dispatch.check_ms` | `16.14` | `14.64` | `-1.50` | `-9.29%` |
| `shop.check_ms` | `16.04` | `17.55` | `+1.51` | `+9.41%` (noisy single-shot) |
| `order_service.check_ms` | `27.52` | `48.22` | `+20.70` | `+75.22%` (host load `55.65`; see below) |
| `hello.release_build_ms` | `488.25` | `404.57` | `-83.68` | `-17.14%` |
| `dispatch.release_build_ms` | `3502.06` | `1983.32` | `-1518.74` | `-43.37%` |
| `shop.release_build_ms` | `993.74` | `982.15` | `-11.59` | `-1.17%` |
| `order_service.release_build_ms` | `2080.24` | `2123.71` | `+43.47` | `+2.09%` (host load `55.65`) |

Host-load note: `ci_perf_guard.py` flagged `order_service.check_ms` (`27.52 -> 48.22`) while the shared machine was at load average `55.65 42.53 33.42` from concurrent swarm builds. `apps/order_service/slime_native/src/main.slime` contains zero `Secret` references (confirmed via `rg`), so `check_module_secrets` exits on line 1 (`if !hir.has_secrets { return; }`). Five immediate follow-up `slime check apps/order_service/slime_native/src/main.slime` timings under the same load average measured: `35.21 ms`, `33.77 ms`, `34.64 ms`, `30.85 ms`, `39.38 ms`.

## 8. Workspace Gates & Hygiene

```bash
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings** (after fixing 3 lints in `crates/slime-check/src/secret/{analyzer.rs,mod.rs}`: `collapsible_match`, `manual_clamp`, `collapsible_if`).
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`)**.
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: **clean**.
- `git diff --check`: **clean**.
- Home-directory absolute path scan across `docs/v0.1.0/evidence/orders/D05/`, `std/crypto/`, `crates/slime-check/src/secret/`, `crates/slime-check/tests/d05_secret_semantics.rs`: **0 hits**.

## 9. Disclosed Limitations & External Audit Item

1. **Pre-existing `t14b_cli_record_e2e` failure (outside D05 scope):** `cargo test --locked -p slime-cli --test t14b_cli_record_e2e` passed `10/11`; `vm_trace_redacts_secret_arguments_writes_and_output` failed with `E0315` (`public function fail requires explicit uses { Console } at package boundary`) because the test fixture omits `uses { Console }` under default Edition 0.5. Confirmed D05 emits zero diagnostics on `println(revealed)`: running the same snippet with `uses { Console }` prints `987654321`, traps `AssertFailed (6)`, and writes a 543-byte `case.slimerun`.
2. **Wasm `--lib --target web` ABI probe:** `./target/release/slime build std/crypto/src/lib.slime --lib --target web` reports `E0611: type Secret is not directly ABI-exportable` on `Key32` and `SecretKey32` (`pub struct` fields wrapping `Secret<[u8; 32]>`). Retained `Secret<[u8; 32]>` intentionally so secret keys never lose type-level protection; byte-slice/FFI-safe Wasm export wrappers remain follow-up work.
3. **Pure Slime declassification & zero-on-drop:** No name-based or path-based bypass exists in `crates/slime-check/src/secret/`. A dedicated language-level `@declassify` / `Secret.declassify_ct_bit` primitive and automatic MIR/LLVM zero-on-drop lowering remain follow-up work (`std/crypto/AUDIT.md` §4).
4. **Pure Slime provenance honesty:** `std/crypto/src/lib.slime` is portable `@no_alloc` RFC/FIPS code cross-checked against vectors — it is **not** claimed formally verified or externally audited. The native provider (`std/crypto/native/slime_crypto_openssl.c`) delegates to long-audited OpenSSL `libcrypto`.
5. **External requirement (`--open` on accept):** `money: an outside cryptography audit. Agents can only get it ready to start.` Ready to start via `std/crypto/AUDIT.md` and full vector/sanitizer/timing harnesses.
6. **Hardware/OS coverage & higher-order dudect:** Timing runs cover macOS ARM64 (`Apple M5 Max`, 1,000,000 samples across all 4 primitives) and Linux x86-64 (`AMD EPYC`, 1,000,000 samples for 3 primitives, 100,000 for X25519). Windows x86-64, Linux ARM64, macOS x86-64, embedded targets, Wasm JIT timing, higher-order dudect, power/EM, cache/speculative side channels, and full Wycheproof suites remain for the outside audit.
7. **Incremental diagnostics edge case:** `crates/slime-check/src/checker/incremental.rs` invokes `check_module_secrets` on all check return paths, including the same-bindings path that preserves `previous.diagnostics`; if a previous check preserved `E0335`–`E0338` on an untouched function, re-checking may emit a duplicate entry until `DiagnosticBag` supports targeted filtering.
