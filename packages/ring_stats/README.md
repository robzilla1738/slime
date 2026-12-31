# ring_stats

Pure `@no_alloc` fixed-capacity ring accumulator and Welford streaming stats.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 2 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`Welford`, `new`, `push`, `variance`, `RingAccum16`, `mean`

## Usage

```sh
slime check packages/ring_stats --offline
slime verify packages/ring_stats --json
slime test packages/ring_stats --offline --no-record --json
```
