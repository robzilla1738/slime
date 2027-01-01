# Q09 Evidence · Rehearse a Complete Release Locally

- **Order:** `Q09` (`v0.1.0/work/Q09-rehearse-a-complete-release-locally`, unblocks `Q10`)
- **Base revision:** `5bb01b9a8b2fad476131b82bdcbf0175311c888a` (`origin/v0.1.0/integration`, `SOURCE_DATE_EPOCH=1798769317`)
- **Candidate tag rehearsed:** `v0.0.10-rehearsal` (workspace `Cargo.toml` remains `0.0.10`; **no public tag, upload, registry push, or announcement performed**)
- **Publication decision:** **`hold` (`publication_authorized: false`)** — `Q07` tracks `2,015` unresolved base obligations.
- **Host & tool versions:** `Darwin 27.3.0 arm64`, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, `Homebrew LLD 23.1.8`, `Python 3.15.3`, `Node v26.15.1`, `OpenSSL 4.1.1 1 Dec 2026`.
- **Cost:** `$0.00` (zero paid calls, zero external services). No `SLIME_PERF_OVERRIDE`. No `runtime/` edits.

## Deliverables

1. **Auto-publish disabled in [`.github/workflows/release.yml`](../../../../.github/workflows/release.yml):**
   - Removed automatic `push: tags: ['v*']` trigger.
   - Kept manual `workflow_dispatch` only, with `inputs.rehearsal` (`type: boolean`, `default: true`).
   - Gated `gh release create --draft` / `gh release upload` on `if: ${{ inputs.rehearsal == false }}`, preserving the refusal check against overwriting published non-draft releases.
2. **Version-consistency bug fixed (`crates/slime-cluster/Cargo.toml`, `Cargo.lock`):**
   - `Q09` rehearsal caught `tools/dist/check-version.py` failing on `origin/v0.1.0/integration` (`5bb01b9a`):
     `Cargo.lock: expected slime-cluster 0.0.10, found 0.1.0` (introduced when Wave 3E promoted `crates/slime-cluster`).
   - Changed `crates/slime-cluster/Cargo.toml` to `version.workspace = true` and refreshed `Cargo.lock` offline (`0.1.0` -> `0.0.10`).
3. **Local release rehearsal harness & tests:**
   - [`bench/v010/q09/rehearse_release.py`](../../../../bench/v010/q09/rehearse_release.py)
   - [`bench/v010/q09/tests/test_q09_rehearsal.py`](../../../../bench/v010/q09/tests/test_q09_rehearsal.py)
4. **Draft release notes:**
   - [`docs/v0.1.0/release-notes-v0.1.0-draft.md`](../../../release-notes-v0.1.0-draft.md) (compatibility commitments, offline install/upgrade/rollback, `S04`/`S07`/`W01` task changes, `T02`/`V04` recording cost, `B05`/`S04` binary size & Linux growth, `P08`/`Q04` qualification by target, known limits, and open items).

## Exact Commands

```sh
cargo build --locked --offline --release -p slime-cli --bin slime
python3 -B tools/dist/check-version.py <CARGO_TARGET_DIR>/release/slime
python3 -B -m unittest -v bench/v010/q09/tests/test_q09_rehearsal.py
python3 -B -m unittest tools/dist/test_p08_dist.py
python3 -B -m unittest tools/redteam/tests/test_redteam.py
python3 -B bench/v010/q09/rehearse_release.py \
  --repo . \
  --slime <CARGO_TARGET_DIR>/release/slime \
  --out-dir <EPHEMERAL_STAGE> \
  --json-out <REPORT_JSON>
# Re-run after fixing proposal.restore key and build_graph.py node schema (reusing verified tarball):
python3 -B bench/v010/q09/rehearse_release.py \
  --repo . \
  --slime <CARGO_TARGET_DIR>/release/slime \
  --toolchain-archive <EPHEMERAL_STAGE>/toolchain/slime-0.0.10-macos-arm64.tar.gz \
  --out-dir <EPHEMERAL_STAGE> \
  --json-out <REPORT_JSON>
bash tools/check_docs_codeblocks.sh
node tools/validate_editor.mjs
```

## Results Before and After

- **Before (`5bb01b9a`):**
  - `.github/workflows/release.yml` contained `push: tags: ['v*']` (auto-triggering release workflow on tag push).
  - `python3 -B tools/dist/check-version.py` exited `1`: `Cargo.lock: expected slime-cluster 0.0.10, found 0.1.0`.
- **After:**
  - `check-version.py`: **PASS** (`Slime 0.0.10 matches the workspace, lockfiles, browser, native runtime, HTTP library and distribution versions`).
  - `test_q09_rehearsal.py`: **5/5 OK** (`2.209s`).
  - `tools/dist/test_p08_dist.py`: **5/5 OK** (`0.045s`).
  - `tools/redteam/tests/test_redteam.py`: **5/5 OK** (`2.662s`).
  - `tools/check_docs_codeblocks.sh`: **OK** (`106` blocks: `check=11, run=52, pkg=1, compile_fail=42, ignore=0, legacy_spec_fragments=0`).
  - `node tools/validate_editor.mjs`: **OK** (`46` regexes, `36/36` keywords).
  - `rehearse_release.py`: **`all_required_checks_ok: true`** (exit `0`).

### Immutable Candidate Assets (`<EPHEMERAL_STAGE>/release-assets/`, not committed)

| Asset | Bytes | SHA-256 |
| --- | ---: | --- |
| `slime-0.0.10-macos-arm64.tar.gz` | `15,206,121` (`14.50 MiB < 15 MiB`) | `a65b8718a7f0a2197384989185c96e7df095e41e281489d95456eb6e11d50223` |
| `dependency-license-inventory.json` | ~`47 KiB` | `c655510c2831cea873fadfc50725fc66c69015c388b050665745a48c650cf448` |
| `slime-sbom.cdx.json` | ~`73 KiB` | `96a12b8a164fa283b60a64f067eca452ca639e27f80466b17b810a75b9fae1f1` |
| `install.sh` | ~`3.0 KiB` | `ec7e53a31d17c65a480d73176aeb5d15cb6ceb5ebe13227325a4609180eda24c` |
| `install.ps1` | ~`3.0 KiB` | `7ae35b641f839888d865d65849e08cd5cee99d7e86efa0c716005bbb05def5fe` |
| `release-manifest.json` | ~`1.0 KiB` | `b9bc9f61d5ec7cab8bf5a00e85e2f069df0a2a50ae0921fc889d5c4687c744d0` |

- `package_toolchain.sh --verify`: **`ISOLATED_VERIFY: PASS`**.
- **Dependency & license inventory:** `150` Rust crates (`149` licensed; `1` internal test crate `slime-test-allocator` missing `license` field) and `66` Slime packages (`66/66` `MIT OR Apache-2.0`, `0` missing).

### Ephemeral Signing, Passing & Negative Tamper Controls

- **Passing control:** Ephemeral Ed25519 key generated in `TemporaryDirectory`, signed `release-manifest.json` (`pubkey` prefix `2c1132a6dd043e66`), verified cleanly with `tools/redteam/sign_release.py verify`. Temp private key deleted on exit (`private_key_deleted: true`, `leaked_keys: []`).
- **Failing control 1 (1-byte archive flip):** `verify_sha256sums` rejected tampered `slime-0.0.10-macos-arm64.tar.gz` (`tampered_archive_sha256_rejected: true`).
- **Failing control 2 (1-byte manifest flip):** `sign_release.py verify` rejected tampered `release-manifest.json` (`tampered_manifest_sig_rejected: true`).
- **Failing control 3 (re-injected `push: tags: ['v*']`):** `check_release_workflow` rejected tampered `.github/workflows/release.yml` (`tampered_workflow_push_tags_rejected: true`). Additional unit controls reject `default: false`, missing `inputs.rehearsal == false` gate, and missing `--draft`.

### Two Independent Offline Installations (`alpha-station`, `beta-workstation`)

- Both extracted `slime-0.0.10-macos-arm64.tar.gz` with isolated `HOME`, `TMPDIR`, `SLIME_CACHE_DIR`, and no `XDG_*` env; verified `SHA256SUMS`; reported `slime 0.0.10`.
- Both ran offline `slime test --offline --no-record --json`:
  - `examples/01_hello_math.slime`: `3/3` pass
  - `examples/02_particle_arena.slime`: `1/1` pass
  - `examples/03_audio_synth.slime`: `3/3` pass
- Both built `--lib --release --target web --offline` with identical `.wasm` SHA-256 (`examples_match: true`, `wasm_bytes_match: true`):
  - `examples/01_hello_math.slime`: `b3d64b51f2262b420848c0c8356199bbf9cb64c731261e1b5c542744d2f5e463`
  - `examples/05_web_physics_lib.slime`: `b216077f0ccaaeedac27523e945bf3af35c8a8184104d138870f5c9ee16644ed`

### Local Staged Upgrade (`0.1.0` -> `0.1.1`) and Rollback

- Initial `0.1.0` pinned with `slime.lock`: `slime check --offline --locked` OK, `slime test` `1/1`.
- `slime upgrade-diff --plan --json` (`exit 0`) and `--apply --json` (`proposal.applied: true`, restore digest prefix `48940930a25387ec`): upgraded to `dep_011`, `check --offline --locked` OK, `test` `1/1`.
- `slime upgrade-diff CONSUMER --restore <digest> --json` (`exit 0`): `rollback_files_exact_match: true`, `rollback_lock_exact_match: true`, `check --offline --locked` OK, `test` `1/1`.

### Raised-Bar Reproducibility & Warm Shared-Cache Timing

- `tools/dist/build_graph.py validate` & `compare-roots` across distinct dirs: **PASS** (`build_graph_compare_roots_ok: true`).
- Three distinct checkout folders (`root_alpha`, `root_beta_long_dir`, `root_gamma_warm`), distinct `HOME`/`TMPDIR`, fixed `SOURCE_DATE_EPOCH=1798769317`, shared `SLIME_CACHE_DIR`:
  - `.wasm` outputs (`01_hello_math`, `05_web_physics_lib`) **identical byte-for-byte across all 3 folders** (`b3d64b51...`, `b216077f...`).
  - Native Mach-O executable (`hello_exe`) **identical byte-for-byte across all 3 folders** (`df7e057c0bc3676bfe6c63ea5316ffd5078e377023be236f6b0e3cb08c72d645`).
  - Build timings (two `--lib --release --target web` builds + one `--release --target native` build):
    - `root_alpha` (cold shared cache): **`7.120 s`**
    - `root_beta_long_dir` (warm shared cache): **`0.885 s`** (`8.05x` faster)
    - `root_gamma_warm` (warm clean checkout): **`0.903 s`** (**PASS** vs `< 5.0 s` raised bar; `5.5x` headroom)

## Scorecard Rows (`A01, A03, A07, A10, A17-A23, A25, A26`)

| Row | Rehearsal status | Notes |
| --- | --- | --- |
| `A01`, `A03`, `A17`-`A20`, `A22`, `A23`, `A25`, `A26` | Referenced / partially covered locally; full release gate remains `Q10` | `Q07` holds `2,015` open obligations; rehearsal verifies versioning, offline install, upgrade/rollback, signing, and tamper controls locally. |
| `A07`, `A10` | Cited from prior orders (`S04`/`S07`/`V04`, `G06`/`G07`) | No new server/GPU benchmarks claimed by `Q09`. |
| `A21` | Partial (`2` clean offline installs verified on macOS ARM64) | Cross-OS physical targets (Linux/Windows/Android/iOS/64-core) remain open per `Q04`/`W01`. |

## Honest Gaps & Open Items

1. **Cross-OS second-machine reproducibility:** Byte-for-byte Wasm and native reproducibility were verified across three distinct directories on macOS ARM64 only; fresh post-Wave-3 GitHub Actions / E2B Linux x86-64, macOS Intel, and Windows MSVC rebuilds and physical second-machine comparisons remain open.
2. **Compact SDK tarball (`package-kit.sh --run-kit`):** Rehearsal packaged and isolated-verified `package_toolchain.sh --verify` (`slime-0.0.10-macos-arm64.tar.gz`, `14.50 MiB`); the fat-LTO compact `.tar.xz` SDK kit (`package-kit.sh` + `check-kit.py`) was not rebuilt locally in this run and remains open for the release host/CI workflow.
3. **Production signing key:** Ephemeral Ed25519 key was used and deleted on exit. Real releases require the project owner's offline `SLIME_RELEASE_SIGNING_KEY` and pinned public key.
4. **Internal test crate license metadata:** `slime-test-allocator` (workspace-only test crate) lacks a `license` field in its `Cargo.toml`; all `149` other Rust crates and all `66/66` Slime packages declare licenses.
5. **No publication performed:** `Q07` reports `hold` (`2,015` open obligations); `Cargo.toml` stays at `0.0.10` until owner decision in `Q10`.

## Post-Wave-4H Inventory Test Sync Addendum

- Wave 4H (`Q06`, PR `#592`, `9b4a15e9`) legitimately grew in-tree `packages/` from `66` to `81` (`ecosystem_audit.py --strict-trusted`: `81/81` PASS, `153` tests, `0` failed, `81/81` licensed).
- Updated `bench/v010/q09/tests/test_q09_rehearsal.py` and `bench/v010/q09/tests/test_review_spruce_q09_adversarial.py` to assert both `== 81` and exact equality against independent on-disk `packages/**/slime.toml` discovery (excluding `/tests/` fixtures), keeping `missing_license_count == 0` (`11/11` tests pass).
