# orders_service

Example binary service package built on `dataframe` and `orders_pkg`.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** `dataframe`, `orders_pkg`
- **Trust boundary:** untrusted (`trusted = false`)

## Usage

```sh
slime check packages/dataframe/examples/orders_service --offline
slime verify packages/dataframe/examples/orders_service --json
```
