# 3D Asset Inspection Suite (Stage 1 of Issue #8)

Optional packages and offline tooling for generating, measuring, and checking
3D assets against **project-supplied** rules.

## Separation of Responsibilities

| Layer | Location | Responsibility |
| --- | --- | --- |
| Shared interface & data validation | `packages/asset_3d/` | Generic mesh/scene types (built on `geom_3d`), data-integrity validation, cuboid/tube primitives, and deterministic JSON output. Zero domain/artistic rules. |
| Measurement & preview tool | `tools/inspect_asset.mjs` | Offline inspector (`slime.asset_report.v1`). Computes bounds, components, degenerate faces, winding/flipped faces, AABB broadphase + exact triangle-triangle crossings, gaps, and SVG previews. No default aesthetic rules. |
| Project assets & rules | `bench/asset_3d/<case>/` | Generators (`hinged_box`, `cable`, `separation_pair`), cameras, and declarative JSON rule files (`rules/*.json`). |

## Running

```sh
# Full verification (3-backend parity, seeded defects, 3-ruleset separation, neutrality audit)
node bench/asset_3d/verify.mjs target/release/slime

# Inspect a single case with project rules and cameras
node tools/inspect_asset.mjs \
  --case hinged_box \
  --slime target/release/slime \
  --rules bench/asset_3d/hinged_box/rules/strict.json \
  --cameras bench/asset_3d/hinged_box/cameras.json \
  --out target/asset-review/hinged_box

# Measure-only mode (no rules supplied -> exit 0 with facts + previews)
node tools/inspect_asset.mjs \
  --case separation_pair \
  --slime target/release/slime \
  --out target/asset-review/measure_only
```

Exit codes: `0` (valid & passing/measured), `1` (project rule failed or incomplete check), `2` (invalid input data).
