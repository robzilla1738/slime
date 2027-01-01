# cli_args

Zero-copy `--flag` / `--key=val` / positional CLI argument parser with typo distance.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** `text_fuzzy`
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 1 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`ArgKind`, `classify_arg`, `split_long_kv`, `pick_flag`, `flag_distance`

## Usage

```sh
slime check packages/cli_args --offline
slime verify packages/cli_args --json
slime test packages/cli_args --offline --no-record --json
```
