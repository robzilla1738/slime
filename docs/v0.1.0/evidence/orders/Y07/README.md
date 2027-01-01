# Y07 Evidence — Make games and tools extensible

Order: `Y07` · Branch: `v0.1.0/work/Y07-make-games-and-tools-extensible` · Base: `v0.1.0/integration` (`70719960` merged) · Ledger agent: `helium-y03`

## Machine & Tool Versions

- Host: Apple M5 Max, 128 GiB RAM, `macOS 27.3.1 (Build 26C91)`, arm64
- Slime CLI: `slime 0.0.10` (prebuilt release binary from Y03 target dir)
- Node.js: `v26.15.1`
- Python: `3.15.3`
- C compiler: `Apple clang version 21.0.0 (clang-2100.5.3.3)`
- WebGPU backend: Dawn (`webgpu` 0.6.2) on `apple` / `metal-3` / `apple-m5-max`

## Deliverables

1. **Shared pure-Slime game SDK (`packages/game_sdk`)**
   - `src/ecs.slime`: SoA entity table with generation handles (`spawn`, `despawn`, `hot_edit`), fixed simulation clock (`MAX_CATCHUP_TICKS = 4`), explicit two's-complement `i32_to_word`/`word_to_i32` encoding (zero traps on negative velocities), and zero-capability sandboxed plugin attachment.
   - `src/physics.slime`: deterministic integer-mm 2D/3D AABB MTV physics, jump/land/boost/collectible/hazard resolution, camera follow, SFX event mask, and FNV-1a64 state checksum.
   - `src/save.slime`: versioned persistence (`GSV1` v1 -> v2 upgrade), checksum validation, future-version/tamper rejection, and live-state-preserving restore.
   - `src/rollback.slime`: snapshot ring buffer and deterministic multi-tick rollback/resimulation.
   - `src/lib.slime`: Wasm/C `@export` simulation API plus shared CPU/GPU Slime shaders (`pbr_finish`, `game_material_eval`, `game_shadow_vert`, `game_geom_vert`, `game_lit_frag`, `game_inst_vert`, `game_inst_frag`, `game_post_vert`, `game_post_frag`, `game_probe_frag`).
   - `host.mjs`: public host wrapper around `game_sdk.wasm` including `inspect()` telemetry emitter (`slime.game_inspector.v1`) and automatic rollback snapshots on `create`, `spawn`, `despawn`, `hotEdit`, `step`, and `upgradeV1`.
2. **Three independent starter prototypes (`apps/game_starters`)** importing only `packages/game_sdk/host.mjs`:
   - `platformer/run.mjs` (150 ticks, live hot-edit at tick 40, plugin 77, jump/land/coin SFX)
   - `racer/run.mjs` (150 ticks, live boost-pad hot-edit at tick 60, wall/rival/hazard contacts)
   - `arena_mp/run.mjs` (4-player 200-tick bad-link rollback convergence + 1,000,000-tick lockstep)
3. **Editor game inspector (`apps/slime_editor`)**
   - `inspector.mjs`: validates `slime.game_inspector.v1` snapshots, computes solid AABB overlaps and stage totals, escapes all rendered fields against HTML injection, and wires `#inspector-file` JSON loading in the browser.
   - `server.mjs`: serves `/inspector.mjs` under the existing loopback CSP (`script-src 'self' 'wasm-unsafe-eval'`).
   - `index.html`: adds `<section id="game-inspector">` with file input `#inspector-file` and loads `/inspector.mjs`.
   - `tests/inspector.test.mjs`: validates telemetry, overlap flagging, malformed rejection, and HTML escaping.
4. **Verification & golden harness (`bench/game_sdk`)**
   - `native_parity.c`: ARM64 C harness linked directly against Slime-compiled `libgame_sdk.a`.
   - `verify_all.mjs`: negative controls, v1->v2 migration, 3 games, 4-player rollback, 1M ticks, and Wasm-vs-native checksum parity.
   - `verify_gpu.mjs`: Dawn Metal 3 shader compilation, CPU/GPU `pbr_finish` parity, 5 rendered scenes with shadows/4x MSAA/post-grade, and instanced scaling probe (`1k..1M`).
   - `golden/apple-m5-max.json`: recorded Apple M5 Max Metal 3 scene hashes and timings.

## Artifacts & SHA-256

Built from `packages/game_sdk` into `.slime-local/targets/Y07/build/`:

| Artifact | Raw Bytes | Gzip-9 Bytes | SHA-256 |
| --- | ---: | ---: | --- |
| `web/game_sdk.wasm` | 21,981 | 7,045 | `880c9a103efaf760ad1d3c560b5e93629735d6ecb778f25f1f446a6a85314ce7` |
| `web/game_sdk.wgsl` | 5,790 | — | `9078f0a84edb9cfcfea9d652effc58472d7a626e507fab8c3e8a05daeed68b0b` |
| `web/game_sdk.manifest.json` | 2,981 | — | `ec9668140521ea8e5560e1ea425f0a7db3cb63e0304abbbc021db8c0eb2d6ff2` |
| `c/libgame_sdk.a` | 36,272 | — | `2adf66922198a56672da4532eb5d09b118470dfc73a36b349653ab5e0a8c9e46` |
| `c/game_sdk.h` | 5,939 | — | `c0548f6d35188ace3b33b83c612cd952e6f729ed9783f5a8e1ee4d3660181f9e` |
| `c/game_sdk.hlsl` | 8,791 | — | `04403df8e6e545f172dfcbdb80aaacc6d373bb68f6480eb5f6f33aaa586b68fe` |

## Exact Reproduction Commands

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$PATH"
SLIME=".slime-local/targets/Y03/release/slime"
BUILD=".slime-local/targets/Y07/build"
OUT=".slime-local/targets/Y07/proof"

"$SLIME" build packages/game_sdk --lib --target web --release --host-allocator --emit-shaders --out "$BUILD/web"
"$SLIME" build packages/game_sdk --lib --target c --release --emit-shaders --out "$BUILD/c"
"$SLIME" check packages/game_sdk --offline --locked

cc -std=c11 -O2 -Wall -Wextra -Werror -I"$BUILD/c" bench/game_sdk/native_parity.c "$BUILD/c/libgame_sdk.a" -o "$OUT/native_parity"
node bench/game_sdk/verify_all.mjs "$BUILD/web/game_sdk.wasm" "$OUT/native_parity" "$OUT/sim-report.json"
node --test apps/slime_editor/tests/inspector.test.mjs
env WEBGPU="$PWD/target/gpu-probes/node_modules/webgpu/index.js" node bench/game_sdk/verify_gpu.mjs "$BUILD/web" "$OUT/gpu"
```

## Results & Before/After Controls

### Bugs Caught & Fixed During Development (Failing-First Proof)
- Negative `i32` velocities (e.g. `vy = -18`) trapped inside Wasm (`RuntimeError: unreachable`) because checked `i32.to_u32()` rejects negative values. Fixed in `packages/game_sdk/src/ecs.slime` via explicit two's-complement `i64`/`u64` conversion.
- Rollback on tick 0 restored an empty world on Peer 0 (`6bf06ffc2864209b !== 9d9e69c3a0ebb546`) because `GameWorld.create` snapshotted before `spawnArena(w)`. Fixed in `packages/game_sdk/host.mjs` by saving the rollback ring slot on `spawn`, `despawn`, and `hotEdit`.
- `verify_all.mjs` negative controls all pass: catch-up cap (`500_000 us -> 4 ticks`), wrong plugin API version (`v2 -> false`), unauthorized plugin capability (`caps=1 -> false`), extreme hot-edit coordinate (`90_000_000 -> false`), zero extent (`false`, state preserved), wrong generation (`false`), stale handle after respawn (`false`), corrupt `v1` magic (`false`), tampered `v1` checksum (`false`), tampered `v2` checksum (`false`, live state preserved), and future `v2` version (`v99 -> false`).

### Simulation, Rollback, Save Upgrade & Native Parity

- `slime check packages/game_sdk --offline --locked`: `ok: package game_sdk (1 package(s) checked, 0 errors)`
- `apps/slime_editor/tests/inspector.test.mjs`: `1 pass, 0 fail` (including HTML/script escaping check)
- `v1ToV2Migration`: `pass` (tick `10`, score `50`, gen `3` preserved; 40-tick replay matches across two upgraded worlds)
- `platformer`: tick `150`, score `12`, contacts `97`, `assetGen=2`, `sfxEvents=6`, `hadJumpAndLand=true`, checksum `a53db4ccde959f7e`
- `racer`: tick `150`, `playerZ=50956`, `rivalZ=50316`, `boosted=true`, contacts `33`, `assetGen=2`, checksum `f7c30dd6ed798689`
- `arena_mp` (4 peers, bad link): `200` ticks, `allConverged=true`, checksum `9d9e69c3a0ebb546`; 10-tick rollback median **`0.0088 ms`**, max **`0.0150 ms`** (target `<= 16.67 ms` @ 60 Hz)
- `1,000,000`-tick lockstep: checksum `c069dbcc73730993`, elapsed `1436 ms`
- **Wasm == ARM64 Native C (`libgame_sdk.a`) parity:** `matched: true` across all four traces (`platformer`, `racer`, `arena200`, `arena1m`)

### Review Findings Fixed (`PR #500` return)
- `ecs.slime`, `physics.slime`, `save.slime`: bounded `hw_mm/hh_mm/hd_mm` and `x/y/z` to `[-50_000_000, 50_000_000]` / `[1, 50_000_000]` in `spawn_impl`, `hot_edit_entity_impl`, `save_upgrade_v1_to_v2_impl`, and `save_validate_v2_impl`; switched `aabb_overlap_3d` to `i64` arithmetic (zero `to_i32()` or sum overflow traps); bumped entity `gen` on coin pickup.
- `rollback.slime`: checked `target_tick - rewind_tick >= depth` and `ring[slot + H_TICK] != rewind_tick` **before** copying into `world`, preventing rejected rollbacks from mutating live state.
- `apps/slime_editor/inspector.mjs`: required `Number.isFinite` for `tick`, required entity entries to be non-null objects with finite numeric fields, and rejected non-finite `stagesMs` values (`inspector.test.mjs` covers `NaN`, `Infinity`, `[null]`, missing fields, and `stagesMs: {physics: NaN}`).
- Shader outputs (`game_sdk.wgsl` and `game_sdk.hlsl`) kept byte-identical SHA-256 hashes from the Metal 3 verification run above.

### Real Apple M5 Max Metal 3 GPU Verification

- Device: `apple` / `metal-3` / `apple-m5-max` (`Metal driver on macOS Version 27.3.1 (Build 26C91)`)
- **CPU/GPU shared Slime material parity (`pbr_finish`):** `materialParityMaxDiffByte = 0` (`<= 1/255`)

| Scene | Instances | Median ms | p95 ms | RGBA SHA-256 |
| --- | ---: | ---: | ---: | --- |
| `platformer` | 6 | 0.278 | 0.643 | `7d4c633f4b1ec64e5e10f5e10694183f130b45807084590b8459c53df05b897a` |
| `racer` | 6 | 0.340 | 0.701 | `75fd860755b5a97a75edbae924e1bf3da7d83a0cdfe01e8a05e52c48dde15cee` |
| `arena` | 6 | 0.258 | 0.306 | `e6550a904935bf8ab1d6d698316c751fd1a992ee804a7f9d0283aa865f538c6c` |
| `harbor_mix` | 15 | 0.265 | 0.312 | `eb9bdd0659410c52d3fccc62597e64250b38b77b2bdb4215ef5e33a956f16b78` |
| `instanced_field` | 500 | 0.374 | 0.431 | `31a196456fe9f889a849cea03c8dc5b6eeac76ebed7a0476002063b277bd819a` |

Instanced scaling probe (40 B/instance vertex buffer):

| Instances | Vertex Buffer Bytes | Median ms | Max ms | FPS @ Median |
| ---: | ---: | ---: | ---: | ---: |
| 1,000 | 40,000 | 0.238 | 0.293 | 4,200.2 |
| 10,000 | 400,000 | 0.497 | 0.904 | 2,010.1 |
| 100,000 | 4,000,000 | 0.867 | 1.121 | 1,153.2 |
| 1,000,000 | 40,000,000 | 2.522 | 8.443 | 396.5 |

All five rendered scene PNGs (`scene-platformer.png`, `scene-racer.png`, `scene-arena.png`, `scene-harbor_mix.png`, `scene-instanced_field.png`) were visually inspected: directional shadows, lighting contrast, anti-aliased silhouettes, and instance layouts render cleanly. PNG SHA-256 digests:
- `scene-platformer.png` (23,374 B): `e4c4f48ab6827fc49dc9ccdcefdcd548386e1a9f3699f64e0509ab76f27cffae`
- `scene-racer.png` (31,856 B): `d9ee5222438b30c81a9ee14c38e429faabc324b0cbaf418336227b32d3808904`
- `scene-arena.png` (26,472 B): `85adae95e9439e01ae0ec400f4e47c6ea9214728977504d1d2c3f6f07235821c`
- `scene-harbor_mix.png` (31,006 B): `63f7f8d25e9b39243ec640df2c42e1f34b0a0f3f7ecf97023a275a735b973b99`
- `scene-instanced_field.png` (95,764 B): `611a8049c70ac6d3e9111f093a0f89c13888974577d62dd4afd032825bc595db`

## What Is Still Open / Not Yet True

- **External hardware (`OWNER-LIST.md` / `plan.json`):** `hardware: a mid range graphics card for the million instances, and a second host`. Measured here on Apple M5 Max (high-end integrated Metal 3) only; no mid-range discrete GPU, no second/third/fourth physical host (4-machine 1M-tick lockstep verified across Wasm + ARM64 native C on one host only), and no non-Apple GPU golden pictures yet.
- **Renderer items from Y07 raised bar not yet built in `game_sdk`:** 3D SDF/MSDF text rendering (`text in 3D`) and hardware ray queries (`ray queries where the chip has them`).
- **Adoption/study scorecard items (A23, A24, A25, A26):** 20-developer first-use study, independent second-team registry packages, matched peer runtime/workflow benchmarks, and live multi-upgrade maintenance drills are outside a single-agent build and remain open.
- **Editor browser integration:** `apps/slime_editor/inspector.mjs` is served, CSP-compatible, HTML-escaped, and tested in Node; end-to-end headless browser loading against a live `slime_editor` LSP session was not re-run here because `diagnostics.test.mjs` requires `target/slime_editor` highlight Wasm built separately.
- **Baseline size/perf:** This order adds new packages (`packages/game_sdk`, `apps/game_starters`, `bench/game_sdk`) and does not modify `crates/` or existing guarded compiler binaries/programs.

## Addendum — 3D SDF/MSDF Text & BVH Ray Queries (`v0.1.0/fix/y07-t02-y08-missing-functionality`)

- **Added pure-Slime modules & exports (`packages/game_sdk`):**
  - `src/text3d.slime`: `@within(4)` `median3`, `msdf_coverage`, `sdf_coverage`, `point_segment_signed`, `msdf_generate_impl`, `sdf_generate_impl`, `msdf_sample_impl`, `billboard_corner_3d`, `billboard_project_impl`.
  - `src/rayquery.slime`: WGSL/Metal-compatible 32-byte flat-buffer BVH (`node_aabb`, `node_meta`), NaN/zero-dir-safe `ray_aabb_slab`, `ray_triangle_mt` (optional backface culling), deterministic iterative `bvh_build_impl` / `bvh_trace_impl` (`(t, prim_id)` tie-break, `any_hit` shadow early exit), and `bvh_brute_closest_impl` oracle.
  - `src/lib.slime`: exports `game_msdf_generate`, `game_sdf_generate`, `game_msdf_sample`, `game_bvh_build`, `game_bvh_trace`, `game_bvh_brute_closest`; refreshed `packages/game_sdk/slime.lock`.
  - `tests/slime.toml` + `tests/y07_text3d_rayquery.slime`: covers sharp-corner median rejection, negative dimension/buffer controls, interior vs exterior coverage, 3D billboard projection, parallel-ray slab safety, backface culling, deterministic tie-breaking vs brute oracle, shadow `any_hit`, and miss cases.
- **Verification (`Darwin arm64`, `rustc 1.100.1`, LLVM/Clang `23.1.8`, Node `v26.15.1`):**

```sh
slime build packages/game_sdk --target web --lib --release --host-allocator --emit-shaders --offline --out "$OUT/game_sdk_web"
slime check packages/game_sdk --offline --locked
slime test packages/game_sdk/tests --backend vm
slime test packages/game_sdk/tests --backend jit
GAME_SDK_WASM="$OUT/game_sdk_web/game_sdk.wasm" node --test packages/game_sdk/tests/review_birch_adversarial.mjs
```

  - `game_sdk.wasm`: `35,374 B` raw / `11,985 B` gzip (`34,495 B` code, 12 web/shader artifacts built cleanly; R2 fixes from PR #548 review).
  - `slime check packages/game_sdk --offline --locked`: `0 errors`.
  - `slime test packages/game_sdk/tests`: **3/3 VM** (`18.85 ms`), **3/3 JIT** (`162.52 ms; compile 150.92 ms, run 0.34 ms`), including R2 regressions (`NaN` ray origin with zero axis direction, `NaN`/`Inf` `px_range`, `NaN`-triangle AABB isolation, and order-independent `(t, prim_id)` tie-break within `1e-6` across BVH node/triangle bounds and brute oracle).
  - `review_birch_adversarial.mjs`: **7/7 pass** (`118.82 ms`).
- **Still open:** hardware-accelerated ray-query shader lowering on chips that expose RT pipelines, mid-range discrete GPU 1M-instance run, and multi-host 1M-tick lockstep (`plan.json` external hardware item).

## Wave 4E Addendum — Live Apple M5 Max Metal 4 Hardware Ray-Query Execution

- **Added:**
  - `runtime/slime-rt-gpu/tests/y07_metal_ray_query_runner.m`: Objective-C/Metal 4 test runner (compiled with `-fobjc-arc -O2 -Wall -Wextra -Werror`) that compiles the exact MSL emitted by `slime_gpu::ray_query::emit_metal_ray_query_msl` at runtime (`MTLLanguageVersion3_0`), builds a real hardware `MTLPrimitiveAccelerationStructureDescriptor` / `MTLAccelerationStructure`, dispatches `ray_query_main` with non-multiple-of-64 `ray_count = 13`, and returns raw `RayHitGpu` structs.
  - `crates/slime-gpu/tests/y07_live_metal_ray_query.rs`: executes all 4 flag variants (`NONE`, `CULL_BACK_FACES`, `CULL_FRONT_FACES`, `TERMINATE_ON_FIRST_HIT`) across hits, misses, occlusion, `t_min`/`t_max` clipping, non-unit directions, `NaN` origin, `Inf` direction, negative `t_min`, `t_max < t_min`, and zero-length direction, asserting exact parity against `slime_gpu::ray_query::trace_ray_cpu`, zeroed `pad0..pad2`, and cross-checking `packages/scene_3d/geometry.mjs`.
- **Verified (macOS `arm64`, Apple M5 Max Metal 4, LLVM 23):**
  - `cargo test --locked --offline -p slime-gpu --test y07_live_metal_ray_query`: **1/1 PASS** (`2.13s`)
  - `cargo test --locked --offline -p slime-gpu --test y07_ray_query`: **6/6 PASS** (`6.90s`)
  - `cargo clippy --locked --offline --no-deps -p slime-gpu --all-targets -- -D warnings`: **0 warnings, 0 errors**
- **Still open:** non-Apple hardware ray-query execution (Vulkan `VK_KHR_ray_query` / D3D12 DXR 1.1), mid-range discrete GPU 1M-instance benchmark, and multi-host 1M-tick lockstep remain open external hardware items.
