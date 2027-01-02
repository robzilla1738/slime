# Helium-2 `prov-pkgs` Evidence (`Y11`, `X05`, `Y06`, `R12`, `Q06`, `K01`, `Y10`)

- Base commit: `64783de04ca17ac8e088f3db6b5e6654b0c8f2bc` (`origin/v0.1.0/integration`)
- Branch: `v0.1.0/fix/helium2-prov-pkgs`
- Compiler binary: shared `slime` built from `64783de0` (zero Cargo rebuilds of `slime`)
- Machine: `Darwin 27.3.0 arm64` (macOS), Python 3.15.3, Node v26.15.1, `pyarrow 26.0.1`
- Ownership: strictly scoped to `tools/s03_frontend/`, `packages/{scene_3d,dataframe,uri_path,ini_env,http_head,hal/drivers}/`, `apps/{notes,package_registry}/`, and this evidence file.

## Summary of Fixes

1. **P1 · Y11 (`tools/s03_frontend/{parser,checker}.py`, `tools/s03_frontend/conformance_report.json`):**
   - `parser.py`: retained tokens inside braced `use mod.sub.{A, B as C}` items (`AstItem.body_tokens`) instead of discarding them.
   - `checker.py`: added spec-declared builtins from `docs/spec/01-grammar-and-types.md` (`StrSpan`, `ByteSpan`, `StrSpan64`, `Owned`, `sign`, `div_rn`) to `BUILTIN_VALUES`, and deferred marking the moved RHS identifier in `let p = o` past its own token check (`skip_move_check_idx`) so valid moves pass while subsequent field/value uses and double-moves still fail with `E0407`.
   - Added regression tests in `tools/s03_frontend/tests/test_y11_use_and_move.py`.
2. **P1 · X05 (`packages/scene_3d/{transforms,geometry,scene,world,device}.mjs` + `.d.mts`):**
   - Added column-major `mat4` helpers (`mat4Identity`, `mat4IsValid`, `quatToMat4`, `mat4Mul`, `mat4Invert`, `mat4TransformPoint`, `mat4TransformDirection`, `mat4ExtractTranslation`, `mat4ExtractScale`, `mat4ExtractRotationQuat`) to `transforms.mjs`.
   - Wired `transforms.mjs` into `geometry.mjs` (`worldTriangles`, inverse-matrix ray `trace` preserving `t` under rotation + non-uniform scale, `closed` on compiled mesh), `scene.mjs` (`rotation`, `matrix`, and `transform` node support with invalid/singular rejection, hierarchical composition, and `"box" | "aabb" | "sphere" | "capsule" | "mesh"` pairwise collision detection including closed-mesh containment), `world.mjs` (`stepBody`, `skinPoint`), and `device.mjs` (`batch` matrix-only item fallback preserving the 10-float instance layout).
   - Added `packages/scene_3d/tests/x05_transforms_colliders.test.mjs`.
3. **P1 · Y06 (`packages/dataframe/src/{zstd,io,frame,lib}.slime`):**
   - Added pure-Slime safe RFC 8878 Zstandard frame decompressor `packages/dataframe/src/zstd.slime` (zero `trusted`, Raw/RLE/Compressed blocks, Raw/RLE/Compressed/Treeless Huffman literals with 1- and 4-stream decoding and direct/FSE weights, Predefined/RLE/FSE/Repeat sequence tables, repeat offsets, multi-frame concatenation, `max_out` memory cap, and XXH64 content-checksum verification).
   - Fixed a 1-line bit-direction bug found by real `pyarrow` testing in `BwdBits.peek_msb_padded` (`pos_from_end = i + 1`).
   - Added Parquet `DATA_PAGE_V2` (`page_type == 3`, `DataPageHeaderV2` field 8, uncompressed levels without 4-byte length prefix, `is_compressed` flag, `max_chunk_bytes` enforcement), codec `6` (`ZSTD`), boolean dictionary decoding (`PLAIN` bit-packed `DICTIONARY_PAGE` + `RLE_DICTIONARY`), and boolean `RLE` (`encoding == 3`, used by `pyarrow 26.0.1` in Parquet v2).
   - Fixed `push_i64_dec` in `packages/dataframe/src/frame.slime` trapping `IntegerOverflow` on negative `i64` values (caught by negative-`i64` `pyarrow` Zstd test).
   - Added `packages/dataframe/tests/test_y06_zstd_v2_booldict.py` and refreshed `packages/dataframe/tests/cli/slime.lock`.
4. **P1 · R12 (`apps/notes/src/main.slime`):**
   - Switched open and save paths from `win.event_text()` to `f.display_name()`.
   - Added `write_all_bytes(mut f: PickedFile, data: [u8]) -> bool` looping on partial `f.write()` (failing closed on `Err` or `Ok(0)` before completion) and wired it into save and `revoke_grants`.
   - Refreshed `apps/notes/slime.lock`.
5. **P2 · Q06 (`packages/{uri_path,ini_env,http_head}/src/lib.slime`, `packages/dataframe/examples/{orders_pkg,orders_service,pyhost_lib}`):**
   - `uri_path.is_safe_relative_path`: rejects Windows drive prefixes (`C:/foo`, `c:foo`) while keeping valid POSIX relative paths like `dir/file:1`.
   - `ini_env.parse_section`: rejects embedded `[`, `]`, `\n`, `\r`, `\0` (fixing `[a] [b]` and `[a[b]]`).
   - `http_head.parse_status_code`: requires `HTTP/<digits/dots> SP` before the status code (rejecting `" 200 OK"`, `"FOO/1.1 200 OK"`, `"HTTP/ 200 OK"`).
   - Added `test "..."` blocks to `orders_pkg`, `orders_service`, and `pyhost_lib`, and refreshed `orders_service/slime.lock` and `pyhost_lib/slime.lock`.
6. **P2 · K01 (`packages/hal/drivers/src/lib.slime`):**
   - `ina219_read` + `ina219_read_shunt_uv`: checks `OVF` (`b_buf[1] & 0x01`) and derives current/power from `SHUNT` (100 mOhm nominal) when calibration registers are zero while preserving calibrated readings.
   - `vl53l0x_read_mm`, `ads1115_read_ch0_uv`, `sx1276_tx_packet`: added bounded ready-poll loops (`VL53L0X_POLL_MAX = 16`, `ADS1115_POLL_MAX = 32`, `SX1276_POLL_MAX = 64`).
   - `ds18b20`: added `ds18b20_reset`, `ds18b20_write_byte`, `ds18b20_start_conversion` (`0xCC`/`0x44`), and `ds18b20_read_scratchpad` (`0xCC`/`0xBE` + 9 bytes + CRC).
   - `nrf24_rx_payload`: rejects empty `RX_P_NO` (`0x0E`), reads `CONFIG` (`0x00`) and `RPD` (`0x09`), and derives `rssi_dbm` (`-64` vs `-85`) and `crc_ok` (`CONFIG.EN_CRC`).
   - Added mock-bus unit test covering every path (preserving `packages/hal/sim` unchanged).
7. **P2 · Y10 (`apps/package_registry/server.slime`, `apps/package_registry/test_y10_endpoints.py`):**
   - Added `POST /v1/packages/publish`, `POST /v1/packages/<name>/<ver>/yank`, `POST /v1/keys/revoke`, and `GET /v1/mirror/sync` (with `?since=<seq>`), backed atomically by SQLite transactions (`begin_tx`/`commit`/`rollback`) so writes work even under `SLIME_GRANT_FS_RO=1`.
   - Verifies Ed25519 signatures via `std.crypto.{sha256, ed25519_verify}` matching `crates/slime-pkg/src/registry.rs` (`slime-pkg-sig-v1`, `slime-pkg-native-v1`, `slime-registry-yank-v1`, `slime-registry-revoke-v1`, optional `slime-registry-log-v1` checkpoint update), enforcing canonical lowercase names, safe versions/blob paths, ownership, key revocation, sequence continuity, hash-chain integrity, and `400/401/403/404/405/409` fail-closed responses.
   - Added `apps/package_registry/test_y10_endpoints.py` with a pure-Python RFC 8032 Ed25519 signer and offline tables-only restart verification; refreshed `apps/package_registry/slime.lock`.

## Verification Commands & Results

```sh
python3 -B tools/s03_frontend/run_conformance.py
# total_rows: 1095, matched_rows: 1095 (100.0%)
# works_accepted: 1042/1042, trap_accepted_statically: 35/35, static_refused_caught: 18/18, negative_controls_passed: 10/10, mismatch_count: 0

python3 -B -m unittest discover -s tools/s03_frontend/tests -v
# Ran 19 tests in 0.087s — OK

node --test packages/scene_3d/tests/import.test.mjs packages/scene_3d/tests/transforms.test.mjs packages/scene_3d/tests/x05_review.mjs packages/scene_3d/tests/x05_transforms_colliders.test.mjs
# tests 11, pass 11, fail 0

slime test packages/uri_path && slime test packages/ini_env && slime test packages/http_head
# uri_path: 1 passed; ini_env: 1 passed; http_head: 1 passed

slime test packages/hal/drivers && slime test packages/hal/sim
# hal_drivers: 2 passed; hal_sim: 3 passed

slime test apps/notes
# 5 passed; 0 failed

slime test packages/dataframe && slime test packages/scene_3d
# dataframe: 1 passed; scene_3d: 1 passed

slime test packages/dataframe/examples/orders_pkg && slime test packages/dataframe/examples/orders_service && slime test packages/dataframe/examples/pyhost_lib
# orders_pkg: 1 passed; orders_service: 1 passed; df_pyhost: 1 passed

slime check --locked apps/notes && slime check --locked apps/package_registry && slime check --locked packages/scene_3d && slime check --locked packages/dataframe/examples/orders_service && slime check --locked packages/dataframe/examples/pyhost_lib
# All 5: ok (0 errors, 0 lockfile warnings)

SLIME=<shared-slime> bash apps/package_registry/smoke.sh
# PASS (exit 0)

SLIME=<shared-slime> python3 apps/package_registry/test_y10_endpoints.py
# PASS Y10 package_registry publish/yank/revoke/mirror endpoints + fail-closed auth/sig/seq/offline restart

# Built packages/dataframe/tests/cli to a temporary directory (deleted on exit):
python3 packages/dataframe/tests/test_w2d_y06.py "$tmpbin/dataframe_cli"
# PASS exact-byte MemoryLimit (ck=2147, cv=1993, total=4140, spoof_cv0 rejected)
python3 packages/dataframe/tests/test_y06_zstd_v2_booldict.py "$tmpbin/dataframe_cli"
# PASS all 12 cases (v2_none_dict, v2_none_plain, v2_snappy_dict, v2_gzip_dict, v1_zstd_plain, v1_zstd_dict, v2_zstd_plain, v2_zstd_dict, v2_zstd_large_multipage, v2_zstd_large_dict, synthetic bool DICTIONARY_PAGE + RLE_DICTIONARY DATA_PAGE_V2, corrupt ZSTD rejected cleanly)
```

### `ecosystem_audit.py` Spot Check (9 modified packages)

| Package | `verify_ok` | `check_ok` | `test_ok` (`passed/blocks`) | `consumer_ok` | `trusted` | `extern_c` | `raw_ptr` |
| --- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| `packages/dataframe` | `True` | `True` | `True` (`1/1`) | `True` | `False` | `0` | `0` |
| `packages/dataframe/examples/orders_pkg` | `True` | `True` | `True` (`1/1`) | `True` | `False` | `0` | `0` |
| `packages/dataframe/examples/orders_service` | `True` | `True` | `True` (`1/1`) | `None` (bin) | `False` | `0` | `0` |
| `packages/dataframe/examples/pyhost_lib` | `True` | `True` | `True` (`1/1`) | `True` | `False` | `0` | `0` |
| `packages/uri_path` | `True` | `True` | `True` (`1/1`) | `True` | `False` | `0` | `0` |
| `packages/ini_env` | `True` | `True` | `True` (`1/1`) | `True` | `False` | `0` | `0` |
| `packages/http_head` | `True` | `True` | `True` (`1/1`) | `True` | `False` | `0` | `0` |
| `packages/hal/drivers` | `True` | `True` | `True` (`2/2`) | `True` | `False` | `0` | `0` |
| `packages/scene_3d` | `True` | `True` | `True` (`1/1`) | `True` | `False` | `0` | `0` |

## Remaining External / Out-of-Scope Notes

- `packages/scene_3d/tests/recovery.test.mjs` requires prebuilt `target/harbor/kit.json` and `target/harbor/scene_3d.wasm` (not in this worktree).
- `packages/hal/sim` was outside our ownership slice; `hal_sim` tests continue to pass (`3/3`), and mock `CONFIG`/`RPD` replies for `nrf24` live in `packages/hal/drivers`'s new mock-bus test.
- `packages/dataframe` SIMD/GPU execution, physical sensors/radios/displays, cross-OS GUI testing, and external registry hosting/keys remain outside this package/app fix slice.
- `git diff` scan confirmed zero personal home-directory paths.
