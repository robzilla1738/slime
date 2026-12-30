# D05 Evidence — Safe Cryptography by Default

- **Order:** D05 (`docs/v0.1.0/work/D05.md`)
- **Scorecard rows:** A01, A26 (plus inherited 2% perf / 1% size budgets; no `SLIME_PERF_OVERRIDE`)
- **Branch:** `v0.1.0/work/D05-safe-cryptography-by-default`
- **Base commit (claimed from):** `4e25d22dfea2667fbbc910dd8b1945ac6773f8aa`
- **Proof-first commit:** `7c5ed1df` (`test(D05): prove Secret<T> early-compare, branch, index, and record gaps`)
- **Round 1 submitted commit:** `fa9bc24ca58c62b4ad3748180d17e2e6f0d131de` (PR #103; returned for 14 defects in `#575`)
- **Paired perf/size baseline commit:** `d6a732feec3b6350dcb020aaf700aa536b2e006e` (`origin/v0.1.0/integration` after L10/G02)
- **Latest integration merge (Round 2):** `e9456564` (merged `origin/v0.1.0/integration` @ `3e1939cf`, adding L08, D10, S03, P04, `opt-stdlib-dedup`, G03, and C01 with zero file overlap)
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

Renewed claim `--writes crates/slime-check/src/checker/incremental.rs,crates/slime-check/src/calls/methods.rs,crates/slime-check/src/secret,crates/slime-lower/src/t13_t20_t21.rs,std/crypto` (plus 1-line `mod secret;` registration in `crates/slime-check/src/lib.rs` and `crates/slime-check/tests/d05_secret_semantics.rs`).

- **Static `Secret<T>` & constant-time checker** (`crates/slime-check/src/secret/{mod.rs,analyzer.rs,calls.rs}`, `crates/slime-check/src/checker/incremental.rs`, `crates/slime-check/src/lib.rs`):
  - Returns immediately when `!hir.has_secrets` (O(1) exit on ordinary modules).
  - Interprocedural fixed-point summary (`param_to_ret`, `returns_taint`, `param_sinks`, `param_elem_sinks`, `param_elem_ret`, `param_to_mut`) with field- and element-sensitive taint (`field_taint`, `"[]"` element key across `Slice`, `Array`, and `Vec`).
  - Enforces `E0335` (early compare and prefix/search/cmp methods), `E0336` (secret control flow, variable-time div/rem/shift/rotate, `Option`/`Result` branching methods, indirect function-pointer calls, bodyless `extern "c"` calls, conditional `Secret.declassify_ciphertext`), `E0337` (secret indexing, slice bounds, `Map`/`Set` keys), and `E0338` (recording/logging/tracing/`Console`/IO caps and handle sinks). Existing unexposed `Secret<T>` print/interpolation rejection (`E0332`) and explicit `println(s.expose_secret())` (`BuiltinSym::FnPrintln` with `uses { Console }`) remain preserved.
- **Explicit audited declassification boundary** (`crates/slime-check/src/calls/methods.rs`, `crates/slime-lower/src/t13_t20_t21.rs`):
  - `Secret.declassify_ct_bit(bit: u8) -> u8` (identity at runtime; clears taint on 1-bit constant-time verification verdicts).
  - `Secret.declassify_ciphertext(buf: [u8]) -> ()` (no-op at runtime; clears taint on completed ciphertext buffers only at unconditional `branch_depth == 0`).
  - Invoked at exactly 3 audited sites in `std/crypto/src/lib.slime`: `hmac_sha256_verify_ct`, `aead_open_ct` (verdict bit only; plaintext `out_pt` remains tainted), and `aead_seal_into` (completed ciphertext `out`).
- **Native OpenSSL `libcrypto` provider** (`std/crypto/native/`): fixed-width C11 API (`slime_crypto.h`), SHA-256/512, HMAC-SHA256, HKDF-SHA256 (capped at `8160` bytes), ChaCha20-Poly1305 AEAD, X25519 (rejects low-order shared secrets), Ed25519 (rejects `S >= L`, `y >= p`, and all 10 explicit small-order/sign-malleable encodings with `y < p`), `RAND_bytes`, monotone `NonceGen`, `CRYPTO_memcmp`, `OPENSSL_cleanse`.
- **Pure Slime `crypto` package** (`std/crypto/slime.toml`, `std/crypto/src/lib.slime`): portable `@no_alloc` RFC/FIPS implementations with `Key32`/`SecretKey32` wrapping `Secret<[u8; 32]>`, non-`@copy` `NonceGen`, full-byte KAT tests, and `d05_kat_parity_mask()` (8-bit mask `255` across SHA-256, SHA-512, HMAC, AEAD, X25519, Ed25519, NonceGen, HKDF).
- **Audit readiness packet** (`std/crypto/AUDIT.md`).

```text
e49178fd5022b15375c9613feeff14d5c9f70fb2f10a44a8708c617f9921266d  crates/slime-check/src/calls/methods.rs
56c35ca933cb92ce4774e2a5b73d697c838e1ec7f07792ab23e96a26525789e2  crates/slime-check/src/secret/analyzer.rs
0b534f9970f991b3c8a51de2d895c9efb9d3cf8f850ef055f47b1eb69e724ccb  crates/slime-check/src/secret/calls.rs
078f238846abdbfea3601b9116a53f253579d1b1b683c45ea37c41b84a2215e3  crates/slime-check/src/secret/mod.rs
b439db3bae92c4250695aa761c381a20ed01abadbaddfa72de89618519f5efce  crates/slime-check/tests/d05_secret_semantics.rs
b82fbce02978a540ebf48aac19fb822c4661793337d7707cecb7397611cbe8ce  crates/slime-lower/src/t13_t20_t21.rs
5c0eff98aa835dffb3f037106aec670206036036720de0b6d0362ad954fdf7b5  std/crypto/AUDIT.md
4a188797e3cca4e13a4cc2c0df0b8d506af3fb8b3d6b84868e59c6bb493579a5  std/crypto/native/bench_d05_timing.c
92572a7e3e272c2c4533d9fe1d8dc5ea2e60b7d0fae0e34afa2cecf872f3c536  std/crypto/native/slime_crypto.h
93049c114535e6039f9bdbfac16f476663cb1d5899e5aae4e87285b8b53c4de5  std/crypto/native/slime_crypto_openssl.c
7970769d53aeda533af1f5f1aba019f94630a057d106050ea4d30a0bbfe31b768  std/crypto/native/test_slime_crypto_vectors.c
d38186ca3ba7aca2d10650d2ff196dbfffcedef2897f0304fee2fdb46124aafd  std/crypto/slime.toml
10e26b5327e61c7e351e9cf4c32edbc68de61a7b9ff641702d7d1c5374a7e73a  std/crypto/src/lib.slime
```

## 3. Round 1 Review Fixes (`#575`, All 14 Defects)

1. **`slime_crypto_hkdf_expand` OOB cleanse:** removed `OPENSSL_cleanse(out, out_len)` when `out_len > SLIME_CRYPTO_HKDF_MAX_LEN`; regression tests pass tiny 16-byte stack buffer with `8161` and `SIZE_MAX` under ASan.
2. **AEAD `nonce` overlap checks:** added `ranges_overlap(nonce, SLIME_CRYPTO_NONCE_LEN, ...)` in both `slime_crypto_aead_seal` and `slime_crypto_aead_open`; added regression assertions.
3. **`ed25519_is_small_order` comment & table:** replaced duplicate `ed..7f` entry with explicit `SMALL_ORDER[10][32]` covering all canonical order-2/4/8 encodings (`y < p`) including `ec..ff`, `26e8..05`, and `26e8..85` (plus `y >= p` check); fixed comment accurately.
4. **Pure Slime Ed25519 small-order forgery:** added `s3` (`ec..ff`), `s8` (`26e8..05`), and `s9` (`26e8..85`) to `ed_is_small_order`; unit test asserts all 3 forged `(pk = R, S = 0)` signatures are rejected.
5. **`NonceGen` non-`@copy`:** removed `@copy` from `pub struct NonceGen`; consumer probe confirms `let mut g2 = g1; g1.next()` fails with `E0407: use of moved value`.
6. **`FormatString` & `Console.eprintln`:** joined interpolated expression taint in `HirExprKind::FormatString` and added `"Console"` to `is_recording_or_io_cap`.
7. **Struct copy `field_taint`:** added `copy_fields_from` / `propagate_container_fields` on `Let` and `Assign`.
8. **Array copy & slice range `DIRECT` element taint:** propagated `(src, "[]")` through array copy, `a[lo..hi]`, `as_slice`, `as_mut_slice`, `slice`, `clone`, `to_vec`, and `split_at`.
9. **Interprocedural slice element return `DIRECT`:** added `param_elem_ret: Vec<Taint>` to `FnSummary` and joined it when `use_elem` is true in `apply_summary` / `apply_summary_pairs`.
10. **`Vec.push` & mutating collection methods:** handled `push`/`push_back`/`push_front`/`fill`/`extend`/`extend_from_slice`/`append`/`resize`/`set`/`insert` across `VecList`/`Slice`/`Array`/`Table`/`Columns`, added `Ty::VecList(_)` to element probing and `apply_summary*`, and added `field_taint` to `eval_block_fixed` convergence.
11. **Closure mutating captured locals:** added `restore_after_closure` preserving writes to outer locals and `field_taint` entries across both closure definition evaluation and invocation.
12. **`Option`/`Result` branching methods:** rejected `unwrap`/`expect`/`unwrap_or*`/`is_some`/`is_none`/`is_ok`/`is_err`/`ok`/`err`/`map`/`and_then`/`or_else`/`filter`/`flatten`/`transpose` with `E0336` when `base_taint.direct` (preserving `Option<Secret<u64>>` outer tag match).
13. **Bodyless `extern "c"` calls:** rejected any secret/tainted argument passed to `DefKind::ExternFn` with `E0336`.
14. **`aead_seal_into` / `Key32` usability:** wired `Secret.declassify_ct_bit` and `Secret.declassify_ciphertext` (unconditional `branch_depth == 0` only); verified 2-package consumer check (`probe` -> `crypto`) accepts `aead_seal_into -> file.write(out.as_slice())` and `if ok == 1u8`, while keeping `aead_open_ct`'s opened plaintext `dec` tainted (`E0335`).

## 4. Proof-First Failing Controls (`4e25d22d`, commit `7c5ed1df`)

```bash
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-check --test d05_secret_semantics
```

On unmodified `4e25d22d`, all 4 misuse tests failed (`E0335`–`E0338` absent, e.g. `record_cap_direct: expected E0338, got []`). `d05_controls_pass` initially failed on `E0315` (`log_explicitly` missing `uses { Console }` under Edition 0.5) and passed after adding `uses { Console }`.

After Round 2 fixes (merged `e9456564`):
- `d05_secret_semantics`: **7 passed; 0 failed** (`0.01s`)
- `h08_module_layout`: **2 passed; 0 failed** (`0.19s`; `crates/slime-check/src/calls/methods.rs` = 1,494 lines `<= 1,500`)
- Full `cargo test --locked -p slime-check --no-fail-fast`: **all 40 test binaries passed (0 failures)**
- `cargo test --locked -p slime-lower --test t11_t12_t13_t14_t20_t21_parity`: **8 passed; 0 failed** (`9.41s`)

## 5. OpenSSL 4.1.1 Timing Leak Discovered & Fixed

On Apple M5 Max (`OpenSSL 4.1.1`), `EVP_DecryptFinal_ex(EVP_chacha20_poly1305())` exhibited a ~62–66 ns tag-validation timing leak (`EVP_DecryptFinal_ex valid=27.70 ns invalid=94.18 ns`; `CRYPTO_memcmp eq=0.01 ns neq=0.01 ns`). Initial `slime_aead_open_64B` measured `|t_crop|=1101.804` (`366.97` vs `431.21`), then `|t_crop|=1042.307` (`397.21` vs `459.44`) with an unconditional `volatile` mask wipe. Switching `slime_crypto_aead_open` to `EVP_chacha20()` + `EVP_MAC("POLY1305")` + `CRYPTO_memcmp()` + unconditional `volatile` mask wipe eliminated the leak across both Apple M5 Max and AMD EPYC Linux x86-64.

## 6. Round 2 Known-Answer Vectors, Sanitizers & Timing Results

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
naive_eq_control(expect>4.5) n=1000000 mean0=9.71 mean1=1066.76 |t_all|=997.460 |t_crop|=17829.966 cap=2216 PASS
slime_crypto_ct_eq_32        n=1000000 mean0=13.90 mean1=13.88 |t_all|=1.537 |t_crop|=0.579 cap=42 PASS
slime_hmac_sha256_verify     n=1000000 mean0=386.25 mean1=386.36 |t_all|=1.382 |t_crop|=1.925 cap=583 PASS
slime_aead_open_64B          n=1000000 mean0=499.59 mean1=499.87 |t_all|=1.525 |t_crop|=3.582 cap=708 PASS
slime_x25519_agree           n=1000000 mean0=41071.92 mean1=41058.82 |t_all|=0.495 |t_crop|=1.132 cap=55160 PASS
```

### Linux x86-64 (`boat.dev`, `AMD EPYC`, `gcc 13.3.0`, `OpenSSL 3.0.13`, `cntfrq=0`)

ASan+UBSan ran in `bx_nw85ktpp` (deleted); TSan (`setarch $(uname -m) -R` for Ubuntu 24.04 ASLR compatibility) and `-O2` timing ran in `bx_8vkeg6a7` (deleted):

```text
backend=openssl version="OpenSSL 3.0.13 30 Jan 2024"
PASS: all D05 OpenSSL KAT vectors and misuse checks passed
backend=openssl version="OpenSSL 3.0.13 30 Jan 2024"
PASS: all D05 OpenSSL KAT vectors and misuse checks passed
d05_timing backend=openssl version="OpenSSL 3.0.13 30 Jan 2024" samples=1000000 x25519_samples=100000 cntfrq=0
naive_eq_control(expect>4.5) n=1000000 mean0=58.05 mean1=4122.29 |t_all|=1252.389 |t_crop|=3343.701 cap=15582 PASS
slime_crypto_ct_eq_32        n=1000000 mean0=84.16 mean1=84.16 |t_all|=1.217 |t_crop|=0.040 cap=86 PASS
slime_hmac_sha256_verify     n=1000000 mean0=3286.56 mean1=3286.47 |t_all|=1.735 |t_crop|=0.236 cap=4644 PASS
slime_aead_open_64B          n=1000000 mean0=4848.98 mean1=4848.12 |t_all|=0.897 |t_crop|=0.555 cap=7224 PASS
slime_x25519_agree           n=100000 mean0=212435.87 mean1=212581.96 |t_all|=0.557 |t_crop|=1.098 cap=274856 PASS
```

## 7. Pure Slime Package, Parity & Consumer Usability Probes

```bash
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"
./target/release/slime check std/crypto/src/lib.slime
./target/release/slime fmt --check std/crypto/src/lib.slime
./target/release/slime test std/crypto/src/lib.slime
./target/release/slime run std/crypto/src/lib.slime --fn d05_kat_parity_mask --backend vm
./target/release/slime run std/crypto/src/lib.slime --fn d05_kat_parity_mask --backend jit
./target/release/slime run std/crypto/src/lib.slime --fn d05_kat_parity_mask --backend native
```

- `check`: `ok: package crypto (1 package(s) checked, 0 errors)`
- `fmt --check`: `ok: std/crypto/src/lib.slime is formatted` (`git diff --check` clean; removed 3 blank `//!` lines)
- `test`: **7 passed; 0 failed** (`14719.29 ms`) — SHA-256 (`1.90 ms`), SHA-512 full 64B (`2.26 ms`), HMAC + HKDF full 42B (`20.24 ms`), ChaCha20-Poly1305 full 114B CT + 16B tag (`6.63 ms`), X25519 (`4332.65 ms`), Ed25519 full 64B TV1 + malleability + 3 extra small-order forgeries rejected (`10328.27 ms`), NonceGen (`0.04 ms`).
- `d05_kat_parity_mask`: **VM = `255`, JIT = `255`, native = `255`** (all 8 bit flags incl. HKDF TC1).
- Consumer-package probes (pure-Slime copy without `native/` — see disclosure §9.2):
  - `NonceGen` copy (`let mut g2 = g1; g1.next()`): rejected with `error[E0407]: use of moved value g1 of type NonceGen`.
  - `aead_seal_into -> file.write(out.as_slice())` + `if ok == 1u8`: `ok: package probe (2 package(s) checked, 0 errors)`.
  - `aead_open_ct` opened plaintext `dec[0usize] == 1u8`: rejected with `error[E0335]: cannot compare secret value with ==`.

## 8. Size, Perf & Workspace Gates

- **Round 1 paired equal-45-char `ci_perf_guard.py` (`d6a732fe` vs `79d1c4cc`):** `compiler_bytes` `32,109,280 -> 32,203,056` (**`+93,776 B` / `+0.292%`**, limit `<= +1.0%`), all 4 sample binaries `+0 B`, `dispatch`/`order_service` caches `+0 B`, `shop.cache_bytes +3 B (+0.007%)`. `order_service.check_ms` spiked `27.52 -> 48.22` under shared host load avg `55.65` (zero `Secret` refs; 5 follow-ups `30.85–39.38 ms`).
- **Round 2 merged release binary (`e9456564`, incl. `opt-stdlib-dedup`, `C01`, `G03`, `P04`, and Round 2 D05):** `target/release/slime` = **`31,959,776` bytes** (`-149,504 B` below pre-D05 `d6a732fe`).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings**.
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`)**.
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: **clean**.
- `git diff --cached --check`: **clean**; zero home-directory absolute path hits.

## 9. Disclosed Limitations & External Audit Item

1. **External requirement (`--open` on accept):** `money: an outside cryptography audit. Agents can only get it ready to start.` Ready via `std/crypto/AUDIT.md` and vector/sanitizer/timing suites.
2. **Package manifest interaction with `std/crypto/native/` (`E0221`):** Because `std/crypto/native/*.c` sits inside `std/crypto/` while `std/crypto/slime.toml` intentionally does not declare `trusted = true` (pure Slime `std/crypto/src/lib.slime` uses zero FFI), a consumer package declaring `[dependencies] crypto = { path = "std/crypto" }` receives `E0221: undeclared native input`. Follow-up: move `native/` into a separate sibling package/directory so pure-Slime `std/crypto` remains zero-capability (`A39`).
3. **Pre-existing `t14b_cli_record_e2e` failure (outside D05 scope):** `vm_trace_redacts_secret_arguments_writes_and_output` fails on `E0315` (`missing uses { Console }` under Edition 0.5); running the same snippet with `uses { Console }` prints `987654321`, traps `AssertFailed (6)`, and writes `case.slimerun`.
4. **Wasm `--lib --target web` ABI probe:** `Key32`/`SecretKey32` fields wrapping `Secret<[u8; 32]>` trigger `E0611: type Secret is not directly ABI-exportable`. Retained `Secret` wrapping intentionally.
5. **Pure Slime provenance & follow-ups:** `std/crypto/src/lib.slime` is NOT claimed formally verified or externally audited. Zero-on-drop lowering for `Secret<T>`, `crates/slime-replay/src/secret.rs:7` (`PartialEq, Eq` + zeroize-on-drop for `W06`), Linux `x25519_agree` `--full` 1M rerun (currently 100k on Linux, 1M on macOS ARM64), non-tested platforms (Windows x86-64, Linux ARM64, macOS x86-64, embedded, Wasm JIT), higher-order dudect/power/EM/Wycheproof suites, and `incremental.rs` duplicate `E0335`–`E0338` edge case remain disclosed in `std/crypto/AUDIT.md`.
