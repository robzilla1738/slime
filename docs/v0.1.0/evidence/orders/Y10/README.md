# Y10 · Make package discovery trustworthy

- **Work order:** `docs/v0.1.0/work/Y10.md`
- **Branch:** `v0.1.0/work/Y10-make-package-discovery-trustworthy`
- **Base branch:** `v0.1.0/integration` (branched from `8d710e0272615d2af04fb4f379ada3e6b6d61a64`)
- **Claimed writes:** `crates/slime-pkg/src`, `crates/slime-cli/src/guide.rs` (untouched), `docs/v0.1.0/evidence/orders/Y10` (+ new integration test `crates/slime-pkg/tests/y10_catalog_trust.rs`)
- **Applicable scorecard rows:** `A01`, `A23`, `A24`, `A25`, `A26` (campaign-level checks remain open)
- **Host / toolchain:** `Darwin 27.3.0 arm64`, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang version 23.1.8`, `Python 3.15.3`, `git version 2.56.1`

## What changed

1. **Searchable deterministic local package catalog (`crates/slime-pkg/src/catalog.rs`):**
   - `build_local_catalog(options: &CatalogOptions) -> Result<PackageCatalog, String>` scans local package roots (skipping `/tests/` fixtures into `excluded_fixtures`, recording broken manifests honestly in `failures` instead of silently dropping them) and optionally verifies and indexes a hardened local registry via `inspect_registry_catalog`.
   - Indexes per package (never fabricating missing `license`, `slime` compat range, or `README.md`):
     - Public symbols (`fn`, `struct`, `enum`, `trait`, `const`, `type`, `capability`, `pub use` re-exports) parsed directly via `slime_syntax::parse_ast_with_edition`, including `///` / `//!` doc comments, `uses` capabilities, and `@no_alloc`.
     - Examples (`examples/*.slime`, `[[bin]]`, and in-package `test` blocks / `[[test]]`).
     - Supported targets (`native`, `web`).
     - Direct & transitive path dependency graph, transitive capabilities, `trusted`/foreign modules, `links`, `host_tools`, and shortest dependency path (`grant_paths`) introducing each requirement.
     - Verified registry ownership (`owner_pubkey`), published versions with content SHA-256 and `log_seq`, signed yank flags, and revoked keys.
     - Matching security advisories from an optional `AdvisoryFeed` via `match_package_advisories`.
     - Maintenance metadata (`edition`, `test_count`, `forall_test_count`, `has_readme`, `has_license`, `has_slime_compat`, `has_examples`, `readme_summary`, `readme_lines`, `documented_symbols`).
     - Measured footprint (`source_bytes`, `native_bytes`, `non_blank_loc`, `file_count`, optional `mir_instructions` when `compile_interfaces = true`).
   - Deterministic, path-sanitized `PackageCatalog::to_json()` (`schema_version: 1`, zero host absolute paths) and `to_human()`.
   - `search_catalog(catalog, query)` with explainable deterministic ranking (exact package name > prefix > exact symbol > symbol/doc/signature > readme/example/dep; lexicographical tie-break) and filters (`target`, `grant_free_only`, `exclude_trusted`, `max_capabilities`, `license`, `edition`, `exclude_yanked`, `exclude_blocking_advisories`).
   - `check_install_eligibility(...) -> InstallPreflight` blocking unsupported host/target, signed-yanked versions, revoked owner/signer keys, blocking (`high`/`critical`) advisories, undeclared install actions/symlinks, and ungranted transitive capabilities/`trusted`/`host_tools`/`links` (with full dependency paths) before install.
2. **Package author publication rehearsal (`crates/slime-pkg/src/rehearse.rs`):**
   - `rehearse_publish(options: &RehearseOptions) -> Result<RehearseReport, String>` verifies passive-install safety, compiles offline, computes `TrustCard`, checks documentation coverage (`README.md` + `///` docs on every public symbol), optional `license`/`slime` compat gates, semver and downstream consumer compatibility via `compare_upgrade`, and stages a signed release into a local directory registry verified with `verify_registry_log` (blocked rehearsals never write to `stage_registry_dir`). Zero network upload occurs.
3. **Hardened registry log verification fixes (`crates/slime-pkg/src/registry.rs`):**
   - Normalized `ed25519_pubkey` (and `sha256` / `marker_key` comparison) to lowercase ASCII across `"owner"`, `"owner_change"`, `"release"`, `"yank"`, and `"revoke_key"` in `verify_log_internal`, closing an uppercase-hex revocation/owner comparison bypass.
   - Added `decode_hex_exact::<32>` validation on `"owner"` and `"revoke_key"` entries.
   - Added look-alike package name checks across `owners.keys()` inside `verify_log_internal` `"owner"` replay (closing owner-only look-alike entries before an index file exists).
   - Exposed `pub(crate) fn json_escape` and `pub(crate) fn inspect_registry_catalog` (leaving public `RegistryLogStatus` unchanged).
4. **Advisory matching helper (`crates/slime-pkg/src/advisory.rs`) & exports (`crates/slime-pkg/src/lib.rs`):**
   - Extracted `pub(crate) fn match_package_advisories` reusing `matches_version_conservative`.
   - Re-exported `catalog` and `rehearse` public APIs from `slime-pkg`.
5. **Tests (`crates/slime-pkg/tests/y10_catalog_trust.rs`):**
   - 5 focused integration and adversarial tests covering synthetic catalog indexing + failure honesty + zero path leaks, search ranking + filters (incl. `edition`), pre-install preflight blocks (unsupported host, signed yank with deleted `.yanked`, advisory, `trusted`, `links`, `host_tools`, transitive `Net` path), raised-bar registry attacks (uppercase-hex `revoke_key` bypass, owner-only `rnath` vs `math` look-alike, offline mirror install while primary registry is moved away), `rehearse_publish` (docs, compatible upgrade + staging, breaking consumer block with zero staging), and real repository `packages/` deterministic indexing + search (`base32`, `cidr`, `bloom`, `sqlite`).

## Reproduction commands

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked --offline -p slime-pkg --test y10_catalog_trust -- --nocapture
cargo test --locked --offline -p slime-pkg --test p01_registry --test p02_safety --test p03_index --test p03_ownership
cargo clippy --locked --offline -p slime-pkg --lib --test y10_catalog_trust -- -D warnings
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

## Observed results

- `y10_catalog_trust`: **5 passed; 0 failed** (`3.36s` final run after MSRV + `Edition` filter update; prior run `4.27s`).
- `p01_registry`: **3 passed; 0 failed** (`9.70s`).
- `p02_safety`: **16 passed; 0 failed** (`3.63s`).
- `p03_index`: **1 passed; 0 failed** (`0.82s`).
- `p03_ownership`: **1 passed; 0 failed** (`0.20s`).
- `cargo clippy --locked --offline -p slime-pkg --lib --test y10_catalog_trust -- -D warnings`: **0 warnings, 0 errors**.
  - First Clippy pass caught MSRV `1.80.0` `Option::is_none_or` in `catalog.rs:561` -> replaced with `map_or(true, ...)`.
- `swarm.py verify --against origin/v0.1.0/integration`: passed (`177 work orders, 45 gates and 28 inherited tickets`).
- `git diff --check`: clean.
- Note on pre-fix vulnerabilities caught during Y10 audit of `registry.rs`:
  - `verify_log_internal` previously stored `ed25519_pubkey` without lowercasing while `revoke_registry_key` lowercased it, so an uppercase-hex `revoke_key` log entry did not match a lowercase-hex `release` key during replay.
  - `verify_log_internal` previously checked look-alike names only on `index/*.json` filenames, not on `"owner"` entries in the log before an index file was written.
  - Both are now rejected unconditionally by `verify_registry_log` and covered in `y10_catalog_trust`.

## Costs and scope

- Zero changes to `runtime/`, `Cargo.toml`, `Cargo.lock`, `crates/slime-cli/src/main.rs`, `help.txt`, `completions/output.txt`, or `packages/`.
- Focused library + test change; full workspace `tools/ci.sh` and release binary size/timing comparison were not run for this order (the `slime` CLI binary itself was not modified).

## Still open (honest status)

- **CLI wiring:** No new top-level `slime catalog` subcommand or extra `slime publish` CLI flags were added in this PR to avoid conflicting with active/in-review `Y09` (`help.txt`, `completions/output.txt`) and `G10` (`crates/slime-cli/src/main.rs`). Today `slime publish --dry-run [--baseline OLD] [--json]` works via CLI, and `slime_pkg::{build_local_catalog, search_catalog, check_install_eligibility, rehearse_publish}` expose the full Y10 API; CLI wiring is a clean follow-up once `Y09`/`G10` land.
- **Registry server / Slime-native catalog UI:** `apps/package_registry/server.slime` (already on `v0.1.0/integration`, tested by `smoke.sh`) serves signed log, index, and content-addressed blobs from Slime SQLite tables; adding search endpoints/tables directly inside `server.slime` was not done here.
- **Platform & scorecard:** Verified on macOS ARM64 only (Linux/Windows CI runs not linked here). Campaign scorecard rows `A01`, `A23`, `A24`, `A25`, and `A26` remain open at the repository level.

## Addendum · CLI Wiring and Slime Registry Catalog Search

Closed the CLI and `apps/package_registry` gaps listed above on branch `v0.1.0/fix/y10-g10-catalog-cli-and-gpu-readback` (zero `runtime/` C edits):

- **Top-level `slime catalog` CLI (`crates/slime-cli/src/commands/catalog/mod.rs`):** wired `list`, `search`, `info`, `trust`, and `audit` directly to `slime_pkg::catalog` with `--root`, `--registry`, `--advisories`, `--advisory-sig`, `--advisory-pubkey`, `--min-seq`, `--compile-interfaces`, `--target`, `--version`, `--grant`, `--allow-trusted`, `--allow-host-tools CSV`, `--allow-links CSV`, `--grant-free`, `--exclude-trusted`, `--max-caps`, `--license`, `--edition 0.4|0.5`, `--exclude-yanked`, `--exclude-blocking-advisories`, `--offline`, and `--json`. Remote `http://`/`https://` URLs are rejected offline; `--allow-links` fails closed with `Some(&set)`.
- **Serialization helpers (`crates/slime-pkg/src/catalog.rs`):** added `CatalogEntry::{to_json, to_human}`, `CatalogSearchHit::to_json`, and `InstallPreflight::{to_json, to_human}` reusing `entry_to_json`, `json_escape`, and `json_str_list`.
- **Staged author rehearsal flags (`crates/slime-cli/src/commands/publish/mod.rs`):** preserved `--dry-run [--baseline OLD] [--json]` and wired `--rehearse`, `--consumer`, `--stage-registry`, `--owner-key-file`, `--log-key-file`, `--target native|web`, `--require-docs`, `--require-license`, `--require-slime-compat`, and `--offline` to `slime_pkg::rehearse_publish`.
- **Slime registry SQLite catalog search (`apps/package_registry/server.slime`, `smoke.sh`):** added `catalog_packages` table + `idx_catalog_packages_name` index, atomic rollback preservation, UTF-8-preserving JSON escaping (`\u00XX` for control bytes `< 0x20`), and parameterized `GET /catalog`, `GET /catalog/packages`, `GET /catalog/search?q=...`, and `GET /catalog/packages/<name>` routes.
- **Goldens & E2E tests:** updated `help.txt`, `commands/completions/output.txt`, `commands/publish/help.txt`, added `commands/catalog/`, and added `crates/slime-cli/tests/y10_g10_cli_e2e.rs`.
- **Verification (macOS ARM64, `rustc 1.100.1`, Clang `23.1.8`):**
  - `cargo clippy --locked --offline --no-deps -p slime-pkg -p slime-check --lib -- -D warnings`: **0 warnings, 0 errors**.
  - `cargo clippy --locked --offline --no-deps -p slime-cli --bin slime --test y10_g10_cli_e2e -- -D warnings`: **0 warnings, 0 errors**.
  - `cargo test --locked --offline -p slime-pkg --test y10_catalog_trust`: **5/5 passed** (`2.58s`).
  - `cargo test --locked --offline -p slime-cli --test y10_g10_cli_e2e`: **3/3 passed** (`10.63s`).
  - `cargo test --locked --offline -p slime-cli --test cli_command_goldens`: **2/2 passed** (`14.53s`).
  - `cargo test --locked --offline -p slime-cli --test cli_registry_contract`: **3/3 passed** (`0.49s`).
  - `apps/package_registry/smoke.sh`: **passed** (incl. `/catalog`, `/catalog/search`, SQLi probe, `400`/`404`/`405` controls, and atomic rollback).
  - `python3 -B runtime/contracts/check_contracts.py`: **OK** (`707` exported functions; `slime-rt-c 4151 / 8000 lines`).
  - `python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: **passed**.
  - Note: `contracts_v007_sync` passed `3/4` (`contract_ids_handles_matrix_and_compiler_signatures_are_synced`, `active_file_tcp_and_database_operations_run_with_real_grants`, `contract_examples_positive_negative_and_wasm_diagnostics`); `chan_v007_wait_progress_and_non_scalar_payloads` hung >3m under host load and was stopped (untouched by this PR).
