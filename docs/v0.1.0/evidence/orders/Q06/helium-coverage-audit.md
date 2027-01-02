# Q06 older-package coverage, oracle, compat, and bug audit

At `ff3f0ad0`, `ecosystem_audit.py --strict-trusted` passed all 308 manifests (300 top-level + 8 nested, 307 library imports, 630 in-package tests, 302 grant-free manifests / 296 top-level grant-free, `trusted_packages=1` for `packages/hal/mmio`, `trusted_unverified_self=[]`, `308/308` with `license`, `README.md`, and `slime` compat). However, scanning `bench/v008/packages/tests/` revealed **51** top-level packages (plus 6 nested manifests) with zero references in the independent harness suites.

- Failing TDD suite commit: `9683d922` (`bench/v008/packages/tests/test_helium_older_packages_audit.py`)
- Fix commit: `232494b5` (6 surgical fixes across non-overlapping packages; zero edits to `packages/media/`, `packages/tensor/`, `packages/hal/mmio/`, `crates/`, `std/`, or `runtime/`)

## Machine and tools

- macOS 27.3.1 (26C91) arm64
- Rust `1.100.1` (`20ddd0171 2026-11-25`)
- LLVM/Clang/LLD `23.1.8`
- Node `v26.15.1`
- Python `3.15.3`
- Slime CLI built from `ff3f0ad0` (debug profile, `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0`)

## Real bugs found and fixed in older packages (`232494b5`)

| Package | Location | Before (`ff3f0ad0`) | Fix (`232494b5`) | Verified |
| --- | --- | --- | --- | --- |
| `uri_path` | `packages/uri_path/src/lib.slime` | `is_safe_relative_path` returned `true` on NUL bytes (`a\0b`) and backslash traversal (`..\sec`) | Reject `0u8` and `92u8` bytes in relative paths | VM + Wasm32 (`0`, trap `0`) |
| `ini_env` | `packages/ini_env/src/lib.slime` | `parse_section("[   ]")` returned `Some("")` | Return `None` when trimmed section name is empty | VM + Wasm32 (`0`, trap `0`) |
| `http_head` | `packages/http_head/src/lib.slime` | `parse_status_code` accepted `"HTTP/1.1 2000 OK"`, `"HTTP/1.1 200XYZ"`, `"HTTP/1.1 099 OK"`, and `"HTTP/1.1 600 OK"` | Require SP or end-of-line after 3 digits and range `100..=599` (RFC 9112 §4) | VM + Wasm32 (`0`, trap `0`) |
| `diff_patch` | `packages/diff_patch/src/lib.slime` | `fnv1a_line` used checked `*` and trapped `IntegerOverflow` on every non-empty input | Use `.wrapping_mul(1099511628211u64)` | VM + Wasm32 (`0`, trap `0`) |
| `proto_wire` | `packages/proto_wire/src/lib.slime` | `encode_varint` (`v >= 256`) and `encode_fixed64` (`v >= 256`) trapped `IntegerOverflow` on unmasked `.to_u8()` | Mask with `& 127u64` in `encode_varint` and `& 255u64` in `encode_fixed64` | VM + Wasm32 (`0`, trap `0`) |
| `proto_wire` (review rework) | `packages/proto_wire/src/lib.slime:24-31` | `zigzag_encode_i64` used `((v << 1u32) ^ (v >> 63u32)).to_u64()`, which trapped `IntegerOverflow` on negative `v` in `[i64::MIN, -2^62 - 1]` (caught by `test_review_helium_q06.py` from `100c5ac8`) | Branch on `v < 0i64` using `0i64.wrapping_sub(v).wrapping_sub(1i64)` (matching `std/protobuf.slime:99-106`); confirmed `zigzag_decode_i64` handles `u64::MAX -> i64::MIN` without trapping | VM + JIT + native + Wasm32 (`0`, trap `0`) |
| `wal_frame` | `packages/wal_frame/src/lib.slime` | `decode_kv_frame` called `klen_u64.to_usize()` / `vlen_u64.to_usize()` before checking remaining bytes; crashed Wasm32 with `unreachable` on a valid-CRC 4 GiB length frame | Check `klen_u64` and `vlen_u64` against `(body_end - p3).to_u64()` before `.to_usize()` | VM + Wasm32 (`0`, trap `0`) |

Also audited `cbor_wire` (`5b ff..ff`, `bb 80..00`, indefinite `9f ff`) and `proto_wire::decode_len_delimited` (`u64::MAX` varint): both already bounds-checked before `.to_usize()` / `* 2u64` and pass in `test_02`.

## Coverage closed (`bench/v008/packages/tests/test_helium_older_packages_audit.py`)

- `test_01_all_300_top_level_packages_have_bench_test_coverage_and_metadata`: asserts `300` top-level + `8` nested manifests, `308/308` license/`slime`/README metadata, and **`0`** top-level packages unreferenced across `bench/v008/packages/tests/` (down from `51`).
- `test_02_wire_config_text_clients_oracles_and_four_engines`: separate consumer importing 15 older wire/config/text packages (`crc_hash`, `varint_wire`, `semver_ver`, `uri_path`, `ini_env`, `csv_table`, `http_head`, `diff_patch`, `uuid_ulid`, `toml_config`, `yaml_lite`, `cbor_wire`, `proto_wire`, `wal_frame`, `text_fuzzy`) against Python Castagnoli CRC-32C, FNV-1a 64, and Levenshtein DP oracles with seeded fuzz inputs across **VM, JIT, native, and Wasm32**.
- `test_03_algo_systems_geom_audio_and_remaining_older_clients`: exercises the remaining 36 uncovered older top-level packages plus 5 nested read-only manifests (`27` executed in a single consumer on VM + JIT, `db_sqlite`/`object_store` grant-escalation `E0221` denial + granted check, and `cluster`/`edge_science`/`ml`/`model_import`/`scan`/`tensor`/`web`/`df_pyhost`/`hal_core`/`hal_drivers`/`hal_sim`/`kernel_core` offline `pub`-symbol import checks).
- `test_04_semver_upgrade_and_downgrade_compat_native_and_web`: runs `slime upgrade-diff` across 8 older pure packages (`crc_hash`, `varint_wire`, `semver_ver`, `uri_path`, `ini_env`, `rate_limiter`, `geom_3d`, `dispatch_score`) on both `native` and `web` targets for unpinned patch (`exit 3`, `E0213`), `--repin` patch (`exit 0`, 0 errors), breaking rename (`exit 3`, `E0203`), and **downgrade** `0.1.1 -> 0.1.0` (`exit 3`, `E0203`).
- `test_05_regression_guards_for_discovered_bugs`: independent consumer regression guards for all 6 bugs above on VM and Wasm32 (`trap == 0`).

## Commands run

```sh
export SLIME_BIN="$CARGO_TARGET_DIR/debug/slime"
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME_BIN" --strict-trusted --json-out "$AUDIT_BEFORE"
python3 -B -m unittest -v bench/v008/packages/tests/test_helium_older_packages_audit.py
for p in uri_path ini_env http_head diff_patch proto_wire wal_frame; do
  "$SLIME_BIN" test "packages/$p" --offline --no-record --json
done
python3 -B -m unittest -v bench/v008/packages/tests/test_ecosystem_audit.py bench/v008/packages/tests/test_review_inventory300_docs.py
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME_BIN" --strict-trusted --json-out "$AUDIT_AFTER"
```

## Results

- Baseline audit (`ff3f0ad0`): `308/308` check/verify, `307/307` lib consumers, `305/305` test packages (`630` tests), `302` grant-free manifests, `trusted_unverified_self=[]`, `total_source_bytes=3,846,991`, `total_source_loc=86,337`, JSON SHA-256 `0dec0802ffcb75038f956321b65df1b3621162d4dc1ae253d530c516c5144870`.
- Post-fix audit (`232494b5`): `308/308` check/verify, `307/307` lib consumers, `305/305` test packages (`630` tests), `302` grant-free manifests, `trusted_unverified_self=[]`, `total_source_bytes=3,847,382` (`+391` B), `total_source_loc=86,348` (`+11` LOC), JSON SHA-256 `4f194afbfc067bf98205e88aeb8a6e0f86cfebbdba3158d17f29b5703695fe58`.
- Review rework (`test_review_helium_q06.py` from `100c5ac8` fast-forwarded untouched, `zigzag_encode_i64` fixed + boundary unit test added in `packages/proto_wire/src/lib.slime`):
  - Before fix: `test_review_helium_q06.py` **1/2** (`test_pre_existing_edge_observations_do_not_trap` failed with `vm trap IntegerOverflow (1): cast operand -1 out of range at proto_wire/src/lib.slime:25:5`).
  - After fix: `proto_wire` VM **3/3** (`11.749 ms`), JIT **3/3** (`152.697 ms`, `run_ms: 0.164`), 4-engine boundary parity (`0`, `-1`, `1`, `-2`, `2^62 - 1`, `-2^62`, `2^62`, `-2^62 - 1`, `i64::MAX`, `i64::MIN`, `u64::MAX`): `vm=0 jit=0 native=0 wasm=0 trap=0`, `test_review_helium_q06.py` **2/2 passed** (`16.255 s`, `OK:zigzag_i64_min`), `test_helium_older_packages_audit.py` **5/5 passed** (`66.224 s`).
  - Post-rework audit (`ecosystem_audit.py --strict-trusted`): `308/308` check/verify, `307/307` lib consumers, `305/305` test packages (`631` tests), `302` grant-free manifests, `trusted_packages=1`, `trusted_unverified_self=[]`, `total_source_bytes=3,848,277`, `total_source_loc=86,375`, JSON SHA-256 `00f9f5ad9e17f8a37f72a8482d9016a461db8ec2c6480852db24c3ffc45b956f`.
  - Non-blocking pre-existing edge observations logged by `test_review_helium_q06.py` remain noted: `uri_path::is_safe_relative_path` accepts Windows drive prefix `C:/foo`, `ini_env::parse_section` accepts `[a] [b]`, and `http_head::parse_status_code` accepts empty HTTP version `" 200 OK"`.
- `test_helium_older_packages_audit.py`: **5/5 passed** (`48.967 s`).
- Patched package tests (`uri_path`, `ini_env`, `http_head`, `diff_patch`, `proto_wire`, `wal_frame`): **8/8 passed**.
- `test_ecosystem_audit.py` + `test_review_inventory300_docs.py`: **6/6 passed** (`56.388 s`).

## Still open

- Five independently maintained external projects with permission and designated package maintainers remain outside-help items in `docs/v0.1.0/work/Q06.md`.
- Deep docs-only / dedicated fuzz-corpus campaigns and per-target growth/footprint qualification across all 300 packages (beyond the 15 four-engine wire/config/text packages, 27 VM/JIT clients, 2 grant checks, 12 import checks, and 8 upgrade/downgrade compat packages exercised here) remain open.
- `packages/hal/mmio` was verified read-only via `ecosystem_audit.py`; `packages/tensor` was verified read-only via offline import; `packages/media` was left untouched.
