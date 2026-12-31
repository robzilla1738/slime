# Candidate SBOM & Release Signing Schema

Every Slime release candidate produces two machine-readable supply-chain
artifacts alongside `SHA256SUMS`:

1. **CycloneDX 1.5 JSON SBOM** (`slime-sbom.cdx.json`), generated deterministically
   by `tools/redteam/sbom.py`.
2. **Release signature manifest** (`release-manifest.json` + optional
   `release-manifest.sig.json`), generated and verified by
   `tools/redteam/sign_release.py`.

## Generating the Candidate SBOM

Pass each archive separately so the SBOM includes both the revisioned
offline SDK and the installer's toolchain. Run this from the checkout
with the candidate archives in their packaging output directories.

```fish
set artifacts
for file in dist/slime-*.tar.xz dist/toolchain/slime-*.tar.gz
    set -a artifacts --artifact "$file"
end
python3 -B tools/redteam/sbom.py \
  --repo . \
  --out dist/slime-sbom.cdx.json \
  $artifacts
```

The generator uses only the Python standard library and records:

- Top-level Slime compiler metadata (`name`, `version`, `git_commit`,
  `source_date_epoch`, and SHA-256 digests of any passed `--artifact` files).
- Every Rust crate pinned in `Cargo.lock` (name, version, source/registry,
  checksum when present, and purl `pkg:cargo/<name>@<version>`).
- Every first-party Slime component directory hashed deterministically:
  - `runtime/` C/C++/header modules (`slime-rt-c`, `slime-rt-io`,
    `slime-rt-tasks`, `slime-rt-tls`, `slime-rt-store`, `slime-rt-record`,
    `slime-rt-desktop`, `slime-rt-native`, `slime-rt-abi`, `slime-rt-clap`,
    `slime-rt-checkpoint`, `slime-rt-app`, `slime-rt-web`)
  - `std/` standard library packages (`std/crypto`, plus `_root` top-level files like `std/slime.toml`)
  - `native/` native provider packages (`native/crypto_openssl`)
  - `apps/package_registry/`

Output JSON keys and component arrays are sorted deterministically so two runs
on the same revision and artifact set produce byte-identical output.

## Signing & Verifying Release Manifests

`tools/redteam/sign_release.py` signs the canonical SHA-256 digest of a
release manifest (`SHA256SUMS` + `slime-sbom.cdx.json` + release artifacts)
using Ed25519 via OpenSSL (`pkeyutl -sign/-verify -rawin`):

- **Signed domain-separated message:**
  `slime-release-sig-v1\n<tag>\n<manifest_sha256>`
- **Signature envelope (`release-manifest.sig.json`):**
  ```json
  {
    "schema_version": 1,
    "domain": "slime-release-sig-v1",
    "tag": "v0.1.0",
    "manifest_sha256": "<64 lowercase hex>",
    "ed25519_pubkey": "<64 lowercase hex>",
    "ed25519_sig": "<128 lowercase hex>"
  }
  ```

Verify a signed release locally:

```sh
python3 -B tools/redteam/sign_release.py verify \
  --tag v0.1.0 \
  --manifest dist/release-manifest.json \
  --sig dist/release-manifest.sig.json \
  --pubkey <64-hex-ed25519-pubkey>
```

The verifier recomputes `SHA256SUMS` / artifact digests, checks
`manifest_sha256` against the exact manifest bytes, enforces exact 32-byte
public key / 64-byte signature hex lengths, and verifies the raw Ed25519
signature. Any tampered byte, mismatched key, wrong tag, or missing artifact
exits non-zero.

Public CI (`.github/workflows/release.yml`) does **not** hold a production
private key; it emits unsigned draft checksums and SBOMs unless the project
owner configures `SLIME_RELEASE_SIGNING_KEY` (PEM PKCS#8 Ed25519) in a
protected release environment.
