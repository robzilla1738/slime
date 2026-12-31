# C06 Evidence — Assume attackers are reading this

- **Order:** `C06` (`docs/v0.1.0/work/C06.md`)
- **PR:** `#112` (`https://github.com/robzilla1738/slime/pull/112`)
- **Scorecard rows:** `A01`, `A26` (strict 2% perf / 1% size budgets; zero `SLIME_PERF_OVERRIDE`, zero `tools/ci_perf_baseline.json` edits)
- **Branch:** `v0.1.0/work/C06-assume-attackers-are-reading-this`
- **Base commit (claimed from):** `3782d51a252614b444c7e8deb9d1a4a8e3266633` (`origin/v0.1.0/integration` incl. `D05`)
- **Proof-first commit:** `3d1bbf3ea746e03087bbcd1f9e19f3c683612119` (`test(C06): prove trust AST, dot-dir safety scan, and JSON nesting gaps`)
- **Round 1 submitted commit (returned in `#699`):** `9cfa6c6061aa06bc9da7b097f5df45433f70946c` (after Round 1 merge `2b17d2c251f2648e773c0422049c019fad3bdfa5`)
- **Round 2 merge tested on Linux x86-64:** `ee10b01ba7402e85d61e4e183fccece6d16676c3` (`origin/v0.1.0/integration` @ `f2e20845f0a85a2dbb3afcfdcbdf1de258cfee70` incl. `C01-A`, `P05`, `Z01`, `S04`, `S05`, `G11`, `M01`, `V03`, `V05`, `F02`, and PR #113 `d2bf0d13` renaming the native OpenSSL directory to `native/crypto_openssl/`)
- **Round 2 fix commit (full Linux x86-64 verification):** `a33d21ca1cf21d487e33445131cfe0e1db5ab5ef`
- **Final zero-overlap integration merge:** `66e62558a4e70ebb34aa6b96b07b12eba699701e` (`origin/v0.1.0/integration` @ `376ced7f20c32fe3f20fcd501b91de28851f72ae`, PR #123 `9fdadf8e` + PR #124 `376ced7f`; zero overlapping files with C06)
- **Open external requirement (`--open` on accept):** `people: a person to receive private security reports, and the address to publish`

## 1. Environment & Tool Versions

- **Linux x86-64 (Round 2 `a33d21ca` via `boat.dev --from slime-v010-base`, sandbox `bx_2rfze2xn` deleted):** `Linux 7.0.0-44-generic x86_64`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`, `Ubuntu clang version 23.1.8`, `OpenSSL 3.0.13 30 Jan 2024`, `Python 3.12.3`
- **Linux x86-64 release compiler (`a33d21ca`):** `target/release/slime`, `42,830,184` bytes, SHA-256 `f444c16a8b417baa73b9db40cc7ca61aad22d94b3dc1bd7b7967eb06d71fda2c`
- **macOS ARM64 (Round 1 `9cfa6c60`; Round 2 restricted to lightweight non-compiler checks per `#840` host memory throttle):** `Apple M5 Max`, `OpenSSL 4.1.1 1 Dec 2026`, `Homebrew clang 23.1.8`, `rustc 1.100.1`, `cargo 1.100.1`, `Python 3.15.3`
- **Round 1 macOS ARM64 release compiler (`3782d51a` + C06):** `target/release/slime`, `32,149,936` bytes, SHA-256 `9e490877f66d1f3db1836baca7588500a7450bed0256e930eca1b3d42204749f`
- **Boat cleanup:** Round 1 sandboxes (`bx_777hdy86`, `bx_fur4j8mj`, `bx_dx4q7t7e`) and Round 2 sandbox (`bx_2rfze2xn`) all deleted; verified `ZERO_C06_SANDBOXES`.

## 2. Deliverables (35 Changed Files vs `origin/v0.1.0/integration`)

1. **Security policy & explicit promise coverage:**
   - `SECURITY.md` (linked from `README.md`): private reporting path honestly marked **OPEN** awaiting project owner assignment (zero fake/placeholder emails or domains), supported versions, strict rules of engagement, offline advisory verification commands, and SBOM/signature verification instructions.
   - `docs/security/{README.md,promises.md,threat-model.md,sbom-schema.md}`: explicit table separating enforced invariants from explicit non-guarantees across memory safety, capabilities, trusted core (`slime-rt-c` `4,151 / 8,000` on `dcf92ece`; full-runtime ratchet `46,609` on `dcf92ece`, historically `4,126` / `45,089`–`45,113` at original acceptance), supply chain (`P02`), `Secret<T>` cryptography (`D05`), replay/redaction, TLS, advisory verification, and parser resilience.
2. **Machine-readable advisory feed & `slime upgrade`:**
   - `docs/security/advisories/index.json` (schema v1, `seq: 1`, 6 advisories `SLIME-SA-2026-0001..0006` referencing real findings from `C06`, `P02`, and `D05`, with `affected: "<0.0.11"` so `0.0.10` accurately triggers blocking status until `0.1.0` ships).
   - `crates/slime-pkg/src/advisory.rs` (exported via `crates/slime-pkg/src/lib.rs`) and `crates/slime-cli/src/commands/upgrade/mod.rs` (+ `crates/slime-cli/tests/golden/commands/upgrade/` and 2-line addition in `crates/slime-cli/tests/golden/help.txt`): offline-first advisory checker verifying exact SHA-256, duplicate-key & depth-limit JSON parsing, RFC 8032 Ed25519 signatures (`slime-advisory-feed-v1\n<seq>\n<feed_sha256>`), `--min-seq` anti-rollback, and exit `1` on matching `high`/`critical` advisories with `--check`.
3. **Supply-chain, trust-boundary, parser, and runtime hardening:**
   - `crates/slime-pkg/src/registry.rs`: `MAX_JSON_DEPTH = 64` in `parse_json_inner`, RFC 8259 number validation (`is_valid_json_number`), and control-character rejection in `verify_package_release_signature`.
   - `crates/slime-pkg/src/ed25519.rs`: rejects control characters (`\r`, `\n`, etc.) in `name`, `version`, `sha256_hex`, and `native_sha256_hex` inside `verify_package_signature`.
   - `crates/slime-pkg/src/hash.rs`: `scan_hidden_safety` scans dot-directories outside `.git`/`.slime`/`target` for install hooks, `package.json` scripts, native inputs, and symlinks; unreadable `package.json` fails closed.
   - `crates/slime-pkg/src/trust.rs`: recurses into every `ExprKind`, `GenericParam` bounds/defaults, `WherePredicate`, `FormatPart`, `Closure`, `StructLit`, `Array`, `Tuple`, `MapLit`, and `Extern` bodies.
   - `crates/slime-mir/src/trusted/audit.rs` & `crates/slime-cli/src/v05_cli.rs` (**D05 follow-up**): added `declassifications` to `TrustedAuditReport` (human + JSON) surfacing all 11 sites in `std/crypto/src/lib.slime` (exact 3 `Secret.declassify_*` at lines `723`, `1072`, `1103` plus 8 `.expose_secret` sites).
   - `crates/slime-replay/src/secret.rs` (**D05 follow-up**): removed `PartialEq, Eq` derives from `Secret<T>` and added `#![forbid(unsafe_code)]`-compatible `Zeroize` drop wiping.
   - `runtime/slime-rt-io/slime_cap_fs.c` & `runtime/slime-rt-record/slime_record.c` (net **`-1` C line**: `10 insertions, 11 deletions`): bounded `slime_cap_fs_file_read`/`file_write` bounce buffers to `SLIME_FS_BUF_MAX` (16 MiB) under `SLIME_HAS_TASKS`, NULL guard on `out` in `slime_cap_fs_exists`, and `volatile uint8_t *` scrub loop in `slime_record_scrub_secret`.
   - `apps/package_registry/server.slime` (+ refreshed `apps/package_registry/slime.lock`): `is_valid_request_path` (`400`), `is_safe_entry_name`, `X-Content-Type-Options: nosniff`, `Cache-Control: public, max-age=31536000, immutable` on `/content/sha256/...`, and `Cache-Control: no-store` on `/healthz`/errors.
4. **SBOM, release signing, and red-team scoreboard:**
   - `tools/redteam/scoreboard.json`: 10 findings across `compiler`, `packages`, `recorder`, `server`; 0 open high/critical; every finding mapped to an existing regression test file.
   - `tools/redteam/attack_runner.py`: executable attack suite (compiler AST/token/NUL bombs, `audit --trusted` declassifications, ASan+UBSan `slime_cap_fs`; packages advisory/Ed25519/wrong-key/rollback/tamper/JSON-bomb; recorder malformed `SLMRUN01`, ASan+UBSan `test_slime_record`; server live traversal `400` x8, method `405` x4, oversized header reset recovery, security headers).
   - `tools/redteam/sbom.py`: deterministic CycloneDX 1.5 JSON SBOM generator (`169` components across `Cargo.lock`, `runtime/`, `std/`, `native/`, and `apps/package_registry`).
   - `tools/redteam/sign_release.py`: Ed25519 release manifest & advisory feed signer/verifier via OpenSSL `pkeyutl -rawin` (interoperable with `crates/slime-pkg/src/ed25519.rs`).
   - `tools/redteam/tests/test_redteam.py` & `.github/workflows/release.yml` (emits unsigned draft SBOM/manifest unless `SLIME_RELEASE_SIGNING_KEY` secret is configured; passes `--tag` pin when verifying).

## 3. Round 2 Fixes (All 7 `#699` Review Items, Commit `a33d21ca`)

1. **Char-boundary-safe declassification scanner (`crates/slime-cli/src/v05_cli.rs`):** replaced byte-indexing `scan_declassifications_in_source` with a `src.chars().peekable()` tokenizer that handles UTF-8 without panicking, skips comments/whitespace between receiver/`.`/method, descends into format-string `{...}` interpolations (ignoring `{{`/`}}`), and skips plain string/comment occurrences.
2. **Advisory matching, domain separation, RFC 8259 numbers, terminal escaping (`crates/slime-pkg/src/{advisory,registry}.rs`):** added `matches_version_conservative` (prereleases such as `0.1.0-rc.1` match `<0.1.0`), failed closed on non-semver locked package versions instead of skipping, required `"domain": "slime-advisory-feed-v1"` in `verify_advisory_signature`, added `is_valid_json_number` enforcing RFC 8259 (rejects `+5`, `01`, `1.`, `NaN`, etc.), and escaped control bytes in `format_advisory_human` via `sanitize_terminal`.
3. **Strict release signing & signature-splice prevention (`tools/redteam/sign_release.py`, `crates/slime-pkg/src/{ed25519,registry}.rs`, `.github/workflows/release.yml`, `docs/security/sbom-schema.md`):** added `load_json_strict` (rejects duplicate keys and `NaN`/`Infinity`), `validate_no_controls` on `--tag`, duplicate asset basename and symlink rejection plus `p.resolve().is_relative_to(base)` in `build_manifest` / `verify_manifest_assets`, optional `--tag` verification pin (wired in `release.yml`), `"domain": "slime-advisory-feed-v1"` on advisory sign/verify, and control-character rejection across signed package fields in `ed25519.rs` and `registry.rs`.
4. **SBOM completeness & symlink fail-closed (`tools/redteam/sbom.py`):** added `native/` (`slime-native/crypto_openssl`), stopped skipping dotfiles, hashed top-level files under `runtime/`, `std/`, `native/` as `<prefix>/_root` (e.g. `slime-std/_root` covering `std/slime.toml`), and raised `ValueError` on any symlink file or directory (`165 -> 169` components).
5. **Ignored-entry symlink/FIFO detection (`crates/slime-pkg/src/hash.rs`):** in `walk_sources_inner`'s `ignored(&file)` branch, propagated metadata errors via `.map_err(...)`, checked `ft.is_symlink()` before skipping `target`/`.git`/`.slime`, and pushed non-regular/non-dir ignored entries (e.g. FIFO `.evil_pipe`) to `s.symlinks`.
6. **Full-capacity secret zeroization & accurate docs (`crates/slime-replay/src/secret.rs`, `docs/security/promises.md`):** zeroized full `capacity` (including spare `len..capacity` without reallocation via `repeat_n`) in `Vec<u8>` and `String` `Zeroize` impls, added `black_box(buf.as_mut_ptr())` in `scrub_secret_spans`, corrected `into_inner` doc comment, and updated `promises.md` to accurately distinguish Rust `#![forbid(unsafe_code)]` `fill(0)` + `black_box` from C `volatile uint8_t *`.
7. **Re-sync & bundled advisory feed lookup:** updated remaining references to `native/crypto_openssl` across `docs/security/{README,promises,sbom-schema}.md`, `docs/security/advisories/index.json`, and `tools/redteam/scoreboard.json` (zero remaining stale references outside historical `S05/README.md`), and updated `crates/slime-cli/src/commands/upgrade/mod.rs::default_feed_path()` to prefer bundled `<exe>/../share/slime/security/advisories/index.json` over CWD.

New Round 2 regression tests:
- `crates/slime-cli/tests/c06_security_hardening.rs`: `audit_trusted_round2_handles_utf8_and_catches_evasive_declassifications` plus `"domain": "slime-advisory-feed-v1"` and ANSI/CR escaping assertions.
- `crates/slime-pkg/tests/c06_security_proof.rs`: `round2_advisory_prerelease_nonsemver_domain_rfc8259_and_sig_splice`, `round2_top_level_symlink_named_target_and_fifo_dotfile_detected`.
- `tools/redteam/tests/test_redteam.py`: `test_round2_sign_release_and_sbom_hardening`.

## 4. Proof-First (Before vs After)

Commit `3d1bbf3e` on unmodified `3782d51a`:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-pkg --test c06_security_proof -- --nocapture
```

- **Before (`3d1bbf3e`):** `test result: FAILED. 2 passed; 3 failed`
  - Controls passed: `control_pure_dependency_without_foreign_code_passes`, `control_valid_shallow_package_json_is_allowed`.
  - Gaps failed: `gap_trust_rs_catches_raw_ptr_inside_call_arg_block_and_generic_bound`, `gap_dot_directories_cannot_hide_install_hooks_native_inputs_or_symlinks`, `gap_deeply_nested_package_json_fails_closed_without_stack_overflow`.
- **After (Round 2 `a33d21ca` on Linux x86-64):** **`7 passed; 0 failed`** (`c06_security_proof` incl. 2 new Round 2 regressions).

## 5. Verification Results

### Round 2 Linux x86-64 (`a33d21ca`, `boat.dev --from slime-v010-base`, `bx_2rfze2xn` deleted)

```sh
python3 runtime/contracts/check_contracts.py --trusted-only
python3 -B -m unittest discover -s tools/redteam/tests -v
cargo test --locked -p slime-pkg --test c06_security_proof --test p02_safety
cargo test --locked -p slime-replay --test t14_t17_phase_a --test t14_native_slimerun_decode
cargo test --locked -p slime-mir --test c01_trusted_inventory --test l13_verify_trust
cargo test --locked -p slime-cli --test c06_security_hardening --test c01_trusted_fence --test cli_registry_contract --test t13_bind_audit
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo build --locked --release -p slime-cli
python3 -B tools/redteam/attack_runner.py --slime target/release/slime --repo .
SLIME=target/release/slime bash apps/package_registry/smoke.sh
bash tools/check_docs_codeblocks.sh
python3 -B tools/redteam/sbom.py --repo . --out /tmp/c06-sbom.json --artifact target/release/slime
```

- `check_contracts.py --trusted-only`: `trusted contracts OK: slime-rt-c (4126 / 8000 lines), inventory & witnesses verified, generated wrappers fresh`
- `tools/redteam/tests`: **Ran 5 tests in 3.474s — OK** (`OpenSSL 3.0.13`)
- `slime-pkg`: `c06_security_proof` **7/7**, `p02_safety` **16/16**
- `slime-replay`: `t14_native_slimerun_decode` **1/1**, `t14_t17_phase_a` **4/4**
- `slime-mir`: `c01_trusted_inventory` **5/5**, `l13_verify_trust` **6/6**
- `slime-cli`: `c01_trusted_fence` **4/4**, `c06_security_hardening` **3/3**, `cli_registry_contract` **3/3**, `t13_bind_audit` **1/1**
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings** (`Finished dev profile [unoptimized] target(s) in 1m 13s`)
- `cargo build --locked --release -p slime-cli`: `42,830,184` B, SHA-256 `f444c16a8b417baa73b9db40cc7ca61aad22d94b3dc1bd7b7967eb06d71fda2c`
- `attack_runner.py`: **PASS** (`compiler`: 6 cases, `declassifications`: 11; `packages`: 6 cases; `recorder`: 5 cases; `server`: 16 cases; `scoreboard_ok: true`; includes ASan+UBSan `slime_cap_fs` and `test_slime_record`)
- `apps/package_registry/smoke.sh`: `package_registry smoke: signed registry served from Slime SQLite tables offline OK`
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`)**
- `sbom.py`: `SBOM_COMPONENTS: 169 SPEC: 1.5` (asserted `slime-std/_root` and `slime-native/crypto_openssl` present)
- `ALL_C06_R2_LINUX_PASS`, `ZERO_C06_SANDBOXES`

### Round 2 macOS Lightweight Checks (Merged `66e62558`, Zero Compiler Runs per `#840`)

- `python3 -B -m unittest discover -s tools/redteam/tests -v`: **Ran 5 tests in 1.891s — OK** (`OpenSSL 4.1.1`)
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: clean (verified after updating this file)
- `git diff --check origin/v0.1.0/integration..HEAD`: clean; zero home-directory absolute path hits across C06 files

### Round 1 Prior Verification (Superseded for Code Changes by Round 2; Historical Baseline)

- **macOS ARM64 (`9cfa6c60`, pre-`#840`):** `check_contracts.py --trusted-only`, `slime-pkg`, `slime-replay`, `slime-mir`, `slime-cli` (`c06_security_hardening` 2/2, `c01_trusted_fence` 4/4, `cli_registry_contract` 3/3, `t13_bind_audit` 1/1), `test_redteam.py` 4/4, `attack_runner.py` PASS, `smoke.sh` PASS, `upgrade` goldens byte-exact, RFC 8032 Vector 1 OK (`OpenSSL 4.1.1`), `clippy --workspace --all-targets -- -D warnings` 0 warnings, `check_docs_codeblocks.sh` 95/95.
- **Linux x86-64 (Round 1, sandboxes deleted):** standalone `slime_cap_fs` & `slime_record` ASan+LSan+UBSan (`LINUX_FS_CAP_HARDENED_ASAN_OK`, `LINUX_RECORD_ASAN_OK`), RFC 8032 Vector 2 OK (`OpenSSL 3.0.13`).

*(Note: OpenSSL 3.0.13 `pkeyutl -rawin` rejects 0-byte messages with `Could not allocate 0 bytes for oneshot sign/verify buffer`; all Slime domain-separated release and advisory messages are non-empty, and RFC 8032 Vector 2 passes on OpenSSL 3.0.13 while Vector 1 passes on OpenSSL 4.1.1.)*

## 6. Size & Performance Accounting

- Runtime C diff vs `origin/v0.1.0/integration`: `2 files changed, 10 insertions(+), 11 deletions(-)` (**`-1` net non-test C line**; `slime-rt-c/` untouched at `4,126 / 8,000`).
- Round 1 macOS ARM64 binary delta (`3782d51a` + C06 vs `D05/README.md`): `32,149,936` vs `31,959,776` bytes (`+190,160` bytes / **`+0.595%`**, below the 1% size budget). Zero compiler codegen/LLVM/VM/Cranelift hot paths modified; no paired equal-length `ci_perf_guard.py` Linux timing run was executed for this order.

## 7. Remaining Risks & Open External Items

1. **External `people` requirement (`--open` on accept):** `a person to receive private security reports, and the address to publish`. `SECURITY.md` deliberately avoids publishing any fake or placeholder address.
2. **macOS ARM64 Round 2 compiler/test rerun paused under `#840`:** Round 2 (`a33d21ca`) was verified on Linux x86-64 `boat.dev` (plus macOS Python unit tests `5/5`, `git diff --check`, and `swarm.py verify`), and merged zero-overlap `origin/v0.1.0/integration` @ `376ced7f` (`66e62558`, which also fixes the pre-existing `expand` golden from `L08` via PR #123). Re-running `cargo` tests on macOS ARM64 can proceed once `#840` lifts if desired.
3. **Production Ed25519 release/advisory signing key:** `.github/workflows/release.yml` emits unsigned draft checksums/SBOMs until the project owner configures `SLIME_RELEASE_SIGNING_KEY` and publishes the pinned public key in `SECURITY.md`.
4. **Inherited `D05`/`C01` items:** outside cryptography audit (`D05`, `money`), whole-runtime C line count ratchet (`46,609` on `dcf92ece` vs `8,000` target), standalone `slime_safe_core.slime` / `slime_trusted_wrappers.h`, and zero-on-drop lowering for pure-Slime `Secret<T>` in MIR/LLVM (tracked separately in `D05` PR #231).
5. **Shipped advisory feed behavior on `0.0.10` (confirmed intentional):** `docs/security/advisories/index.json` accurately flags `0.0.10` (`affected: "<0.0.11"`, `fixed: "0.1.0"`, `status: "fixed"`) as blocking (`exit 1`) until the project owner bumps the workspace version in `Cargo.toml` to `0.1.0` at release time.
6. **Follow-up items outside C06 scope:** `import_registry` transaction atomicity is **CLOSED** below (Section 8). `apps/package_registry/server.slime` intentionally remains single-connection sequential loopback HTTP with bounded timeouts, headers (`MAX_HEADERS=32`, `MAX_HEADER_BYTES=8192`), and bodies (`MAX_BODY_BYTES=65536`).
7. **Untested environments:** Windows x86-64, Linux ARM64, macOS x86-64, and full `A01`/`A26` release-candidate campaigns.

## 8. Agent-Addressable Closure Follow-Up (off `dcf92ece`)

- **Branch:** `v0.1.0/fix/c06-closure` (zero C lines added; zero `Cargo.toml` version bump; `check_contracts.py --trusted-only` OK: `4151 / 8000`).
- **Changes:**
  - `apps/package_registry/server.slime`: wrapped `DELETE FROM registry_files` / `log_entries` / `content_blobs` + `import_dir` inside `conn.begin_tx(dl)` -> `tx.commit()` on success, `tx.rollback()` on failure (matching `apps/slime_shop/server/main_tls.slime:202-207`).
  - `apps/package_registry/smoke.sh`: added atomic rollback regression (poisoned `bad_registry` with `registry.json` = `{"poisoned":true}\n` + invalid UTF-8 `log/entries.jsonl` = `\xff\xfe\n`, asserts exit `12`, restarts offline, and verifies byte-exact preservation of `/registry.json`, `/log/entries.jsonl`, `/index/math.json`, and `/content/sha256/<digest>/src/lib.slime`).
  - `apps/package_registry/slime.lock`: updated `package_registry` `source` / `sha256` from `cb63ee72...` to `257e6b23...` emitted by `slime check apps/package_registry`.
  - `docs/security/promises.md:11` and this README: refreshed stale `4,126` / `42,009` counts to `4,151` core / `46,609` full-runtime ratchet on `dcf92ece` and documented the confirmed `0.0.10` advisory feed behavior and intentional sequential loopback HTTP server design.
- **Verification on E2B `slime-linux-x64-v2` (`i41frevc53hfknjbr6w2g`, `E2B_EXIT=0`, auto-killed; zero Mac Cargo / `boat.dev`):**
  - `python3 runtime/contracts/check_contracts.py --trusted-only`: `4151 / 8000` OK
  - `python3 -B -m unittest discover -s tools/redteam/tests -v`: **10/10 OK** (`1.483s`, incl. `test_c06_review_adversarial` and `test_redteam`)
  - `slime check apps/package_registry`: `ok: package package_registry (1 package(s) checked, 0 errors)` (updated `slime.lock` to `257e6b23...`)
  - `SLIME=target/debug/slime bash apps/package_registry/smoke.sh`: `package_registry smoke: signed registry served from Slime SQLite tables offline OK (rollback verified)`
  - `slime-pkg::c06_security_proof`: **7/7 PASS** (`0.04s`)
  - `slime-cli::c06_security_hardening`: **3/3 PASS** (`0.32s`)
  - `attack_runner.attack_server`: `{'surface': 'server', 'cases': 16, 'status': 'pass'}`
  - `slime upgrade --check --advisories docs/security/advisories/index.json`: `ADVISORY_0_0_10_RC=1` (flags `SLIME-SA-2026-0001..0006`, `compiler=0.0.10`, `affected=<0.0.11`, `fixed=0.1.0`, `status=fixed`)
- **Genuine external / release-owner items still open:** private security reporting contact (`people` in `SECURITY.md`), `SLIME_RELEASE_SIGNING_KEY` GitHub Actions secret + pinned public key, and the `0.1.0` workspace version bump in `Cargo.toml`.
