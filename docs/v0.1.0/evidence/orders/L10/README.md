# L10 Evidence · Standardize streaming and data exchange

## Summary

Work order **L10** standardizes freestanding and capability-gated byte streams, separates bytes / Unicode scalar values / extended grapheme clusters, enforces explicit borrowing (`from src`), owned escape, resource bounds, and exact error locations, and adds portable codecs covering JSON/NDJSON, CSV, binary Wire, compression, TOML, YAML, XML, MessagePack, Protobuf, tar, ZIP, Arrow IPC, and Parquet.

All 11 new `std/` modules and 6 upgraded `std/` modules pass VM, JIT, and native parity checks, real OS-mode `File`/`TcpStream`/`Chan` streaming checks, independent Python 3 decoder interop (`tomllib`, `yaml.safe_load`, `xml.etree.ElementTree`, `tarfile`, `zipfile` DEFLATE method 8, `zlib`, `gzip`, `pyarrow.ipc`, `pyarrow.parquet`, `json`, `csv`, plus spec-exact MessagePack and Protobuf wire checks), fuzz-hardened overflow/narrowing-cast safety, and `packages/stream_parser/slime.lock` refresh.

## Revisions & Environment

- Branch: `v0.1.0/work/L10-standardize-streaming-and-data-exchange`
- Original base: `115b7d6b5167255850054f6a1a7a45606ee33da4`
- Merged `origin/v0.1.0/integration`: `03bd65e1c133f176158508e2a5a7609de8100ef7` (`D03`, `G01`, `S03`; verified & benchmarked here), then fast-forwarded/merged `9f261b4d6aadb4eaab2bdeeb6ee8c1064a4d0e7e` (`G04`, JS/web runtime only, zero Rust/`std/` overlap)
- Proof-first commit: `edef09f294afaa13eac90a7c43baeb44cbe07974`
- Machine: Apple M5 Max (`Darwin 27.3.0 arm64`)
- Toolchain: `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, `Python 3.15.3` (`pyarrow 26.0.1`, `pyyaml 6.0.4`), `node v26.15.1`
- Strictly disjoint from active orders (`D03`, `L08`, `S03`, `G01`, `L13`, `G02`, `G04`, `G05`, `D07`); `std/iter.slime`, `derive.rs`, `comptime*.rs`, `crates/slime-cli/src/commands/*`, `slime-io`, `runtime/`, and `tools/ci_perf_baseline.json` were untouched.

## Proof-First Controls & Gaps (`edef09f294afaa13eac90a7c43baeb44cbe07974`)

Against unmodified base `115b7d6b5167255850054f6a1a7a45606ee33da4`:

```bash
cargo test --locked --offline -p slime-cli --test l10_proof_first
cargo test --locked --offline -p slime-cli --test reproducible_locks
```

- `l10_proof_first`: **2 passed; 7 failed** (controls `control_existing_utf8_json_csv_wire_pass` and `control_serde_basic_roundtrip_pass` passed; all 7 L10 gap tests failed as expected).
- `reproducible_locks`: **0 passed; 1 failed** on `packages/stream_parser` (`E0221`: locked `675da7332a1e30c85b6f8522d708ac805162a4117b8969b43aadd6eb8cd53a61` vs resolved drift on `std/`).

## Deliverables

- **New `std/` modules (11; `ALL_MODULES`: 43 -> 54):**
  - `std/stream.slime` (`Freestanding`, `@no_alloc`): `StreamIoError`, `ByteSpan`, `ByteReader`/`ByteWriter`, `SliceReader`/`SliceWriter`, `RingByteChannel` (max 4096 B, backpressure `WouldBlock`).
  - `std/io_stream.slime` (`Network`): `VecWriter`, `FileReader` (`SLIME_FS_OPEN_READ = 1u32`), `FileWriter` (`SLIME_FS_OPEN_WRITE | SLIME_FS_OPEN_CREATE | SLIME_FS_OPEN_TRUNCATE = 14u32`), `TcpByteStream` (explicit `deadline_ns`), `ChanByteStream.new(ch, max_chunk_bytes)`.
  - `std/toml.slime`, `std/yaml.slime`, `std/xml.slime` (`Collections`): bounded parsers with `(byte_offset, line, column)` errors, duplicate-key/tab-indent/alias-bomb/DTD-bomb/tag-mismatch/duplicate-attr rejections, and `comptime for f in T.fields` encoders.
  - `std/msgpack.slime`, `std/protobuf.slime`, `std/tar.slime` (`TextData`, `@no_alloc`): borrowed spans, strict UTF-8, `0xc1` / field-0 / wire-type / varint-overflow / bad-checksum / path-traversal rejections, `comptime for f in T.fields` struct codecs for MessagePack and Protobuf.
  - `std/zip.slime` (`Collections`): LFH/CD/EOCD reader, STORE (0) & DEFLATE (8, stored/fixed/dynamic Huffman) extraction, CRC-32, zip-bomb ratio/entry/total limits, path-traversal rejection, STORE writer.
  - `std/arrow.slime`, `std/parquet.slime` (`Collections`): Arrow IPC framing + FlatBuffers `Message` vtable reader (handles omitted `bodyLength` in `Schema` frames); Parquet `PAR1` + bounded-depth Thrift Compact Protocol footer skipper (depth `<= 32`, count `<= 65536`).
- **Upgraded `std/` modules (6):**
  - `std/utf8.slime`: incremental `@no_alloc` UAX #29 compact GB1–GB13 grapheme cluster segmentation (`GraphemeSegmenter`, `TextMetrics`, `text_metrics_slice`).
  - `std/json.slime`: `NdjsonParser`, `JsonSliceCursor` (`borrow_str` `from src`, `None` on escapes), `json_locate_offset`, `fast_validate_json` (fixed trailing-comma `[1,]` bug caught during self-audit).
  - `std/csv.slime`: `CsvLocation`, `write_csv_field`, `write_csv_record`, `CsvSliceCursor` (`borrow_field` `from src`, `None` on doubled `""`), `unescape_csv_field`.
  - `std/wire.slime`: lossless LE `u16`/`u32`/`u64`, bit-exact IEEE 754 `f32`/`f64` (`-0.0` preserved), strict UTF-8 strings, borrowed bytes, CRC-32 `WireFrameDecoder`, checked `u32`/`i32` varint decode.
  - `std/compress.slime`: `@no_alloc` `crc32_update`/`adler32_update`, `deflate_decompress_limited`/`zlib_decompress_limited`/`gzip_decompress_limited`, `ZlibStreamDecoder`/`GzipStreamDecoder`.
  - `std/serde.slime`: `JsonCodecLimits`, `try_json_decode_with_limits`, `try_json_decode_strict_with_limits`, `encode_base64_str`, `decode_base64_bytes`.
- **Registration & tests:** `crates/slime-stdlib/src/lib.rs`, `crates/slime-stdlib/tests/stdlib_check.rs`, `crates/slime-stdlib/tests/source_no_tests.rs`, `crates/slime-cli/tests/l10_proof_first.rs`, `crates/slime-cli/tests/l10_streaming_codecs.rs`.
- **Spec:** `docs/spec/07-streaming-and-codecs.md` (with verified `slime,run` example).
- **Lockfile:** `packages/stream_parser/slime.lock` refreshed cleanly (`675da7332a1e30c85b6f8522d708ac805162a4117b8969b43aadd6eb8cd53a61` -> `e9b8c0f8f66c007ab00acad78757482c46d1ddd2c4a7913e64c2edd0494b4599`). Note: because `packages/stream_parser` pins all of `std/` via path dependency, future `std/` edits by other work orders will re-drift this hash.

## Bugs Found & Fixed During Testing/Fuzzing

1. `std/io_stream.slime`: `FileReader.open` passed `0u32` and `FileWriter.create` passed `1u32` (read-only); corrected to `1u32` (`SLIME_FS_OPEN_READ`) and `14u32` (`SLIME_FS_OPEN_WRITE | SLIME_FS_OPEN_CREATE | SLIME_FS_OPEN_TRUNCATE`).
2. `std/io_stream.slime`: `FileReader.read_bytes` and `TcpByteStream.read_bytes` forwarded fixed-array params directly into `File.read`/`TcpStream.read` (VM/JIT `MissingCapability`, native `Array(U32, N)` codegen error); fixed by re-slicing `mut dst[0usize..len]`.
3. `std/io_stream.slime`: returning a helper-local `Chan.bounded` wrapped inside a struct triggered `StaleHandle: Chan dropped` due to a pre-existing `slime-lower` `ChanDrop` tracking gap; replaced `bounded_byte_channel` with `ChanByteStream.new(ch, max_chunk_bytes)` so callers construct `Chan.bounded` in their own scope.
4. `std/json.slime`: `fast_validate_json` accepted trailing comma in `[1,]` (reused `phase == 0` for both after-`[` and after-`,`); split out `phase == 6` (`arr_val_or_end`).
5. `std/protobuf.slime:228`: fuzzing caught `trap IntegerOverflow` when `(tag >> 3u32).to_u32()` ran before checking `> 536870911u64`; checked `u64` before casting, and added range checks in `proto_decode_struct` (`u32`/`i32`).
6. `std/tar.slime:181,192`, `std/msgpack.slime:646-650`, `std/wire.slime:111,123`, `std/parquet.slime:251-278`: audit added range checks before narrowing casts on untrusted header/varint fields.
7. `std/parquet.slime:296`, `std/arrow.slime:86`, `std/msgpack.slime:146`: seed-mutating fuzzing caught `trap IntegerOverflow` on `i64::MIN` (`0x8000000000000000u64`) during `0u64.wrapping_sub(u).to_i64()`; replaced with overflow-safe `(u - 0x8000000000000000u64).to_i64().wrapping_sub(9223372036854775807i64).wrapping_sub(1i64)`.

## Verification Results

```bash
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked --offline -p slime-stdlib --no-fail-fast
cargo test --locked --offline -p slime-cli --test l10_proof_first --test l10_streaming_codecs --test t09_1m_json_roundtrip --test reproducible_locks --no-fail-fast -- --test-threads=1
SLIME=./target/debug/slime node packages/stream_parser/check.mjs
SLIME=./target/debug/slime python3 -m unittest tools/dist/tests/test_r10_standard_lock.py
cargo clippy --locked --workspace --all-targets -- -D warnings
SLIME_BIN=./target/debug/slime SLIME_BIN_PREBUILT=1 bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

- `slime-stdlib`: **17/17 passed** (`module_editions` 2/2, `source_no_tests` 1/1, `std_prune_review_scanner` 2/2, `stdlib_check` 5/5 across all 54 modules, `v05_stdlib` 3/3, `verify_release_and_replay` 4/4).
- `l10_proof_first`: **9/9 passed** (2 controls + 7 gap tests).
- `l10_streaming_codecs`: **7/7 passed** (VM/JIT/native parity, real `File`/`TcpStream`/`ChanByteStream` OS streaming, 100x bounded working set, chunk split at every byte incl. multibyte UTF-8/graphemes, Python 3 interop both directions across all formats, adversarial security/location/fuzz regressions).
- `t09_1m_json_roundtrip`: **1/1 passed** (`native_release_serde_comptime_json_1m_roundtrips`).
- `reproducible_locks`: **1/1 passed** (62/62 archived example projects).
- `packages/stream_parser/check.mjs`: **PASS** (debug + release + unused-dep byte-identical control; `scan.wasm` = `24,280 B` raw / `7,110 B` gzip, under A15 35,000 B raw / 50,000 B gzip limits).
- `tools/dist/tests/test_r10_standard_lock.py`: **1/1 passed**.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **exit 0, 0 warnings** (after fixing 1 `clippy::format_in_format_args` in `l10_streaming_codecs.rs`, then re-running `l10_streaming_codecs` 7/7).
- `tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`)**.
- `swarm.py verify --against origin/v0.1.0/integration`: **clean** (177 work orders, 45 gates, 28 inherited tickets, 427 source items).
- `git diff --check` and personal home-directory path scan: **clean** (zero hits).

## Performance, Size & Raised-Bar Measurements

### Paired equal-length-path `tools/ci_perf_guard.py` (base `03bd65e1` vs L10 head, 45-char checkout paths, no override)

```bash
python3 tools/ci_perf_guard.py --slime target/release/slime --baseline base.json --max-growth-pct 2 --out head.json
```

Result: **`ci_perf_guard: OK`** (`--max-growth-pct 2`).

| Metric | Base (`03bd65e1`) | Head (L10) | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` (macOS ARM64) | 31,654,600 B | 32,116,984 B | +462,384 B (+1.461%) |
| `dispatch.binary_bytes` | 138,712 B | 138,712 B | +0.000% |
| `dispatch.cache_bytes` | 29,033 B | 29,033 B | +0.000% |
| `dispatch.check_ms` | 20.54 ms | 14.40 ms | -29.893% |
| `dispatch.release_build_ms` | 2,030.75 ms | 1,864.79 ms | -8.172% |
| `hello.binary_bytes` | 33,528 B | 33,528 B | +0.000% |
| `hello.cache_bytes` | 0 B | 0 B | +0.000% |
| `hello.check_ms` | 7.17 ms | 7.98 ms | +11.297% (+0.81 ms jitter) |
| `hello.release_build_ms` | 264.26 ms | 275.06 ms | +4.087% (+10.80 ms jitter) |
| `order_service.binary_bytes` | 290,072 B | 290,072 B | +0.000% |
| `order_service.cache_bytes` | 158,364 B | 158,364 B | +0.000% |
| `order_service.check_ms` | 29.41 ms | 28.81 ms | -2.040% |
| `order_service.release_build_ms` | 2,231.01 ms | 1,905.39 ms | -14.595% |
| `shop.binary_bytes` | 172,312 B | 172,312 B | +0.000% |
| `shop.cache_bytes` | 45,059 B | 45,059 B | +0.000% |
| `shop.check_ms` | 14.90 ms | 16.58 ms | +11.275% (+1.68 ms jitter) |
| `shop.release_build_ms` | 994.92 ms | 939.23 ms | -5.597% |

Note on `compiler_bytes`: raw `std/` source growth is `+231,473 B` (`+0.731%` of `31,654,600 B`). It doubles to `+462,384 B` (`+1.461%` on macOS ARM64; `+1.135%` relative to the Linux frozen baseline `40,722,312 B`) because `crates/slime-stdlib` embeds both `source` and `source_no_tests` copies of every `std/*.slime` module. A follow-up `source_no_tests` deduplication (storing stripped `(start, end)` byte ranges instead of duplicating full module text) is queued after L10 releases `crates/slime-stdlib/src/lib.rs` to reclaim >1 MiB without removing any stdlib module or using `SLIME_PERF_OVERRIDE`.

### Single-Core JSON Throughput (release native, Apple M5 Max, 20,000-object array = `1,320,001 B`)

```bash
target/release/slime build --release --target native --out dist jbench
dist/jbench
```

- `std.json.fast_validate_json`: `200 × 1,320,001 B = 264,000,200 B` in `193.048 ms` = **`1,367.5 MB/s` (`1.368 GB/s`)** (meets >=1 GB/s single-core validator target on Apple M5 Max).
- `std.json.JsonParser` (`4 KiB` chunks): `5 × 1,320,001 B = 6,600,005 B` in `559.346 ms` = **`11.8 MB/s`**.
- `std.serde.try_json_decode` (small 39 B typed struct): `50,000 × 39 B = 1,950,000 B` in `30.526 ms` = **`63.9 MB/s`**.

### Native Multi-Reader Fuzzing (release native, Apple M5 Max)

```bash
target/release/slime build --release --target native --out dist lfuzz
target/release/slime build --release --target native --out dist dfuzz
dist/lfuzz
dist/dfuzz
```

- `lfuzz` (random bytes + punctuation-biased inputs): `200,000` iterations across 13 binary readers (`2.6M` calls) + `50,000` iterations across 3 text readers (`150k` calls); `23,519` accepted; **0 crashes/traps** in `0.94s user`.
- `dfuzz` (mutations of valid JSON/CSV/Wire/UTF-8/MessagePack/Protobuf/tar/ZIP/Arrow/Parquet/zlib/gzip seeds + ASCII text generation): `500,000` iterations across 13 binary readers (`6.5M` calls) + `125,000` iterations across 3 text readers (`375k` calls); `1,512,793` accepted; **0 crashes/traps** in `3.20s user`.

## Honest Gaps & Remaining Risks

- **Raised-bar fuzz count:** executed **9.6M** total reader calls locally (`~700k`/binary reader, `~175k`/text reader) with 0 crashes after fixing 4 real narrowing-cast/`i64::MIN` bugs; **1 billion runs per reader** has not been executed yet.
- **JSON throughput scope:** `fast_validate_json` achieves `1.368 GB/s` on one Apple M5 Max core, while event-materializing `JsonParser` (`11.8 MB/s`) and typed `std.serde.try_json_decode` (`63.9 MB/s`) remain well below 1 GB/s, and `std.serde`'s `split_member` still scans nested values per member (O(n^2) worst case on very large flat containers).
- **Unified `@derive(Codec)` hook:** all typed codecs share `comptime for f in T.fields`, but a `@derive(Codec)` syntax attribute awaits `L08` (which owns `derive.rs` / `comptime*.rs`).
- **Format subsets:** `ZlibStreamDecoder`/`GzipStreamDecoder` buffer compressed input up to `max_input_bytes` rather than running a 32 KiB sliding-window coroutine; `std.utf8` grapheme table is a compact GB1–GB13 subset (omits e.g. GB9c Indic conjuncts); `std.zip` writer emits STORE (reader supports STORE + DEFLATE method 8); `std.arrow` typed body helper covers `i64`; `std.parquet` typed column helper covers uncompressed single `i64` column.
- **Pre-existing unrelated test failure:** `ticket22_real_json::decodes_20_real_world_json_replies_across_all_backends` fails identically on post-merge `03bd65e1` with `error[E_ALIAS_CONFLICT]: cannot mutate through immutable borrow this temporary expression` at `real20/src/main.slime:221` (`if !is_purchase_499(ab.events[1].kind)`). `ticket22_real_json::fuzzes_1m_random_and_malformed_json_inputs_without_crash` passed earlier on the L10 tree. Neither `slime-check` nor `ticket22_real_json.rs` was modified by L10.
- **Pre-existing `slime-lower` gap:** returning a helper-local `Chan.bounded` inside a struct drops the channel prematurely (`ChanDrop` tracking); `ChanByteStream.new` avoids this by having callers construct `Chan.bounded` in their own scope.
- **Scorecard campaigns & cross-OS runs:** L10 verification ran on macOS ARM64 (`Apple M5 Max`); Linux x86-64/Windows/Wasm runtime execution of the new `l10_streaming_codecs` suite and full scorecard campaigns (A01–A04, A14, A17) remain separate release-level runs.
