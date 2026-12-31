# D05 Evidence — Safe Cryptography by Default

- **Order:** D05 (`docs/v0.1.0/work/D05.md`)
- **Scorecard rows:** A01, A26 (plus inherited 2% perf / 1% size budgets; no `SLIME_PERF_OVERRIDE`)
- **Branch:** `v0.1.0/work/D05-safe-cryptography-by-default`
- **Base commit (claimed from):** `4e25d22dfea2667fbbc910dd8b1945ac6773f8aa`
- **Proof-first commit:** `7c5ed1df` (`test(D05): prove Secret<T> early-compare, branch, index, and record gaps`)
- **Round 1 submitted commit:** `fa9bc24ca58c62b4ad3748180d17e2e6f0d131de` (PR #103; returned for 14 defects in `#575`)
- **Round 2 submitted commit:** `f8e2c4bf9b11bda187d5421f2b7d7226b7ee118f` / tip `4f2b7a6f` (PR #103; returned for 5 defects in `#606`)
- **Paired perf/size baseline commit:** `d6a732feec3b6350dcb020aaf700aa536b2e006e` (`origin/v0.1.0/integration` after L10/G02)
- **Latest integration merge:** `e9456564` (merged `origin/v0.1.0/integration` @ `3e1939cf`, adding L08, D10, S03, P04, `opt-stdlib-dedup`, G03, and C01 with zero file overlap)
- **Open external item (`--open` on accept):** `money: an outside cryptography audit. Agents can only get it ready to start.`

## 1. Environment & Tool Versions

- **Primary host (macOS ARM64):** macOS `27.3.1`, `Darwin 27.3.0 arm64`, `Apple M5 Max`, `cntfrq=1000000000`
  - `rustc 1.100.1 (20ddd0171 2026-11-25)`
  - `cargo 1.100.1 (3acc79c0c 2026-11-05)`
  - `Homebrew clang version 23.1.8`
  - `Apple clang version 21.0.0 (clang-2100.5.3.3)`
  - `OpenSSL 4.1.1 1 Dec 2026 (Library: OpenSSL 4.1.1 1 Dec 2026)`
  - `Python 3.15.3`, `node v26.15.1`
- **Secondary host (Linux x86-64 via `boat.dev`):** `AMD EPYC`, `x86_64`, Ubuntu 24.04 (`bx_nw85ktpp` ASan+UBSan, `bx_8vkeg6a7` TSan + timing; both deleted after run)
  - `cc (Ubuntu 13.3.0-6ubuntu2~24.04.1) 13.3.0`
  - `OpenSSL 3.0.13 30 Jan 2024 (Library: OpenSSL 3.0.13 30 Jan 2024)`

## 2. Deliverables & SHA-256 Digests

Renewed claim `--writes crates/slime-check/src/checker/incremental.rs,crates/slime-check/src/calls/methods.rs,crates/slime-check/src/secret,crates/slime-lower/src/t13_t20_t21.rs,std/crypto,native/crypto_openssl` (plus 1-line `mod secret;` registration in `crates/slime-check/src/lib.rs` and `crates/slime-check/tests/d05_secret_semantics.rs`; native C provider subsequently moved outside `std/` to `native/crypto_openssl/` so consumers of `std/` do not hit `E0221`).

- **Static `Secret<T>` & constant-time checker** (`crates/slime-check/src/secret/{mod.rs,analyzer.rs,calls.rs}`, `crates/slime-check/src/checker/incremental.rs`, `crates/slime-check/src/lib.rs`):
  - Returns immediately when `!hir.has_secrets` (O(1) exit on ordinary modules).
  - Interprocedural fixed-point summary (`param_to_ret`, `returns_taint`, `param_sinks`, `param_elem_sinks`, `param_elem_ret`, `param_to_mut`) with field- and element-sensitive taint (`field_taint`, `"[]"` element key across `Slice`, `Array`, `Vec`, plus whole-value taint on `String`).
  - Enforces `E0335` (early compare and prefix/search/cmp methods), `E0336` (secret control flow, variable-time div/rem/shift/rotate, `Option`/`Result` branching methods, indirect function-pointer calls, bodyless `extern "c"` calls, conditional `Secret.declassify_ct_bit` / `Secret.declassify_ciphertext`), `E0337` (secret indexing, slice bounds, `Map`/`Set` keys), and `E0338` (recording/logging/tracing/`Console`/IO caps and handle sinks). Existing unexposed `Secret<T>` print/interpolation rejection (`E0332`) and explicit `println(s.expose_secret())` (`BuiltinSym::FnPrintln` with `uses { Console }`) remain preserved.
- **Explicit audited declassification boundary** (`crates/slime-check/src/calls/methods.rs`, `crates/slime-lower/src/t13_t20_t21.rs`):
  - `Secret.declassify_ct_bit(bit: u8) -> u8`: forbidden when `branch_depth > 0` (`E0336`, returns `Taint::DIRECT`), and masked with `BinOp::BitAnd` `1` in MIR lowering so at most 1 bit (`0` or `1`) is ever returned across VM, JIT, and native.
  - `Secret.declassify_ciphertext(buf: [u8]) -> ()`: forbidden when `branch_depth > 0` (`E0336`, returns `Taint::DIRECT`); unwraps `as_slice`/`as_mut_slice`/`Index { Range }` via `place_root_and_field` and clears only the targeted field/element (never sibling secret fields or whole-struct taint).
  - Invoked at exactly 3 audited sites in `std/crypto/src/lib.slime`: `hmac_sha256_verify_ct`, `aead_open_ct` (verdict bit only; plaintext `out_pt` remains tainted), and `aead_seal_into` (completed ciphertext `out`).
- **Native OpenSSL `libcrypto` provider** (`native/crypto_openssl/`): relocated outside `std/` in `2dbbf8bf` (and outside `runtime/` to leave C01's runtime C ratchet untouched — `4,151` trusted core / `46,609` full runtime C lines at `dcf92ece` in `runtime/contracts/check_contracts.py`, vs `42,009` at original D05 acceptance) so pure-Slime `std/crypto` and `std/` package consumers work with zero `E0221` errors.
- **Pure Slime `crypto` package** (`std/crypto/slime.toml`, `std/crypto/src/lib.slime`): portable `@no_alloc` RFC/FIPS implementations with `Key32`/`SecretKey32` wrapping `Secret<[u8; 32]>`, non-`@copy` `NonceGen`, full-byte KAT tests, and `d05_kat_parity_mask()` (8-bit mask `255`).
- **Audit readiness packet** (`std/crypto/AUDIT.md`).

```text
e49178fd5022b15375c9613feeff14d5c9f70fb2f10a44a8708c617f9921266d  crates/slime-check/src/calls/methods.rs
7e5fd28093291bb08c94eb75a04b1efa04757d75d94195d6be6d3a5e732bb3fd  crates/slime-check/src/secret/analyzer.rs
66ba23980b83faf624ba3ade3fb0a2e300f093204e224a8927db8d76996a9884  crates/slime-check/src/secret/calls.rs
078f238846abdbfea3601b9116a53f253579d1b1b683c45ea37c41b84a2215e3  crates/slime-check/src/secret/mod.rs
48a4625a548cbf9cdc98c55e409d41a672a65c6617b88bfd939568e65dbad661  crates/slime-check/tests/d05_secret_semantics.rs
4555927f4a549c4b40ea64d79aafb890e68f782a7b59b61b979e4678d036a207  crates/slime-lower/src/t13_t20_t21.rs
66852fbc4b31ddf59841fac5034cec442eddc5ec7c7d36e5dbb9e8c07c6fcf82  std/crypto/AUDIT.md
d38186ca3ba7aca2d10650d2ff196dbfffcedef2897f0304fee2fdb46124aafd  std/crypto/slime.toml
6748b4e6d12e92f8e114638f068bcd34a54b9b2c3928cf5f9a72977f4b59f9d1  std/crypto/src/lib.slime
4a188797e3cca4e13a4cc2c0df0b8d506af3fb8b3d6b84868e59c6bb493579a5  native/crypto_openssl/bench_d05_timing.c
92572a7e3e272c2c4533d9fe1d8dc5ea2e60b7d0fae0e34afa2cecf872f3c536  native/crypto_openssl/slime_crypto.h
93049c114535e6039f9bdbfac16f476663cb1d5899e5aae4e87285b8b53c4de5  native/crypto_openssl/slime_crypto_openssl.c
7970769d53aeda533af1f5f1aba019f94630a57d106050ea4d30a0bbfe31b768  native/crypto_openssl/test_slime_crypto_vectors.c
```

## 3. Round 1 (`#575`) & Round 2 (`#606`) Fixes

All 14 Round 1 defects remain fixed (HKDF over-length OOB cleanse, AEAD nonce overlap, `SMALL_ORDER[10]` parity & Ed25519 small-order forgery rejection, non-`@copy` `NonceGen`, `FormatString`/`Console.eprintln`, struct copy `field_taint`, array/range element taint, `param_elem_ret`, `Vec.push`/mutating collections, `restore_after_closure`, `Option`/`Result` branching methods, bodyless `extern "c"` calls, and `aead_seal_into` / `Key32` seam).

All 5 Round 2 defects fixed with regressions:
1. **`Secret.declassify_ciphertext(p.ct)` sibling preservation (`calls.rs`):** uses `place_root_and_field` (after unwrapping `as_slice`/`as_mut_slice`/`Index { Range }`) and removes only `(root, field)` when `field.is_some()`.
2. **`Secret.declassify_ct_bit` guard & `& 1u8` mask (`calls.rs`, `t13_t20_t21.rs`):** rejects calls when `branch_depth > 0` with `E0336` (returning `Taint::DIRECT`), and emits `BinOp::BitAnd` with `ConstValue::U32(1)` in MIR lowering. Verified `0x42 -> 0`, `0x43 -> 1` across VM, JIT, and native (`MASK_VM=1`, `MASK_JIT=1`, `MASK_NATIVE=1`).
3. **Inline `a.as_slice()[0]` & `a[0..2][0]` (`analyzer.rs`):** added `resolve_container_elem_taint` unwrapping `Index { Range }` and `as_slice`/`as_mut_slice`/`slice`/`clone`/`to_vec`/`split_at`.
4. **`String.push_str` / `insert_str` (`calls.rs`):** added `Ty::String` plus `push_str`, `push_char`, and `insert_str` propagating whole-string taint into `locals[root]`.
5. **Real zero-capability path-dep consumer (`native/crypto_openssl/`):** moved `std/crypto/native/` outside `std/` to `native/crypto_openssl/` so `[dependencies] crypto = { path = "<repo>/std/crypto" }` and `std/` consumers compile and run cleanly with zero `E0221` errors (`consumer` -> `std/crypto`: `ok`, `CONSUMER_NATIVE=255`; `aead_probe` -> `std/crypto`: `ok`).

## 4. Proof-First & Test Results

```bash
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-check --test d05_secret_semantics --test h08_module_layout
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-lower --test t11_t12_t13_t14_t20_t21_parity
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-stdlib --test stdlib_check
```

- Proof-first (`7c5ed1df` on `4e25d22d`): all 4 misuse tests failed (`E0335`–`E0338` absent); `d05_controls_pass` passed once `uses { Console }` added.
- Round 3 (`e9456564` + fixes):
  - `d05_secret_semantics`: **8 passed; 0 failed** (`0.01s`)
  - `h08_module_layout`: **2 passed; 0 failed** (`0.03s`; `methods.rs` = 1,494 lines `<= 1,500`)
  - `t11_t12_t13_t14_t20_t21_parity`: **8 passed; 0 failed** (`6.92s`)
  - `stdlib_check`: **5 passed; 0 failed** (`1.11s`)
  - Full `slime-check` (`--no-fail-fast`, Round 2): **40/40 test binaries passed**.

## 5. OpenSSL 4.1.1 Timing Leak Discovered & Fixed

On Apple M5 Max (`OpenSSL 4.1.1`), `EVP_DecryptFinal_ex(EVP_chacha20_poly1305())` leaked ~62–66 ns on tag validation (`EVP_DecryptFinal_ex valid=27.70 ns invalid=94.18 ns`; `CRYPTO_memcmp eq=0.01 ns neq=0.01 ns`). Initial `slime_aead_open_64B` measured `|t_crop|=1101.804` (`366.97` vs `431.21`), then `|t_crop|=1042.307` (`397.21` vs `459.44`) with an unconditional `volatile` mask wipe. Switching `slime_crypto_aead_open` to `EVP_chacha20()` + `EVP_MAC("POLY1305")` + `CRYPTO_memcmp()` + unconditional `volatile` mask wipe eliminated the leak on both Apple M5 Max and AMD EPYC Linux x86-64.

## 6. Known-Answer Vectors, Sanitizers & Timing Results (`native/crypto_openssl/`)

Note: `native/crypto_openssl/` contains the exact byte-identical C/H files moved from `std/crypto/native/` (same SHA-256 digests).

### macOS ARM64 (`Apple M5 Max`, `Apple clang 21.0.0`, `OpenSSL 4.1.1`, `cntfrq=1000000000`)

```bash
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
/usr/bin/clang -std=c11 -O1 -g -Wall -Wextra -Werror -fsanitize=address,undefined \
  -I/opt/homebrew/opt/openssl/include -Inative/crypto_openssl \
  native/crypto_openssl/slime_crypto_openssl.c native/crypto_openssl/test_slime_crypto_vectors.c \
  -L/opt/homebrew/opt/openssl/lib -lcrypto -o "$TMP/test_kat_asan"
"$TMP/test_kat_asan"
/usr/bin/clang -std=c11 -O2 -Wall -Wextra -Werror \
  -I/opt/homebrew/opt/openssl/include -Inative/crypto_openssl \
  native/crypto_openssl/slime_crypto_openssl.c native/crypto_openssl/bench_d05_timing.c \
  -L/opt/homebrew/opt/openssl/lib -lcrypto -lm -o "$TMP/bench_d05_timing"
"$TMP/bench_d05_timing" --full
```

- Round 3 ASan+UBSan KAT from `native/crypto_openssl/`: `PASS: all D05 OpenSSL KAT vectors and misuse checks passed`.
- Round 2 `--full` 1,000,000-sample timing (byte-identical C sources):

```text
d05_timing backend=openssl version="OpenSSL 4.1.1 1 Dec 2026" samples=1000000 x25519_samples=1000000 cntfrq=1000000000
naive_eq_control(expect>4.5) n=1000000 mean0=9.71 mean1=1066.76 |t_all|=997.460 |t_crop|=17829.966 cap=2216 PASS
slime_crypto_ct_eq_32        n=1000000 mean0=13.90 mean1=13.88 |t_all|=1.537 |t_crop|=0.579 cap=42 PASS
slime_hmac_sha256_verify     n=1000000 mean0=386.25 mean1=386.36 |t_all|=1.382 |t_crop|=1.925 cap=583 PASS
slime_aead_open_64B          n=1000000 mean0=499.59 mean1=499.87 |t_all|=1.525 |t_crop|=3.582 cap=708 PASS
slime_x25519_agree           n=1000000 mean0=41071.92 mean1=41058.82 |t_all|=0.495 |t_crop|=1.132 cap=55160 PASS
```

### Linux x86-64 (`boat.dev`, `AMD EPYC`, `gcc 13.3.0`, `OpenSSL 3.0.13`, `cntfrq=0`)

Byte-identical C sources verified in `bx_nw85ktpp` (ASan+UBSan, deleted) and `bx_8vkeg6a7` (TSan with `setarch $(uname -m) -R` + timing, deleted):

```text
backend=openssl version="OpenSSL 3.0.13 30 Jan 2024"
PASS: all D05 OpenSSL KAT vectors and misuse checks passed
d05_timing backend=openssl version="OpenSSL 3.0.13 30 Jan 2024" samples=1000000 x25519_samples=100000 cntfrq=0
naive_eq_control(expect>4.5) n=1000000 mean0=58.05 mean1=4122.29 |t_all|=1252.389 |t_crop|=3343.701 cap=15582 PASS
slime_crypto_ct_eq_32        n=1000000 mean0=84.16 mean1=84.16 |t_all|=1.217 |t_crop|=0.040 cap=86 PASS
slime_hmac_sha256_verify     n=1000000 mean0=3286.56 mean1=3286.47 |t_all|=1.735 |t_crop|=0.236 cap=4644 PASS
slime_aead_open_64B          n=1000000 mean0=4848.98 mean1=4848.12 |t_all|=0.897 |t_crop|=0.555 cap=7224 PASS
slime_x25519_agree           n=100000 mean0=212435.87 mean1=212581.96 |t_all|=0.557 |t_crop|=1.098 cap=274856 PASS
```

## 7. Pure Slime Package, Consumer Probes & Gates

```bash
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"
./target/release/slime check std/crypto/src/lib.slime
./target/release/slime fmt --check std/crypto/src/lib.slime
./target/release/slime test std/crypto/src/lib.slime
```

- `check`: `ok: package crypto (1 package(s) checked, 0 errors)`
- `fmt --check`: `ok: std/crypto/src/lib.slime is formatted`
- `test` (Round 2; Round 3 changed only 1 doc-comment path line): **7 passed; 0 failed** (`14719.29 ms`)
- `d05_kat_parity_mask` (Round 2): **VM = `255`, JIT = `255`, native = `255`**
- Real path-dep consumer directly against `std/crypto` (Round 3):
  - `consumer` (`crypto = { path = "<repo>/std/crypto" }`, `d05_kat_parity_mask`): **`ok: package consumer (2 package(s) checked, 0 errors)`**, **`CONSUMER_NATIVE=255`**
  - `aead_probe` (`aead_seal_into -> file.write(out.as_slice())` + `if ok == 1u8`): **`ok: package aead_probe (2 package(s) checked, 0 errors)`**
  - `Secret.declassify_ct_bit` runtime `& 1u8` mask (`0x42 -> 0`, `0x43 -> 1`, `a * 10 + b`): **`MASK_VM=1`, `MASK_JIT=1`, `MASK_NATIVE=1`**
  - `NonceGen` copy (Round 2): **`error[E0407]: use of moved value g1 of type NonceGen`**
  - `aead_open_ct` plaintext `dec[0usize] == 1u8` (Round 2): **`error[E0335]: cannot compare secret value with ==`**
- Round 1 paired equal-45-char `ci_perf_guard.py` (`d6a732fe` vs `79d1c4cc`): `compiler_bytes` `+93,776 B (+0.292%)`, all 4 sample binaries `+0 B`, `shop.cache_bytes +3 B (+0.007%)`; Round 2 merged `target/release/slime` = `31,959,776 B` (`-149,504 B` below pre-D05 `d6a732fe`).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings**.
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`)**.
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: **clean**.
- `git diff --cached --check`: **clean**; zero home-directory absolute path hits.

## 8. Disclosed Limitations & External Audit Item

1. **External requirement (`--open` on accept):** `money: an outside cryptography audit. Agents can only get it ready to start.` Ready via `std/crypto/AUDIT.md` and vector/sanitizer/timing suites.
2. **Declassification auditability (`A26`) — CLOSED:** `slime audit --trusted` now scans and lists explicit `Secret.declassify_ct_bit`, `Secret.declassify_ciphertext`, and `.expose_secret` boundaries (`crates/slime-cli/src/v05_cli.rs`, verified by `c06_security_hardening` / `c06_review_cli_adversarial`). Running `slime audit --trusted std/crypto` reports all 11 sites (3 `Secret.declassify_*` + 8 `.expose_secret`).
3. **`t14b_cli_record_e2e` `uses { Console }` — CLOSED:** `vm_trace_redacts_secret_arguments_writes_and_output` updated with `uses { Console }` under Edition 0.5 and now passes end-to-end (`11/11`, zero weakened assertions).
4. **Wasm `--lib --target web` `E0611` on `Secret<[u8; 32]>` — INTENTIONALLY REFUSED:** `Key32`/`SecretKey32` wrapping `Secret<[u8; 32]>` remain rejected at C/Wasm ABI boundaries (`crates/slime-lower/src/interop_lower.rs`) with explicit message `type \`Secret\` cannot cross the public ABI boundary`, preventing secret bytes from leaking into foreign/JS linear memory.
5. **Other closed & remaining follow-ups:**
   - **Closed in this PR:** pure-Slime `Secret<T>` stack zero-on-drop lowering (`Function::secret_locals` + `StorageDead` on scope exit, wildcard bindings, early `return`, and owned parameter exits; LLVM emits non-elidable volatile `@llvm.memset.p0.p0.i64(..., i1 true)` preserving `@no_alloc` and surviving `clang -O3`; Cranelift uses `emit_memzero_raw`; VM drops slot contents); `incremental.rs` / `check_module_secrets` duplicate & stale `E0335–E0338` clearing; `crates/slime-replay/src/secret.rs` already implements `Zeroize` drop zeroization (omitting `PartialEq, Eq` is intentional per line 44 to prevent non-constant-time equality).
   - **Still open / disclosed:** funded outside cryptography audit (genuine external `money` item), formal verification of `std/crypto/src/lib.slime`, heap-backed `Secret<String>`/`Secret<Vec<u8>>` buffer zeroization, reassignment zeroing before overwrite, Linux `x25519_agree` `--full` 1M rerun (100k on Linux, 1M on macOS ARM64), untested targets (Windows x86-64, Linux ARM64, macOS x86-64, embedded, Wasm JIT), and higher-order dudect/power/EM/Wycheproof suites.

## 9. Agent-Addressable Closure Follow-Up (off `dcf92ece`)

- **Branch:** `v0.1.0/fix/d05-closure` (zero C lines added; `runtime/contracts/check_contracts.py --trusted-only` OK: `4151 / 8000`).
- **Fixes:**
  - `crates/slime-cli/tests/t14b_cli_record_e2e.rs`: added `uses { Console }` to `vm_trace_redacts_secret_arguments_writes_and_output`.
  - `crates/slime-diagnostics/src/diagnostic.rs`, `crates/slime-check/src/secret/mod.rs`, `crates/slime-check/src/lib.rs`, `crates/slime-check/src/checker/incremental.rs`: added `DiagnosticBag::retain`, re-exported `ty_contains_secret`, cleared stale/duplicate `E0335–E0338` before early return in `check_module_secrets`, and added `zero_delta_incremental_recheck_dedups_and_clears_secret_diagnostics`.
  - `crates/slime-lower/src/interop_lower.rs`: explicit `E0611` refusal for `BuiltinSym::Secret` (`cannot cross the public ABI boundary`).
  - `crates/slime-mir/src/ops/function.rs` (+ `opt_verify`, `inline`, `cross_pkg_inline`, `fuse_mir`, 10 test `Function` literals), `crates/slime-lower/src/{t13_t20_t21,mir_lower,generic_sharing}.rs`, `crates/slime-lower/src/core/{bodies,expr}.rs`, `crates/slime-lower/src/patterns/control.rs`, `crates/slime-llvm/src/ops/stmt.rs`, `crates/slime-llvm/src/profile/specialize.rs`, `crates/slime-lower/tests/d05_secret_closure.rs`: `Function::secret_locals` zero-on-drop lowering via volatile `@llvm.memset.p0.p0.i64(..., i1 true)`.
- **Verification on E2B `slime-linux-x64-v2` (all auto-killed; zero Mac Cargo / `boat.dev`):**
  - `im3delhop5e3397dl3kws`: `cargo clippy --locked -p slime-diagnostics -p slime-check -p slime-mir -p slime-lower -p slime-llvm -p slime-cli -p slime-debug --no-deps --all-targets -- -D warnings` (`0w/0e`); `slime-check --lib same_bindings_tests` (`6/6`), `d05_review_secret_adversarial` (`11/11`), `d05_secret_semantics` (`8/8`). *(Note: `h08_module_layout` reported pre-existing untouched `src/t12.rs` at `1662` lines; `incremental.rs` is under `1500`.)*
  - `io8qgjgelg5rh7p9mggrj` (`E2B_EXIT=0`): `slime-mir` `review_l07_verify_adversarial` (`4/4`) + `review_v01_op_table_adversarial` (`5/5`); `slime-lower` `d05_secret_closure` (`2/2`) + `t11_t12_t13_t14_t20_t21_parity` (`8/8`); `slime-llvm --lib table_retain` (`3/3`) + `review_l07_overflow_elide_adversarial` (`1/1`); `slime-debug` `t07_debugger` (`8/8`) + `t07_review_adversarial` (`12/12`) + `t07_review_r2_adversarial` (`5/5`); `slime-cli` `t14b_cli_record_e2e` (`11/11`); `slime-stdlib` `stdlib_check` (`5/5`).
  - CLI probes on `io8qgjgelg5rh7p9mggrj`: `slime check` + `fmt --check std/crypto/src/lib.slime` OK; `slime check std/crypto/src/lib.slime --target web` exits `1` with `error[E0611]: type Secret cannot cross the public ABI boundary`; `slime audit --trusted std/crypto` lists all 11 sites (`3` `Secret.declassify_*` + `8` `.expose_secret`).
  - LLVM `-O3` probe on `io8qgjgelg5rh7p9mggrj`: `slime build scrub.slime --target native --emit-llvm --release` (`4,792 B`, zero allocator) followed by `clang -x ir -O3 -S -emit-llvm` preserves `store volatile i8 0, ptr %l3.sroa.*` (`OPT_O3_VOLATILE_ZERO=PASS`).
- **Round 2 fixes (addressing `#1997` review blockers + wildcard temp guard):**
  - `crates/slime-lower/src/core/expr_ops.rs`: `lower_try_expr` calls `emit_secret_exit_zeroes(bc, Some(ret_val), true, span)` before `?` early `Return`.
  - `crates/slime-lower/src/t13_t20_t21.rs`, `crates/slime-lower/src/mir_lower.rs`, `crates/slime-lower/src/core/bodies.rs`, `crates/slime-lower/src/core/expr.rs`, `crates/slime-lower/src/patterns/match_lower.rs`: added `BodyCtx::secret_hir_locals` + `track_secret_local` / `collect_secret_pattern_locals` / `record_secret_binding` covering tuple/struct/enum/slice/or/shorthand/subpattern bindings in `let`, `let ... else`, and `match` (plus `guard_fail` `StorageDead` on failing match guards and `is_temporary` guard on `let _ = x` wildcard slots).
  - `crates/slime-lower/src/calls/specialize.rs`: marks concrete `Secret`-bearing generic parameters via `mark_secret_local` after `self.type_args` substitution and calls `emit_secret_exit_zeroes` on normal return.
  - `crates/slime-lower/tests/d05_secret_closure.rs`: added `secret_try_pattern_let_else_guard_and_generic_mono_zero_on_exit` asserting both normal `Ok` and `?` `Err` return blocks zero all secret locals, pattern/guard/`let ... else` bindings receive `StorageDead`, generic specializations mark/zero `param0`, `@no_alloc` + `, i1 true)`, and VM/JIT parity.
  - **R2 E2B verification (`iemq9pfn73jghie4k7slu`, `E2B_EXIT=0`, auto-killed):** `cargo clippy --locked -p slime-lower --no-deps --all-targets -- -D warnings` (`0w/0e`); `d05_secret_closure` (`3/3`); `t11_t12_t13_t14_t20_t21_parity` (`8/8`).
  - **Remaining non-blocking disclosures (see Round 3 below):** `panic_with_cleanup` and task-worker failure exits do not call `emit_secret_exit_zeroes`; heap-backed `Secret<String>`/`Secret<Vec<u8>>` backing buffers remain open (`crates/slime-lower/src/core/types.rs:1077` erases `Ty::Secret(inner)` before `crates/slime-llvm/src/ops/stmt.rs:45-51` `emit_zero_type_volatile`).
- **Round 3 fixes (`v0.1.0/fix/d05-secret-r3`, off Candidate #3 `f5646d35`, zero C lines, zero overlap with `slime-verify` / `slime-cli/commands/build` / `runtime/`):**
  - `crates/slime-lower/src/iter/yield_gen.rs`: marks generator parameters in `lower_generator_fn_body` (setting `module.contains_secrets`), wraps non-scalar secret params in `Option`, introduces `SecretSlot` + `emit_wipe_secret_slot` (swap with zero/`None` secret temp + `StorageDead`), propagates `secret_locals` into `init_fn` (zeroing params and wrapped init temps before return) and `next_fn` (zeroing shifted locals after yield value eval, wiping take temps and slots on `entry_load_bb` / `resume_load_bb` / `ret_none_bb`), always emits `drop_fid` when `secret_slots` is non-empty, and marks/zeroes caller `__gen_state` + unnamed secret generator args in `try_lower_generator_for`.
  - `crates/slime-lower/src/t13_t20_t21.rs`: handles `HirPatternKind::EnumShorthand` `.Some` / `.Ok` / `.Err` on `Ty::Option` / `Ty::Result` in `collect_secret_pat_inner`, and adds `note_secret_arg_temp` / `collect_secret_arg_temps` / `emit_secret_temp_dead`.
  - `crates/slime-lower/src/core/expr.rs`: adds pre-overwrite reassignment zeroing on `AssignOp::Assign` for secret places — plain locals emit `StorageDead` before overwrite (materializing `rhs_tmp` when `reads_self`), and projected places (`s.key`, `arr[i]`, `*r`) swap with `__secret_swap` + `StorageDead`.
  - `crates/slime-lower/src/calls/{direct,method,trait_method}.rs`: calls `note_secret_arg_temp` / `collect_secret_arg_temps` + `emit_secret_temp_dead` immediately after call return in `lower_direct_call` (explicit and default args), `lower_call_value`, `lower_callback_call`, user-cap `method.rs`, and `trait_method.rs`.
  - `crates/slime-lower/tests/d05_secret_closure.rs`: added `secret_r3_generators_enum_shorthand_reassign_and_temp_args_zero_at_o3` verifying generator init/next/drop/caller secret tracking, `.Some`/`.Ok`/`.Err` shorthand patterns, pre-overwrite plain-local/`reads_self`/struct-field reassignment zeroing, unnamed temporary call args, `@no_alloc` + `, i1 true)` on Native/Wasm32 `-O3`, `clang -O3` volatile-zero survival, and live VM / Cranelift JIT / Native `-O3` parity.
  - **R3 E2B verification (`igy96qn7yh30nuzyuruwp`, `E2B_EXIT=0`, auto-killed; earlier iterations `iwst5p8uban1slcgkefq5`, `iy1bogqfemsm22sobqbts`, `igq0cnvyg0fafbjuljg37`, `i3dr17lgbc5ltjizenavu`, `iwhqsltq7n7fl2epghmu5` all auto-killed):** `cargo clippy --locked -p slime-lower --no-deps --all-targets -- -D warnings` (`0w/0e`); `d03_full_parity` (`5/5`); `d03_proof` (`8/8`); `d05_secret_closure` (`4/4`); `t11_t12_t13_t14_t20_t21_parity` (`8/8`).
  - **PR #272 R2 fixes (addressing `#2212` / `#2213`):**
    - `crates/slime-lower/src/iter/yield_gen.rs`: `ybb` yield return blocks now emit `StorageDead` for **every** `&lid in &func.secret_locals` (not only `live_in`), closing unzeroed dead/non-spilled secret locals across early `break`; also sets `init_fn.id = fid` before storing into `self.module.functions[fid.index()]` (fixing pre-existing `E_BAD_FUNC_ID` on non-`FuncId(0)` generators).
    - `crates/slime-lower/src/calls/trait_method.rs`: checks `call_args[0]` (`self_op`) with `note_secret_arg_temp` for unnamed temporary `Secret<T>` trait-method receivers (`calls/method.rs:444` passes capability `prov_local`, not a secret receiver).
    - `crates/slime-lower/tests/d05_secret_closure.rs`: added `gen_dead_secret` / `run_gen_dead_break` (non-`FuncId(0)` generator asserting `dead_tmp` gets `StorageDead` in all `>= 3` return blocks and matching across VM / Cranelift JIT / Native `-O3`).
    - **R2 E2B verification (`i076dhxj5d80m97ed08fi`, `E2B_EXIT=0`, auto-killed):** `cargo clippy --locked -p slime-lower --no-deps --all-targets -- -D warnings` (`0w/0e`); `d03_full_parity` (`5/5`); `d03_proof` (`8/8`); `d05_secret_closure` (`4/4`); `t11_t12_t13_t14_t20_t21_parity` (`8/8`).
  - **Scoped out / remaining honest gaps:** heap-backed `Secret<String>`/`Secret<Vec<u8>>` buffer zeroization (closed in Heap-Secret follow-up below), non-`Copy` `Secret<StructWithDrop>` in generator slots without a matching `yield_defer`, `panic_with_cleanup`, and the genuine external funded cryptography audit (`OWNER-LIST.md`).
- **Round 4 fixes (`v0.1.0/fix/d05-expose-and-heap-secret`, off Candidate #4 `d8143ce3`, zero C lines, zero overlap with `runtime/` / `slime-cranelift` / `slime-cli`):**
  - `crates/slime-lower/src/t13_t20_t21.rs:366-374`: `lower_secret_method`'s `.expose_secret()` arm now calls `self.track_secret_local(bc, p.local, &base_chk)` when the lowered receiver is an unnamed plain temporary local (`p.projections.is_empty() && bc.func.locals[p.local.index()].is_temporary`), closing `make_secret(b).expose_secret()` and `Secret.new([b; 32]).expose_secret()` receiver temps without prematurely wiping named bindings (`let k = ...`) or struct-field projections (`w.raw`).
  - `crates/slime-lower/tests/d05_secret_closure.rs`: added `secret_r4_expose_temp_receiver_zeroes_at_o3` covering `expose_temp_ret`, `expose_temp_new`, `expose_tail_arr` / `expose_temp_tail` (verifying `materialize_cleanup_value` keeps returned array intact), `expose_temp_early_return` (both return blocks zero the receiver temp), `expose_temp_loop`, `expose_temp_wildcard`, and `expose_named_stays_live`, plus `@no_alloc` + `, i1 true)` on Native/Wasm32 `-O3`, `clang -O3` volatile-zero survival specifically inside `@expose_temp_ret`, and live VM / Cranelift JIT / Native `-O3` parity.
  - **R4 E2B verification (`izjdarc49vwajpxgrlx40`, `slime-linux-x64-v2`, `E2B_EXIT=0`, auto-killed, `/tmp/d05_r4*` deleted, zero `boat.dev` / Mac Cargo):** `cargo clippy --locked --no-deps -p slime-lower --all-targets -- -D warnings` (`0w/0e`); `d03_full_parity` (`5/5`); `d03_proof` (`8/8`); `d05_secret_closure` (`5/5`); `t11_t12_t13_t14_t20_t21_parity` (`8/8`).
  - **Heap-backed `Secret<String|Vec>` buffer zeroization audit (follow-up design requiring coordinated `slime-mir` + `slime-lower` + `slime-llvm` + `slime-cranelift` + `runtime/` PR):**
    1. **Type erasure & table identity aliasing:** `crates/slime-lower/src/core/types.rs:1079-1082` erases `Ty::Secret(inner)` directly to `lower_checked_ty(inner)`, and `crates/slime-lower/src/collections/storage.rs:30-45` maps `Ty::String` and `Ty::VecList(u8)` to the exact same shared `ElemTypeId` (`(Type::U32, Some(NarrowShape::Bits(8)))`). `BufferLayout` (`crates/slime-mir/src/types.rs:231-243`) has only `narrow_bits: Option<u32>`, and is constructed directly in `slime-cranelift` (`iter/buffer.rs`, `tests/c03_limits_parity.rs`, `tests/collection_trace.rs`). Carrying a distinct `secret_buffer_types: BTreeSet<ElemTypeId>` on `slime_mir::Module` (avoiding `BufferLayout` churn) or adding `BufferLayout.secret: bool` separates secret buffers from ordinary `String`/`Vec` so non-secret allocations pay zero overhead.
    2. **Drop paths (must zero `cap * elem_size` before `@__slime_free`, not only stack header):** `Statement::StorageDead` (`crates/slime-llvm/src/ops/stmt.rs:1064-1071`) runs `emit_zero_type_volatile` (`:45-51`) on `%slime.Table` stack headers only; `Statement::Drop` (`:993-1009`) calls `emit_table_drops` (`:57-85`), which loads `%data` and calls `@__slime_free(ptr %data)` (`:64`) without zeroing the heap buffer. The same unzeroed free appears in `crates/slime-llvm/src/runtime/tables.rs:322,557` (`__slime_drop_tbl_*`) and `crates/slime-llvm/src/runtime/tables/type_helpers.rs` (`Vec<Secret<String>>`, `table<KeyRec>`).
    3. **Growth/reallocation paths:** `crates/slime-llvm/src/runtime/buffer.rs:267` (`try_reserve`) and `:309` (`reserve`) copy `len * size` into the new allocation and call `@__slime_free(ptr %old)` without zeroing `%old`.
    4. **Failure/unwind & overwrite paths:** `crates/slime-llvm/src/calls/task_failure.rs:397` frees `%ptr` on task failure without zeroing; `crates/slime-lower/src/core/expr.rs:673-733` emits `StorageDead` / `__secret_swap` on reassignment (must emit secret buffer `Drop` before zeroing the header so old heap backing is scrubbed).
    5. **Cross-backend parity:** `slime-cranelift` and `runtime/slime-rt-c` need matching volatile buffer zeroing on secret buffer drop/realloc so VM/JIT/Native stay aligned. Because paths (1)–(5) require `slime-mir` + `slime-cranelift` + `runtime/` changes (and a `Statement::Drop`-only check on `secret_locals` would silently miss `reserve` reallocs, `Struct`/`Vec` nesting, `task_failure`, and Cranelift/VM), heap-backed `Secret<String|Vec>` is intentionally left for one clean coordinated PR rather than a misleading partial patch.
- **Heap-backed `Secret<String|Vec>` buffer zeroization (`v0.1.0/fix/d05-heap-secret-buf`, off Candidate #4 `d8143ce3`, zero C / `runtime/` / `slime-interop` edits, zero `ElemTypeId` aliasing):**
  - **MIR (`slime-mir`):** added `MirIntrinsic::SecretMarkBuf` (index 57, `(&mut Table) -> ()`, `BackendSupportMatrix::ALL`, `EFF_WRITE_NO_TRAP`), updated `v01_op_table.rs` (`57 -> 58` intrinsics, `225 -> 226` total ops), and fixed a pre-existing release/tree-shake bug in `crates/slime-mir/src/passes/shake.rs:682` where `tree_shake` dropped `module.contains_secrets` to `false` on the shaken output module.
  - **Lowering (`slime-lower`):** `t13_t20_t21.rs` emits `SecretMarkBuf` at `Secret.new(...)` for any `Type::Table(etid)` with `buffer.is_some()` directly or transitively inside `Struct`, `Tuple`, or `Array` (keeping the same `ElemTypeId` as plain `String`/`Vec<u8>`, so `expose_secret()` preserves the runtime secret flag with zero extra copies).
  - **LLVM (`slime-llvm`):** uses unused `%slime.Table` header field `11` (`i32`, zero-initialized in `buffer.rs` and `type_helpers.rs`) as the runtime secret-buffer flag. Emits `@__slime_secret_buf_wipe` / `@__slime_secret_free_buf` (volatile `llvm.memset` across `cap * shaped_storage_layout.0` bytes) and secret branches in `ops/stmt.rs`, `runtime/tables.rs` (all 3 drop/drain sites), and `runtime/buffer.rs` (`try_reserve`/`reserve` `%old` wipe before `@__slime_free`, plus `remove`/`swap_remove` vacated-slot wipe) **only when `m.contains_secrets` is `true`** (zero IR/perf/size impact on plain non-secret modules). `calls/task_failure.rs:400` inherits `@__slime_secret_free_buf` via `emit_table_drops`.
  - **Cranelift (`slime-cranelift`) & VM (`slime-vm`):** added `AlignedBuf::volatile_zero_range` (sole `Arc` owner check) inside `trampoline/mod.rs`, `Buffer.is_secret: bool` (zero `unsafe` in `iter/buffer.rs`) wiping on `Drop`, `reserve`, `pop`, `remove`, and `retain` discarded tail, plus `rt_secret_mark_buf`. `slime-vm` treats `SecretMarkBuf` as `Ok(Value::Unit)`.
  - **Tests (`d05_secret_closure.rs`, `iter/buffer.rs`):** added Cranelift unique-owner buffer test, clean plain-module IR check, mixed-module Native `-O3` + ASan/UBSan + `detect_leaks=1` `malloc`/`free` spy (`Secret<Vec<u8>>` drop, `reserve` grow/realloc, overwrite reassignment, `Secret<String>` drop, `Creds`, `Vec<Secret<String>>`, and plain `0xB3` control), Wasm32 compile check, and `task_failure` `%worker_failed` cleanup IR check.
  - **E2B `slime-linux-x64-v2` verification (all auto-killed; zero Mac Cargo / `boat.dev`):**
    - `i2kqsxr83xa8mstourv6y`: `cargo clippy --locked --no-deps -p slime-mir -p slime-vm -p slime-lower -p slime-llvm -p slime-cranelift --all-targets -- -D warnings` (`0w/0e`); `slime-cranelift --lib iter::buffer::tests` (`6/6`); `review_l07_verify_adversarial` (`4/4`); `review_v01_op_table_adversarial` (`5/5`).
    - `iexaoyouopc7izt0vfn7h`: `cargo clippy --locked --no-deps -p slime-mir --test v01_op_table -- -D warnings` (`0w/0e`); `v01_op_table` (`7/7`).
    - `it6emodxkgeskc0inkazo`: `cargo clippy --locked --no-deps -p slime-mir --all-targets -- -D warnings` (`0w/0e`); `b01_review_shake_adversarial` (`2/2`); `b01_shake_reachability` (`5/5`).
    - `i8jcb8261o2vh71xznz2z` (`E2B_EXIT=0`): `cargo clippy --locked --no-deps -p slime-lower --test d05_secret_closure -- -D warnings` (`0w/0e`); `d05_secret_closure` (`6/6`, `D05_HEAP_SPY_OK secret_frees=12 saw_plain_b3=1 allocs=13`); `t11_t12_t13_t14_t20_t21_parity` (`8/8`).
    - Earlier superseded attempts all auto-killed: `ijfhvr8ukqgntisnxso4d`, `i8oukxr01oepsmn55rgyi`, `ieo21kzhgbm7ig2hi57f9`, `iyl3zejoabniyjz5dchp8`, `ihzhynb1uaaj2w8qvxwyv`.
  - **Remaining honest disclosures:** `slime-vm` uses Rust-managed storage rather than raw allocator free-lists; `Secret<Enum>` wrapping a heap buffer is not yet recursively traversed by `emit_secret_mark_place`; `calls/task_failure.rs:397` frees `Rvalue::Alloc` `Ref` locals without wiping; `runtime/table_retain.rs` (`emit_buffer_retain_mut`, 1,493L near the 1,500L module limit) does not yet wipe discarded tail slots in LLVM (Cranelift `Buffer::retain` does); and the external funded cryptography audit remains open (`OWNER-LIST.md`).
