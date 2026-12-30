# Dispatch Live flagship contract

**Contract** `slime.dispatch_live` · **Version** 1 · **Schema** `dispatch-live/1`

This is the shared format contract for the v0.1.0 Dispatch Live flagship. F02,
F03 and F04 implement the product against it. The independent scalar oracle
lives in [`bench/v008/oracle/live_oracle.py`](../../../bench/v008/oracle/live_oracle.py)
and the independent durable-receipt checker lives in
[`bench/v008/oracle/live_receipt.py`](../../../bench/v008/oracle/live_receipt.py).
Neither imports production kernels, the server, Slime packages or the old
Dispatch oracle. Machine-readable constants are in
[`contract.toml`](contract.toml); canonical sample records are in
[`examples.json`](examples.json).

The old Dispatch application, its `packages/dispatch_score` package, its
100,003-point benchmark and its `dispatch.contract` replay remain separate and
unchanged. Dispatch Live is the new 1,048,579-point product.

## 1. Canonical data rules

All wire, receipt, ledger, frame and fixture JSON is canonical UTF-8:

- object keys are sorted in ASCII order;
- no whitespace outside strings; separators are `,` and `:`;
- integers are base-10 with no leading `+` or zero (zero is `0`), never floats;
- booleans are `true` and `false`; `null` appears only where a field below
  explicitly allows it;
- duplicate object keys, non-finite numbers, extra fields and missing required
  fields are malformed;
- canonical JSON bytes are `json.dumps(value, sort_keys=True,
  separators=(",", ":"), ensure_ascii=True, allow_nan=False)` encoded as ASCII.
  All keys and string values in this contract are ASCII.

Validation and type checks happen before arithmetic. A JSON boolean is never an
integer, including where the range would otherwise include `0` or `1`.

All unsigned widths are inclusive: `u32` is `0..4294967295`, `u64` is
`0..18446744073709551615`, `i32` is `-2147483648..2147483647`. `id` is a `u32`
and `0` is a valid ID: no sentinel may hide a valid ID. A result uses an explicit
list and never a reserved ID.

## 2. Input formats

### 2.1 Location

Required fields, no others:

| Field | Type and range | Meaning |
| --- | --- | --- |
| `id` | `u32` | Unique location identity |
| `x`, `y` | integer `0..32767` | Coordinates on the bounded grid |
| `capacity` | `u32` | Nonnegative available slots; `0` is full |
| `closed` | `0` or `1` | `1` means unavailable regardless of capacity |
| `version` | `u32` | Logical version of this location |

A snapshot rejects malformed coordinates or a duplicate `id` before any
arithmetic. Malformed values produce failure code `malformed_snapshot`; a
duplicate ID produces `duplicate_location_id`.

### 2.2 Snapshot

```json
{"generation":0,"locations":[],"tick_seq":0}
```

| Field | Type | Meaning |
| --- | --- | --- |
| `generation` | `u64` | Committed world generation |
| `tick_seq` | `u64` | Last committed tick sequence number |
| `locations` | array of Location | Unique IDs; input order is irrelevant |

The canonical snapshot sorts `locations` by ascending `id`. Its SHA-256 digest
over canonical JSON bytes is the logical state digest (`state_sha256` in a
frame and in a holdout expectation).

### 2.3 Query

```json
{"radius":1,"x":10,"y":10}
```

| Field | Type and range | Meaning |
| --- | --- | --- |
| `x`, `y` | `0..32767` | Query center |
| `radius` | `0..65535` | Inclusive search radius |

The squared radius is `radius * radius`, computed in wide arithmetic; its
maximum legal value is `4294836225` and still fits in `u32`.

### 2.4 Tick and events

```json
{"count":1,"events":[{"dx":1,"dy":0,"id":7,"kind":"move"}],"generation":0,"seq":1}
```

| Field | Type | Meaning |
| --- | --- | --- |
| `seq` | `u64` | Tick sequence number; must equal committed `tick_seq + 1` |
| `generation` | `u64` | Must equal committed `generation` |
| `count` | `u32` | Must equal `len(events)` |
| `events` | array | Ordered displacement or capacity events |

Two event kinds exist. Each event touches one location; the same location may
not appear twice in one tick (`duplicate_tick_target`).

- `{"dx":i32,"dy":i32,"id":u32,"kind":"move"}` adds `dx` and `dy` and reflects
  each coordinate into `0..32767`.
- `{"capacity":u32,"closed":0|1,"id":u32,"kind":"capacity"}` sets capacity and
  closed state together.

A tick is atomic. Validate the whole tick and every target before changing any
state. Any failure leaves the snapshot byte-for-byte unchanged.

- `seq <= tick_seq` fails `repeated_tick` (HTTP/status class 409).
- `seq != tick_seq + 1`, a skipped sequence, or `count != len(events)` fails
  `truncated_tick` (400). A skipped sequence is checked before generation.
- `generation != snapshot.generation` fails `stale_generation` (409).
- a missing event target fails `unknown_location` (404).
- a modified location already at `version = 4294967295` fails
  `version_overflow` (409). A world already at maximum `generation` fails
  `generation_overflow` (409).

Reflection is the periodic triangular wave over the inclusive endpoints
`0..32767` with period `65534`:

```text
ring = value mod 65534                 (nonnegative remainder)
reflect(value) = ring                  if ring <= 32767
                65534 - ring           otherwise
```

Examples: `reflect(-1) = 1`, `reflect(32767) = 32767`, `reflect(32768) = 32766`,
`reflect(65534) = 0`. Every event increments its target's `version` by one on
commit. A committed tick increments `generation` by one and sets
`tick_seq = seq`. Its acknowledged body is canonical JSON
`{"generation":G,"tick_seq":S}` with status 200 (or the structured failure
body below on rejection).

## 3. Score, tie and selection result

For an eligible location with wide integer arithmetic:

```text
dx = location.x - query.x
dy = location.y - query.y
distance_squared = dx * dx + dy * dy
```

The maximum legal squared distance is `2 * 32767 * 32767 = 2147352578` and
fits in the production `u32` calculation. The oracle uses unbounded Python
integers so it also validates the boundary independently of `u32` wrapping.

A location is **eligible** exactly when:

- `closed == 0`;
- `capacity > 0`;
- `distance_squared <= query.radius * query.radius` (inclusive).

Eligibility is re-evaluated against the committed location and query at the
moment of reservation. Top-eight membership is not required to reserve; only
current eligibility, the observed version and the observed generation are
revalidated.

Ranking order is ascending `(distance_squared, id)`: lower squared distance
first, and on an exact tie the lower ID wins regardless of input order. The
result contains the first eight eligible locations, or fewer when fewer
qualify, or an empty list. No sentinel ID is inserted for missing results.

Selection result record:

```json
{"generation":0,"query":{"radius":1,"x":10,"y":10},
 "results":[{"distance_squared":1,"id":7},{"distance_squared":1,"id":11}],
 "tick_seq":0}
```

| Field | Meaning |
| --- | --- |
| `generation`, `tick_seq` | Snapshot that was ranked |
| `query` | Canonical query |
| `results` | `0..8` rows sorted by `(distance_squared, id)` |

The tiny oracle example from the roadmap uses the locations above: ID 3 is
full at the center, ID 5 is closed at the center, and IDs 11 and 7 are one slot
each at `(11,10)` and `(9,10)`. Both input orders return `[7, 11]`.

## 4. Occupancy, reservation and durable receipt

The durable state is one snapshot plus reservations and an append-only ledger.
Each reservation consumes one slot at commit; cancellation restores one slot
exactly once. Capacity never becomes negative.

### 4.1 Reserve request

```json
{"generation":0,"id":1,"point":7,"radius":1,"version":0,"x":10,"y":10}
```

| Field | Type and range | Meaning |
| --- | --- | --- |
| `id` | `u32`, `1..4294967295` | Idempotency key and request identity |
| `point` | `u32` | Location ID |
| `version` | `u32` | Observed location version |
| `generation` | `u64` | Observed world generation |
| `x`, `y` | `0..32767` | Query center |
| `radius` | `0..65535` | Inclusive query radius |

The persisted request identity is the canonical JSON string of the validated
request. Structurally invalid input returns `malformed_request` (400) with no
state change. Rules apply in this exact order:

1. **Idempotency first.** If `id` already names a reservation:
   - identical canonical request -> return the stored original 201 receipt
     bytes, status 201, and change nothing (even if later cancelled or the
     world generation advanced);
   - different canonical request -> `idempotency_mismatch` (409), no change.
2. `generation != world.generation` -> `stale_generation` (409), no change.
3. Missing `point` -> `unknown_location` (404), no change.
4. `version != location.version` -> `stale_version` (409), no change.
5. Location not eligible per section 3 -> `ineligible` (409), no change.
6. `location.version == u32 max` -> `version_overflow` (409);
   `world.generation == u64 max` -> `generation_overflow` (409);
   ledger sequence at `u64 max` -> `ledger_overflow` (409). No change.
7. Commit atomically: `capacity -= 1`, `version += 1`, `generation += 1`,
   append ledger event `reserved`, store reservation and receipt bytes.

Success status 201, exact canonical body:

```json
{"generation":1,"id":1,"point":7,"version":1}
```

`generation` is the commit generation and `version` is the location version
after the reservation.

### 4.2 Cancel request

```json
{"generation":1,"id":1}
```

`id` is the reservation request ID to cancel; `generation` is the observed
world generation. Rules in order:

1. Invalid shape/range -> `malformed_request` (400), no change.
2. Unknown reservation `id` -> `unknown_reservation` (404), no change.
3. Already cancelled -> return the stored original cancel receipt bytes with
   status 200 and change nothing, even if the supplied generation is stale.
4. `generation != world.generation` -> `stale_generation` (409), no change.
5. Location missing -> `unknown_location` (404). Version, capacity, generation
   or ledger at maximum -> the matching `*_overflow` (409). No change.
6. Commit atomically: `capacity += 1`, `version += 1`, `generation += 1`, mark
   the reservation cancelled once, append ledger event `cancelled`, store the
   cancel receipt bytes.

Success status 200, exact canonical body:

```json
{"cancelled":true,"generation":2,"id":1,"point":7,"version":2}
```

Cancelling twice does not increment capacity or version again. Reserving again
with the original cancelled request identity still recovers the original 201
reserve receipt and does not consume another slot.

### 4.3 Durable observations and ledger

The independent checker replays the full state machine. Its trace format is
`dispatch-live-receipt-trace/1`:

```json
{"contract":"dispatch-live-receipt-trace/1","initial":Snapshot,
 "steps":[{"op":"reserve|cancel|tick","request":{...},
           "response":{"status":201,"body":"<exact UTF-8 bytes>"},
           "observation":Observation}],
 "final":Observation}
```

Observation record (all lists sorted canonically):

```json
{"generation":G,
 "ledger":[{"generation":G,"kind":"reserved|cancelled|tick","point":P|null,
            "request_id":R|null,"seq":N,"tick_seq":T|null}],
 "locations":[Location...],
 "reservations":[{"cancel_receipt":"<string>|null","cancelled":0|1,"id":R,
                  "point":P,"receipt":"<string>","request":"<canonical request>",
                  "status":201}],
 "tick_seq":T}
```

- `locations` is sorted by `id`; `reservations` by `id`; `ledger` by `seq`.
- `cancel_receipt` is `null` until cancellation commits, then the exact stored
  cancel receipt string. `receipt` is the exact stored reserve receipt string.
- Ledger `seq` starts at 1 and increments exactly once per committed mutation.
  A `tick` event has `point=null`, `request_id=null`, `tick_seq=S`; reserve and
  cancel events have `tick_seq=null`.
- The checker compares every response status and byte string exactly and every
  intermediate `Observation` exactly. A trace whose final observation matches
  but whose intermediate observation differs fails with
  `INTERMEDIATE_STATE_MISMATCH`. This catches a wrong intermediate write even
  when a later compensating write hides it from final-state bytes.

## 5. Render and frame format

Rendering is split into exact logical observation and separately registered
raster evidence. Logical state and selected IDs are authoritative and have no
tolerance.

Frame record:

```json
{"frame_id":0,"generation":0,"height":8,"query":{"radius":1,"x":10,"y":10},
 "raster":{"mode":"cpu_reference","profile":"exact","sha256":"<64 hex>"},
 "selected_ids":[7,11],"state_sha256":"<64 lowercase hex>",
 "tick_seq":0,"width":8}
```

| Field | Type and range | Meaning |
| --- | --- | --- |
| `frame_id` | `u64` | Frame identity |
| `generation`, `tick_seq` | `u64` | Exact logical snapshot |
| `width`, `height` | `1..4096` | Frame dimensions |
| `query` | Query | Query that produced the selection |
| `selected_ids` | array of `0..8` `u32` | Exact selected IDs in rank order |
| `state_sha256` | 64 lowercase hex | Canonical snapshot digest |
| `raster` | object, optional | Raster evidence separated from logical comparison |

Raster record fields are exactly `mode` (`cpu_reference` or `device`),
`profile` (a registered tolerance profile) and `sha256` (digest of raw `rgb8`
row-major bytes, `width * height * 3` bytes). The only profile registered at
contract version 1 is `exact`: `max_channel_delta = 0`,
`max_changed_pixels = 0`, with `cpu_reference` as the reference mode. Any other
profile fails `UNREGISTERED_TOLERANCE`; a nonzero tolerance needs a separately
registered profile and evidence, never an implicit allowance. `check_frame`
compares `generation`, `tick_seq`, `query`, `state_sha256` and `selected_ids`
exactly, and compares `raster.sha256` exactly with the supplied reference digest
when one is present. CPU-only offline operation uses the same logical fields and
`cpu_reference` raster mode with no device requirement.

## 6. Failure format

Wire failures are canonical JSON bodies:

```json
{"error":"stale_version","status":409}
```

Keys are `error` then `status`. The status in the body equals the response
status. The pinned codes and statuses are in
[`contract.toml`](contract.toml): validation errors are 400, missing location or
reservation are 404, and conflicts/overflows are 409. Failure responses never
mutate state.

The independent components also raise local checker diagnostics (uppercase
codes in `contract.toml [checker]`): `TIE_ORDER`, `MISSING_RESULT`,
`DUPLICATE_RESULT_ID`, `UNEXPECTED_RESULT_ID`, `DISTANCE_MISMATCH`,
`RESULT_HEADER_MISMATCH`, `MALFORMED_RESULT`, `RESPONSE_MISMATCH`,
`DOUBLE_RESERVATION`, `STALE_GENERATION_ACCEPTED`, `INTERMEDIATE_STATE_MISMATCH`,
`FINAL_STATE_MISMATCH`, `MALFORMED_OBSERVATION`, `MALFORMED_TRACE`,
`LOGICAL_FRAME_MISMATCH`, `RASTER_MISMATCH`, `UNREGISTERED_TOLERANCE`. These are
verification outcomes, not wire responses.

## 7. Frozen public seeds and sealed holdouts

The generator is `dispatch-live-fixture/1` with `SplitMix64` (increment
`0x9E3779B97F4A7C15`, multipliers `0xBF58476D1CE4E5B9` and
`0x94D049BB133111EB`, shifts 30, 27 and 31). Its canonical digest stream is:

```text
"dispatch-live-fixture/1\n"
"seed=<decimal>\n"
"count=<decimal>\n"
for each id 0..count-1:
  canonical location JSON + "\n"
"queries\n"
for each query:
  canonical query JSON + "\n"
```

Each location draws three 64-bit values `a, b, c` in order:
`x = a % 32768`, `y = b % 32768`, `capacity = c % 4`, `closed = (c >> 8) & 1`,
`version = (c >> 16) & 7`, with sequential `id`. Each query draws `a, b, c`:
`x = a % 32768`, `y = b % 32768`, `radius = c % 65536`.

- [`bench/v008/oracle/live_public_seeds.json`](../../../bench/v008/oracle/live_public_seeds.json)
  freezes public seed names, seed integers, counts, query counts and expected
  SHA-256 digests. Public counts cover zero through seven, 17, 100003 (the old
  benchmark count) and 1048579 (the Dispatch Live count).
- [`bench/v008/oracle/live_holdouts/manifest.json`](../../../bench/v008/oracle/live_holdouts/manifest.json)
  seals independent selection, tick, frame and receipt traces with SHA-256
  digests and custodian `independent-review`. Holdout files live under
  `bench/v008/oracle/live_holdouts/`, outside production code, and production
  packages/apps must never import or read them. Holdout inputs are fixed
  independent cases and use no public fixture seed.

Both were generated once by `bench/v008/oracle/freeze_live_fixtures.py` and are
frozen; tests recompute and compare every digest. The contract examples live at
`apps/dispatch/live/examples.json` and are validated by the same oracle and
checker.

## 8. Verification obligations

`python3 -B bench/v008/oracle/test_live_oracle.py -v` proves:

- exhaustive zero-to-seven location validation: all `2^7` subsets, every input
  permutation (`13,700` permutations) and eight boundary/tie/occupancy queries
  (`109,600` ranked cases) agree with a separately written literal definition
  and with the direct eligibility/order property;
- all zero-to-seven subsets survive tick movement, reflection and atomic
  validation;
- mutants are rejected: tie reversal (`TIE_ORDER`), a missing tail lane
  (`MISSING_RESULT`), double reservation (`DOUBLE_RESERVATION`), stale
  generation accepted (`STALE_GENERATION_ACCEPTED`), and a wrong intermediate
  update whose responses and final bytes are exactly correct
  (`INTERMEDIATE_STATE_MISMATCH`);
- malformed inputs, duplicates, wide boundary distances, frame tolerances,
  public seed digests and sealed holdout digests;
- the oracle and receipt checker import only standard-library modules plus
  each other and contain no production-kernel reference.

Scorecard rows for this order: A01 (correctness), A12 (exact top eight and
durable ledger contract; physical GPU latency remains with F02–F04), A21/A24
(portable formats and clean isolated reference), and the applicable parts of
A10/A11/A16/A22 as contract inputs/measurements for later orders. F01 does not
claim hardware frames, throughput, energy or a finished appliance; those stay
open for F02–F04 and physical qualification.
