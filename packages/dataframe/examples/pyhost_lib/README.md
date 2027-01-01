# df_pyhost

Example Python-hostable library package exposing `dataframe` entry points.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** `dataframe`
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Library root:** `src/lib.slime`

## Usage

```sh
slime check packages/dataframe/examples/pyhost_lib --offline
slime verify packages/dataframe/examples/pyhost_lib --json
```
