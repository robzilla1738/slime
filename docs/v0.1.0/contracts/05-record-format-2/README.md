# 05 · Record format 2

- Contract: `slime.record`
- Version: **2** (converter from 1: `convert_v1_to_v2.py`)
- Encoding: binary frame `SLMREC02` on the common frame from [VERSIONING.md](../VERSIONING.md); logical envelope uses `"encoding":"binary"`
- Sides: **A** `sides/a.py` (recorder) → **B** `sides/b.mjs` (replayer)
- Side B result: the decoded logical envelope, validated by the top-level `schema.json` (no separate `$defs.result`)
- Unblocks: S01, T02, W01; one recording stream feeds replay, fork and diff

## Types

Logical envelope payload (`schema.json`):

- `Run { id: string, fidelity: "exact"|"local_fast_math"|"boundary_tainted", profile: string }`
- `Event { seq: u64, tick: u64, task: u64, kind: EventKind, payload: object }`
- `EventKind` ids (stored as `u16` LE, never reused):

| id | kind | id | kind | id | kind |
| ---: | --- | ---: | --- | ---: | --- |
| 1 | `CapCall` | 2 | `FsMetaRef` | 3 | `Cancel` |
| 4 | `RequestStart` | 5 | `TxPrestate` | 6 | `TxCommitIntent` |
| 7 | `TxOutcome` | 8 | `ResponseSent` | 9 | `ClientDisconnect` |
| 10 | `RecordGap` | 11 | `HandleOpen` | 12 | `HandleClose` |
| 16 | `ChanSend` | 17 | `ChanRecv` | 18 | `LockAcquire` |
| 19 | `LockRelease` | 20 | `AtomicLoad` | 21 | `AtomicStore` |
| 22 | `ChanClose` | 23 | `ChanTrySend` | 24 | `ChanWait` |
| 25 | `ChanWake` | 26 | `ChanTimeout` | 27 | `ChanCancel` |
| 28 | `TaskPark` | 29 | `TaskResume` | | |

Payload binary layout (after the 16-byte frame header):

1. `run.id`: `u32` byte length + UTF-8 bytes (non-empty)
2. `fidelity`: `u8` (`0 exact`, `1 local_fast_math`, `2 boundary_tainted`)
3. `profile`: `u32` length + UTF-8 bytes (non-empty)
4. `event_count`: `u32` LE
5. For each event: `seq u64`, `tick u64`, `task u64`, `kind u16`, `payload_len u32`, `payload[_payload_len]`

The event payload bytes are canonical JSON for one JSON object using the canonical JSON rules in VERSIONING.md: only `null`, booleans, strings, arrays, objects and **exact integers in `[-2^53+1, 2^53-1]`**. Floating-point numbers are rejected with `E_RECORD_PAYLOAD` by both sides (encode a float as a string or bit pattern instead); integers outside the exact range are also `E_RECORD_PAYLOAD`. Invariants checked by the receiver:

- Frame length is exactly `24 + payload_len`; magic/version/flags/checksum are checked first.
- `seq` starts at 1 and increases by exactly 1 for every event; `tick` is non-decreasing; `task >= 1`.
- `kind` is one of the ids above; payload bytes are canonical JSON for an object with the value rules above and the payload length is exact.
- Unknown/trailing bytes after the last event fail with `E_RECORD_STRUCTURE`.

## Example

A four-event run `run-001` (profile `vm`, fidelity `exact`): `CapCall` at tick 0, `ChanSend` and `ChanRecv` at ticks 1–2 on resource 7 ticket 1, and `CapCall` at tick 3. Side A takes this logical envelope (must have `contract:"slime.record", encoding:"binary", version:2`) and writes the binary frame; Side B decodes it back to the identical logical envelope.

## Tiny stub

- `sides/a.py` validates the logical envelope and event invariants and encodes the binary frame with FNV-1a checksum. Bad input fails `E_RECORD_STRUCTURE`, `E_RECORD_SEQUENCE`, `E_RECORD_KIND` or `E_RECORD_PAYLOAD`.
- `sides/b.mjs` validates frame magic/version/flags/length/checksum, decodes all fields with a strict cursor, validates event order/kind/canonical payload bytes and payload integer/float rules, and emits the canonical logical envelope. It rejects non-canonical JSON or floating-point/out-of-range payload values (`E_RECORD_PAYLOAD`), bad sequence (`E_RECORD_SEQUENCE`), unknown kind (`E_RECORD_KIND`) and frame corruption (`E_CONTRACT_*`).

## Version 1 → 2 converter

`fixture.v1.hex` is a hex-encoded `SLMREC01` frame: `SLMREC01` magic + `u16` version 1 + `u16` flags 0 + `u32` payload length + payload + FNV-1a checksum, where payload is `run.id`, `fidelity u8`, `profile`, `event_count u32`, and per event `seq u64, task u64, kind u16, payload_len u32, payload bytes` (no `tick`). `convert_v1_to_v2.py` validates the v1 frame (magic, version 1, flags, length, checksum, sequence, kinds, canonical payload objects and integer rules), assigns `tick = seq - 1` (the documented deterministic v1 rule), rewrites magic/version and checksum, and must produce byte-for-byte the same `SLMREC02` frame as Side A for the equivalent logical run. Wrong source versions fail with `E_CONTRACT_VERSION`; malformed v1 frames fail `E_CONVERT_STRUCTURE` / `E_CONVERT_SEQUENCE` / `E_CONTRACT_*`.

## Negative controls

- Binary frame controls: bad magic → `E_CONTRACT_ID`, bumped version → `E_CONTRACT_VERSION`, truncated frame → `E_CONTRACT_TRUNCATED`, flipped checksum byte → `E_CONTRACT_CHECKSUM`.
- Valid-frame control with float event payload `{"x":1.5}` (`fixture.float_payload.hex`) → `E_RECORD_PAYLOAD`.
- Input controls: skip `seq` (1, 4, ...) → `E_RECORD_SEQUENCE`, unknown kind → `E_RECORD_KIND`, empty run id → `E_RECORD_STRUCTURE`.
- Converter fixture must decode to the same expected envelope and equal Side A's bytes.
