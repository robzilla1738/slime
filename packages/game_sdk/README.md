# game_sdk

Shared pure-Slime game SDK (`packages/game_sdk`): - SoA entity table with generation handles, fixed simulation clock, scheduler & plugin sandbox - Bit-exact 2D/3D integer-mm physics + AABB MTV collisions (Platformer, Racer, 4-player Arena) - Versioned save persistence (v1 -> v2 upgrade + checksum validation) - Rollback netcode snapshot ring & multi-tick deterministic re-simulation - Shared CPU/GPU Slime material evaluation + instanced PBR/shadow/grade WebGPU shaders

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 4 in-package `test` block(s) (`src/lib.slime` + `tests/y07_text3d_rayquery.slime`)
- **Library root:** `src/lib.slime`

## Public API

`game_world_words`, `game_world_init`, `game_spawn`, `game_despawn`, `game_hot_edit`, `game_attach_plugin`, `game_clock_accumulate`, `game_step`, `game_header_get`, `game_ent_get`, `game_save_v1_words`, `game_save_v1_hash`, `game_save_upgrade_v1_to_v2`, `game_save_validate_v2`, `game_save_restore_v2`, `game_rollback_ring_words` (+17 more)

## Usage

```sh
slime check packages/game_sdk --offline
slime verify packages/game_sdk --json
slime test packages/game_sdk --offline --no-record --json
```
