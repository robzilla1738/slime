# Q06 · Build the ecosystem starter set

- **Work order:** `docs/v0.1.0/work/Q06.md`
- **Branch:** `v0.1.0/work/Q06-build-the-ecosystem-starter-set`
- **Base branch:** `v0.1.0/integration` (`db88cd26`)
- **Applicable scorecard rows:** `A01`, `A03`, `A07`, `A10`, `A17`, `A18`, `A19`, `A20`, `A21`, `A22`, `A23`, `A25`, `A26`, `A39`
- **Host / toolchain:** `Darwin 27.3.0 arm64`, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, `OpenSSL 4.1.1 1 Dec 2026`, `Python 3.15.3`, `slime 0.0.10` (debug binary sha256: `03c117625d7920ba07e550cc1c02c8d089f0e943fcf13d30847b3d02f58e4c4c`)
- **Scope:** 8 new `@no_alloc` grant-free packages under `packages/`, deterministic ecosystem auditor + unit/negative tests under `bench/v008/packages/`, and evidence under `docs/v0.1.0/evidence/orders/Q06/` (zero compiler, runtime, or workspace `Cargo.toml`/`Cargo.lock` edits).

## Deliverables

1. **Ecosystem expanded from 47 to 55 real versioned packages** (floor target: `>= 50`; excludes 2 test fixtures: `packages/media/tests/cli/slime.toml`, `packages/priority_queue/tests/invalid/slime.toml`).
   Added 8 standalone, zero-dependency, `@no_alloc`, grant-free, non-`trusted` Slime `0.5` libraries, each with `license = "MIT OR Apache-2.0"`, `slime = ">=0.0.10"`, `README.md` (docs, grants, maintainer policy, example), and self-tests:

   | Package | Domain | LOC | Bytes | Tests | Grant-free | Consumer probe symbol |
   | --- | --- | ---: | ---: | :---: | :---: | --- |
   | `packages/base32_rfc4648` | encoding / RFC 4648 | 171 | 7,145 | 1/1 | yes | `Quantum8` |
   | `packages/bit_set` | data structures | 89 | 2,948 | 1/1 | yes | `BitSet256` |
   | `packages/bloom_filter` | probabilistic data | 78 | 2,601 | 1/1 | yes | `Bloom256` |
   | `packages/cron_field` | scheduling / systems | 125 | 3,721 | 1/1 | yes | `CronField` |
   | `packages/fixed_q16` | numerics | 61 | 2,102 | 1/1 | yes | `Q16_ONE` |
   | `packages/ip_cidr` | networking | 57 | 2,083 | 1/1 | yes | `Ipv4Cidr` |
   | `packages/stats_online` | numerics / telemetry | 53 | 1,768 | 1/1 | yes | `OnlineStats` |
   | `packages/test_prng` | testing / PRNG | 94 | 2,805 | 1/1 | yes | `Rng` |

2. **Deterministic offline ecosystem auditor (`bench/v008/packages/ecosystem_audit.py` + `tests/test_ecosystem_audit.py`):**
   - Discovers every real `packages/**/slime.toml` (explicitly listing excluded `/tests/` fixtures).
   - Never fabricates missing `license`, `slime` compatibility range, or `README.md`.
   - Runs `slime check --offline`, `slime verify --json`, `slime test --offline --no-record --json` (for packages with `test` blocks), and an isolated temporary consumer package importing each library via local `path` dependency.
   - Verifies capability/trust escalation blocking (`E0221`) before re-probing with exact declared `capabilities` / `allow_trusted = true`.
   - Produces deterministic, path-sanitized [`catalog.json`](catalog.json) (`49,376 B`, zero host paths).

## Reproduction Commands

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo build --locked --offline -p slime-cli
export SLIME_BIN="$CARGO_TARGET_DIR/debug/slime"

# 1. Auditor unit & negative-control tests
SLIME_BIN="$SLIME_BIN" python3 -B -m unittest discover -s bench/v008/packages/tests -v

# 2. Full 55-package offline ecosystem audit
python3 -B bench/v008/packages/ecosystem_audit.py \
  --slime "$SLIME_BIN" \
  --json-out docs/v0.1.0/evidence/orders/Q06/catalog.json

# 3. Full offline upgrade/yank/restore/downgrade/tampering + C++17 & safe Rust foreign-host checks
python3 -B bench/v008/packages/verify.py "$SLIME_BIN"
```

## Observed Results

- **Auditor unit & negative controls (`test_ecosystem_audit.py`):** **5/5 ok** (`0.927s`)
  - Clean grant-free package passes and produces byte-identical JSON across runs (fixture excluded).
  - Unverified `trusted = true` package without tests/obligations fails `--strict-trusted` (and blocks ungranted consumer with `E0221`, then passes with `allow_trusted = true`).
  - Missing `license`, `slime` compatibility range, and `README.md` stay `null` / `false` (never fabricated).
  - Type-broken package fails both `check` and `consumer` audit (`exit 1`).
  - Fail-closed negative controls: non-JSON/failing `slime verify` sets `verify_ok=false` (`grant_free=false`, exit `1`); non-JSON `slime test` sets `test_ok=false` (exit `1`); commented `// @slime-obligation(...)` + failing test on `trusted = true` fails `trusted_self_verified`; list-form `capabilities = ["Net"]` is detected as non-grant-free.
- **55-package offline audit (`catalog.json`):**
  - `total_packages`: **55** (`excluded_fixtures`: **2**)
  - `check_passed`: **55 / 55** (`check_failed`: **0**)
  - `verify_passed`: **55 / 55** (`verify_failed`: **0**)
  - `lib_packages`: **55 / 55**, `consumer_passed`: **55 / 55** (`consumer_failed`: **0**)
  - `packages_with_tests`: **46 / 55**, `tests_passed_packages`: **46 / 46** (**93 tests executed, 0 failed**)
  - `grant_free_packages`: **51 / 55** (non-grant-free: `db_sqlite` `[Db]`, `object_store` `[Fs]`, `media` `[Fs, Process]`, `hal_mmio` `trusted = true`)
  - Escalation probes (`E0221` when ungranted): `db_sqlite` blocked=`true`, `object_store` blocked=`true`, `hal/mmio` blocked=`true`; `media` blocked=`false` on single-symbol probe (its `Fs`/`Process` uses live in sub-modules/CLI paths not pulled by that import).
  - `trusted_packages`: **1** (`packages/hal/mmio`, `extern_c_count = 2`, 0 in-package `test` blocks or `@slime-obligation` tags; exercised externally by `packages/hal/tools/qemu_proof.py`).
  - Existing metadata coverage (honestly un-fabricated): `with_license`: **8 / 55**, `with_slime_compat`: **8 / 55**, `with_readme`: **10 / 55**.
  - Total package source footprint: **1,089,860 B** / **29,243** non-blank LOC.
- **Full `bench/v008/packages/verify.py` (exit 0):**
  - **Foreign C++17 & safe Rust hosts** (`order_policy` + `dispatch_score` linked in one process; `Cargo.lock` sha256 `e1365b0d...`): `baseline` `4 2 3 7 1` -> `policy_body` `9 2 3 7 1` (`retainedCppObject: true`) -> `score_body` `9 2 3 11 1` (`retainedCppObject: true`) -> `policy_break` refused `["order_policy"]` -> `score_break` refused `["dispatch_score"]` -> `policy_revert` `4 2 3 11 1` -> `score_revert` `4 2 3 7 1`.
  - **`order_policy` / `slime_importer.wasm`:** `pinConflict: E0213`, `lockConflict: E0221`, `missing: E0202`, `tampering: E0221`, `freshAddRejected: true`, `signedRestore: true`, `regenerated: true`, bit-identical `artifact` `2af2183a...` and `lock` `c01414d9...`.
  - **`dispatch_score` / native `dispatch` server:** `pinConflict: E0213`, `lockConflict: E0221`, `missing: E0202`, `tampering: E0221`, `freshAddRejected: true`, `signedRestore: true`, `regenerated: true`, bit-identical `artifact` `0b54f4e7...` and `lock` `319b55c8...`.

## Before / After & Failing Controls

- **Before (`db88cd26`):** 47 real packages under `packages/` (below the 50-package floor) and no automated cross-package offline consumer/trust/grant auditor.
- **Round 2 review fixes (`#169`, `helium-cedar`):**
  - `cron_field`: replaced `cur > hi - step` (underflow when `step > hi`) with `step > hi - cur`, plus regression assertions for `add_step(0, 5, 10)` and `add_wildcard(100)`.
  - `ecosystem_audit.py`: fail closed on `slime verify --json` errors/non-JSON (`verify_ok=false`, `grant_free=false`, exit `1`) and non-JSON `slime test --json` (`test_ok=false`, exit `1`); rely on compiler-verified `verify_obligations` instead of raw-line comment regex and reject failing tests on `trusted = true`; handle list-form `grants`/`capabilities` in manifest root and `[package]`; expand `EFFECT_TOKENS` with `Http`, `Ws`, `Audio`, `Gpu`, `Console`, `Desktop`.
- **First-run failures caught & fixed:**
  - `base32_rfc4648`: single-line nested `if ... { ... } stmt` rejected (`E0101`) -> formatted onto separate lines.
  - `cron_field`: Law of Exclusivity `E0404` on `self.add_step(self.min_val, self.max_val, step)` -> bound `lo`/`hi` temporaries first.
  - First audit pass reported `4` consumer failures (`db_sqlite`, `object_store`, `hal/mmio` properly enforcing `E0221` when ungranted; `web` re-exporting via `pub use` without a direct `pub fn`; `stream_parser` keeping root `lib.slime`). Updating the auditor to recognize root `lib.slime`, `pub use` re-exports, and verify `E0221` before granting declared caps/trust brought consumer checks to **55 / 55**.

## Still Open / Missed Targets (Honest Status)

- **External checks (`OWNER-LIST.md`):**
  - `people: five projects owned by other people, with their permission`
  - `people: maintainers for the packages that need one`
- **Raised bar (`Q06.md` — requires `--missed` + `--second` at acceptance):**
  - Package count is **55 / 300** (51 / 200 grant-free).
  - Full three-agent check (author + attacker + docs-only user) across every claimed target, fuzzing, and growth tests have not been run for all 55 (let alone 300) packages.
  - **47 pre-existing packages** still lack `[package] license`, `[package] slime` compatibility range, and **45** lack `README.md` (deliberately not fabricated or bulk-modified outside claimed scope); **9** pre-existing packages have 0 in-package `test` blocks (`bootstrap_tools`, `dsp_ring`, `game_sdk`, `hal/drivers`, `hal/mmio`, `media`, `scene_3d`, `stream_parser`, `ui_kit`).
  - `packages/hal/mmio` (`trusted = true`) has 0 in-package `test` blocks or `@slime-obligation` tags (covered externally by `packages/hal/tools/qemu_proof.py`).
  - **Platform:** verified on macOS ARM64 only (`Linux`/`Windows` CI runs not yet linked here).
  - **Scorecard rows:** `A01`, `A03`, `A07`, `A10`, `A17`, `A18`, `A19`, `A20`, `A21`, `A22`, `A23`, `A25`, `A26`, `A39` remain open at the repository campaign level.
