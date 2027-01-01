# lens_core

Shared Lens Local Log Inspector Core Library (`packages/lens_core`). Implements the frozen `lens-contract-v1` specification (`packages/lens_core/CONTRACT.md`): - Strict RFC 3629 UTF-8 + RFC 8259 JSON Lines record parser with exact line/byte offsets, duplicate top-level key rejection, bounded nesting (depth <= 16), and 64 KiB record limit - Deterministic FNV-1a-32 non-zero `component_id` hashing - SoA `table<LogRow>` hot numeric columns keeping raw message bytes out of the hot scan - Severity bitmask, component, and inclusive time-window filter predicates - Fixed-bucket time histogram bins with exact bin-to-window selection invariants - Deterministic ascending selection pagination and FNV-1a-64 selection digest - Unified `@export` C11/C++17 and freestanding WASM32/TypeScript ABI surface

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 4 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`LENS_CONTRACT_VERSION`, `LENS_MAX_RECORD_BYTES`, `LENS_MAX_JSON_DEPTH`, `LENS_MAX_OBJECT_KEYS`, `LENS_MAX_TS_MS`, `LEVEL_DEBUG`, `LEVEL_INFO`, `LEVEL_WARN`, `LEVEL_ERROR`, `LEVEL_MASK_DEBUG`, `LEVEL_MASK_INFO`, `LEVEL_MASK_WARN`, `LEVEL_MASK_ERROR`, `LEVEL_MASK_ALL`, `STATUS_OK`, `ERR_EMPTY_LINE` (+50 more)

## Usage

```sh
slime check packages/lens_core --offline
slime verify packages/lens_core --json
slime test packages/lens_core --offline --no-record --json
```
