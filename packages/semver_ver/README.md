# semver_ver

Pure `@copy` SemVer 2.0 parser, comparator, and caret/tilde compatibility matcher.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 2 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`Version`, `parse_version`, `cmp_version`, `caret_matches`, `tilde_matches`

## Usage

```sh
slime check packages/semver_ver --offline
slime verify packages/semver_ver --json
slime test packages/semver_ver --offline --no-record --json
```
