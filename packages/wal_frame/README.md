# wal_frame

Pure `@no_alloc` CRC32C-framed KV WAL record codec composing `crc_hash` and `varint_wire`.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** `crc_hash`, `varint_wire`
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 1 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`WalError`, `encode_kv_frame`, `decode_kv_frame`

## Usage

```sh
slime check packages/wal_frame --offline
slime verify packages/wal_frame --json
slime test packages/wal_frame --offline --no-record --json
```
