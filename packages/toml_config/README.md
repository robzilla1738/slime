# toml_config

Bounded, zero-allocation (`@no_alloc`) TOML subset parser and canonical serializer in pure safe Slime `0.5`.

- **Capabilities / grants:** none (grant-free, no `trusted`, no `extern "c"`).
- **License:** `MIT OR Apache-2.0`
- **Compatibility:** `slime >= 0.0.10`
- **Maintainer policy:** Pure in-tree library; breaking API changes bump minor version.

## API

- `TomlError`, `TomlValueKind`, `TomlEntry`
- `parse_toml(src: [u8], mut out_entries: [TomlEntry], mut out_buf: [u8]) -> Result<usize, TomlError>`
  - Parses `[table]` headers, dotted keys (`a.b = val`), comments (`#`), quoted strings (`\"`, `\\`, `\n`, `\t`), signed `i64` integers (with `_` separators), booleans (`true`/`false`), and inline arrays (`[...]`).
- `write_toml_kv(table: [u8], key: [u8], raw_val: [u8], mut out: [u8]) -> Result<usize, TomlError>`
- `parse_toml_i64(raw: [u8]) -> Result<i64, TomlError>`
- `parse_toml_bool(raw: [u8]) -> Result<bool, TomlError>`

## Example

```slime
use toml_config.{TomlEntry, parse_toml}
```
