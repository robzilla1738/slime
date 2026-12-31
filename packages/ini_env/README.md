# ini_env

Zero-copy `.env` and INI line parser returning trimmed `[u8]` views.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 1 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`trim_ascii`, `strip_quotes`, `parse_section`, `parse_kv`

## Usage

```sh
slime check packages/ini_env --offline
slime verify packages/ini_env --json
slime test packages/ini_env --offline --no-record --json
```
