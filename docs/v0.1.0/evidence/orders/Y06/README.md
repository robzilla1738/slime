# Y06 · Make data exploration productive

## Summary

Added pure-Slime package `packages/dataframe` (depending on `csv_table` and `ring_stats`, zero `unsafe`, zero capability grants on library code, zero `crates/` or `runtime/` edits):

- **`packages/dataframe/src/frame.slime`:** Typed nullable columnar storage (`Int64`, `Float64`, `Utf8`, `TimestampMs`, `Bool`) with LSB-first validity bitmaps (SQL NULL semantics), schema mismatch/duplicate/missing-column errors, row/slice/select/approx_bytes/TSV helpers, and check-time verified `columns<OrderRow, ...>` projection kernels (`order_revenue_sum_cols`, `order_status_filtered_sum_cols`, `order_weighted_discount_cols`).
- **`packages/dataframe/src/ops.slime`:** SQL 3-valued logic filtering (`NULL` comparisons yield `UNKNOWN` / excluded; `IS NULL` / `IS NOT NULL` supported), stable merge sort (`NULLS LAST` matching SQLite default), stable `Inner` / `Left` equi-joins preserving duplicate-key order (`NULL != NULL`), `GroupBy` with `ring_stats.Welford` streaming stats (`count(*)`, `count(col)`, `sum`, `mean`, `min`, `max`, `stddev`), and partitioned/ordered window functions (`row_number`, `rank`, `dense_rank`, `lag`, `lead`, `running_sum`, `moving_avg`).
- **`packages/dataframe/src/plan.slime`:** Lazy query plan optimizer (`PlanQuery`, `execute_plan_query`, `plan_report_to_json`) performing column-pruning projection pushdown and predicate pushdown ahead of joins/grouping/windows while recording `pushed_predicates`, `projected_columns`, `pruned_columns`, `materializations`, `streaming_chunks`, `steps`, and `peak_bytes`.
- **`packages/dataframe/src/io.slime`:**
  - RFC 4180 CSV parser/writer (reusing `csv_table.next_field`) with quoting, escaped quotes, and NULL handling.
  - NDJSON parser/writer with string escaping and NULL handling.
  - Apache Arrow IPC Stream v1 Flatbuffers writer & reader (8-byte struct/buffer alignment, continuation & EOS markers, bidirectional `pyarrow 26.0.1` parity).
  - Apache Parquet v1 uncompressed writer & reader (`PAR1` magic, Thrift Compact Protocol `FileMetaData`/`PageHeader`/`DataPageHeader`, `PLAIN` values, hybrid `RLE`/bit-packed definition levels for nullable columns, bidirectional `pyarrow.parquet 26.0.1` parity).
  - Bounded-memory chunked streaming aggregators (`stream_csv_group_sum`, `stream_ndjson_group_sum`) honoring `chunk_rows` and failing closed with `MemoryLimit` when a chunk exceeds `max_chunk_bytes`.
- **`packages/dataframe/src/chart.slime`:** Pure-Slime deterministic SVG chart renderers (`render_bar_chart_svg`, `render_line_chart_svg`, `render_histogram_svg`) with XML-escaped labels, axes, gridlines, and ticks.
- **Notebook & script sharing one compiler:** `packages/dataframe/notebook/slime_nb.py` runs both `.slime-nb.json` cells (`orders_exploration.slime-nb.json`) and standalone scripts (`orders_script.slime`) via the exact same `slime` binary (`slime run <dir>`).
- **Reusable package, service, and Python host:** `examples/orders_pkg` (exported checked package), `examples/orders_service` (standalone Slime service binary importing `orders_pkg` + `dataframe`), and `examples/pyhost_lib` (`@export` C-ABI native library + generated `df_pyhost.h` loaded directly from Python `ctypes`).

## Machine & Tool Versions

- Machine: macOS ARM64 (Apple M5 Max, 1.1 TiB free disk)
- Compiler & tools: `slime` built from `v0.1.0/work/Y06-make-data-exploration-productive` (base `e12ffc89`), Rust `dev` unoptimized profile (`CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`), Python `3.15.3`, `pyarrow 26.0.1`, `numpy 2.5.5`, stdlib `sqlite3`.

## Commands & Observed Results

```sh
slime check packages/dataframe --offline
slime check packages/dataframe/examples/orders_pkg --offline
slime build packages/dataframe/examples/orders_service --offline --out "$OUT/orders_service"
slime build packages/dataframe/examples/pyhost_lib --lib --target native --offline --out "$OUT/pyhost_lib"
clang -shared -o "$OUT/pyhost_lib/libdf_pyhost.dylib" "$OUT/pyhost_lib/libdf_pyhost.o"
slime build packages/dataframe/tests/cli --offline --out "$OUT/dataframe_cli"
python3 -B packages/dataframe/tests/prove_y06.py \
  "$SLIME_BIN" \
  "$OUT/dataframe_cli/dataframe_cli" \
  "$OUT/orders_service/orders_service" \
  "$OUT/pyhost_lib/libdf_pyhost.dylib"
```

Observed output (exit `0`):

```text
ok: package `dataframe` (4 package(s) checked, 0 errors)
ok: package `orders_pkg` (5 package(s) checked, 0 errors)
PASS compile-fail wrong column name rejected at check time
PASS 20/20 order-history queries match SQLite + plan pushdown/materialization reports + 3 SVG charts
PASS Arrow IPC Stream + Parquet v1 (bidirectional PyArrow 26.0.1 parity) + NDJSON + CSV
PASS streaming 20000 rows (80 bounded chunks < 64 KiB, CSV+NDJSON == SQLite, MemoryLimit rejected); bench: slime_csv_cli=12.04ms sqlite_mem=3.46ms pyarrow=2.12ms
PASS notebook + script + orders_service + Python ctypes host (rev=5900, paid=2000, net=2735)
ALL Y06 PROOFS PASSED
```

## Artifact Sizes & Timing (macOS ARM64, dev unoptimized build, busy swarm host)

| Artifact | Raw Size | Code Size |
| --- | ---: | ---: |
| `orders_service` | `150,032 B` | `83,956 B` |
| `libdf_pyhost.o` | `5,456 B` | `2,872 B` |
| `dataframe_cli` | `422,752 B` | `314,560 B` |

20,000-row streaming CSV group-by (`region`, `COUNT(*)`, `COUNT(amount_cents)`, `SUM(amount_cents)`, `chunk_rows=250`, `max_chunk_bytes=65536`):
- `dataframe_cli` (dev unoptimized subprocess incl. file read & startup): `12.04 ms`
- `sqlite3` (in-memory pre-loaded query only): `3.46 ms`
- `pyarrow 26.0.1` (C++ `read_csv` + `group_by`): `2.12 ms`

## Controls

- **Failing control (check-time):** `columns<OrderRow, amount_cents>` accessing `v.nonexistent_col[0usize]` fails `slime check` with `nonexistent_col` / `projected view` error.
- **Failing control (runtime memory cap):** `stream-csv` with `max_chunk_bytes=128` exits non-zero with `MemoryLimit`.
- **Independent oracle:** All 20 analytical queries (`q01`–`q20`) and 20,000-row CSV/NDJSON streaming aggregates match `sqlite3` SQL; Arrow IPC and Parquet match `pyarrow 26.0.1` bidirectionally.

## Honestly Open / Missed Items (`--missed` candidates for review)

- **1 GB and 100 GB order-history benchmarks** from the raised bar were not run (tested up to 20,000 rows streaming in 80 bounded `< 64 KiB` chunks).
- **Speed vs leading open-source dataframe library:** `polars`, `duckdb`, and `pandas` are not installed offline on this machine; against `pyarrow 26.0.1` (`2.12 ms`), the dev-profile `dataframe_cli` subprocess took `12.04 ms` (`5.68x` slower). Release-mode optimization and quiet-host paired trials remain open.
- **Parallel / SIMD / GPU relational execution:** `columns<OrderRow>` layouts are verified at check time, but relational filter/join/group/window execution runs single-threaded on CPU (no all-core or GPU dispatch yet).
- **Parquet scope:** adapter supports uncompressed Parquet v1 (`PLAIN` + hybrid `RLE` definition levels, single row group); compressed codecs (`Snappy`, `Zstd`, `GZIP`), dictionary encoding, and multi-row-group streaming Parquet reads remain open.
- **Platform & campaign gates:** verified on macOS ARM64 only; Linux x86-64, Windows x86-64, and downstream developer trials (`A23`/`A25`/`A26`) remain open.
