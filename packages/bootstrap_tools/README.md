# bootstrap

Bootstrap tools. All buffers belong to the caller.

- **Version:** `0.1.0` (edition `0.4`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 3 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`analyze_cfg`, `format_bytes`, `read_manifest`, `package_profile`

## Usage

```sh
slime check packages/bootstrap_tools --offline
slime verify packages/bootstrap_tools --json
slime test packages/bootstrap_tools --offline --no-record --json
```
