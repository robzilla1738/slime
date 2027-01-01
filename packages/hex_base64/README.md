# hex_base64

Pure `@no_alloc` hexadecimal and Base64 / Base64URL codecs over `[u8]` slices.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 3 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`CodecError`, `encode_hex`, `decode_hex`, `encode_base64`, `decode_base64`

## Usage

```sh
slime check packages/hex_base64 --offline
slime verify packages/hex_base64 --json
slime test packages/hex_base64 --offline --no-record --json
```
