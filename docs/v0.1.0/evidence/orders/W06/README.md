# W06 · Keep secrets out of recordings — Evidence

## 1. Summary

Order `W06` adds `slime_replay::privacy` (`crates/slime-replay/src/privacy/`) and end-to-end verification tests (`crates/slime-replay/tests/w06_recording_privacy.rs`) with `#![forbid(unsafe_code)]`, zero external crate additions (`Cargo.toml` and `Cargo.lock` untouched), and zero edits to `tools/ci_perf_baseline.json` or `runtime/`.

- **Type-based privacy classification & non-downgradeable `Secret<T>` (`classify.rs`):**
  - `TypePrivacySchema` marks types (`mark_type`), struct fields (`mark_field`), global fields (`mark_field_global`), compiled `slime_mir::StructDef` entries bound to `struct_schema_hash` (`register_mir_struct`), and `slime_mir::Module::contains_secrets` (`register_mir_module`).
  - `is_secret_type_name` recursively recognizes `Secret<...>`, `Key32`, and `SecretKey32` inside `Option`, `Result`, arrays, slices, tuples, and references.
  - Refuses downgrading secret types or fields to `Public` or `Private`, and guarantees `Public` overrides never bypass `RecordPolicy::is_denied` mandatory credential patterns.
  - `SecretHandling::Reject` refuses capture outright on secrets or `contains_secrets` modules; `SecretHandling::Redact` replaces them with constant `<REDACTED>` / zero values without invoking the stand-in PRF.
- **Shape-preserving deterministic stand-ins (`classify.rs`):**
  - `StandInGenerator` derives an independent HKDF-SHA256 subkey (`slime-standin-prf-v1`) from `RecordingKey` and supports all 14 shapes: `Email`, `Phone`, `Uuid`, `Identifier`, `Token`, `Name`, `Address`, `IpV4`, `IpV6`, `CardNumber`, `NumericId`, `Date`, `Bytes`, and `PreservePattern`.
  - Guarantees format validity (RFC 4122 v4 UUID, Luhn-valid test BIN card number, RFC 5737 IPv4 on a distinct block, RFC 3849 IPv6, valid `YYYY-MM-DD` date, exact length/digit/sign preservation), determinism within a capture key, cross-key unlinkability, and non-identity / no-substring overlap (`!(original.len() >= 4 && cand.contains(original))`).
- **Capture-time transforms & multi-encoding leak scanner (`scrub.rs`):**
  - Transforms `SLMRUN02` `RequestArchive` (including `raw_hex` HTTP request lines/headers/JSON/form bodies, query/fragment URLs, typed `DbCell`, and `pk_column`-synchronized `TablePrestate.rows[].pk` and `StagedWrite.pk`), `SLMTAPE1` `Tape<Value>`, `SLMRUN01` `SlimerunArchive` (`fs_refs`, `snapshots`, `payloads` with default `RecordPolicy` and unconditional needle scrub, and `embedded_tape`), `SLMSNP01` `ProgramSnapshot` crash snapshots (cross-page 4 KiB CoW dirty-page scrubbing, `PortableValue` incl. `Enum`/`Table`, `ExternalEffectRequest` incl. `Custom`/`HttpRequest`/`File`/`DatabaseConn`/`TcpStream`, `stdout`, and `FLAG_SECRETS_SCRUBBED`), and log lines (JSON, `key=value` incl. multi-word quoted values, `Header: value`, URLs, inline credentials, and literal needles).
  - `scan_bytes_for_leaks` / `assert_no_leaks` and container scanners check raw UTF-8, case-folded ASCII, UTF-16LE, UTF-16BE, JSON `\uXXXX` + surrogate pairs, lowercase/uppercase hex, decoded hex runs, Base64 & Base64url across all 4 alignment phases and `=` prefixes, percent-encoding (raw bytes), separator-stripped structured IDs, integer LE/BE bytes, embedded `SLMCMP01` decompressed payloads, and recursive `SLMRUN02`, `SLMRNG01`, `SLMRUN01`, `SLMTAPE1`, and `SLMSNP01` decoding.
- **Pure safe Rust RFC/FIPS crypto (`crypto.rs`) & `SLMENC01` encrypted retention envelope (`envelope.rs`):**
  - Reuses `crate::identity::sha256` and `crate::secret::Secret` / `Zeroize`. Implements RFC 2104 HMAC-SHA256, RFC 5869 HKDF-SHA256, RFC 8439 ChaCha20, Poly1305 (5-limb radix-2^26 `u128` arithmetic), ChaCha20-Poly1305 AEAD, RFC 4648 Base64/Base64url, constant-time `ct_eq`, non-`Clone` monotone `NonceGen`, and `RecordingKey` (redacted `Debug`/`Display`, zeroized on drop).
  - `SLMENC01` binds magic, version, flags, `key_id`, `nonce`, `created_at_ms`, `expires_at_ms`, `kind`, and `aad` (incl. `recording_id`) as Poly1305 AAD; refuses trailing bytes, unknown flags, wrong keys, empty `actor`/`purpose`, tampered TTL headers, and expired recordings (`now_ms >= expires_at_ms`).
  - `purge_expired_dir` peeks headers without decrypting, zero-overwrites and fsyncs expired `SLMENC01` files before unlinking, leaves active and non-`SLMENC01` files intact, and logs `AuditAction::Purge`.
  - `AccessAuditLog` persists append-only fsynced hash-chained JSONL records for every seal, open, denial (`OpenUnauthorized`, `OpenBadKey`, `OpenExpired`, `OpenTampered`, `OpenCorrupt`), and purge, and `verify_chain()` rejects edits, deletions, reorders, and control-character injection.

## 2. File Checksums (SHA-256)

Verified on Linux x86-64 (`rustc 1.101.0 (4fe83d837 2026-12-22)`, kernel `7.0.0-44-generic x86_64`):

```text
1a24d2bd0381b314b7d17551d1144955615976ae291b7da70001a0b8d759ef21  crates/slime-replay/src/privacy/classify.rs
520be5b34b02b3add912fb79b2094ecc5473b51d7e296e402e58f0b4ef159014  crates/slime-replay/src/privacy/crypto.rs
af110f62582f4c1a8747eeefbd9a8621db0a1c3c9f08df7f3d83af67fe240e15  crates/slime-replay/src/privacy/envelope.rs
20aec9ac9cfbbe34501961f165d3c82f66a1c923a970ba4923ec4960ab0ce148  crates/slime-replay/src/privacy/mod.rs
29260c4b6f2677824fa7bf7fd6742cbcfdc194c4b427572665b4edaf219e896f  crates/slime-replay/src/privacy/scrub.rs
b377c7c990f99f82e5549bbc31a466840c0f2163bb74a0056af41a01022a988f  crates/slime-replay/tests/w06_recording_privacy.rs
```

## 3. Verification Commands & Observed Results

All builds and tests ran on remote Linux x86-64 `boat.dev` sandboxes (`bx_j43a29r7` for initial iteration, then isolated `/tmp/w06fin/` on `HELD_FOR_REUSE:bx_udnz3mxd` after `W01` merged at `24c0755c`; zero `boat new`/`boat delete` after pool rule `#1146`; `/tmp/w06fin` removed; zero local macOS builds; zero local `target/` or `.slime/`).

```text
# Post-W01 merge (24c0755c + 1-line pub mod privacy; in crates/slime-replay/src/lib.rs):
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
  -> Finished `dev` profile in 1m 28s (0 warnings, 0 errors)

cargo test --locked --offline -p slime-replay --test w06_recording_privacy -- --nocapture
  -> test result: ok. 7 passed; 0 failed; 0 ignored; finished in 85.93s
  -> W06_100_RUN_PROOF: replayed_ok=100/100 leaks=0 elapsed_ms=85747.19

cargo test --release --locked --offline -p slime-replay --test w06_recording_privacy -- --nocapture
  -> test result: ok. 7 passed; 0 failed; 0 ignored; finished in 18.49s
  -> W06_100_RUN_PROOF: replayed_ok=100/100 leaks=0 elapsed_ms=18417.63

cargo test --locked --offline -p slime-replay --test w04_snapshot_suite
  -> test result: ok. 8 passed; 0 failed; 0 ignored; finished in 16.86s

cargo test --locked --offline -p slime-replay --test w05_world_sim -- --test-threads=1
  -> test result: 18 passed; 1 failed (a22_two_hour_durable_soak_20000_receipts_above_1000x hit 792x vs 1000x under unoptimized debug + shared VM load; unrelated to W06)

cargo test --locked --offline -p slime-replay
  -> All existing unit/integration suites incl. w01_multicore_replay (8/8) passed except w01_review_adversarial::primitives_replay_happy_path_and_strict_outcome_checks (confirmed test-only yield_now() ring-fill race, subsequently fixed on v0.1.0/integration at 1ee6f82c)

bash tools/check_docs_codeblocks.sh
  -> OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)

# Earlier quiet-sandbox baseline (bx_j43a29r7, c5cbf6dd):
cargo test --release --locked --offline -p slime-replay --test w06_recording_privacy -- --nocapture
  -> test result: ok. 7 passed; 0 failed; 0 ignored; finished in 6.30s
  -> W06_100_RUN_PROOF: replayed_ok=100/100 leaks=0 elapsed_ms=6288.32
```

### Passing vs. failing controls

- **Failing controls (all caught):**
  - Unsanitized `SLMRUN02` archives, `.tape` recordings, `SLMRUN01` archives, `SLMSNP01` crash snapshots (including a secret spanning a 4 KiB CoW dirty-page boundary), and log lines fail `scan_*` immediately.
  - Raw UTF-8, case-folded ASCII, UTF-16LE, UTF-16BE, hex (lower/upper), Base64 (shifts `0`, `1`, `2`, and `=`-prefixed), Base64url (with URL-safe `-`/`_` alphabet), JSON `\uXXXX`, URL percent-encoding, separator-stripped card numbers, integer LE/BE bytes, and `SLMCMP01`-compressed payloads are all detected by `scan_bytes_for_leaks`.
  - `SecretHandling::Reject` fails on secret fields and `contains_secrets` modules; downgrading `Secret<T>`/`Key32` fails; `Public` overrides do not bypass `RecordPolicy::is_denied`.
  - `open_envelope` rejects missing `actor`/`purpose`, wrong key, expired TTL (`now_ms == expires_at_ms`), tampered header `expires_at_ms` (Poly1305 failure), and trailing bytes; `AccessAuditLog::open_file` rejects mutated or deleted JSONL lines.
- **Passing controls:**
  - RFC 4231 (cases 2, 6), RFC 5869 (case 1), RFC 8439 (§2.4.2, §2.5.2, §2.8.2) vectors match byte-for-byte.
  - All 14 `PrivateShape` stand-ins pass validity, determinism, key separation, and non-identity assertions.
  - 100/100 seeded checkout/order runs (`>= 95%` bar) replay cleanly through `rewind_archive` and `judge_request_proof` with zero planted values found in `SLMRUN02`, compressed `SLMRNG01`, `SLMENC01`, audit logs, or sanitized logs.
  - Release timing across 100 full runs (including failing-control scans, multi-encoding leak scanning across every artifact, ChaCha20-Poly1305 seal/open, and replay proof): `6,288.32 ms` (~`62.9 ms/run`) on `bx_j43a29r7`, `18,417.63 ms` on shared `bx_udnz3mxd`.

## 4. Remaining Risks & Honest Disclosures

- **Platform & campaign scope:** Linux x86-64 only was executed; macOS ARM64/x86-64, Windows x86-64, and Linux ARM64 remain unrun (and Windows/non-Unix `os_random_bytes` returns `PrivacyError::RngUnavailable` honestly). Full `A01`/`A09`/`A26` cross-application campaigns (including CLI wiring for `SLMENC01` and standalone `std/crypto` outside audit) remain open outside this order.
- **Cryptographic audit:** The pure-Rust RFC 8439 / 2104 / 5869 implementation in `crypto.rs` matches published test vectors, but has not undergone an external cryptographic audit (matching `D05` disclosure).
- **100-run replay model:** The `100/100` replay proof exercises real `RequestArchive` / `SLMRUN02` / `CompactRingWriter` / `SLMENC01` / `rewind_archive` / `judge_request_proof` code paths with modeled checkout payloads and candidate executions; end-to-end HTTP server recording of live apps remains part of `A09`/`Q09`.
- **Key hygiene & file wiping:** `zero_wipe_file` performs a best-effort zero overwrite + `fsync` before `remove_file`; copy-on-write filesystems and SSD wear leveling may retain prior ciphertext blocks (which remain encrypted under ChaCha20-Poly1305).
