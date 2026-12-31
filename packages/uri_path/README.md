# uri_path

Zero-copy URI / POSIX path splitter, query lookup, and traversal validator.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 1 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`split_path_query`, `basename`, `dirname`, `is_safe_relative_path`, `query_param`

## Usage

```sh
slime check packages/uri_path --offline
slime verify packages/uri_path --json
slime test packages/uri_path --offline --no-record --json
```
