# Y01 · Win the first project — Evidence

- **Branch:** `v0.1.0/work/Y01-win-the-first-project`
- **Base integration:** `27485e45b2c7b8d8a1c83612ab609828fb0b2f4c` (merged cleanly after starting from `feee0976fa654c39e08f3872df3560c0b8f779fd`)
- **Baseline failing proof commit:** `e1ba32c1ed25dd2593d25c1c1b31c3d25c509858`
- **Round 1 commits:** implementation `a96f2827`, merge `29a59b6d`, evidence `f7e6eaf8` (PR #82)
- **Scorecard rows:** `A01`, `A23`, `A24`, `A25`, `A26` (and raised bar feeding `Q05`)

## Summary of Changes

1. **Single shared error explanation catalog (149 codes):** Moved `ERROR_CATALOG`, `find_error_explanation`, `render_error_explanation_json`, and `render_error_catalog_list_json` into `crates/slime-diagnostics/src/explain.rs` (zero new dependencies), exported from `crates/slime-diagnostics/src/lib.rs`, and delegated `crates/slime-cli/src/explain.rs` to it.
2. **Single shared onboarding catalog (`onboarding/`):** Added `onboarding/catalog.json` (4 starters: `app`, `game`, `lib`, `service`; 16 examples extracted from `site/examples.mjs`), `onboarding/starters/{app,game,lib,service}/...` (including sample JSON inputs, `record.toml`, and `order.contract`), `onboarding/examples/*.slime`, and `onboarding/inputs/*.json`. Updated `crates/slime-cli/src/templates.rs` to `include_str!` from `onboarding/starters/` and emit starter `inputs/*.json`. Updated `tools/dist/stage-runtime.sh` to copy `onboarding/` into `$data/onboarding`.
3. **Browser WASM explain + real locked project export + ZIP download:**
   - Added `crates/slime-wasm/src/export.rs` (pure-Rust FIPS 180-4 SHA-256 matching `slime-pkg::hash_package_dir` byte stream, AST `uses { ... }` capability collection matching `slime-pkg/src/trust.rs`, path validation, emits `slime.toml`, `slime.lock` with `source = "sha256:<hex>"`, `interface_version = 1`, `type_projection_version = 1`, `origin = "path"`, `.gitignore`, and `README.md`). Caught and fixed a SHA-256 chunking bug (`remaining.min(64 - self.buf_len)` for message lengths `len % 64` in `55..=63`), covered by FIPS 56-byte + `0..=200` boundary unit tests.
   - Wired `explain_json` in `crates/slime-wasm/src/engine.rs`, exported `slime_wasm_explain` and `slime_wasm_export_project` in `crates/slime-wasm/src/ffi.rs` and `src/lib.rs`.
   - Added zero-dep deterministic STORE + IEEE CRC-32 `site/zip.mjs`, wired `explain()` and `exportProject()` in `site/engine.mjs`, added **Export** button + inline `Explain <code>` drawers + catalog loading in `site/index.html`, `site/playground.mjs`, and `site/style.css`, added local book/guide/reference links in `site/index.html` and `site/home.slime` (preserving `v0.0.8` preview notices and `Spec`/`SKILL.md`/`GitHub` footer links), and updated `tools/build_playground.sh` (copies `zip.mjs` and `onboarding/`, runs `node tools/build_book.mjs "$SITE_DIR/book"`, guards optional macOS Homebrew PATH entries).
   - Updated `crates/slime-wasm/tests/node_smoke.mjs` (section 16 testing `explain`, `exportProject`, `buildZip`) and `crates/slime-wasm/tests/verify_site.mjs` (checks `starter_app`, `btn-export`, inline `Explain E0404`, and `390px` phone-width `book/*.html` horizontal overflow `<= 1px`).
4. **VS Code onboarding parity:** Added `editors/vscode-slime/src/onboarding.js` (`loadCatalog`, `explainCode`, `formatExplanationMarkdown`, `scaffoldStarter`), registered `slime.newProject`, `slime.openExample`, and `slime.explainError` in `editors/vscode-slime/package.json` and `src/extension.js`, and extended `tools/validate_editor.mjs`.
5. **Actionable missing-SDK recovery:** Updated `crates/slime-cli/src/commands/new/mod.rs` (preserves `"missing Dispatch resource"`), `crates/slime-llvm/src/runtime/driver/discovery.rs` (preserves `"installed Slime HTTP library is missing"`), and 4 asset lookups in `crates/slime-cli/src/commands/build/mod.rs` (`tools/bundle_web.mjs`, `slime_clap_shim.c`, `slime_native_host.c`, `slime_streams.c`) to report expected `<sdk>/share/slime/...` paths and concrete recovery steps.
6. **Beginner book, Rust guide, Blood guide, quick reference, and phone-friendly offline HTML:** Added 10 Markdown pages in `docs/book/` (`index`, `01-first-project` through `06-gpu-and-shipping`, `from-rust`, `from-blood`, `reference`), zero-dep responsive HTML builder `tools/build_book.mjs` (dark/light, offline, inline SVG favicon), and added `docs/book/*.md` to `tools/check_docs_codeblocks.sh` so every snippet runs in CI. Documented `--format app` (macOS) vs `--format appdir` (Linux) accurately.
7. **Lockfile note:** `crates/slime-wasm/Cargo.lock` includes a 1-line pre-existing update adding `slime-mir` under `slime-check` (introduced by an earlier order) required for `cargo test/build --locked --manifest-path crates/slime-wasm/Cargo.toml`.

## Machines and Tool Versions

- **Local host:** macOS ARM64, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `clang 23.1.8`, `node v26.15.1`
- **Disposable Linux sandbox (`boat.dev`, `--from slime-v010-base --no-env --no-snapshots --type large`, deleted after run):** Linux `x86_64` Ubuntu `7.0.0-44-generic`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0`, `Ubuntu clang 23.1.8`, `node v24.22.1`

## Baseline Failing Proof (`e1ba32c1` on untouched `feee0976`)

Command:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test y01_onboarding
```

Observed on untouched `feee0976`: **1 passed, 4 failed**:
- PASS (control): `passing_control_blank_home_lifecycle_and_borrow_error_explain`
- FAIL: `shared_onboarding_catalog_and_starter_inputs_match_cli`
- FAIL: `browser_editor_and_cli_share_explain_and_locked_export_surface`
- FAIL: `missing_sdk_errors_include_actionable_recovery_and_expected_paths`
- FAIL: `beginner_book_rust_blood_guides_and_reference_are_checked_in_ci`

## Merged-Tree Verification (`29a59b6d`)

### macOS ARM64

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-cli --test y01_onboarding --test cli_e2e --test ticket04_editions --test v007_proof_matrix_e2e
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked --manifest-path crates/slime-wasm/Cargo.toml
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-diagnostics
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Results (macOS ARM64):
- `slime-cli` `y01_onboarding`: **5/5 passed** (`0.04s`)
- `slime-cli` `cli_e2e`: **18/18 passed** (`3.38s`)
- `slime-cli` `ticket04_editions`: **3/3 passed** (`0.49s`)
- `slime-cli` `v007_proof_matrix_e2e`: **1/1 passed** (`0.60s`)
- `slime-wasm` unit tests: **13/13 passed** (`0.03s`, incl. `sha256_matches_fips_180_4_abc_and_empty` and `explains_error_codes_and_exports_locked_project`)
- `slime-diagnostics`: lib **17/17**, `t06_proof` **9/9**, `t06_review_diagnostics_adversarial` **7/7**
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings**
- `bash tools/check_docs_codeblocks.sh`: **92/92 verified** (`check=11, run=44, compile_fail=37, ignore=0, legacy_spec_fragments=0`)
- `swarm.py verify --against origin/v0.1.0/integration`: **clean** (nothing dropped or reworded)
- `git diff --check`: **clean**

Browser playground, WASM export E2E, editor parity, examples, and service starter (macOS ARM64, built against `a96f2827` / verified prior to clean `L05` merge with zero file overlap):

```sh
cargo build --locked --manifest-path crates/slime-wasm/Cargo.toml --release --target wasm32-unknown-unknown
bash tools/build_playground.sh "$TMP_SITE"
node crates/slime-wasm/tests/node_smoke.mjs "$TMP_SITE/engine/slime_wasm.wasm"
node crates/slime-wasm/tests/verify_site.mjs "$TMP_SITE"
node tools/validate_editor.mjs
```

Results:
- `slime_wasm.wasm`: **`9,177,099 B` raw** (`2,310,881 B` gz-9 in `manifest.json`; `2,315,327 B` gz-9 reported by `node_smoke.mjs`)
- `node_smoke.mjs`: **PASS** (incl. `explain`, `exportProject`, `buildZip`)
- Headless Chrome `verify_site.mjs`: **PASS** (`0 console errors, 0 page errors, 0 HTTP errors, v0.0.8 preview labels + Rewind & Prove + edition 0.5 presets + E0404 + shaders + ledger + live demos + mobile widths verified`, incl. `390px` `book/*.html` overflow check and inline `Explain E0404`)
- Real browser export -> `buildZip` -> `unzip` -> blank `HOME` offline rebuild: `slime check --locked --offline` **0 errors**, `slime test --offline` **1/1**, `slime run --backend vm` **`42`**, `slime build --target native --release --locked --offline` **`33,536 B`** (`92 B` code, prints `42`, exit `0`); `slime package pkg_demo --format app`: **`299,284 B`** `.app` bundle
- `node tools/validate_editor.mjs`: **PASS** (46 regexes, 34/34 keywords, `src/onboarding.js` syntax OK, commands registered)
- VS Code `editors/vscode-slime/src/onboarding.js` parity test: **PASS** (4 starters, 16 examples, `explainCode("E0404")`, `scaffoldStarter("app")` creates `slime.toml` + `inputs/sample.json`)
- All `onboarding/examples/*.slime` (`16/16`): **PASS** (`slime check <file> --json`)
- Service starter E2E (`slime new svc --template service`): `check . --offline` **0 errors**, `test . --offline` **2/2**, `run . --record all --record-policy record.toml --record-out run.slimerun --json` **`OK`**, `rewind run.slimerun --request A_retry --at commit --step-back 1 --json` **`ok`**, `prove run.slimerun --candidate . --expect order.contract --json` **`"verdict":"pass"`** (`closed: 3, leaked: []`)

### Linux x86-64 (`boat.dev`, `--from slime-v010-base --no-env --no-snapshots --type large`)

```sh
cargo build --locked --release -p slime-cli   # on 27485e45 (base) and 29a59b6d (head)
python3 tools/ci_perf_guard.py --slime /tmp/slime-base-release --out /tmp/perf-base.json
python3 tools/ci_perf_guard.py --slime target/release/slime --baseline /tmp/perf-base.json --max-growth-pct 2.0 --min-timing-delta-ms 0 --out /tmp/perf-head.json
cargo test --locked -p slime-cli --test y01_onboarding --test ticket04_editions --test v007_proof_matrix_e2e
cargo test --locked --manifest-path crates/slime-wasm/Cargo.toml
cargo test --locked -p slime-diagnostics
node tools/validate_editor.mjs
bash tools/check_docs_codeblocks.sh
```

Results (Linux x86-64):
- `slime-cli` `ticket04_editions`: **3/3** (`0.50s`), `v007_proof_matrix_e2e`: **1/1** (`0.87s`), `y01_onboarding`: **5/5** (`0.04s`)
- `slime-wasm` unit tests: **13/13** (`0.02s`)
- `slime-diagnostics`: lib **17/17**, `t06_proof` **9/9**, `t06_review_diagnostics_adversarial` **7/7**
- `validate_editor.mjs`: **PASS**; `check_docs_codeblocks.sh`: **92/92**
- Clean blank-HOME (`env -i ... HOME="$TMP/home"`) onboarding + packaging:
  - `slime new my_app --template app` -> `check . --offline` **0 errors** -> `run . --backend vm --json` **`result: 42`** -> `test . --offline` **1/1** -> `build . --target native --release --offline` **`14,512 B` ELF** (`375 B` code) -> `package . --format appdir` **`my-app.AppDir` (`802,443 B`, unsigned)**
  - `slime new my_svc --template service` -> `check . --offline` **0 errors** -> `test . --offline` **2/2** -> `run . --record all --record-policy record.toml --record-out run.slimerun --json` **`OK`** -> `prove run.slimerun --candidate . --expect order.contract --json` **`"verdict":"pass"`**
- Real missing-SDK recovery (copied `slime` into empty `$TMP/empty_sdk/bin/slime` with empty `$TMP/empty_sdk/share/slime`):

```text
error: missing Dispatch resource apps/dispatch/README.md (expected at `/tmp/tmp.xTvhL6EuGA/empty_sdk/share/slime/apps/dispatch/README.md`): No such file or directory (os error 2). Re-extract the matching Slime SDK archive, or use `slime new <name> --template app|game|lib|service`.
MISSING_SDK_EXIT=1
```

  (Note: when `share/slime/` is absent completely on a build host whose compile-time `CARGO_MANIFEST_DIR` still exists, non-`SLIME_PACKAGED` binaries fall back to `CARGO_MANIFEST_DIR` per `crates/slime-cli/src/commands/shared.rs:231-234`; packaged releases set `SLIME_PACKAGED` at compile time.)
- `slime explain E0404 --json`: exit `0`, returns structured `summary`, `fix`, `failing`, and `fixed` recovery fields.

## Paired Size and Performance Measurements (Linux x86-64, `27485e45` vs `29a59b6d`)

| Metric | Base (`27485e45`) | Head (`29a59b6d`) | Delta | Budget |
| --- | ---: | ---: | ---: | --- |
| `compiler_bytes` | `39,042,656 B` | `39,122,520 B` | **`+79,864 B` (`+0.2046%`)** | `<= +1%` (PASS) |
| `hello.binary_bytes` | `4,816 B` | `4,816 B` | `0 B` (`0.00%`) | `<= +1%` (PASS) |
| `dispatch.binary_bytes` | `116,864 B` | `116,864 B` | `0 B` (`0.00%`) | `<= +1%` (PASS) |
| `shop.binary_bytes` | `153,872 B` | `153,872 B` | `0 B` (`0.00%`) | `<= +1%` (PASS) |
| `order_service.binary_bytes` | `288,616 B` | `288,616 B` | `0 B` (`0.00%`) | `<= +1%` (PASS) |
| `dispatch.cache_bytes` | `35,676 B` | `35,676 B` | `0 B` (`0.00%`) | `<= +1%` (PASS) |
| `shop.cache_bytes` | `54,866 B` | `54,866 B` | `0 B` (`0.00%`) | `<= +1%` (PASS) |
| `order_service.cache_bytes` | `190,062 B` | `190,062 B` | `0 B` (`0.00%`) | `<= +1%` (PASS) |

Single-run `ci_perf_guard.py` timings (note: `--min-timing-delta-ms 0` on a shared VM flags sub-millisecond OS jitter):
- `hello.check_ms`: `1.25 -> 1.62 ms` (`+0.37 ms`), `release_build_ms`: `154.84 -> 81.62 ms` (`-47.3%`)
- `dispatch.check_ms`: `12.45 -> 13.07 ms` (`+0.62 ms`), `release_build_ms`: `1812.63 -> 1040.13 ms` (`-42.6%`)
- `shop.check_ms`: `18.38 -> 18.10 ms` (`-1.5%`), `release_build_ms`: `1166.25 -> 1144.95 ms` (`-1.8%`)
- `order_service.check_ms`: `34.14 -> 32.02 ms` (`-6.2%`), `release_build_ms`: `2720.24 -> 2753.18 ms` (`+1.2%`)

30-block interleaved `check_ms` comparison (shared VM, base vs head alternating):
- `hello`: `base_med=1.22ms`, `head_med=1.13ms` (`-7.58%`), `min: 0.76 vs 0.83ms`
- `dispatch`: `base_med=12.96ms`, `head_med=12.97ms` (`+0.05%`), `min: 10.45 vs 10.15ms`
- `shop`: `base_med=16.56ms`, `head_med=16.87ms` (`+1.87%`), `min: 12.66 vs 13.25ms`
- `order_service`: `base_med=29.59ms`, `head_med=30.95ms` (`+4.63%`), `min: 24.76 vs 25.17ms`

Y01 made zero edits to lexer, parser, resolver, checker, or HIR/MIR hot paths; the `+4.63%` median on `order_service` (vs `-6.2%` in the earlier `ci_perf_guard.py` run) reflects shared-VM scheduling jitter rather than a compiler-path regression.

## Known Pre-Existing Issues (Out of Y01 Scope)

- `crates/slime-cli/tests/map_explain_e2e.rs::slime_explain_covers_all_compiler_codes_and_topics` and `slime-cli::explain::tests::catalog_covers_all_compiler_error_codes_and_examples_compile` already failed on untouched `feee0976` for **14 pre-existing uncataloged error codes**: `E0426`, `E_CONTRACT_MISMATCH`, `E_CONTRACT_TARGET`, `E_CONTRACT_UNDERAPPROX`, `E_CONTRACT_VERSION`, `E_GPU`, `E_INCONCLUSIVE_AMBIGUOUS_IDENTITY`, `E_INCONCLUSIVE_BROKEN_CAUSAL_EDGE`, `E_INCONCLUSIVE_CORRUPT`, `E_INCONCLUSIVE_FIDELITY_DOWNGRADE`, `E_INCONCLUSIVE_INCOMPATIBLE_VERSION`, `E_INCONCLUSIVE_MISSING_OBSERVATION`, `E_INCONCLUSIVE_OMITTED_DATA`, `E_INCONCLUSIVE_SAMPLED_ONLY`. Y01 preserved exact 149-code parity when migrating `ERROR_CATALOG` to `crates/slime-diagnostics/src/explain.rs` and did not introduce any new uncataloged codes.
- `site/examples.mjs` remains unchanged to avoid touching unrelated demo wiring; all 16 examples are mirrored in `onboarding/examples/*.slime` and indexed by `onboarding/catalog.json`.

## Round 2 Fixes (`#342` Blind Review)

All findings from `@y01-reviewer`'s Round 1 blind review (`#342`) were fixed with regressions:

1. **Verbatim book commands & exercise (`docs/book/`):**
   - `06-gpu-and-shipping.md`: updated native game build to `slime build my_game --target native --window --release --out dist_native` (`448,584 B` Mach-O) and size targets to `dist_web/my_game.wasm` (`15,729 B`) and `dist_lib/my_lib.wasm` (`298 B` raw / `234 B` gz-9). All commands executed verbatim.
   - `01-first-project.md`: clarified exercise updates `main` to call `add_scaled(3, 4, 5)` and `./dist/hello_slime` prints `35` to stdout with exit status `0` (verified verbatim: `CH01_STDOUT=35 EXIT=0`, `33,528 B` Mach-O).
2. **Locked-project exporter hardening & parity (`crates/slime-wasm/src/export.rs`):**
   - Rejected `"`, `\r`, `\n`, `\0`, `\` in `valid_rel_path` and `valid_semver_field`; applied `escape_toml` to every string written into `slime.toml` and `slime.lock`.
   - Matched `slime-pkg/src/trust.rs`: scanned `ItemKind::Trait` and `ItemKind::Extern` in addition to `Fn`/`Impl`/inline `Mod`.
   - Followed reachable local modules (`mod foo;` and non-`std` `use ...`) starting from `entry` so unimported files (e.g. `unused_helper.slime`) do not pollute `slime.lock` `capabilities`.
   - Verified via new unit test `export_rejects_toml_injection_and_matches_pkg_capability_rules` and real WASM export -> `slime check --locked --offline` (`tcap` and `uhelp`, both `0 errors`).
3. **Canonically formatted starters (`onboarding/starters/`):**
   - Ran `slime fmt` on `onboarding/starters/game/main.slime` and `onboarding/starters/service/src/main.slime` (all 4 starters pass `slime fmt --check`, now enforced in `y01_onboarding.rs`).
   - Updated the literal mutation anchor in `crates/slime-cli/tests/v007_proof_matrix_e2e.rs:451-454` to match the formatted `if first_stock >= 0i64 { ... }` block.
4. **Standalone VS Code SDK catalog fallback (`editors/vscode-slime/src/onboarding.js`, `extension.js`):**
   - Added `resolveExecutablePath` + `realpathSync` fallback to `<sdk>/share/slime/onboarding/catalog.json` when the extension is installed outside the repo in an empty workspace. Verified standalone copy with mock `<sdk>/bin/slime` + `<sdk>/share/slime/onboarding`.
5. **Polish & shared topics:**
   - `tools/build_book.mjs`: added `<ol><li>` ordered-list rendering (verified in `01-first-project.html`).
   - `docs/book/reference.md`: updated error catalog wording to `149 cataloged` (`14 additional compiler error codes are tracked separately as uncataloged`) and listed all 31 `std/*.slime` modules (then; updated to `56` `std/*.slime` modules and `253` cataloged codes in Round 3 below).
   - Moved `TopicEntry`, `TOPICS`, `find_topic_explanation`, `render_topic_explanation_json`, and `render_explain_list_json` into `crates/slime-diagnostics/src/explain.rs` and wired both `slime-cli` and `slime-wasm` (`engine.explain("ownership")` returns `kind: "topic"`).
   - Removed trailing whitespace in this README (`git diff --check 27485e45` clean).

### Round 2 Verification (macOS ARM64, `rustc 1.100.1`, `clang 23.1.8`, `node v26.15.1`)

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-cli --test y01_onboarding --test ticket04_editions --test v007_proof_matrix_e2e --test cli_e2e
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked --manifest-path crates/slime-wasm/Cargo.toml
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-diagnostics
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/build_playground.sh /tmp/y01-r2-site
node crates/slime-wasm/tests/node_smoke.mjs /tmp/y01-r2-site/engine/slime_wasm.wasm
node crates/slime-wasm/tests/verify_site.mjs /tmp/y01-r2-site
node tools/validate_editor.mjs
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check 27485e45
```

- `slime-cli`: `y01_onboarding` **5/5**, `ticket04_editions` **3/3**, `v007_proof_matrix_e2e` **1/1**, `cli_e2e` **18/18**
- `slime-wasm`: **14/14** (incl. `export_rejects_toml_injection_and_matches_pkg_capability_rules` and `ownership` topic lookup)
- `slime-diagnostics`: **17/17 + 9/9 + 7/7**
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings**
- `slime_wasm.wasm`: **`9,236,966 B` raw** (`2,330,564 B` gz-9 manifest / `2,336,002 B` gz-9 `node_smoke.mjs`)
- `node_smoke.mjs`: **PASS**; headless Chrome `verify_site.mjs`: **PASS** (`0` console/page/HTTP errors)
- Real WASM `explain("ownership")` -> `kind: "topic"`; real WASM `exportProject` (`trait_cap`, `unused_helper`) -> `slime check --locked --offline` **0 errors**
- `validate_editor.mjs`: **PASS**; `check_docs_codeblocks.sh`: **92/92**; `swarm.py verify`: **clean**; `git diff --check 27485e45`: **clean**

## Round 3 Closure (`dcf92ece` Follow-Up)

- **Shared example source sync:** Added zero-dependency `tools/sync_onboarding_examples.mjs` (`--check` / `--write`) to keep `site/examples.mjs` `source` fields single-sourced from `onboarding/examples/*.slime` and verify metadata parity (`label`, `entry`, `default_tab`, `summary`, ordering) against `onboarding/catalog.json`. Wired `--check` into `tools/build_playground.sh` and `crates/slime-cli/tests/y01_onboarding.rs`.
- **Error catalog (`L12` PR #202):** `eab1a63e` / `bb1f116c` closed the previously uncataloged codes in `crates/slime-diagnostics/src/explain.rs` (`149 + 14 -> 253` cataloged codes). Updated `docs/book/reference.md` to reflect `253` cataloged codes and all `56` `std/*.slime` modules (fixing `y01_onboarding::beginner_book_rust_blood_guides_and_reference_are_checked_in_ci`, which failed on `std.ordered_map`).
- **`guide` CLI golden:** Refreshed `crates/slime-cli/tests/golden/commands/guide/json.txt` to match the live `slime guide --list --json` output after `L12` updated section 9 to `56 Embedded Modules`.
- **External item still open:** The `>= 20` first-time developers user study (`user-study-protocol.md`) remains genuinely external and open.

## Open External Check (Human-Only Requirement)

- **At least 20 first-time developers** (`docs/v0.1.0/work/Y01.md` / `SCORECARD.md` `A23`): ready-to-run facilitator script, participant mix, zero-hint task list, and `results.csv` template prepared in [`user-study-protocol.md`](user-study-protocol.md). Remains **OPEN** (`--open` on accept) until run with 20 real external participants.

## Cleanup

- Disposable Boat sandbox `bx_uxfsk9wb` deleted (`bdop_efde229f0cdc44d79dc875793be7fceb`) and verified absent via `boat list` (`No sandboxes.`).
- Worktree `target/` and `crates/slime-wasm/target/` deleted after submission.
