# priority_queue

Indexed min-heap over caller-owned storage. A node can occur at most once. Initialize positions and size to zero. Positions are one-based so zero means absent. Keys remain readable after extraction.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 3 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`QueueError`, `decrease`, `pop_min`, `PathSummary`, `PathError`, `shortest_paths`

## Usage

```sh
slime check packages/priority_queue --offline
slime verify packages/priority_queue --json
slime test packages/priority_queue --offline --no-record --json
```
