# csv_table

Zero-copy RFC 4180 CSV field and row scanner returning `[u8]` / `str` views.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** `crc_hash`
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 2 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`CsvCursor`, `pick_header`, `next_field`, `field_hash`, `count_fields`

## Usage

```sh
slime check packages/csv_table --offline
slime verify packages/csv_table --json
slime test packages/csv_table --offline --no-record --json
```
