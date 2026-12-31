# db_sqlite

Ordinary Slime SQLite adapter (`packages/db_sqlite`) over the capability-gated `Db` runtime (`libsqlite3` WAL + `synchronous=FULL`): prepared statements, streaming cursor iteration with cancellation, transactional migrations with rollback on failure, bulk batched insert, and product order tx.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** `db`
- **Grants / effects:** `Db`
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 1 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`semantics`, `exec_sql`, `apply_step_tx`, `read_schema_version`, `place_order_tx`, `stream_count_with_cancel`

## Usage

```sh
slime check packages/db_sqlite --offline
slime verify packages/db_sqlite --json
slime test packages/db_sqlite --offline --no-record --json
```
