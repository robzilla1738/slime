# db

Shared capability-free database interface (`packages/db`): provider dialects & explicit semantics (SQLite, PostgreSQL, MySQL, Redis), canonical `DbError` classification, migrations with checksum verification, bounded pool admission, cancellation flags, streaming cursor state, bulk batching, schema diff checks, and offline local dev config validation.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 3 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`DbDialect`, `ProviderSemantics`, `for_dialect`, `is_retryable_db_code`, `is_ambiguous_db_code`, `PoolConfig`, `PoolLedger`, `LeaseOutcome`, `new`, `checkout`, `release`, `CancelFlag`, `cancel`, `is_cancelled`, `MigrationEntry`, `validate_migration_plan` (+5 more)

## Usage

```sh
slime check packages/db --offline
slime verify packages/db --json
slime test packages/db --offline --no-record --json
```
