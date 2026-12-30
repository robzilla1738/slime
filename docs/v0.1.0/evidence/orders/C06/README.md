# C06 Evidence — Assume attackers are reading this

- **Order:** `C06` (`docs/v0.1.0/work/C06.md`)
- **Scorecard rows:** `A01`, `A26` (strict 2% perf / 1% size budgets; zero `SLIME_PERF_OVERRIDE`, zero `tools/ci_perf_baseline.json` edits)
- **Branch:** `v0.1.0/work/C06-assume-attackers-are-reading-this`
- **Base commit (claimed from):** `3782d51a252614b444c7e8deb9d1a4a8e3266633` (`origin/v0.1.0/integration` incl. `D05`)
- **Proof-first commit:** `3d1bbf3ea746e03087bbcd1f9e19f3c683612119` (`test(C06): prove trust AST, dot-dir safety scan, and JSON nesting gaps`)
- **Latest integration merge:** `2b17d2c251f2648e773c0422049c019fad3bdfa5` (`origin/v0.1.0/integration` incl. `D07` and `S06`, zero conflicts)
- **Open external requirement (`--open` on accept):** `people: a person to receive private security reports, and the address to publish`

## 1. Environment & Tool Versions

- **Primary host (macOS ARM64):** `Apple M5 Max`, `OpenSSL 4.1.1 1 Dec 2026`, `Homebrew clang 23.1.8`, `rustc 1.100.1`, `cargo 1.100.1`, `Python 3.15.3`
- **Secondary host (Linux x86-64 via `boat.dev --from slime-v010-base`):** `Linux 7.0.0-44-generic x86_64`, `Ubuntu clang version 23.1.8`, `OpenSSL 3.0.13 30 Jan 2024`, `Python 3.12.3` (sandboxes `bx_777hdy86`, `bx_fur4j8mj`, `bx_dx4q7t7e` all deleted; verified `ZERO_C06_SANDBOXES`)
- **Release compiler tested (pre-merge `3782d51a` + C06):** `target/release/slime`, `32,149,936` bytes, SHA-256 `9e490877f66d1f3db1836baca7588500a7450bed0256e930eca1b3d42204749f`

## 2. Deliverables (Disjoint Scope, 20 Claimed Paths + New Tests)

1. **Security policy & explicit promise coverage:**
   - `SECURITY.md` (linked from `README.md`): private reporting path honestly marked **OPEN** awaiting project owner assignment (zero fake/placeholder emails or domains), supported versions, strict rules of engagement (attack only Slime's own code on project-controlled machines), offline advisory verification commands, and SBOM/signature verification instructions.
   - `docs/security/{README.md,promises.md,threat-model.md,sbom-schema.md}`: explicit table separating enforced invariants from explicit non-guarantees across memory safety, capabilities, trusted core (`C01` `4,126` core / `42,009` full-runtime), supply chain (`P02`), `Secret<T>` cryptography (`D05`), replay/redaction, TLS, advisory verification, and parser resilience.
2. **Machine-readable advisory feed & `slime upgrade`:**
   - `docs/security/advisories/index.json` (schema v1, `seq: 1`, 6 advisories `SLIME-SA-2026-0001..0006` referencing real findings from `C06`, `P02`, and `D05`, with `affected: "<0.0.11"` so `0.0.10` accurately triggers blocking status until `0.1.0` ships).
   - `crates/slime-pkg/src/advisory.rs` (exported via `crates/slime-pkg/src/lib.rs`) and `crates/slime-cli/src/commands/upgrade/mod.rs` (+ `crates/slime-cli/tests/golden/commands/upgrade/` and 2-line addition in `crates/slime-cli/tests/golden/help.txt`): offline-first advisory checker verifying exact SHA-256, duplicate-key & depth-limit JSON parsing, RFC 8032 Ed25519 signatures (`slime-advisory-feed-v1\n<seq>\n<feed_sha256>`), `--min-seq` anti-rollback, and exit `1` on matching `high`/`critical` advisories with `--check`.
3. **Supply-chain, trust-boundary, parser, and runtime hardening:**
   - `crates/slime-pkg/src/registry.rs`: added `MAX_JSON_DEPTH = 64` to `parse_json_inner` to eliminate stack-overflow DoS on malicious `package.json`, registry indexes, logs, and advisory feeds.
   - `crates/slime-pkg/src/hash.rs`: `scan_hidden_safety` now scans dot-directories outside `.git`/`.slime`/`target` for install hooks, `package.json` scripts, native inputs, and symlinks (without changing pure `.slime` package digests), and unreadable `package.json` fails closed (`return true`).
   - `crates/slime-pkg/src/trust.rs`: extended `record_item`, `record_type`, and `record_expr` to recurse into every `ExprKind` (including `Call`/`MethodCall` arguments and turbofish), `GenericParam` bounds/defaults, `WherePredicate`, `FormatPart`, `Closure` param/return types, `StructLit`, `Array`, `Tuple`, `MapLit`, and `Extern` bodies.
   - `crates/slime-mir/src/trusted/audit.rs` & `crates/slime-cli/src/v05_cli.rs` (**D05 follow-up**): added `declassifications` to `TrustedAuditReport` (human + JSON) via comment/string-safe `scan_declassifications_in_source`. On `std/crypto/src/lib.slime`, surfaces all 11 sites — the exact 3 `Secret.declassify_*` sites (`723`, `1072`, `1103`) plus all 8 `.expose_secret` sites.
   - `crates/slime-replay/src/secret.rs` (**D05 follow-up**): removed `PartialEq, Eq` derives from `Secret<T>` and added `#![forbid(unsafe_code)]`-compatible `Zeroize` drop wiping (`fill(0)` + `black_box`).
   - `runtime/slime-rt-io/slime_cap_fs.c` & `runtime/slime-rt-record/slime_record.c` (net **`-1` C line**: `10 insertions, 11 deletions`, zero impact on `S04`'s ratchet): bounded `slime_cap_fs_file_read`/`file_write` bounce buffers to `SLIME_FS_BUF_MAX` (16 MiB) under `SLIME_HAS_TASKS`, added NULL check on `out` in `slime_cap_fs_exists`, and switched `slime_record_scrub_secret` to a `volatile uint8_t *` loop.
   - `apps/package_registry/server.slime`: added `is_valid_request_path` (returning `400` on `..`, `.`, `//`, `\`, `?`, `#`, control bytes, and `%2e`/`%2f`/`%5c`), `is_safe_entry_name` in `import_dir`, `X-Content-Type-Options: nosniff` on all replies, `Cache-Control: public, max-age=31536000, immutable` on `/content/sha256/...`, and `Cache-Control: no-store` on `/healthz` and errors.
4. **SBOM, release signing, and red-team scoreboard:**
   - `tools/redteam/scoreboard.json`: 10 findings across all 4 required surfaces (`compiler`, `packages`, `recorder`, `server`), 0 open high/critical, every finding mapped to an existing regression test file.
   - `tools/redteam/attack_runner.py`: executable candidate attack suite (compiler AST/token/NUL bombs + `audit --trusted` declassifications + ASan+UBSan `slime_cap_fs` attack harness; packages advisory/Ed25519/wrong-key/rollback/tamper/JSON-bomb; recorder malformed `SLMRUN01` + ASan+UBSan `test_slime_record`; server live traversal `400` x8, method `405` x4, oversized header reset recovery, security headers).
   - `tools/redteam/sbom.py`: deterministic CycloneDX 1.5 JSON SBOM generator (`165` components across `Cargo.lock`, `runtime/`, `std/`, `apps/package_registry`).
   - `tools/redteam/sign_release.py`: Ed25519 release manifest & advisory feed signer/verifier via OpenSSL `pkeyutl -rawin` (interoperable with `crates/slime-pkg/src/ed25519.rs`; verified against RFC 8032 vectors on macOS and Linux).
   - `tools/redteam/tests/test_redteam.py`: 4 unit and negative-control tests.
   - `.github/workflows/release.yml`: emits `slime-sbom.cdx.json` and `release-manifest.json` on draft releases, signing and verifying only when `SLIME_RELEASE_SIGNING_KEY` secret is configured (unsigned draft otherwise; never auto-publishes or embeds keys).

## 3. Proof-First (Before vs After)

Commit `3d1bbf3e` on unmodified `3782d51a`:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-pkg --test c06_security_proof -- --nocapture
```

- **Before (`3d1bbf3e`):** `test result: FAILED. 2 passed; 3 failed`
  - Controls passed: `control_pure_dependency_without_foreign_code_passes`, `control_valid_shallow_package_json_is_allowed`.
  - Gaps failed: `gap_trust_rs_catches_raw_ptr_inside_call_arg_block_and_generic_bound`, `gap_dot_directories_cannot_hide_install_hooks_native_inputs_or_symlinks`, `gap_deeply_nested_package_json_fails_closed_without_stack_overflow`.
- **After:** all **5/5** pass (verified post-merge alongside `p02_safety`).

## 4. Verification Results

### macOS ARM64

- `python3 runtime/contracts/check_contracts.py --trusted-only`: `trusted contracts OK: slime-rt-c (4126 / 8000 lines), inventory & witnesses verified, generated wrappers fresh`
- `cargo test --locked -p slime-pkg`: passed (all test binaries incl. `c06_security_proof` **5/5** and `p02_safety`)
- `cargo test --locked -p slime-replay --test t14_t17_phase_a --test t14_native_slimerun_decode`: passed
- `cargo test --locked -p slime-mir --test c01_trusted_inventory --test l13_verify_trust`: passed
- `cargo test --locked -p slime-cli --test c06_security_hardening --test c01_trusted_fence --test cli_registry_contract --test t13_bind_audit`: **`c06_security_hardening` 2/2**, **`c01_trusted_fence` 4/4**, **`cli_registry_contract` 3/3**, **`t13_bind_audit` 1/1**
- `python3 -B -m unittest discover -s tools/redteam/tests -v`: **Ran 4 tests, OK**
- `python3 -B tools/redteam/attack_runner.py --slime target/release/slime --repo .`: **PASS** (`compiler`: 6 cases, `declassifications`: 11; `packages`: 6 cases; `recorder`: 5 cases; `server`: 16 cases; `scoreboard_ok: true`)
- `SLIME=target/release/slime bash apps/package_registry/smoke.sh`: `package_registry smoke: signed registry served from Slime SQLite tables offline OK`
- `upgrade` golden verification: `upgrade --help` and `upgrade --advisories advisories.json --json` match `crates/slime-cli/tests/golden/commands/upgrade/{help,json}.txt` byte-for-byte (note: full `cli_command_goldens` reports pre-existing `expand` folder/help mismatch from `L08`, outside C06 scope)
- `python3 -B tools/redteam/sbom.py --repo . --out <tmp> --artifact target/release/slime`: `SBOM components: 165 spec: 1.5`
- RFC 8032 vector 1 via `sign_release.verify_message` (`OpenSSL 4.1.1`): `OK`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings**
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`)**
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: clean
- `git diff --check`: clean; zero home-directory absolute path hits across all C06 files

### Linux x86-64 (`boat.dev --from slime-v010-base`, all sandboxes deleted)

```text
HOST: Linux 7.0.0-44-generic x86_64
OPENSSL: OpenSSL 3.0.13 30 Jan 2024 (Library: OpenSSL 3.0.13 30 Jan 2024)
CC: /usr/lib/llvm-23/bin/clang (Ubuntu clang version 23.1.8)
PYTHON: Python 3.12.3
LINUX_FS_CAP_HARDENED_ASAN_OK      (ASan+LSan+UBSan, -DSLIME_HAS_TASKS)
ALL runtime/slime-rt-record tests passed.
LINUX_RECORD_ASAN_OK               (ASan+LSan+UBSan, volatile secret scrub)
Ran 4 tests in 0.546s — OK        (tools/redteam/tests on OpenSSL 3.0.13)
LINUX_RFC8032_VECTOR2_OK           (1-byte RFC 8032 vector 2)
ZERO_C06_SANDBOXES
```

*(Note: OpenSSL 3.0.13 `pkeyutl -rawin` rejects 0-byte messages with `Could not allocate 0 bytes for oneshot sign/verify buffer`; all Slime domain-separated release and advisory messages are non-empty, and RFC 8032 Vector 2 passes on OpenSSL 3.0.13 while Vector 1 passes on OpenSSL 4.1.1.)*

## 5. Size & Performance Accounting

- Runtime C diff: `2 files changed, 10 insertions(+), 11 deletions(-)` (**`-1` net non-test C line**; `slime-rt-c/` untouched at `4,126 / 8,000`).
- Compiler release binary (`target/release/slime`, macOS ARM64): `32,149,936` bytes vs pre-C06 `D05/README.md` `31,959,776` bytes (`+190,160` bytes / **`+0.595%`**, below the 1% size budget). Zero compiler codegen/LLVM/VM/Cranelift hot paths were modified; no paired equal-length `ci_perf_guard.py` Linux timing run was executed for this order.

## 6. Remaining Risks & Open External Items

1. **External `people` requirement (`--open` on accept):** `a person to receive private security reports, and the address to publish`. `SECURITY.md` deliberately avoids publishing any fake or placeholder address.
2. **Production Ed25519 release/advisory signing key:** `.github/workflows/release.yml` emits unsigned draft checksums/SBOMs until the project owner configures `SLIME_RELEASE_SIGNING_KEY` and publishes the pinned public key in `SECURITY.md`.
3. **Inherited `D05`/`C01` items:** outside cryptography audit (`D05`, `money`), whole-runtime C line count `42,009` vs `8,000` (`C01`), standalone `slime_safe_core.slime` / `slime_trusted_wrappers.h`, and zero-on-drop lowering for pure-Slime `Secret<T>` in MIR/LLVM.
4. **Shipped advisory feed behavior on `0.0.10`:** `docs/security/advisories/index.json` accurately flags `0.0.10` (`affected: "<0.0.11"`) as blocking (`exit 1`) until the workspace version bumps to `0.1.0`.
5. **Pre-existing items outside C06 scope:** `cli_command_goldens` reports missing `expand` golden from `L08`; `apps/package_registry/server.slime` remains single-connection sequential loopback HTTP (and `import_registry` clears tables outside an explicit transaction; `DbConn.begin_tx` integration is left for a follow-up).
6. **Untested environments:** Windows x86-64, Linux ARM64, macOS x86-64, and full `A01`/`A26` release-candidate campaigns.
