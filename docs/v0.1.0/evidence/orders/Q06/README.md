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

## Wave 1I Addendum (55 In-Scope Packages Completeness)

- **Branch:** `v0.1.0/feat/w1i-q06-packages-q02-everyday` (base `9d753c4b`)
- **Compiler:** release `slime 0.0.10` (SHA-256 `d9be0000fb53ed2b3c9ddb5773f10d3ece380a071e11eb8b0222fa21d3fa86b8`)
- **Excluded (other wave ownership):** `packages/{ml,model_import,tensor,cluster,media,dataframe,scene_3d,kernel}/`

### Changes applied across all 55 in-scope packages

1. **Manifest metadata (`slime.toml`):** added missing `license = "MIT OR Apache-2.0"` and `slime = ">=0.0.10"` across all 47 pre-existing packages missing them (`slime = ">=0.1.0"` is rejected with `E0201` because the current compiler reports `0.0.10`; `>=0.0.10` matches the 8 Q06 starter packages).
2. **Documentation (`README.md`):** added concise, truthful `README.md` files for all 46 packages missing one (summary, version/edition, license, compatibility range, dependencies, grants/effects, trust boundary, public API, test count, and runnable `sh` verification commands). Updated `packages/game_sdk/README.md` test count after adding its `src/lib.slime` test block.
3. **Runnable self-tests (`src/lib.slime` / `lib.slime`) & safety obligations:**
   - `packages/bootstrap_tools`: 3/3 passed (`analyze_cfg` outer + nested loops, `format_bytes`, `read_manifest` / `package_profile` valid + bad edition `15`).
   - `packages/dsp_ring`: 2/2 passed (`Ring` wrap/FIFO, `sum_array`, `delay_line_sum`, `biquad_step`, `run_dsp_kernel() == 2950`).
   - `packages/hal/drivers`: 1/1 passed (`bme280_compensate`, `ds18b20_decode_scratchpad` valid/bad-len/bad-crc, `sx1276_frf`, `ssd1306_info`/`set_pixel`, `st7735_info`).
   - `packages/hal/mmio` (`trusted = true`): 1/1 passed (null/alignment contract check; physical register dereference remains in `packages/hal/tools/qemu_proof.py`) plus 5 `@slime-obligation(...)` tags (`src/lib.slime` + `slime_mmio.h`, compiler reports `total_obligations = 5`, `total_extern_c = 2`, `total_trusted_packages = 1`).
   - `packages/stream_parser`: 1/1 passed (`count_events` split vs unsplit parity + invalid JSON returns `0`).
   - `packages/ui_kit`: 4/4 passed (`ui_words`/`ui_init`, easing/spring reduced motion, chart builders & form validation, packed search & replay journal tamper rejection).
   - `packages/edge_science` & `packages/game_sdk`: added 1/1 `src/lib.slime` test block each because `slime test <pkg>` executes `src/lib.slime` tests directly (previously both reported `executed: 0` in `ecosystem_audit.py` despite having `tests/*.slime` sub-packages).
4. **Lockfiles (`slime.lock`):** refreshed all 12 in-scope locked packages via `slime build --lib --offline --out <tmp>` and verified every one passes `slime check --locked --offline` (`0` errors).

### Verification (`ecosystem_audit.py --strict-trusted`)

- **In-scope packages (`55 / 55`):** `IN_SCOPE_ISSUES: 0` (`55/55` license, `55/55` slime compat, `55/55` README, `55/55` `check_ok`, `55/55` `verify_ok`, `55/55` `consumer_ok`, `55/55` `test_ok`, `trusted_unverified_self: []`).
- **Whole `packages/` tree (`66` packages, `12` excluded fixtures):** `check_passed = 66/66`, `verify_passed = 66/66`, `consumer_passed = 65/65`, `packages_with_tests = 60`, `tests_passed_packages = 56/60`, `total_tests_executed = 113`, `grant_free_packages = 60`, `with_license = 55`, `with_slime_compat = 55`, `with_readme = 61`, `trusted_unverified_self = []`.
- **Remaining out-of-scope audit failures (4):** `packages/cluster`, `packages/ml`, `packages/model_import`, `packages/tensor` (owned by other waves; untouched here).
- **Pre-existing warning noted:** `packages/stream_parser/slime.toml` has no `edition` field and defaults to `0.4`.

## Wave 2F Addendum — Final 5 In-Scope Packages (`ml`, `model_import`, `tensor`, `cluster`, `kernel_core`)

- **Branch:** `v0.1.0/feat/w2f-q06-final5-m03-coreml` (base `c30a8be7`)
- **Changes applied strictly within Wave 2F ownership:**
  1. **`slime.toml` metadata:** added `license = "MIT OR Apache-2.0"` and `slime = ">=0.0.10"` to `packages/ml`, `packages/model_import`, `packages/tensor`, `packages/cluster`, and `packages/kernel/core` (preserving `edition = "0.5"` on `kernel_core`).
  2. **Documentation:** added `packages/kernel/core/README.md` and documented `packages/tensor/examples/native_metal_bridge/` in `packages/tensor/README.md` (no `slime.toml` added under `examples/` so `ecosystem_audit.py` discovery is unaffected).
  3. **Inline self-tests (`src/lib.slime`):** added runnable `test "..."` blocks to `packages/ml` (SHA-256 vector, f32 LE encoding, exact-mode chip routing), `packages/model_import` (`decode_f16_le` + `imported_linear_relu_forward`), `packages/tensor` (`StaticVec.dot`, `StaticMat.matvec`, `TensorLayout` aliasing), and `packages/cluster` (`validate_edges`, `encode_header`/`decode_header`, `EffectLog`, `all_reduce_sum_f64`). `packages/kernel/core` already had 3 inline self-tests.
  4. **Lockfile:** refreshed `packages/kernel/core/slime.lock` via `slime build packages/kernel/core --lib --offline --out <tmp>` and verified `slime check packages/kernel/core --locked --offline` exits `0` (`0 errors`).
- **Exact commands:**
```sh
slime build packages/kernel/core --lib --offline --out /tmp/slime-w2f-kcore
slime check packages/kernel/core --locked --offline
python3 -B bench/v008/packages/ecosystem_audit.py --repo "$PWD" --slime "$SLIME" --strict-trusted --json-out /tmp/slime-w2f-q06-audit.json
```
- **Per-package results (all 5 clean):**

| Package | Edition | License | Slime Compat | README | Check | Verify | Consumer | Tests | Grant-Free |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `packages/ml` | `2026` | `MIT OR Apache-2.0` | `>=0.0.10` | yes | ok | ok | ok | `1/1` (`7/7` VM & JIT suite) | yes |
| `packages/model_import` | `2026` | `MIT OR Apache-2.0` | `>=0.0.10` | yes | ok | ok | ok | `1/1` (`5/5` VM & JIT suite) | yes |
| `packages/tensor` | `2026` | `MIT OR Apache-2.0` | `>=0.0.10` | yes | ok | ok | ok | `1/1` (`6/6` VM & JIT suite) | yes |
| `packages/cluster` | `2026` | `MIT OR Apache-2.0` | `>=0.0.10` | yes | ok | ok | ok | `1/1` (`3/3` VM & JIT suite) | yes |
| `packages/kernel/core` | `0.5` | `MIT OR Apache-2.0` | `>=0.0.10` | yes | ok (`--locked`) | ok | ok | `3/3` | yes |

- **Whole `packages/` audit summary (`ecosystem_audit.py --strict-trusted`):**
  - `check_passed = 66/66` (`check_failed = 0`), `verify_passed = 66/66` (`verify_failed = 0`), `consumer_passed = 65/65` (`consumer_failed = 0`), `packages_with_tests = 61`, `tests_passed_packages = 61/61` (`tests_failed_packages = 0`, `total_tests_executed = 118`), `grant_free_packages = 60`, `trusted_packages = 1`, `trusted_unverified_self = []`, `excluded_fixtures = 13`.
  - `with_license = 60/66`, `with_slime_compat = 60/66`, `with_readme = 62/66`.
  - **Remaining non-Wave-2F metadata gaps (out of scope — owned by other waves):**
    - No `license` / `slime`: `packages/dataframe`, `packages/dataframe/examples/orders_pkg`, `packages/dataframe/examples/orders_service`, `packages/dataframe/examples/pyhost_lib`, `packages/media`, `packages/scene_3d` (6).
    - No `README.md`: `packages/dataframe`, `packages/dataframe/examples/orders_pkg`, `packages/dataframe/examples/orders_service`, `packages/dataframe/examples/pyhost_lib` (4).
    - No inline `test` blocks: `packages/dataframe`, `packages/dataframe/examples/orders_pkg`, `packages/dataframe/examples/orders_service`, `packages/dataframe/examples/pyhost_lib`, `packages/media` (5).

## Wave 2D Addendum (`dataframe`, `media`, `scene_3d`, and `dataframe/examples/*`)

- **Branch:** `v0.1.0/feat/w2d-d09-y06-q06` (base `da1b269d`, macOS `arm64`, `slime 0.0.10`).
- **Scope:** the 6 Wave 2D packages (`packages/dataframe`, `packages/media`, `packages/scene_3d`, `packages/dataframe/examples/orders_pkg`, `packages/dataframe/examples/orders_service`, `packages/dataframe/examples/pyhost_lib`).

### Changes

- Added `license = "MIT OR Apache-2.0"` and `slime = ">=0.0.10"` to all 6 `slime.toml` manifests.
- Added truthful `README.md` files for `packages/dataframe` and `packages/dataframe/examples/{orders_pkg,orders_service,pyhost_lib}` (retained existing `packages/media/README.md` and `packages/scene_3d/README.md`).
- Added runnable `src/lib.slime` self-tests to `packages/media` (`1/1` passed) and `packages/dataframe` (`1/1` passed); `packages/scene_3d` already passes `1/1`.
- Refreshed lockfiles (`packages/media/tests/cli/slime.lock`, `packages/dataframe/tests/cli/slime.lock`, `packages/dataframe/examples/orders_service/slime.lock`, `packages/dataframe/examples/pyhost_lib/slime.lock`, `packages/scene_3d/slime.lock`); all pass `slime check --locked --offline` (`0 errors`).

### Verification (`ecosystem_audit.py --strict-trusted`)

- `check_passed = 66/66`, `verify_passed = 66/66`, `consumer_passed = 65/65`, `trusted_unverified_self = []`.
- `with_license = 61`, `with_slime_compat = 61`, `with_readme = 65`, `packages_with_tests = 63`, `tests_passed_packages = 59`, `total_tests_executed = 116`.
- Remaining `4` test failures (`cluster`, `ml`, `model_import`, `tensor`) and `5` missing-metadata packages (`cluster`, `ml`, `model_import`, `tensor`, `kernel`) are outside Wave 2D ownership (handled separately in Wave 2F).

## Wave 4H Addendum (15 New Zero-Grant Everyday Packages)

- **Branch:** `v0.1.0/feat/w4h-q06-ecosystem-15` (base `eb366bff0c96`, macOS `arm64`, `slime 0.0.10`, zero compiler/runtime changes, zero Cargo deps).
- **Scope:** 15 new standalone, zero-grant, zero-`trusted`, pure safe Slime `0.5` libraries (`@no_alloc`, caller-owned buffers, `license = "MIT OR Apache-2.0"`, `slime = ">=0.0.10"`, truthful `README.md`, runnable self-tests, and separate consumer probes), plus regenerated `docs/spec/00-overview.md`, `docs/spec/generated/{facts.json,stdlib-and-packages.md}`, and `docs/book/offline-help.html` (`packages: 58 -> 73` top-level manifests; `ecosystem_audit.py`: `66 -> 81` packages).

| Package | LOC | Bytes | Tests | Consumer probe symbol | Grant-free |
| --- | ---: | ---: | :---: | --- | :---: |
| `packages/cbor_wire` | `197` | `8,045` | `2/2` | `CborError` | `yes` |
| `packages/datetime_tz` | `191` | `7,419` | `2/2` | `DateError` | `yes` |
| `packages/decimal_money` | `159` | `6,139` | `2/2` | `MoneyError` | `yes` |
| `packages/diff_patch` | `114` | `4,053` | `2/2` | `DiffError` | `yes` |
| `packages/graph_algo` | `179` | `7,010` | `2/2` | `GraphError` | `yes` |
| `packages/jwt_jose` | `264` | `11,582` | `2/2` | `JwtError` | `yes` |
| `packages/markdown_ast` | `206` | `8,930` | `2/2` | `MdError` | `yes` |
| `packages/proto_wire` | `167` | `6,569` | `2/2` | `WIRE_VARINT` | `yes` |
| `packages/regex_nfa` | `334` | `11,715` | `2/2` | `RegexError` | `yes` |
| `packages/tar_zip` | `126` | `4,956` | `2/2` | `TarError` | `yes` |
| `packages/template_engine` | `163` | `6,643` | `2/2` | `TemplateError` | `yes` |
| `packages/toml_config` | `319` | `10,900` | `2/2` | `TomlError` | `yes` |
| `packages/uuid_ulid` | `230` | `7,239` | `2/2` | `IdError` | `yes` |
| `packages/xml_html` | `192` | `7,948` | `2/2` | `XmlError` | `yes` |
| `packages/yaml_lite` | `260` | `9,091` | `2/2` | `YamlError` | `yes` |

### Highlights & Negative Controls

- `toml_config`: tables, dotted keys, escapes, `i64` with `_`, bools, inline arrays; rejects unterminated strings, `1__2`, and unclosed `[bad`.
- `yaml_lite`: nested indentation, sequences, comments, scalar classification; rejects tabs, odd indents, and anchor/alias/tag bombs (`&`, `*`, `!`).
- `cbor_wire`: RFC 8949 major types 0–7 canonical encoding; rejects overlong lengths, indefinite lengths, truncation, and depth bombs.
- `proto_wire`: varint, zig-zag `sint64`, fixed32/64, length-delimited, unknown-field skipping; rejects field `0` and 10-byte overflowing varints.
- `regex_nfa`: linear-time Thompson NFA (`O(|pat| * |text|)`) with classes, alternation, groups, anchors, quantifiers; proven zero backtracking on `^(a+)+$`.
- `uuid_ulid`: RFC 9562 UUID v4/v7 & Crockford Base32 ULID round-trips and timestamp extraction; rejects malformed UUID and overflowing ULID.
- `datetime_tz`: Howard Hinnant `days_from_civil`/`civil_from_days`, leap years, day-of-week, RFC 3339 offsets; rejects `2023-02-29` and `+25:00`.
- `decimal_money`: overflow-checked fixed-scale arithmetic, half-even banker's rounding, penny-preserving allocation; rejects currency mismatch and div-by-zero.
- `xml_html`: streaming tags, attributes, comments, CDATA, entity decoding (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, `&#dec;`, `&#xhex;`); enforces `max_depth` and rejects unterminated comments.
- `template_engine`: auto-escaping `{{var}}`, raw `{{{raw}}}`, `{{#if}}`/`{{^if}}` sections; rejects unclosed tags/sections.
- `jwt_jose`: pure-Slime FIPS 180-4 SHA-256 (`"abc"` vector `ba7816bf...ad`), RFC 2104 HMAC-SHA256, Base64url, constant-time `ct_eq_32`, `exp`/`nbf` validation; rejects wrong secret and `alg: "none"` forgery.
- `tar_zip`: POSIX ustar `.tar` header writer/reader with checksum verification; rejects `..`, `/etc/passwd`, `\`, symlinks, and corrupted checksums.
- `graph_algo`: BFS, Kahn topological sort (cycle detection), Dijkstra, iterative Tarjan SCC.
- `diff_patch`: bounded LCS edit script generator & verified patch applier; rejects mismatched context on stale base.
- `markdown_ast`: headings, lists, bold/italic, code spans, fenced blocks, paren-balanced `[label](url)` links; escapes HTML and sanitizes `javascript:`/`vbscript:`/`data:` URLs.

### Verification (`ecosystem_audit.py --strict-trusted`)

- **`total_packages = 81`** (`check_passed = 81/81`, `verify_passed = 81/81`, `consumer_passed = 80/80`, `packages_with_tests = 78`, `tests_passed_packages = 78/78`, `tests_failed_packages = 0`, `total_tests_executed = 151`, `grant_free_packages = 75`, `trusted_packages = 1`, `trusted_unverified_self = []`, `with_license = 81/81`, `with_readme = 81/81`, `with_slime_compat = 81/81`, `excluded_fixtures = 13`).
- `total_source_bytes = 2,026,065`, `total_source_loc = 52,114`.
- `tools/spec_facts.py --check`: **OK** (`packages=73`); `tools/tests/test_spec_facts.py`: **9/9 OK**; `tools/q05/build_offline_help.py --check`: **OK** (`173,750 bytes, 20 offline sections`).
- **Honest open items:** raised-bar `300` packages and `5` independently maintained external projects remain open.

## Ten bounded wire libraries

At `5021b2a8` the hex control passed and all ten new dependencies were absent.
Commit `fb098542` adds ASCII85, Base45, Base58, COBS, DNS host names,
netstrings, PackBits, percent encoding, SLIP and UTF-16LE. These libraries
use caller buffers, declare no grants or external dependencies, and contain
no trusted code. Commit `52d740fc` raises the two Q09 manifest counts
after both independently discovered 91 instead of 81.

Darwin 27.3 arm64, Python 3.15, Slime 0.0.10 built from `34fcce2f`.
Set SLIME_BIN to the absolute path of the optimized compiler.

```sh
python3 -B bench/v008/packages/tests/test_wire_consumers.py -v
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME_BIN" --strict-trusted
python3 -B tools/spec_facts.py --check
python3 -B tools/q05/build_offline_help.py --check
python3 -B bench/v010/q09/tests/test_q09_rehearsal.py Q09RehearsalTests.test_dependency_and_license_inventory_complete
python3 -B bench/v010/q09/tests/test_review_spruce_q09_adversarial.py ReviewSpruceQ09AdversarialTests.test_inventory_accuracy_and_no_personal_paths
```

All ten consumers executed three tests each, plus one hex control in a
separate project, in 0.155 s total. Each consumer checks exact bytes and
capacities, rejection, its README example and a seeded arbitrary-input
decoder probe. Package tests replay increasing lengths. The ten sources
including 14 tests occupy 29,351 bytes. Both inventory checks passed.
Generated facts list 83 packages. Offline help is 174,605 bytes.

The broader audit checked and verified 91 manifests, with 90 import probes,
85 grant-free entries and 167 tests across 88 entries. Some manifests are
nested examples. Imports alone do not establish useful consumption.
Independent attacks, docs-only third-party programs, compatibility and
downgrade testing across targets, the full 300 useful packages including
200 grant-free, maintainers and five permitted external projects remain open.

## Data structures, indexing and streaming search

At `92bf5c34` all ten new consumer examples failed with missing manifests
while the COBS client passed. At `1dfd376c` all eleven separate offline
clients execute the documented assertions. The two Q09 inventory checks
each independently discovered 101 manifests instead of 91 before their
exact expected counts were raised in `eb269370`.

Darwin 27.3 arm64, Python 3.15, Slime 0.0.10 from `34fcce2f`. Set
SLIME_BIN to the absolute path of the optimized compiler.

```sh
python3 -B bench/v008/packages/tests/test_structure_consumers.py -v
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME_BIN" --strict-trusted
python3 -B tools/spec_facts.py --check
python3 -B tools/q05/build_offline_help.py --check
python3 -B bench/v010/q09/tests/test_q09_rehearsal.py Q09RehearsalTests.test_dependency_and_license_inventory_complete
python3 -B bench/v010/q09/tests/test_review_spruce_q09_adversarial.py ReviewSpruceQ09AdversarialTests.test_inventory_accuracy_and_no_personal_paths
```

The downstream cases took 0.113 s. The ten new sources total 26,790 bytes.
They include 20 tests covering invalid state and growth, all field widths
and alignments through 64 bits, stable duplicate keys, 720 permutations,
overlapping matches across chunks, all ranges of a 31-item tree, forest
cycles, repeated wraparound and comparison to an independent bitmap.

All 101 manifests check and verify. There are 100 library import probes,
95 grant-free entries and 187 tests in 98 entries. Generated facts list
93 packages. Offline help is 175,398 bytes. These counts include examples
and are not a qualification tally. Full three-agent proof, broader fuzzing,
cross-target and downgrade validation, the 300/200 package goals and
external maintainer and project evidence remain open.

### Independent return on prefix overflow

At `0c59362e` the first two Fenwick tests passed, but querying an interval
after a prefix larger than u64 failed. An interval query now accumulates
only covered nodes and subtracts excluded entries inside its leftmost node.
The ten-library source size above is for the initial batch.

```sh
"$SLIME_BIN" test packages/fenwick_tree --offline --no-record
"$SLIME_BIN" test packages/fenwick_tree --offline --no-record --backend jit
```

All three tests passed on VM (38 ms) and JIT (17 ms including compilation).
They check every nonempty interval of a 113-element series, an empty query,
a partial node, a failed update and genuine result overflow.
