# Slime Threat Model

## Scope & Attack Surfaces

Every candidate release is evaluated across four primary attack surfaces on
project-controlled machines:

1. **Compiler (`slime-syntax`, `slime-hir`, `slime-check`, `slime-lower`, `slime-mir`, backends)**
   - Threat: Malicious `.slime` source, deeply nested JSON/AST/macros, malformed
     CLI flags, or `Secret<T>` misuse causing compiler crashes, hangs, OOM,
     unsound miscompiles, or silent side-channel leaks.
   - Controls: Bounded recursion/depth in package JSON (`MAX_JSON_DEPTH = 64`),
     `H15` parser/formatter fuzzing and crash sweeps, `D05` static `Secret<T>`
     taint analysis (`E0335`–`E0338`), `slime audit --trusted` reporting of
     `Secret.declassify_*` / `.expose_secret()` sites, `C01` trusted-core
     inventory and line-count ratchet.

2. **Packages & Supply Chain (`slime-pkg`, `slime add`, `slime upgrade`, `slime verify`)**
   - Threat: Malicious dependency shipping build/install scripts (including in
     dot-directories or `package.json`), symlinks escaping the package root,
     hidden `Ptr`/`MutPtr` or `extern "c"` inside deep AST expressions or
     generic bounds, look-alike package names, tampered native inputs, forged
     `.yanked` markers, replayed/rolled-back advisory feeds, or key substitution.
   - Controls: Strictly passive installs, recursive forbidden TOML key checks,
     dot-directory safety scanning (excluding `.git`/`.slime`/`target`),
     full AST recursion in `trust.rs::record_expr`/`record_item`, strict
     RFC 8032 Ed25519 (`S < L`, non-small-order), domain-separated signatures
     (`slime-pkg-sig-v1`, `slime-pkg-native-v1`, `slime-registry-yank-v1`,
     `slime-advisory-feed-v1`, `slime-release-sig-v1`), hash-chained log +
     signed checkpoints, anti-rollback `--min-seq`.

3. **Flight Recorder & Replay (`slime-replay`, `runtime/slime-rt-record`)**
   - Threat: Corrupted or hostile `.slimerun`/`.tape` archives triggering
     allocation bombs, integer overflows, panics, or invalid `portable=true`
     claims on `boundary_tainted` traces; plaintext secret material lingering
     in archives or freed buffers; compiler dead-store elimination removing
     secret zeroization.
   - Controls: `MAX_TAPE_BYTES` and `MAX_STRING_LEN` limits, `ev_count`
     remaining-bytes validation, magic/version/trailing-byte rejection,
     `portable=true` + `boundary_tainted` rejection, volatile scrubbing in
     `slime_record_scrub_secret`, `Drop` zeroization + removal of
     `PartialEq`/`Eq` on `slime_replay::Secret<Vec<u8>>` / `Secret<[u8]>`.
   - Residual risk: FNV-1a 64-bit checksums in `.slimerun`/`.tape` are
     corruption checks, **not** cryptographic integrity tags.

4. **Registry Snapshot Server (`apps/package_registry/server.slime`)**
   - Threat: Path traversal (`/../../etc/passwd`, `%2e%2e`, backslashes,
     double slashes, control bytes), HTTP method abuse (`POST`/`DELETE`/`TRACE`),
     oversized headers/bodies, slow clients starving the accept loop, partial
     database wipe on failed import, or MIME-sniffing of served bytes.
   - Controls: Strict canonical GET path allowlist rejecting traversal/encoded
     separators/control characters with `400`, parameterized SQLite lookups
     only (no live filesystem reads after import), `Fs` rooted read-only grant,
     `import_dir` skipping/rejecting unsafe entry names, `X-Content-Type-Options:
     nosniff` response header (plus immutable `Cache-Control` on
     content-addressed blobs), strict `MAX_HEADERS`/`MAX_HEADER_BYTES`/
     `MAX_BODY_BYTES` and socket timeouts.
   - Residual risk: The snapshot server is single-connection sequential over
     loopback HTTP (intended for offline local mirrors behind a TLS-terminating
     proxy if exposed on a network). It does not accept uploads or perform
     TLS termination itself.

## Assets & Trust Boundaries

| Asset | Boundary | Failure Impact |
| --- | --- | --- |
| Developer host filesystem & network | `slime_io_v1` (`openat` + `O_NOFOLLOW`), `--grant-*` | Arbitrary file read/write or exfiltration |
| Signing keys (owner, log, release, advisory) | Offline Ed25519 keys; public keys pinned | Malicious package/advisory/binary acceptance |
| Secret values in crypto & replay | `Secret<T>` checker, `slime_crypto_zero`, volatile scrub | Key/token disclosure via timing, logs, or replay archives |
| Candidate build reproducibility & provenance | `SHA256SUMS`, CycloneDX 1.5 SBOM, Ed25519 manifest | Silent binary or dependency substitution |
