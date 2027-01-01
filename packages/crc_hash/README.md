# crc_hash

Pure `@no_alloc` Castagnoli CRC32C and FNV-1a 64-bit hash digests.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 3 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`crc32c_update`, `crc32c`, `fnv1a64`, `mix_hash64`

## Usage

```sh
slime check packages/crc_hash --offline
slime verify packages/crc_hash --json
slime test packages/crc_hash --offline --no-record --json
```
