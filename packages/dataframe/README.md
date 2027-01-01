# dataframe

Typed columnar DataFrame library with nullable columns, lazy query plans with predicate and projection pushdown, stable joins, Welford streaming aggregates, window functions, Arrow IPC / CSV / NDJSON / Parquet (`UNCOMPRESSED`, `SNAPPY`, `GZIP`, `PLAIN_DICTIONARY`, `RLE_DICTIONARY`) adapters, chunked parallel relational operators, SVG charts, and `columns<OrderRow>` projections.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** `csv_table`, `ring_stats`
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Library root:** `src/lib.slime`

## Usage

```sh
slime check packages/dataframe --offline
slime verify packages/dataframe --json
slime test packages/dataframe --offline --no-record --json
```
