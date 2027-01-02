# D05 Cryptography Audit Readiness Packet

This document prepares Slime's `std/crypto` package and compiler `Secret<T>`
enforcement (`crates/slime-check/src/secret/`) for an independent third-party
cryptography audit. The external audit itself is a funded human deliverable
tracked as open on D05 (`money: an outside cryptography audit`).

## 1. Provenance and Trust Boundary

| Component | Path | Backing Implementation | Audit Status |
| --- | --- | --- | --- |
| Native C provider | `native/crypto_openssl/slime_crypto_openssl.c` | OpenSSL `libcrypto` (EVP / `EVP_MAC` / `EVP_KDF` / `RAND_bytes` / `CRYPTO_memcmp` / `OPENSSL_cleanse`) | Calls long-audited OpenSSL; Slime wrapper awaits outside audit |
| Pure Slime library | `std/crypto/src/lib.slime` | Portable `@no_alloc` RFC/FIPS implementations (5x26-bit Poly1305, 10-limb radix-2^25.5 `i64` Curve25519/Edwards25519) | Cross-checked vs OpenSSL vectors; awaits outside audit (NOT claimed formally verified) |
| Static secret checker | `crates/slime-check/src/secret/` | Post-typecheck HIR taint and interprocedural constant-time analyzer | Unit/adversarial tested; awaits outside review |

## 2. Allowed Surface (No Bad Choices)

Exposed primitives only:
- **CSPRNG**: `slime_crypto_random_bytes` (`RAND_bytes`, capped at `INT_MAX`, cleansed on error)
- **Nonces**: `NonceGen` / `slime_crypto_nonce_gen_t` (32-bit prefix + 64-bit monotone counter, refuses reuse after `u64::MAX`)
- **Hashes**: SHA-256 and SHA-512 (FIPS 180-4)
- **MAC**: HMAC-SHA256 (RFC 2104), 32-byte typed `Key32`, constant-time verification
- **KDF**: HKDF-SHA256 (RFC 5869), capped at `255 * 32 = 8160` bytes
- **AEAD**: ChaCha20-Poly1305 (RFC 8439), 32-byte key, 12-byte nonce, 16-byte tag; rejects overlap, short tags, and cleanses output unconditionally on failure
- **Key Agreement**: X25519 (RFC 7748), rejects all-zero low-order shared secrets in constant time
- **Signatures**: Ed25519 (RFC 8032), rejects non-canonical `S >= L`, non-canonical `y >= p`, and all 8 canonical small-order point encodings (plus equivalent non-canonical forms of the order-8 generator)
- **Utilities**: `ct_eq_16`, `ct_eq_32`, `ct_eq_bytes`, `ct_select_u8/u32/u64`, `slime_crypto_zero` (`OPENSSL_cleanse`)

Explicitly omitted weak/legacy algorithms: MD5, SHA-1, DES, 3DES, RC4, ECB, CBC,
CTR-without-MAC, raw/PKCS#1v1.5 RSA, unauthenticated encryption, custom curve
parameters, caller-selected tag truncation, and early-exit equality.

## 3. Notable Findings Discovered During D05 Timing Verification

- **OpenSSL 4.1.1 `EVP_DecryptFinal_ex(EVP_chacha20_poly1305())` tag-failure leak**:
  Direct measurement on Apple M5 Max (`cntvct_el0`, 1 ns resolution) measured
  **27.70 ns** (valid tag) vs **94.18 ns** (invalid tag) — a ~66.5 ns leak inside
  `EVP_DecryptFinal_ex`. `slime_crypto_aead_open` instead derives the Poly1305
  one-time key with `EVP_chacha20()`, computes the tag with `EVP_MAC("POLY1305")`,
  compares with `CRYPTO_memcmp()`, decrypts unconditionally, and masks `out_pt`
  via a `volatile` byte loop (`keep_mask = 0 - ok`), reducing the 1,000,000-sample
  Welch `|t_crop|` from `1101.804` to `1.847`.

## 4. Known Limitations & Audit Focus Areas

1. **Pure Slime declassification boundary**: `crates/slime-check/src/secret/`
   enforces strict zero-bypass rules (`E0335`–`E0338`) without name-based or
   path-based escapes. Two typed, greppable explicit boundary methods exist on
   `Secret`: `Secret.declassify_ct_bit(bit: u8) -> u8` (enforced at
   `branch_depth == 0`, masked with `& 1u8` at runtime in MIR lowering so at
   most 1 bit is ever returned) and `Secret.declassify_ciphertext(buf: [u8]) -> ()`
   (allowed only at top-level unconditional control flow, `branch_depth == 0`,
   clearing only the targeted field/buffer without touching sibling secret fields).
   `std/crypto/src/lib.slime` invokes them at exactly 3 audited sites:
   `hmac_sha256_verify_ct`, `aead_open_ct` (verdict bit only; plaintext `out_pt`
   stays tainted), and `aead_seal_into` (completed ciphertext `out`).
2. **Non-`@copy` `NonceGen` and `SMALL_ORDER[10]` parity**: `NonceGen` is
   non-`@copy` to prevent accidental counter duplication by value copy, and
   both `slime_crypto_openssl.c` and `std/crypto/src/lib.slime` explicitly
   reject the same 10 small-order/sign-malleable encodings with `y < p`
   (including order-8 `26e8..05` / `26e8..85` and order-2 `-0` `ec..ff`) plus
   all `y >= p`.
3. **Zero-on-drop lowering & `slime-replay` `Secret`**: `Secret<T>` zeroization
   on scope exit in MIR/LLVM is not yet implemented; native callers must invoke
   `slime_crypto_zero`. Separately, `crates/slime-replay/src/secret.rs:7` derives
   `PartialEq, Eq` and lacks zeroize-on-drop (tracked as follow-up for `W06`).
4. **Pure Slime `ct_zero_bytes`**: LLVM dead-store elimination may remove a pure
   Slime zeroing loop when the buffer is dead afterward; native code must call
   `slime_crypto_zero` (`OPENSSL_cleanse`).
5. **Pure Slime `ed_unpack_neg` / `ed25519_verify`**: Public-key verification
   operates on public inputs (`pk`, `msg`, `sig`) and uses early returns on invalid
   encodings; signing (`ed25519_sign`) and X25519 (`x25519_public_key`) are branchless.
6. **Variable-length inputs**: `ct_eq_bytes` leaks whether `a.len() == b.len()`,
   and `hmac_sha256`/`aead_*`/`sha*` leak message/AAD length (standard).
7. **Hardware/OS coverage**: Local timing runs cover macOS ARM64 (Apple M5 Max)
   and Linux x86-64 (`boat.dev`). Windows x86-64, Linux ARM64, macOS x86-64,
   Cortex-M, RISC-V, and Wasm JIT timing runs remain for dedicated hardware.
8. **Microarchitectural noise & higher-order dudect**: Current harness checks
   1st-order cropped Welch's t-test (`|t| < 4.5`) on 1M samples; an outside audit
   should extend to power/EM, cache-line, speculative-execution, and higher-order
   statistical testing plus full Wycheproof vector suites.
9. **Side-channel resistance of `slime_crypto_openssl.c` `ed25519_verify` /
   `OPENSSL_cleanse` / OpenSSL internal heap allocations**: `EVP_MAC_fetch` and
   `EVP_KDF_fetch` allocate per call inside OpenSSL; audit should check whether
   long-running services should cache immutable `EVP_MAC`/`EVP_KDF` handles.

## 5. Questions for the Outside Auditor

1. Does `slime_crypto_aead_open`'s `EVP_chacha20` + `EVP_MAC("POLY1305")` +
   `CRYPTO_memcmp` + `volatile` mask wipe preserve full RFC 8439 security across
   OpenSSL 3.x and 4.x builds, including error paths?
2. Are all non-canonical and small-order encodings on Curve25519/Edwards25519
   rejected consistently between `slime_crypto_openssl.c` and `std/crypto/src/lib.slime`?
3. Does the pure Slime 10-limb radix-2^25.5 `gf` arithmetic have any limb-overflow edge case
   across all inputs (including malformed/high-bit field elements)?
4. Are there soundness gaps in `crates/slime-check/src/secret/` (alias paths,
   closures, trait objects, `extern "c"`, recursive functions, implicit flows)?
