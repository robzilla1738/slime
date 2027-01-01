# orders_pkg

Example library package demonstrating typed `dataframe` queries over order records.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** `dataframe`
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Library root:** `src/lib.slime`

## Usage

```sh
slime check packages/dataframe/examples/orders_pkg --offline
slime verify packages/dataframe/examples/orders_pkg --json
```
