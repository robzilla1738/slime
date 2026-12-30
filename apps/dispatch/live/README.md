# Dispatch Live scalar product (`F02`)

Implements `apps/dispatch/live/CONTRACT.md` (`slime.dispatch_live`, `dispatch-live/1`)
across one shared pure-Slime package (`packages/dispatch_live`) reused by the
native CLI, durable HTTP+SQLite server, and offline browser Wasm bundle.
The historical Dispatch app (`apps/dispatch/server`, `apps/dispatch/web`,
`packages/dispatch_score`, and the 100,003-point workload) stays separate and
unchanged.

## Components

- `packages/dispatch_live/` — pure, capability-free scalar Slime package:
  validation, periodic triangular reflection (`0..32767`, period `65534`),
  exact wide-integer squared distances (`0..2147352578`), stable compaction,
  top-eight selection (no sentinel ID; `id = 0` valid), SplitMix64 fixture
  generator + streaming SHA-256 digest (`std/crypto`), reserve/cancel state
  guards, reference RGB8 pixel rules, and `wire` strict JSON codec.
- `apps/dispatch/live/cli/` — native Slime CLI (`fixture-digest`, `query`,
  `compact`, `tick`, `frame`, `run`). File inputs are relative to
  `SLIME_GRANT_FS_ROOT` (rooted capability security).
- `apps/dispatch/live/server/` — native Slime loopback HTTP+SQLite server
  (`GET /health`, `/snapshot`, `/observe`, `/query`, `/frame`; `POST /query`,
  `/tick`, `/reserve`, `/cancel`). Lossless `0..u64::MAX` metadata is stored
  as 16-hex-char lowercase TEXT; `PRAGMA synchronous=FULL` + WAL mode;
  `PRAGMA data_version` guards the in-memory snapshot cache against external
  writes.
- `apps/dispatch/live/web/` — thin browser client, local loopback runner
  (`127.0.0.1:8792` / `8793`, disjoint from old Dispatch `8790` / `8791`),
  and offline single-file HTML bundle builder (`target/dispatch-live/index.html`,
  no external CDN or npm dependencies).
- `apps/dispatch/live/events.schema.json` — JSON Schema (draft 2020-12) for
  `dispatch-live-receipt-trace/1` and `dispatch-live-events/1`.

## Build and verify

```sh
slime check packages/dispatch_live
slime test packages/dispatch_live --offline
bash apps/dispatch/live/cli/build.sh
bash apps/dispatch/live/server/build.sh
bash apps/dispatch/live/web/build.sh
node apps/dispatch/live/web/bundle.mjs
node apps/dispatch/live/web/test.mjs
python3 -B apps/dispatch/live/tests/f02_proof_first.py -v
```
