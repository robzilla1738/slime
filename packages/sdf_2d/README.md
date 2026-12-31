# sdf_2d

Pure `@copy` 2D signed-distance-field primitives and smooth CSG operators.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 2 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`sd_circle`, `sd_rounded_box`, `sd_segment`, `sd_capsule`, `op_smooth_union`

## Usage

```sh
slime check packages/sdf_2d --offline
slime verify packages/sdf_2d --json
slime test packages/sdf_2d --offline --no-record --json
```
