# First-Use Task — Blood Developer (`blood_dev`)

You are coming from Blood. In Slime:
- Capabilities are statically specialized (`uses { Clock }` / `with { Clock.Fixed(dt: ...) } { ... }`) with zero vtables in release builds.
- Inner `with` blocks shadow outer providers lexically and restore them on exit.

## Goal

Fix `sample_pair` in `broken.slime` so that:
1. It reads the outer `0.5f32` frame delta, runs an inner scoped `Clock.Fixed(dt: 0.25f32)` step, then reads the restored outer `0.5f32` delta.
2. Public `sample_pair` supplies its own `Clock.Fixed` scope so it compiles without leaking `uses { Clock }`.
3. Do not modify `verify.slime`.
