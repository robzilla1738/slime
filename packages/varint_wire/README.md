# varint_wire

Pure `@no_alloc` unsigned LEB128 and ZigZag `i64` binary varint framing.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 4 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`VarintError`, `zigzag_encode`, `zigzag_decode`, `encode_u64`, `decode_u64`, `encode_i64`, `decode_i64`

## Usage

```sh
slime check packages/varint_wire --offline
slime verify packages/varint_wire --json
slime test packages/varint_wire --offline --no-record --json
```
