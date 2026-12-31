# owned_index

One current reading per sensor. First appearance determines scan order.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 1 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`Reading`, `Index`, `empty`, `record`, `lookup`, `count_current`, `count_latest`

## Usage

```sh
slime check packages/owned_index --offline
slime verify packages/owned_index --json
slime test packages/owned_index --offline --no-record --json
```
