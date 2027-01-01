# Y06 · Make data exploration productive

## Summary

Added pure-Slime package `packages/dataframe` (depending on `csv_table` and `ring_stats`, zero `unsafe`, zero capability grants on library code, zero `crates/` or `runtime/` edits):

- **`packages/dataframe/src/frame.slime`:** Typed nullable columnar storage (`Int64`, `Float64`, `Utf8`, `TimestampMs`, `Bool`) with LSB-first validity bitmaps (SQL NULL semantics), schema mismatch/duplicate/missing-column errors, lossless UTF-8 byte decoding (`bytes_to_utf8` via `String.from_utf8`), full-precision `push_f64_full` (15 significant digits with `NaN`/`±Infinity` guards) and safe `push_f64_fixed4`, row/slice/select/approx_bytes/TSV helpers, and check-time verified `columns<OrderRow, ...>` projection kernels (`order_revenue_sum_cols`, `order_status_filtered_sum_cols`, `order_weighted_discount_cols`).
- **`packages/dataframe/src/ops.slime`:** SQL 3-valued logic filtering (`NULL` comparisons yield `UNKNOWN` / excluded; `IS NULL` / `IS NOT NULL` supported), stable merge sort (`NULLS LAST` for both `ASC` and `DESC`, matching SQLite default), stable `Inner` / `Left` equi-joins preserving duplicate-key order (`NULL != NULL`), `GroupBy` with `ring_stats.Welford` streaming stats (`count(*)`, `count(col)`, `sum`, `mean`, `min`, `max`, `stddev`, validating numeric/non-UTF-8 inputs with `Err(.TypeMismatch)`), and partitioned/ordered window functions (`row_number`, `rank`, `dense_rank`, `lag`, `lead`, `running_sum`, `moving_avg`, validating numeric/non-UTF-8 inputs with `Err(.TypeMismatch)`).
- **`packages/dataframe/src/plan.slime`:** Lazy query plan optimizer (`PlanQuery`, `execute_plan_query`, `plan_report_to_json`) performing column-pruning projection pushdown and predicate pushdown ahead of joins/grouping/windows while recording `pushed_predicates`, `projected_columns`, `pruned_columns`, `materializations`, `streaming_chunks`, `steps`, and `peak_bytes`, with RFC 8259 JSON control-character (`\u00XX`) escaping and lossless UTF-8 output.
- **`packages/dataframe/src/io.slime`:**
  - RFC 4180 CSV parser/writer (reusing `csv_table.next_field` across full record slices so quoted embedded `\n`/`\r\n` fields work cleanly) with strict unclosed-quote/trailing-junk rejection, overflow-checked `parse_i64_strict`, full-precision float formatting, lossless UTF-8, and NULL handling.
  - NDJSON parser/writer with strict RFC 8259 object validation (rejects trailing garbage, trailing commas, truncated values, duplicate keys including in `stream_ndjson_group_sum`, unescaped control chars), `\uXXXX`/surrogate-pair decoding, `\u00XX` escaping, lossless UTF-8, and NULL handling.
  - Apache Arrow IPC Stream v1 Flatbuffers writer & reader (8-byte struct/buffer alignment, continuation & EOS markers, non-negative `i32`/`i64` checks, overflow-safe Flatbuffer/buffer/slice bounds checks, trailing-byte rejection, lossless UTF-8, bidirectional `pyarrow 26.0.1` parity).
  - Apache Parquet v1 uncompressed writer & reader (`PAR1` magic, Thrift Compact Protocol `FileMetaData`/`PageHeader`/`DataPageHeader`, multi-row-group and multi-page reads, `page_type == DATA_PAGE` / `encoding == PLAIN` / `RLE` level checks rejecting dictionary/compressed encodings with `Err(.UnsupportedFeature)`, zero-length RLE/bitpack rejection, overflow-safe footer/skip/value bounds checks, lossless UTF-8, bidirectional `pyarrow.parquet 26.0.1` parity).
  - Bounded-memory chunked streaming aggregators (`stream_csv_group_sum`, `stream_ndjson_group_sum`) honoring `chunk_rows` and failing closed with `MemoryLimit` when a chunk exceeds `max_chunk_bytes`.
- **`packages/dataframe/src/chart.slime`:** Pure-Slime deterministic SVG chart renderers (`render_bar_chart_svg`, `render_line_chart_svg`, `render_histogram_svg`) with lossless UTF-8 XML-escaped labels, `NaN`/`±Infinity`-safe coordinates/binning, axes, gridlines, and ticks.
- **Notebook & script sharing one compiler:** `packages/dataframe/notebook/slime_nb.py` runs both `.slime-nb.json` cells (`orders_exploration.slime-nb.json`, supporting `persist_preamble` without double-emission) and standalone scripts (`orders_script.slime`, passing `slime run` flags directly without `--`) via the exact same `slime` binary (`slime run <dir>`).
- **Reusable package, service, and Python host:** `examples/orders_pkg` (exported checked package), `examples/orders_service` (standalone Slime service binary importing `orders_pkg` + `dataframe`), and `examples/pyhost_lib` (`@export` C-ABI native library + generated `df_pyhost.h` loaded directly from Python `ctypes`).

## Machine & Tool Versions

- Machine: macOS ARM64 (Apple M5 Max, 1.1 TiB free disk)
- Compiler & tools: `slime` built from `v0.1.0/work/Y06-make-data-exploration-productive` (base `e12ffc89`), Rust `dev` unoptimized profile (`CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`), Python `3.15.3`, `pyarrow 26.0.1`, `numpy 2.5.5`, stdlib `sqlite3`.

## Commands & Observed Results

```sh
slime check packages/dataframe --offline
slime check packages/dataframe/examples/orders_pkg --offline
slime build packages/dataframe/examples/orders_service --offline --locked --out "$OUT/orders_service"
slime build packages/dataframe/examples/pyhost_lib --lib --target native --offline --locked --out "$OUT/pyhost_lib"
clang -shared -o "$OUT/pyhost_lib/libdf_pyhost.dylib" "$OUT/pyhost_lib/libdf_pyhost.o"
slime build packages/dataframe/tests/cli --offline --locked --out "$OUT/dataframe_cli"
python3 -B packages/dataframe/tests/prove_y06.py \
  "$SLIME_BIN" \
  "$OUT/dataframe_cli/dataframe_cli" \
  "$OUT/orders_service/orders_service" \
  "$OUT/pyhost_lib/libdf_pyhost.dylib"
```

Observed output (exit `0`, Round 2):

```text
ok: package `dataframe` (4 package(s) checked, 0 errors)
ok: package `orders_pkg` (5 package(s) checked, 0 errors)
PASS compile-fail wrong column name rejected at check time
PASS 20/20 order-history queries match SQLite + plan pushdown/materialization reports + 3 SVG charts
PASS Arrow IPC Stream + Parquet v1 (bidirectional PyArrow 26.0.1 parity) + NDJSON + CSV
PASS streaming 20000 rows (80 bounded chunks < 64 KiB, CSV+NDJSON == SQLite, MemoryLimit rejected); bench: slime_csv_cli=26.21ms sqlite_mem=3.76ms pyarrow=23.50ms
PASS notebook + script + orders_service + Python ctypes host (rev=5900, paid=2000, net=2735)
PASS Round 2 regressions (UTF-8, CSV RFC4180/overflow/precision, NDJSON, Arrow, multi-RG/dict Parquet, TypeMismatch/NaN, JSON ctrl, notebook preamble/script)
ALL Y06 PROOFS PASSED
```

## Artifact Sizes & Timing (macOS ARM64, dev unoptimized build, busy swarm host)

| Artifact | Raw Size | Code Size |
| --- | ---: | ---: |
| `orders_service` | `166,800 B` | `90,868 B` |
| `libdf_pyhost.o` | `5,456 B` | `2,872 B` |
| `dataframe_cli` | `473,136 B` | `349,440 B` |

All three committed `slime.lock` files (`tests/cli`, `examples/orders_service`, `examples/pyhost_lib`) record `dataframe` `sha256:30fcd113800fb8e121fca6db7db444c3c91d2f665947ee7480318faf588b41e5` and pass `slime build --locked --offline` with zero stale warnings.

20,000-row streaming CSV group-by (`region`, `COUNT(*)`, `COUNT(amount_cents)`, `SUM(amount_cents)`, `chunk_rows=250`, `max_chunk_bytes=65536`):
- `dataframe_cli` (dev unoptimized subprocess incl. file read & startup): `26.21 ms`
- `sqlite3` (in-memory pre-loaded query only): `3.76 ms`
- `pyarrow 26.0.1` (C++ `read_csv` + `group_by`): `23.50 ms`

## Round 2 Fixes

Addressed all 9 blocking defects and non-blocking notes from Round 1 review:

1. **UTF-8 preservation:** replaced byte-by-byte `push_scalar(byte)` in `io.slime`, `chart.slime`, and `plan.slime` with raw byte buffers + `String.from_utf8` (`bytes_to_utf8`). Verified `café` (`b'caf\xc3\xa9'`) and `東京` round-trip losslessly across CSV, NDJSON, Arrow IPC, Parquet v1, SVG, and plan JSON.
2. **RFC 4180 CSV & float precision:** `read_csv_record` now passes full record slices to `csv_table.next_field` with `unquote_csv_field_strict` (accepting quoted embedded `\n`/`\r\n`, rejecting unclosed quotes and trailing junk after closing quote); `parse_i64_strict` checks overflow before multiplying; `push_f64_full` preserves up to 15 significant digits (`1.23456789`, `0.00001`).
3. **Strict NDJSON:** rejects trailing garbage, trailing commas, truncated values (missing `i >= line.len()` guard), unescaped control chars, and duplicate keys (both `parse_ndjson_row` and `stream_ndjson_group_sum`); supports `\uXXXX` and surrogate pairs.
4. **Hardened Arrow IPC:** checks non-negative `i32`/`i64` before `.to_usize()`, overflow-safe Flatbuffer/vector/buffer/body bounds checks, and rejects trailing bytes after EOS.
5. **Multi-row-group & validated Parquet v1:** reads all row groups and multi-page chunks using `rg_chunk_offs`/`rg_row_counts`, validates `page_type == DATA_PAGE`, `encoding == PLAIN`, and `RLE` level encodings (rejecting dictionary-encoded Parquet with `Err(.UnsupportedFeature)`), rejects zero-length RLE/bitpack runs, and bounds-checks `ft_len`, `tc_skip_value`, and value reads.
6. **Type & NaN/Inf safety:** `group_by_agg` (`Sum`/`Mean`/`Stddev`) and `apply_window` (`RunningSum`/`MovingAvg`) reject `Utf8` (and `Bool` for `Sum`/`RunningSum`) with `Err(.TypeMismatch)`; `push_f64_full`, `push_f64_fixed4`, `push_f64_2`, and all three SVG renderers guard `NaN`/`±Infinity`. Updated `sort_indices_by` doc comment (`NULLS LAST` for both `ASC` and `DESC`).
7. **Valid JSON escaping:** `plan_report_to_json` and `write_ndjson_frame` escape control characters `< 0x20` as `\b`/`\f`/`\n`/`\r`/`\t`/`\u00XX`.
8. **Notebook/script runner:** fixed `persist_preamble` double-emission in `slime_nb.py`, and removed unsupported `--` before `extra_args` in `script` mode.
9. **Fresh lockfiles:** regenerated all three `slime.lock` files and verified `--locked --offline`.

## Controls

- **Failing control (check-time):** `columns<OrderRow, amount_cents>` accessing `v.nonexistent_col[0usize]` fails `slime check` with `nonexistent_col` / `projected view` error.
- **Failing control (runtime memory cap):** `stream-csv` with `max_chunk_bytes=128` exits non-zero with `MemoryLimit`.
- **Independent oracle:** All 20 analytical queries (`q01`–`q20`) and 20,000-row CSV/NDJSON streaming aggregates match `sqlite3` SQL; Arrow IPC and Parquet match `pyarrow 26.0.1` bidirectionally.

## Honestly Open / Missed Items (`--missed` candidates for review)

- **1 GB and 100 GB order-history benchmarks** from the raised bar were not run (tested up to 20,000 rows streaming in 80 bounded `< 64 KiB` chunks).
- **Speed vs leading open-source dataframe library:** `polars`, `duckdb`, and `pandas` are not installed offline on this machine; against `pyarrow 26.0.1` (`23.50 ms` on this busy swarm run), the dev-profile `dataframe_cli` subprocess took `26.21 ms` (`1.12x` slower; R1 run was `12.04 ms` vs `2.12 ms`). Release-mode optimization and quiet-host paired trials remain open.
- **Parallel / SIMD / GPU relational execution:** `columns<OrderRow>` layouts are verified at check time, but relational filter/join/group/window execution runs single-threaded on CPU (no all-core or GPU dispatch yet).
- **Parquet scope:** adapter supports uncompressed Parquet v1 (`PLAIN` + hybrid `RLE` definition levels, multi-row-group and multi-page); compressed codecs (`Snappy`, `Zstd`, `GZIP`), dictionary encoding, and streaming row-group Parquet reads remain open.
- **Platform & campaign gates:** verified on macOS ARM64 only; Linux x86-64, Windows x86-64, and downstream developer trials (`A23`/`A25`/`A26`) remain open.

## Wave 1F Addendum — Compressed, Dictionary-Encoded & Streaming Row-Group Parquet

Added in `packages/dataframe/src/{io,lib}.slime`, `packages/dataframe/tests/cli/src/main.slime`, and `packages/dataframe/tests/prove_y06.py` (strictly pure Slime, zero `crates/` or `runtime/` edits, zero personal paths):

- **Raw Snappy block decompressor (`snappy_decompress`):** varint uncompressed length, literal & copy-1/2/4 opcodes with strict bounds, offset-0, overlap, and `max_out` (256 MiB) checks.
- **GZIP Parquet codec:** reuses `std.compress.gzip_decompress_limited` via `parquet_decompress_page`.
- **Dictionary encoding (`PLAIN_DICTIONARY` / `RLE_DICTIONARY`):** generalized `decode_rle_hybrid_u32` (0..=32 bits), reads `ColumnMetaData` field 11 (`dictionary_page_offset`), parses `DICTIONARY_PAGE` (`page_type == 2`, `DictionaryPageHeader` field 7) and compressed dict/data pages, and maps indices with bounds checks (`read_parquet`). `read_parquet_uncompressed` remains strictly uncompressed/non-dictionary (`allow_compressed: false`) so existing negative controls keep rejecting Snappy and dictionary files.
- **Streaming row-group Parquet (`stream_parquet_group_sum`):** decodes one row group at a time with column projection pushdown (only `key_col` and `val_col`, skipping unprojected columns) and enforces `rg_bytes <= max_rg_bytes` with `Err(.MemoryLimit)`.
- **Refreshed lockfiles:** regenerated `packages/dataframe/tests/cli/slime.lock`, `examples/orders_service/slime.lock`, and `examples/pyhost_lib/slime.lock`; all three built cleanly with `--locked --offline`.

### Wave 1F Commands & Observed Output (macOS ARM64, dev unoptimized build)

```sh
slime check packages/dataframe --offline
slime check packages/dataframe/examples/orders_pkg --offline
slime build packages/dataframe/tests/cli --out "$OUT/cli" --target native --offline
slime build packages/dataframe/examples/orders_service --out "$OUT/svc" --target native --offline
slime build packages/dataframe/examples/pyhost_lib --lib --target native --offline --out "$OUT/lib"
clang -shared -o "$OUT/lib/libdf_pyhost.dylib" "$OUT/lib/libdf_pyhost.o"
slime build packages/dataframe/tests/cli --out "$OUT/cli_locked" --target native --offline --locked
slime build packages/dataframe/examples/orders_service --out "$OUT/svc_locked" --target native --offline --locked
slime build packages/dataframe/examples/pyhost_lib --lib --target native --offline --locked --out "$OUT/lib_locked"
python3 -B packages/dataframe/tests/prove_y06.py "$SLIME" "$OUT/cli/dataframe_cli" "$OUT/svc/orders_service" "$OUT/lib/libdf_pyhost.dylib"
```

- `slime check packages/dataframe --offline`: `ok: package dataframe (4 package(s) checked, 0 errors)`
- `slime check packages/dataframe/examples/orders_pkg --offline`: `ok: package orders_pkg (5 package(s) checked, 0 errors)`
- `prove_y06.py` (now covering `dict_none`, `snappy_plain`, `snappy_dict`, `gzip_plain`, `gzip_dict` multi-RG bidirectional `pyarrow 26.0.1` parity, `parquet-read` still rejecting Snappy & dictionary, 2,000-row 4-RG Snappy+dict `stream-parquet` == SQLite, `MemoryLimit` rejection at `max_rg_bytes=16`, and corrupt Snappy/GZIP page rejection with zero traps): **`ALL Y06 PROOFS PASSED`**
- Artifacts (dev unoptimized ARM64 Mach-O): `dataframe_cli` `615,344 B` raw (`471,532 B` code), `orders_service` `257,376 B` raw (`168,620 B` code), `libdf_pyhost.o` `5,456 B` raw (`2,872 B` code).
- Streaming 20,000-row CSV timing on busy parallel build host: `slime_csv_cli=73.26ms`, `sqlite_mem=4.14ms`, `pyarrow=120.47ms` (prior quiet-moment run in same session before parallel media compile: `slime_csv_cli=28.26ms`, `sqlite_mem=3.88ms`, `pyarrow=23.91ms`).

### Still Open

- `Zstd` Parquet compression codec, `DATA_PAGE_V2`, 1 GB / 100 GB order-history benchmarks, parallel/SIMD/GPU relational execution, release-mode quiet-host dataframe benchmarks, and Linux/Windows reruns.

## Wave 2D Addendum (Exact-Byte `MemoryLimit` Fix & Chunked Parallel Relational Ops)

- **Branch:** `v0.1.0/feat/w2d-d09-y06-q06` (base `da1b269d`, macOS `arm64`, `slime 0.0.10`, PyArrow 26.0.1, SQLite).
- **No personal paths or secrets.**

### Changes

1. **Exact-byte `MemoryLimit` fix (`packages/dataframe/src/io.slime`):**
   - Changed `read_parquet_column_chunk(..., max_chunk_bytes: Option<usize>)` so `Some(0)` enforces a zero-byte remaining budget instead of collapsing into `0 == unlimited`.
   - Updated all 3 call sites (`None` in `read_parquet_inner`; `Some(max_rg_bytes)` and `Some(max_rg_bytes - used_k)` with explicit `used_k > max_rg_bytes` guard in `stream_parquet_group_sum`).
2. **Chunked parallel relational execution (`packages/dataframe/src/ops.slime`, re-exported from `src/lib.slime`):**
   - Added `parallel_filter_i64_sum` (uses `par for c in 0usize..nchunks` over `Sync` slices), `parallel_filter_frame` (chunked order-preserving filter), `parallel_group_sum_i64` (chunked partition-reduce `SUM` preserving first-seen key order), and `parallel_sort_frame_by_col` (chunked stable insertion sort + pairwise stable merge, NULLs last for ASC & DESC).
3. **Tests & self-test:**
   - Added `packages/dataframe/src/lib.slime` runnable self-test (`"parallel chunked filter, group sum, and sort match single-threaded ops"`).
   - Added `packages/dataframe/tests/test_w2d_y06.py` testing exact total budget (`ck + cv` passes), `total - 1` fails closed, `max_rg_bytes == ck` (`rem_v == 0`) fails closed, and an adversarial spoofed-footer Parquet (`val.total_compressed_size` patched to `0`) hitting `rem_v == Some(0)` and failing closed with `MemoryLimit`.

### Commands & Observed Output

```sh
slime check packages/dataframe --offline
slime test packages/dataframe --offline --no-record --json
slime build packages/dataframe/tests/cli --out "$OUT/bins/df_cli" --target native --offline
slime build packages/dataframe/examples/orders_service --out "$OUT/bins/orders_service" --target native --offline
slime build packages/dataframe/examples/pyhost_lib --lib --target native --offline --out "$OUT/bins/pyhost_lib"
clang -shared -o "$OUT/bins/pyhost_lib/libdf_pyhost.dylib" "$OUT/bins/pyhost_lib/libdf_pyhost.o"
python3 -B packages/dataframe/tests/test_w2d_y06.py "$OUT/bins/df_cli/dataframe_cli"
python3 -B packages/dataframe/tests/prove_y06.py "$SLIME" "$OUT/bins/df_cli/dataframe_cli" "$OUT/bins/orders_service/orders_service" "$OUT/bins/pyhost_lib/libdf_pyhost.dylib"
python3 -B packages/dataframe/tests/review_aspen_y06_adversarial.py "$SLIME" packages/dataframe
```

- `slime check packages/dataframe --offline`: `ok: package dataframe (4 package(s) checked, 0 errors)` (`orders_pkg`, `orders_service`, `df_pyhost` all `0 errors`)
- `slime test packages/dataframe --offline --no-record --json`: **`passed: 1, failed: 0`** (`38.296 ms`)
- `dataframe_cli`: `615,344 B` raw / `473,004 B` code; `orders_service`: `257,376 B` raw / `168,620 B` code; `libdf_pyhost.o`: `5,456 B` raw / `2,872 B` code; all `--locked --offline` checks passed (`0 errors`).
- `test_w2d_y06.py`: **`ALL WAVE 2D Y06 TESTS PASSED`** (`ck=2147, cv=1993, total=4140, spoof_cv0 rejected`).
- `prove_y06.py`: **`ALL Y06 PROOFS PASSED`** (`slime_csv_cli=19.79ms`, `sqlite_mem=4.15ms`, `pyarrow=30.94ms`, `rev=5900, paid=2000, net=2735`).
- `review_aspen_y06_adversarial.py`: **`controls_ok=9, findings=0`**.

## Wave 3B Addendum (True `par for` Parallel Execution Across All Relational Ops)

- **Branch:** `v0.1.0/feat/w3b-d09-alph-vp8-y06-par` (base `c49bd662`, macOS `arm64`, `slime 0.0.10`, PyArrow 26.0.1, SQLite).
- **No personal paths or secrets.**

### Changes

1. **Upgraded all 3 remaining `parallel_*` operators (`packages/dataframe/src/ops.slime`) to real Slime `par for` disjoint-index writes** (closing `#610` non-blocking note; all public signatures unchanged):
   - `parallel_filter_frame`: packs column values (incl. flat UTF-8 `bytes/offs/lens`) into read-only `Sync` slices and evaluates each predicate in `par for ri in 0usize..n { mask[ri] = ... }` (SQL 3-valued NULL handling preserved, row order preserved).
   - `parallel_group_sum_i64`: builds CSR group buckets (`row_offs`, `bucket_rows`) preserving first-seen key order and aggregates every group in `par for gi in 0usize..ngroups { out_sums[gi] = s; out_cnts[gi] = cnt }` (`O(N)` total work, NULL sum when `cnt == 0`).
   - `parallel_sort_frame_by_col`: bottom-up parallel stable merge-path sort (`par for k in 0usize..n { dst[k] = ... }`) over flat `Sync` slices for `Int64`/`TimestampMs`/`Float64`/`Bool`/`Utf8` (NULLs last for both ASC and DESC, ties preserve original order).
2. **Expanded `packages/dataframe/src/lib.slime` self-test** covering `Utf8` filter, ASC duplicate-key stability, empty, 1-row, and all-NULL frames (verified on both VM and Cranelift JIT).

### Observed Output

- `slime check packages/dataframe --offline` & `--locked --offline` (`dataframe_cli`, `orders_service`, `df_pyhost`): `0 errors` (`dataframe_cli`: `524,864 B` raw / `394,160 B` code; `orders_service`: `166,800 B` raw / `90,868 B` code; lockfiles updated).
- `slime test packages/dataframe --offline --no-record --json`: **`passed: 1, failed: 0`** (`34.384 ms` VM).
- `slime test packages/dataframe --backend jit --offline --no-record --json`: **`passed: 1, failed: 0`** (`run_ms: 1.530 ms` JIT).
- `test_w2d_y06.py`: **`ALL WAVE 2D Y06 TESTS PASSED`** (`ck=2147, cv=1993, total=4140, spoof_cv0 rejected`).
- `prove_y06.py`: **`ALL Y06 PROOFS PASSED`** (`slime_csv_cli=11.35ms`, `sqlite_mem=3.87ms`, `pyarrow=6.04ms`).
- `review_aspen_y06_adversarial.py`: **`controls_ok=9, findings=0`**.
- `ecosystem_audit.py --strict-trusted`: **`check=66/66, verify=66/66, consumer=65/65, with_license=66/66, with_slime_compat=66/66, with_readme=66/66, tests_passed=63/63, tests_failed=0, total_tests_executed=121, trusted_unverified_self=[]`**.
- `check_docs_codeblocks.sh`: **`OK: verified 106 slime code blocks`**.
