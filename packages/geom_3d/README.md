# geom_3d

Pure `@copy` 3D ray, sphere, AABB, and plane signed-distance intersection helpers.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 1 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`Ray3`, `Aabb3`, `ray_sphere`, `ray_aabb`, `plane_signed_dist`, `aabb_outside_plane`

## Usage

```sh
slime check packages/geom_3d --offline
slime verify packages/geom_3d --json
slime test packages/geom_3d --offline --no-record --json
```
