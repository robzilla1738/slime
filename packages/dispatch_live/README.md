# dispatch_live

Shared Dispatch Live v1 scalar core (`slime.dispatch_live`, `dispatch-live/1`). Pure, capability-free Slime package shared across the native CLI, durable HTTP+SQLite server, and offline browser WebAssembly module. Implements the exact contract in `apps/dispatch/live/CONTRACT.md`: - Strict pre-arithmetic validation (no sentinel ID; `id = 0` is valid) - Exact wide-integer squared distance (`0..2147352578`) and eligibility - Periodic triangular reflection over `0..32767` with period `65534` - Stable compaction preserving exact input order of eligible locations - Exact top-eight selection ordered by ascending `(distance_squared, id)` - Deterministic `dispatch-live-fixture/1` SplitMix64 generator & SHA-256 digest - Reservation/cancellation/tick contract error classification & status codes - Deterministic `cpu_reference` `exact` RGB8 frame pixel rules

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** `crypto`
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 5 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`CONTRACT_VERSION`, `U32_MAX`, `U64_MAX`, `I32_MIN`, `I32_MAX`, `COORD_MAX`, `RADIUS_MAX`, `MAX_DISTANCE_SQUARED`, `TOP_K`, `TICK_PERIOD`, `FRAME_MIN`, `FRAME_MAX`, `REQUEST_ID_MIN`, `SPLITMIX_GAMMA`, `SPLITMIX_MUL1`, `SPLITMIX_MUL2` (+56 more)

## Usage

```sh
slime check packages/dispatch_live --offline
slime verify packages/dispatch_live --json
slime test packages/dispatch_live --offline --no-record --json
```
