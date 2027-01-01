# asset_3d

Domain-neutral 3D asset interface built on `geom_3d`. Stores geometry, part metadata, transforms, frames, and data-integrity checks without project-specific rules or artistic assumptions.

- **Version:** `0.1.0` (edition `0.5`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** `geom_3d`
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 2 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`Transform3`, `identity`, `translate`, `rotate_around`, `apply_point`, `MeshPart`, `SceneMetric`, `AssetScene`, `DataError`, `DataIssue`, `scene_new`, `part_from_indexed`, `part_from_triangle_list`, `add_metric`, `validate_part`, `validate_scene` (+6 more)

## Usage

```sh
slime check packages/asset_3d --offline
slime verify packages/asset_3d --json
slime test packages/asset_3d --offline --no-record --json
```
