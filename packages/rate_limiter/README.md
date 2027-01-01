# rate_limiter

Pure `@copy` token-bucket and fixed-window quota rate limiters.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 2 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`TokenBucket`, `new`, `try_take`, `FixedWindow`, `allow`

## Usage

```sh
slime check packages/rate_limiter --offline
slime verify packages/rate_limiter --json
slime test packages/rate_limiter --offline --no-record --json
```
