# slime_lints

Built-in Slime lint rules executed directly by `slime-vm` (pure, zero capabilities). Each rule receives extracted semantic facts from `SlimeDb` and returns a severity code: `0` = ok, `1` = hint, `2` = warning, `3` = error.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 3 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`sl001_pub_fn_missing_doc`, `sl002_long_function`, `sl003_too_many_params`, `sl004_deep_nesting`, `sl005_broad_capabilities`, `sl006_alloc_in_no_alloc`, `sl007_pub_placeholder_trap`, `sl008_non_snake_case_fn`, `sl009_unused_private_fn`, `sl010_high_trap_density`

## Usage

```sh
slime check packages/slime_lints --offline
slime verify packages/slime_lints --json
slime test packages/slime_lints --offline --no-record --json
```
