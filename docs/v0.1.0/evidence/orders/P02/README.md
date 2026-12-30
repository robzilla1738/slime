# P02 · Make packages safe to adopt

- Author: `p02-builder`
- Branch: `v0.1.0/work/P02-make-packages-safe-to-adopt`
- Base: `v0.1.0/integration` at `24f28042fcb1ac0a133b5f6eb8b3665ed67840f8`
- Proof-first failing commit: `44d98cf69ee9a117830601aa268fc721de8ecbcb`
- Tested code commit: `22aaae992e07fd01d2e6b57ceed948dd1af69c42` (Round 1 code commit: `1cce87af50b3b510f6a24aaab083ac8b04f5a0d5`)
- Host: macOS 27.3.1 (26C91) arm64, Apple M5 Max
- Tools: `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, Homebrew `clang 23.1.8`, `Python 3.15.3`, `git 2.56.1`

## What changed

- `crates/slime-pkg/src/manifest.rs`: added optional `[package] license` and `host_tools`, optional `[dependencies.<name>] allow_links` and `allow_host_tools`, and hard rejection of build/install hook keys (`build`, `build_script`, `install`, `install_actions`, `preinstall`, `postinstall`, `prepare`, `scripts`, `hook`, `hooks`, `exec`, `cmd`) at top level and under `[package]`. Preserved existing `invalid link library name` diagnostic text for `links`.
- `crates/slime-pkg/src/hash.rs`: extended the existing single directory traversal (`walk_sources_inner`) to collect `PackageSafetyScan` (`native_inputs` SHA-256 map, `install_actions` build/install hook filenames including `package.json` install scripts and `.slime_hook`, and `symlinks`) with zero extra `read_dir` passes. Pure Slime package digests (`hash_package_dir`) remain byte-identical to P01.
- `crates/slime-pkg/src/graph.rs`: attached `native_inputs`, `install_actions`, and `symlinks` to `ResolvedPackage`; added `transitive_links`, `transitive_host_tools`, `shortest_path_matching`, `dependency_path`, and `dependency_path_via` (preferring the deepest origin package introducing a requirement); recorded `license`, `host_tools`, `links`, and non-root `native_inputs_sha256` in `to_lockfile()`; treated non-root dependencies with native inputs as foreign/trusted in `trusted_closure()`.
- `crates/slime-pkg/src/lockfile.rs`: added optional `license`, `host_tools`, `links`, `native_inputs_sha256`, and `owner_pubkey` fields (omitted when unset/empty for byte-identical P01 lockfiles) and enforced all five in `verify_lockfile_inner()`.
- `crates/slime-pkg/src/trust.rs`: recursed AST scanning into `Mod`, `Capability`, and nested `StmtKind::Item` blocks; attributed HIR `Fn`/`ExternFn` by exact `FileId` via `verify_package_permissions_with_files` so unmangled `extern "c"` symbols inside dependencies are attributed to the dependency rather than the root; enforced passive install, symlink ban, undeclared native-input rejection, `host_tools`, `allow_links`, capabilities, and `trusted` with full `root -> ... -> origin` dependency paths; visibly marked foreign code in `TrustCard` as `UNRESTRICTED FOREIGN CODE` (and `"unrestricted_foreign":true` in JSON while keeping schema-v1 JSON byte-identical for pure packages and omitting `owner_pubkey` from schema-v1 JSON).
- `crates/slime-pkg/src/registry.rs`: implemented signed public-log yanks (`yank_registry_package`) verified against the owner key (unrevoked) or log key over `slime-registry-yank-v1\n<name>\n<version>\n<seq>`; rejected unsigned/forged `.yanked` markers on hardened registries; rejected duplicate JSON keys; expanded look-alike normalization for common ASCII confusables (`1`/`l`/`i`, `0`/`o`, `rn`/`m`, `vv`/`w`); enforced passive-install, symlink, and declared-trusted native-input checks on publish and log verification; copied native inputs into content-addressed storage; required explicit owner-key approval (`--pubkey`) plus a signed `owner_change` log entry when a package's signing key changes.
- `crates/slime-pkg/src/add.rs`: fixed the pre-existing `cli_command_goldens` `restore` P01 lockfile mismatch (`d65964ff`) by accepting legacy `path:`/`git:` lock sources when `sha256`, `ed25519_pubkey`, and `ed25519_sig` match (matching `lockfile.rs` and `compile.rs`); added `AddGrants` and `add_package_with_grants`; loaded existing `slime.lock` strictly instead of discarding corrupt locks; blocked ungranted capabilities, `host_tools`, `allow_links`, `trusted`, install actions, symlinks, changed native inputs, logged yanks (even if `.yanked` is deleted), and unapproved owner changes while rolling back `slime.toml`, `slime.lock`, `.slime/vendor/<pkg>/<ver>`, and newly staged `.slime/store/sha256/<digest>` entries.
- `crates/slime-pkg/src/vendor.rs`: enforced passive-install and symlink checks on vendoring/staging/mirroring and copied/verified native input files alongside `slime.toml` and `.slime` files.
- `crates/slime-pkg/src/upgrade.rs`: added `source_bytes_before`/`after`, `native_bytes_before`/`after`, `license_before`/`after`, `host_tools_before`/`after`, and `links_before`/`after` to `UpgradeReport`, and emitted breaking `ContractChange` entries for `license`, `host_tools`, `links`, and `native inputs` deltas (keeping `size` deltas on `UpgradeReport` so equal-contract private edits retain empty `changes`).
- `crates/slime-pkg/src/compile.rs`: switched `check_graph` to `verify_package_permissions_with_files` with `linked.package_files` and preserved `owner_pubkey` from existing signed lockfiles.
- `crates/slime-cli/src/v05_cli.rs`: routed `slime add --cap --allow-trusted` through `add_package_with_grants` atomically and removed the redundant post-write `apply_dep_grants` helper (~165 lines deleted).
- `crates/slime-cli/src/upgrade.rs`: displayed source/native size, `license`, `host_tools`, and `links` deltas in both human and JSON `upgrade-diff` output.
- `crates/slime-pkg/tests/p02_safety.rs`: proof-first regression suite covering passing controls, all P02 gaps, signed yanks, explicit owner changes, `host_tools`/`allow_links`/native inputs, and a 53-case replay covering the 2026 build script attack and 52 additional supply-chain attacks.

## Before and after

Proof-first run on unmodified `24f28042` at commit `44d98cf6`:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-pkg --test p02_safety -- --nocapture
```

Result before fixes: `2 passed; 10 failed` (both passing controls green: `control_clean_client_resolves_private_offline_mirror`, `control_pure_dependency_compiles_without_grants`; all 10 gap proofs failed as expected: `restore_accepts_legacy_path_lockfile_source`, `add_package_stops_newly_requested_net_grant_and_preserves_lock`, `transitive_capability_escalation_shows_full_dependency_path`, `undeclared_install_actions_are_rejected_in_manifest_publish_and_dep_check`, `changed_native_input_is_rejected_on_upgrade_and_locked_build`, `hardened_registry_rejects_unsigned_yank_file`, `explicit_owner_change_stops_silent_key_swap_in_add_package`, `upgrade_diff_reports_license_and_host_tools_and_links`, `foreign_code_is_visibly_marked_unrestricted`, `duplicate_json_keys_in_registry_index_are_rejected`).

Verification after fixes at commit `1cce87af`:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-pkg
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-cli --test cli_command_goldens
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-cli --test t13_bind_audit --test t13b_cli_links_e2e --test ticket23_c_interop --test v05_cli_unify_e2e --test upgrade --test issue6 --test plan_dependencies --test ticket28_package
SLIME="$PWD/target/debug/slime" bash tools/dist/check-second-project.sh
python3 bench/v008/packages/verify.py target/debug/slime
cargo build --locked --release -p slime-cli
target/release/slime test examples/01_hello_math.slime
SLIME=target/release/slime bash apps/package_registry/smoke.sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked --manifest-path crates/slime-wasm/Cargo.toml
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Observed results:

- Strict workspace Clippy (`-D warnings`): exit 0.
- `slime-pkg`: 111 passed, 0 failed across all 23 test binaries (`p02_safety` 15, `p01_registry` 3, `p01_resolution` 11, `p01_review_sorrel` 1, `pkg_suite` 15, `modules` 19, `t23_pkg_trust` 4, `upgrade` 8, `l01_contracts` 11, `l01_review` 8, `l04_cross_package_traits` 2, `l04_review_cross_pkg` 2, `l05_cross_pkg_errors` 2, `l05_review_cross_pkg` 3, `l06_generic_pure_callback` 2, `s01_package_transfer` 2, `s01_review_adversarial` 1, `source_roots` 1, `std_pruning` 3, `std_prune_review_adversarial` 3, `constant_imports` 1, `cpu_gpu` 1, unit 3).
- `cli_command_goldens`: 2/2 passed (the pre-existing P01 `restore` failure from `d65964ff` is now green; `add`, `publish`, `yank`, and global help/version goldens all match unchanged).
- `t13_bind_audit` (1/1), `t13b_cli_links_e2e` (5/5), `ticket23_c_interop` (5/5), `v05_cli_unify_e2e` (1/1), `upgrade` (1/1), `issue6` (6/6), `plan_dependencies` (2/2), `ticket28_package` (4/4): all passed.
- `tools/dist/check-second-project.sh`: passed (offline vendoring, upgrade, downgrade, rollback, reproducible rebuild, tamper, missing-cache, incompatible-ABI checks).
- `bench/v008/packages/verify.py`: passed for both `slime_importer` and `dispatch/server`.
- Release build `target/release/slime`: built in 3m 44s, size `30614528` bytes on macOS ARM64.
- `target/release/slime test examples/01_hello_math.slime`: 3 passed, 0 failed (`6.30 ms`).
- `apps/package_registry/smoke.sh` (with release binary): passed (signed registry served from Slime SQLite tables offline after registry directory removal).
- `slime-wasm`: 14 passed, 0 failed (`0.02 s`).
- `bash tools/check_docs_codeblocks.sh`: 92 verified (`check=11`, `run=44`, `compile_fail=37`, `ignore=0`).
- `swarm.py verify --against origin/v0.1.0/integration`: passed (177 orders, 45 gates, 28 inherited tickets).
- `git diff --check`: clean.

Pre-existing failures observed outside P02 scope (unchanged, not modified):

```sh
SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-cli --test reproducible_locks
SLIME="$PWD/target/debug/slime" python3 -B tools/dist/tests/test_r10_standard_lock.py
```

Both fail on `packages/stream_parser/slime.lock` for path dependency `json = { path = "../../std" }` (`675da733...` locked at `df2eb3eb`, resolved `a8ea9b70...` because `std/` was later edited by `4813c218` and `bd7e63ff`). Left untouched because `std/` and `packages/stream_parser/slime.lock` are outside P02 scope.

## Costs and limits

- Diff against `24f28042` before adding this evidence file: 14 files changed, 2285 insertions, 334 deletions (including 519 lines in `crates/slime-pkg/tests/p02_safety.rs` and net -165 lines in `crates/slime-cli/src/v05_cli.rs` after removing `apply_dep_grants`).
- Release compiler binary `target/release/slime` on macOS ARM64: `30614528` bytes. `p02_safety` executes in `2.78 s`, full `slime-pkg` suite completes in seconds.
- Zero extra directory walks were added to package loading: `PackageSafetyScan` reuses `hash.rs::walk_sources_inner`. Pure Slime package SHA-256 digests and default `slime.lock` output remain byte-identical. No changes were made to `tools/ci_perf_baseline.json` or any guarded runtime/compiler hot path.
- `TrustCard::to_json()` keeps schema-v1 compatibility for pure packages (omitting empty optional fields and omitting `owner_pubkey` so existing `add/json.txt` stays unchanged); `owner_pubkey` is exposed on the `TrustCard` struct, in `TrustCard::to_human()`, and pinned in `slime.lock`.
- `apps/package_registry/server.slime` already imports and serves `/log/entries.jsonl`, `/log/checkpoint.json`, `/registry.json`, `/index/<name>.json`, and `/content/sha256/<digest>/<path>` from SQLite tables, so signed yanks and owner changes are served offline from the existing tables; live network publishing/TLS transport and catalog search remain Y10 scope.
- Only local fixture registries were tested; no public package publication was performed.
- No Linux x86-64 CI run or `tools/ci_perf_guard.py` paired Linux comparison was run in this local macOS turn; `slime-pkg` changes use pure portable Rust (with `#[cfg(unix)]` guarding only the symlink creation attack test).

## Raised-bar attack summary

`crates/slime-pkg/tests/p02_safety.rs::replay_2026_build_script_and_50_plus_supply_chain_attacks` replays 53 distinct attacks (the 2026 `build.slime` + `postinstall.sh` + `Net`/`Fs` attack plus 52 additional attacks: 22 build/install script filenames including `package.json` install hooks, hidden `.slime_hook`, 7 forbidden manifest keys, direct `Net`/`Fs`/`Db` escalations, transitive `Net`/`Fs` laundering with full `app -> mid -> leaf` paths, submodule/inline-`mod`/nested-`fn` hidden `Net`, undeclared `extern "c"`/`links`/native inputs, unmangled `extern "c"` inside a dependency module attributed to the dependency via `FileId`, foreign code warning + block without `allow_trusted`, transitive foreign dep block, symlink escape, stolen owner key, revoked key, confusable `rnath` vs `math`, uppercase `MathUpper`, non-canonical Ed25519 `S >= L`, cross-version signature replay, corrupt `slime.lock` bypass, and `owner_pubkey` lock mismatch). Additional tests cover signed public-log yank surviving deleted `.yanked`, forged `.yanked` rejection, explicit owner-change approval, `host_tools` and `allow_links` gates, changed native inputs blocking updates and locked builds, duplicate JSON key rejection, and legacy `path:` lock restore compatibility.

## Reviewer return fixes (Round 2, `22aaae99`)

All 6 defects plus both minor hardenings returned by `p02-reviewer` against `2f373052` are fixed at root cause and covered by `crates/slime-pkg/tests/p02_safety.rs::review_regressions_log_hijack_native_sigs_contagion_transitive_and_escapes`:

1. **CRITICAL — `transfer_registry_owner` log-key hijack** (`crates/slime-pkg/src/registry.rs`): added `verified.status.log_pubkey != log_key.public_key_hex()` check before `append_entries` so a wrong `log_key` cannot rewrite `checkpoint.json` or `registry.json`.
2. **CRITICAL — Hardened registry native inputs hashed, signed, and logged** (`registry.rs`, `add.rs`, `lockfile.rs`, `vendor.rs`): bound `native_inputs_sha256` (when non-empty, leaving pure Slime package hashes and `slime-pkg-sig-v1` signatures byte-identical) into domain-separated Ed25519 release signatures (`slime-pkg-native-v1\n<name>\n<version>\n<sha256>\n<native_sha256>`), `LogEntry`, `IndexEntry`, `verify_log_internal`, `publish_registry_package` content collision checks, `install_from_registry`, and `verify_lockfile_inner`.
3. **CRITICAL — Vendored native-input tampering on unlocked signed-registry builds and cache re-add** (`compile.rs`, `vendor.rs`, `add.rs`): `compile_graph_inner` now requires `pin.native_inputs_sha256 == package.native_inputs_sha256` and verifies `verify_package_release_signature` even when `locked = false`; `install_package_to` and `ensure_content_store` verify `native_inputs_digest`, `install_actions`, and `symlinks` on existing cache/store entries instead of returning early on `.slime`-only hash match; `restore_package_from_store` verifies `native_inputs_sha256` and release signature; `add_package_with_grants` checks `prior.native_inputs_sha256` across all packages in `prior_pins` (including transitive deps and the `only_unknown_imports` branch).
4. **HIGH — Cross-package `any_trusted` contagion** (`graph.rs`, `trust.rs`, `compile.rs`): added `raw_ptr_uses` on `ResolvedPackage` (reset in `compile_test_overlay`), scanned `Ptr`/`MutPtr` across AST types in `record_type` (covering `Fn`, `Struct`, `Enum`, `TypeAlias`, `Const`, `Impl`, `Trait`, `Capability`, `Mod`, `Test`, `Let`, `WorkgroupVar`, and `TypeApply`), and rejected `raw_ptr_uses > 0 && !declared_trusted` per package with `E0221` in `verify_package_permissions_with_files`.
5. **HIGH — Transitive `native inputs` deltas in `compare_upgrade`** (`upgrade.rs`): `contracts()` now hashes native inputs transitively across the dependency closure (`<pkg>:<rel_path>`), flagging transitive additions, removals, or edits as breaking `"native inputs"`.
6. **MEDIUM — Passive-install scan bypasses** (`hash.rs`, `manifest.rs`, `registry.rs`): `package_json_has_install_hook` now parses `package.json` with `registry::parse_json_value` (decoding `\uXXXX` escapes and rejecting duplicate keys) and fails closed on unparseable `package.json`; `reject_forbidden_install_keys_recursive` checks every TOML table/array recursively (covering `[lib]`, `[target.native]`, `[dependencies.*]`, etc.) and adds `post_install`, `pre_install`, `prepublish`, `prepublishonly`, `build-script`, `pre-install`, `post-install`, `install-actions`, `install_action`, `install-action`, `pre_build`, `post_build`, `prebuild`, and `postbuild`.
7. **Minor hardenings** (`add.rs`, `hash.rs`): `run_git` passes `-c protocol.ext.allow=never` and `install_from_git` rejects URLs containing `::`; `is_native_input` matches versioned shared libraries (`.so.<n>` and `.dylib.<n>`).

Round 2 verification commands at `22aaae99`:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-pkg
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-cli --test cli_command_goldens --test t13_bind_audit --test t13b_cli_links_e2e --test ticket23_c_interop --test v05_cli_unify_e2e --test upgrade
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
SLIME=target/debug/slime bash apps/package_registry/smoke.sh
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Round 2 observed results:

- `slime-pkg`: 112 passed, 0 failed across all 23 test binaries (`p02_safety` 16/16 including the new Round 2 regression suite).
- `cli_command_goldens` (2/2), `t13_bind_audit` (1/1), `t13b_cli_links_e2e` (5/5), `ticket23_c_interop` (5/5), `v05_cli_unify_e2e` (1/1), `upgrade` (1/1): all passed.
- Strict workspace Clippy (`-D warnings`): exit 0.
- `apps/package_registry/smoke.sh`: passed.
- `bash tools/check_docs_codeblocks.sh`: 92 verified (`check=11`, `run=44`, `compile_fail=37`, `ignore=0`).
- `swarm.py verify --against origin/v0.1.0/integration`: passed (177 orders, 45 gates, 28 inherited tickets).
- `git diff --check`: clean.
- Note: `target/release/slime` was measured on Round 1 (`1cce87af`: `30614528` bytes); Round 2 changed pure validation logic in `slime-pkg` only and did not rebuild release or alter any guarded hot path.
