# db_postgres

Ordinary Slime PostgreSQL wire protocol v3 package (`packages/db_postgres`): capability-free wire framing (`Startup`, `Parse`, `Bind`, `Describe`, `Execute` with streaming `max_rows`, `Close`, `COPY`, `CancelRequest`, `Sync`, `Terminate`) plus explicit PostgreSQL semantics. Use `crates/slime-store::pg_wire` for full `SCRAM-SHA-256` TCP/TLS pooling and `SLMDBR01` recording/replay.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** `db`
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 1 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`semantics`, `encode_startup`, `encode_parse`, `encode_execute`, `encode_cancel_request`, `encode_sync`, `encode_terminate`

## Usage

```sh
slime check packages/db_postgres --offline
slime verify packages/db_postgres --json
slime test packages/db_postgres --offline --no-record --json
```
