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
  - Transforms `SLMRUN02` `RequestArchive` (including `raw_hex` HTTP request lines/headers/JSON/form bodies, query/fragment URLs across URL-like keys `path|url|uri|target|location|referer|referrer|redirect|callback_url|return_url|next`, extended inline secret detection, typed `DbCell`, `FieldPrivacy::Secret`/`Private` on `ev.request_id` using sequence-based `ev_scope` so `request_id` never enters `redacted_fields`/`redacted_paths`, and `StagedWrite.pk` synchronization both with and without prior `TxPrestate`), `SLMTAPE1` `Tape<Value>` (recursing into `Struct`, `Enum`, `Table` incl. clearing `frozen`, `Columns`, `Tuple`, `Array`, and redacting `Vec2..Mat4` under both `Secret` fields and `module_contains_secrets`), `SLMRUN01` `SlimerunArchive` (`fs_refs`, `snapshots`, `payloads` with default `RecordPolicy` and unconditional needle scrub, and `embedded_tape`), `SLMSNP01` `ProgramSnapshot` crash snapshots (cross-page 4 KiB CoW dirty-page scrubbing across `heap` and `gpu_buffers`, `PortableValue` incl. `Enum`/`Table`/`Columns`, clearing `frozen` on tables with non-public columns, `ExternalEffectRequest` incl. `idempotency_key`/`Custom`/`HttpRequest`/`File`/`DatabaseConn`/`TcpListen.bind_addr`/`TcpStream`, `stdout`, `RecordPolicy::default()` enforcement, `module_contains_secrets` under `Redact`, and `FLAG_SECRETS_SCRUBBED`), and log lines (JSON, whitespace-delimited `key=value` incl. tabs, multi-word quoted `Secret` and `Private` values, URL-bearing `key=value`, multi-parameter `Authorization`/`Cookie`/`Digest` headers, inline credentials, and literal needles).
  - `scan_bytes_for_leaks` / `assert_no_leaks` and container scanners check raw UTF-8, case-folded ASCII, UTF-16LE, UTF-16BE, JSON `\uXXXX` + surrogate pairs, lowercase/uppercase hex, decoded hex runs, Base64 & Base64url across all 4 alignment phases and `=`/`_`/`-` prefixes, percent-encoding (raw bytes), separator-stripped structured IDs (for `Text`, `Bytes`, and `Secret`), integer LE/BE bytes, embedded `SLMCMP01` decompressed payloads, and recursive `SLMRUN02`, `SLMRNG01`, `SLMRUN01`, `SLMTAPE1`, and `SLMSNP01` decoding (walking `heap`/`gpu_buffers` dirty pages incl. contiguous cross-page runs, `tables`, `globals`, `frames.locals`, `temp_cells`, `heap_cells`, `shared_cells`, all `effects` fields, `stdout`, and byte-valued `PortableValue::Array`).
- **Pure safe Rust RFC/FIPS crypto (`crypto.rs`) & `SLMENC01` encrypted retention envelope (`envelope.rs`):**
  - Reuses `crate::identity::sha256` and `crate::secret::Secret` / `Zeroize`. Implements RFC 2104 HMAC-SHA256, RFC 5869 HKDF-SHA256, RFC 8439 ChaCha20, Poly1305 (5-limb radix-2^26 `u128` arithmetic), ChaCha20-Poly1305 AEAD, strict RFC 4648 §3.5 Base64/Base64url (rejecting invalid padding length, internal `=`, and non-zero unused trailing bits), constant-time `ct_eq`, non-`Clone` monotone `NonceGen`, and `RecordingKey` (redacted `Debug`/`Display`, zeroized on drop).
  - `SLMENC01` binds magic, version, flags, `key_id`, `nonce`, `created_at_ms`, `expires_at_ms`, `kind`, and `aad` (incl. `recording_id`) as Poly1305 AAD; refuses trailing bytes, unknown flags, wrong keys, empty `actor`/`purpose` (validated and audited as `OpenUnauthorized` before keyring lookup), tampered TTL headers, and expired recordings (`now_ms >= expires_at_ms`).
  - `purge_expired_dir` skips symlinks (`skipped_symlinks`) via `DirEntry::file_type()` before opening/wiping, skips corrupt `SLMENC01` files (`skipped_corrupt`) without aborting the sweep, peeks headers without decrypting, zero-overwrites and fsyncs expired `SLMENC01` files before unlinking, leaves active and non-`SLMENC01` files intact, and logs `AuditAction::Purge`.
  - `AccessAuditLog` persists append-only fsynced hash-chained JSONL records for every seal, open, denial (`OpenUnauthorized`, `OpenBadKey`, `OpenExpired`, `OpenTampered`, `OpenCorrupt`), and purge, and `verify_chain()` rejects edits, deletions, reorders, and control-character injection.

## 2. File Checksums (SHA-256)

Verified on Linux x86-64 (`rustc 1.101.0 (4fe83d837 2026-12-22)`, Round 3 on `75033776`):

```text
bc3d36b94060d4f9fd99747d916acc643093b508c953b16c1d0f243770f22168  crates/slime-replay/src/privacy/classify.rs
a1b3f7a90d3e09a8410067e9c4ffa4afbbdb4a1289f0268ea1136eb2934578e9  crates/slime-replay/src/privacy/crypto.rs
b5b30352d1c433ed4cca213ddb2df356be4dcb1c8dc622e3f063e622e32a1979  crates/slime-replay/src/privacy/envelope.rs
20aec9ac9cfbbe34501961f165d3c82f66a1c923a970ba4923ec4960ab0ce148  crates/slime-replay/src/privacy/mod.rs
7220509cb131d0347cbce39ed98de3457b45a3a473992a4be155636c1a1588ed  crates/slime-replay/src/privacy/scrub.rs
84ed3f5c53b4f993f8464c18256c59e2f2691a42a0b4366ce44f48d479f60975  crates/slime-replay/tests/w06_recording_privacy.rs
```

## 3. Verification Commands & Observed Results

All Round 2 and Round 3 builds and tests ran on remote Linux x86-64 `boat.dev` pool sandbox `bx_s9harxyc` inside isolated `/tmp/w06r2/` and `/tmp/w06r3/` (`HELD_FOR_REUSE:bx_s9harxyc`, both temp directories removed and confirmed absent, zero `boat new`/`boat delete` per pool rule, zero local macOS builds, zero local `target/` or `.slime/`).

```text
# Round 3 (fixes Round 2 sub-page / partial-page dirty_page writeback in scrub_dirty_page_runs
# and capacity sizing in scan_dirty_page_runs, drops unused SNAPSHOT_PAGE_SIZE import, adds
# 64 B sub-page and 4096+64 B partial-page GpuBufferSnapshot regressions; base 75033776):
cargo test --locked --offline -p slime-replay --test w06_recording_privacy -- --nocapture
  -> test result: ok. 10 passed; 0 failed; 0 ignored; finished in 51.97s
  -> W06_100_RUN_PROOF: replayed_ok=100/100 leaks=0 elapsed_ms=51884.23

cargo test --release --locked --offline -p slime-replay --test w06_recording_privacy -- --nocapture
  -> test result: ok. 10 passed; 0 failed; 0 ignored; finished in 8.00s
  -> W06_100_RUN_PROOF: replayed_ok=100/100 leaks=0 elapsed_ms=7981.08

cargo clippy --locked --offline -p slime-replay --all-targets -- -D warnings
  -> Finished `dev` profile in 24.80s (0 warnings, 0 errors)

# Round 2 (fixes all 12 Round 1 review defects + ev_scope request_id leak + frozen/Columns/Array(U32) hardening):
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
  -> Finished `dev` profile in 34.22s (0 warnings, 0 errors)

cargo build --locked --offline -p slime-cli --bin slime
SLIME_BIN=/tmp/w06r2/target/debug/slime bash tools/check_docs_codeblocks.sh
  -> OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)

# Prior to the 1-line clippy::manual_flatten refactor in scrub.rs:1326:
cargo test --locked --offline -p slime-replay
  -> All 34 unit/integration test binaries passed (0 failed, incl. w01_multicore_replay 8/8,
     w01_review_adversarial 18/18, w04_snapshot_suite 8/8, w04_review_adversarial 13/13,
     w05_world_sim 19/19 incl. a22_two_hour_durable_soak_20000_receipts_above_1000x,
     c06_review_secret_adversarial 5/5, w06_recording_privacy 10/10)
```

### Round 1 review defects fixed in Round 2

1. `scan_crash_snapshot` and `SLMSNP01` container scanning now walk `heap`/`gpu_buffers` dirty pages (incl. contiguous cross-page runs), `tables`, `globals`, `frames.locals`, `temp_cells`, `heap_cells`, `shared_cells`, all `effects` fields, `stdout`, and byte-valued `PortableValue::Array`.
2. Standard Base64 prefixed with `_` or `-` (containing `+`/`/`) now decodes cleanly in `scan_bytes_inner`.
3. `capture_request_archive` sanitizes URL-like keys, extends `looks_like_inline_secret`, handles `Secret`/`Private` `ev.request_id` (and replaces `ev_scope` with `ev.seq` so `request_id` never leaks into `out.header.redacted_fields`), and synchronizes `StagedWrite.pk` without a prior `TxPrestate`.
4. `capture_tape` recurses into `Value::Enum`, `Value::Table` (clearing `frozen`), `Value::Columns`, and redacts `Vec2..Mat4` under both `Secret` fields and `module_contains_secrets`.
5. `sanitize_log_line` preserves all ASCII whitespace (incl. tabs), routes URL-bearing `key=value` through `sanitize_url_target`, redacts multi-parameter `Digest`/`Basic`/`Bearer`/`Cookie`/`Set-Cookie` headers, and handles multi-word quoted `Secret` and `Private` values.
6. `scan_bytes_inner` applies `SeparatorStripped` matching to UTF-8 `PlantedValue::Secret` and `PlantedValue::Bytes` values.
7. `is_secret_type_name` strips optional lifetime `'ident` and whitespace-delimited `mut` after `&`.
8. `mark_field` refuses downgrading global `Secret` rules, and `classify` enforces global `Secret` rules ahead of struct overrides.
9. `register_mir_struct` enforces `RecordPolicy::default()` mandatory denials and records resolved `Secret` fields in `field_rules` so `classify(Some(struct), field, None, None)` returns `Secret`.
10. `capture_crash_snapshot` enforces `RecordPolicy::default()` across `effects`/`stdout`, scrubs `idempotency_key`, `TcpListen.bind_addr`, and cross-page `gpu_buffers[].dirty_pages`, clears `frozen` on `PortableTable`/`PortableValue::Table` with non-public columns, transforms `PortableValue::Columns`, and handles `module_contains_secrets` under `Redact` via `redact_portable_value`/`redact_portable_col`.
11. `purge_expired_dir` checks `DirEntry::file_type().is_symlink()` before opening/wiping and records corrupt/unreadable `SLMENC01` files in `PurgeReport::skipped_corrupt` without aborting the directory sweep.
12. `decode_base64_with` rejects invalid padding lengths, internal `=`, and non-zero unused trailing bits per RFC 4648 §3.5; `open_envelope_with_keyring` validates `actor`/`purpose` and logs `OpenUnauthorized` before checking keyring membership.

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
  - Release timing across 100 full runs (including failing-control scans, multi-encoding leak scanning across every artifact, ChaCha20-Poly1305 seal/open, and replay proof): `7,981.08 ms` (~`79.8 ms/run`) in Round 3 on `bx_s9harxyc` (`8,171.02 ms` in Round 2; `6,288.32 ms` in Round 1 on `bx_j43a29r7`).

## 4. Remaining Risks & Honest Disclosures

- **Platform & campaign scope:** Linux x86-64 only was executed; macOS ARM64/x86-64, Windows x86-64, and Linux ARM64 remain unrun (and Windows/non-Unix `os_random_bytes` returns `PrivacyError::RngUnavailable` honestly). Full `A01`/`A09`/`A26` cross-application campaigns (including CLI wiring for `SLMENC01` and standalone `std/crypto` outside audit) remain open outside this order.
- **Cryptographic audit:** The pure-Rust RFC 8439 / 2104 / 5869 implementation in `crypto.rs` matches published test vectors, but has not undergone an external cryptographic audit (matching `D05` disclosure).
- **100-run replay model:** The `100/100` replay proof exercises real `RequestArchive` / `SLMRUN02` / `CompactRingWriter` / `SLMENC01` / `rewind_archive` / `judge_request_proof` code paths with modeled checkout payloads and candidate executions; end-to-end HTTP server recording of live apps remains part of `A09`/`Q09`.
- **Key hygiene & file wiping:** `zero_wipe_file` performs a best-effort zero overwrite + `fsync` before `remove_file`; copy-on-write filesystems and SSD wear leveling may retain prior ciphertext blocks (which remain encrypted under ChaCha20-Poly1305).
