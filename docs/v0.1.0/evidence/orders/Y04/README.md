# Y04 · Support production data applications — Evidence

- **Order:** `Y04` (`docs/v0.1.0/work/Y04.md`)
- **Branch:** `v0.1.0/work/Y04-support-production-data-applications`
- **Base commit (`origin/v0.1.0/integration`):** `7fab8ce676bff3dd349c6acd6c12cfde3cce6a70`
- **Zero edits to** `Cargo.lock`, `tools/ci_perf_baseline.json`, `runtime/`, or any active-claim path (`C03`, `T02`, `T03`, `T07`).
- **Zero new external Rust/JS dependencies. Zero `unsafe` (`#![forbid(unsafe_code)]` in `slime-store`). Zero `SLIME_PERF_OVERRIDE`. Zero hardcoded home-directory paths.**

## Environments & Toolchains

- **Linux x86-64 (`boat.dev --from slime-v010-base`, sandbox deleted after run):** `rustc 1.101.0`, LLVM 23 (`/usr/lib/llvm-23/bin`), `sqlite3 3.45.1`, `PostgreSQL 16.16`, `MariaDB 10.11.14`, `Redis 7.0.15`.
- **macOS ARM64:** build/test runs deferred under `#840` host memory throttle; all builds, tests, and `clippy` ran cleanly on Linux x86-64.

## Deliverable Summary

| Area | Path | Summary |
| --- | --- | --- |
| Unified DB interface & offline replay | `crates/slime-store/src/db_iface.rs` | `DbDialect`, `ProviderSemantics` (SQLite, Postgres, MySQL, Redis), canonical `DbErrorCode` matching `contracts/v007_ops.toml`, `DbValue`/`DbRow`, `CancelToken`, `DbCursor`/`VecCursor`, `DbMigration` (CRC32C checksums + transactional `apply_migrations`), `split_sql_statements`, `DbRecording` (`SLMDBR01` + CRC32C), `RecordingProvider`, deny-by-default `ReplayDbProvider` (zero DB/socket/file replay). |
| Project `.sql` schema files & drift diff | `crates/slime-store/src/schema_file.rs` | Multi-statement `CREATE [TEMP] TABLE`, `ALTER TABLE ADD/DROP`, `CREATE [UNIQUE] INDEX`, `DROP TABLE`, `PRIMARY KEY`/`UNIQUE`/`FOREIGN KEY`/`DEFAULT`/`CHECK`, `load_schema_file`, `check_query_against_schema_file`, `diff_schemas`, `slime_row_struct`. |
| Multi-dialect checked queries | `crates/slime-store/src/sql_check.rs` | `SqlDialect::{Sqlite, Postgres, Mysql}`, comments (`--`, `/* */`, `#` in MySQL), quoted idents, `::type` (Postgres), joins (`INNER`/`LEFT`/`RIGHT`/`FULL`/`CROSS`), subqueries, `UNION [ALL]`, `GROUP BY`/`HAVING`, `CASE`, `CAST`, `COALESCE`, `BETWEEN`/`IN`/`LIKE`/`EXISTS`, `ON CONFLICT`, `RETURNING`, duplicate alias/column detection, aggregate-in-WHERE rejection, non-grouped column rejection, multi-statement rejection, `:name`/`$1`/`?1`/`?` parameter inference. |
| PostgreSQL wire v3 (`--features pg`) | `crates/slime-store/src/pg_wire.rs` | Preserves existing `PgClient`/`PgPool`/`SCRAM-SHA-256`/`SSLRequest`/`CancelRequest` API; adds `PgError::CommitUncertain` after `COMMIT` enters the wire, named prepared statements (`prepare_stmt`, `execute_prepared`, `close_handle`), streaming portal cursors (`query_stream` with `Execute(max_rows)` + `PortalSuspended` + `Close`), `COPY ... FROM STDIN` bulk load (`copy_in_tsv`), `Duration::MAX`-safe pool timeout, and `PgProvider`. |
| MySQL / MariaDB wire v4.1+ (`--features mysql`) | `crates/slime-store/src/mysql_wire.rs` | Pure safe-Rust `HandshakeV10`/`HandshakeResponse41`, `mysql_native_password` (SHA-1) & `caching_sha2_password` fast-auth, `COM_QUERY` + row-by-row streaming cursor (`MysqlCursor` with cancel), `COM_STMT_PREPARE`/`EXECUTE`/`CLOSE`, `KILL QUERY` OOB cancel, RAII `MysqlTx`, `CommitUncertain` tracking, bulk multi-row INSERT batching, `information_schema.columns` drift check, `MysqlPool`, `MysqlProvider`. |
| Redis RESP2/RESP3 (`--features redis`) | `crates/slime-store/src/redis_wire.rs` | Bounded RESP2/RESP3 frame codec (depth/bulk/element limits), `AUTH`, `HELLO 3`, `PING`/`GET`/`SET`/`DEL`, streaming `SCAN` cursor (`RedisScanCursor`) with cancel, `MULTI`/`EXEC`/`DISCARD` RAII `RedisTx` with `CommitUncertain` after `EXEC` enters the wire, `XADD`, pipelining, `RedisPool`, `RedisProvider`. |
| SQLite adapter | `crates/slime-store/src/sqlite_adapter.rs` | Pure safe-Rust persistent `sqlite3` adapter (`exec ... 2>&1` argv `$1` — zero shell interpolation, keeps tx alive for rollback after errors), WAL + `synchronous=FULL`, safe typed literal & `X'...'` hex blob binding, row-by-row JSON streaming cursor with kill-on-cancel, batched multi-row bulk load in one tx, `PRAGMA table_info` schema drift check, `SqlitePool`, `SqliteProvider`. |
| Dev-time `sql_check.<T>` upgrade | `crates/slime-check/src/t13_t14_t20_t21.rs` | Refuses multi-statement tails, duplicate `INSERT` columns, duplicate `SELECT` aliases, unknown `UPDATE SET` columns, and strips single-quoted literals before checking `WHERE`/`:param`. |
| Ordinary Slime packages (`edition = "2026"`) | `packages/{db,db_sqlite,db_postgres,cache,queue,object_store}` | Shared capability-free DB interface + `dev_local.toml` offline profile, `Db`-backed SQLite adapter (`libsqlite3`), PGv3 wire framing package, bounded LRU+TTL cache with tag invalidation & RESP2 codec, durable queue state machine with visibility timeouts/retry backoff/dedup/DLQ, SHA-256 content-addressed `Fs`-backed object store with traversal guards & `If-Match`/`If-None-Match`. |
| CI real-server workflow | `.github/workflows/y04-databases.yml` | Runs `postgres:17`, `mariadb:11`, `redis:7` service containers + `sqlite3` against `y04_checked_queries_30`, `y04_wire_fault_sweep`, and `y04_live_servers`. |
| Integration suites | `crates/slime-store/tests/y04_*.rs`, `crates/slime-cli/tests/y04_data_apps.rs` | Proof-first baseline suite, 46 wrong-query kinds, byte-by-byte read+write fault sweep across PG/MySQL/Redis, all 4 live servers, 6 Slime packages, native SQLite app, dev-time `E0334`. |

## Proof-First Failing Controls (`y04_proof_first.rs`)

- **Pre-fix baseline (`7fab8ce6`, `cargo test --locked -p slime-store --test y04_proof_first`):** **`3 passed; 5 failed`**
  - Passed controls: `control_valid_select_with_join_and_params_passes`, `proof_negative_limit_must_be_rejected`, `proof_multi_statement_injection_tail_must_be_rejected`.
  - Failed pre-fix: `proof_duplicate_insert_column_must_be_rejected`, `proof_aggregate_in_where_must_be_rejected`, `proof_non_grouped_column_with_aggregate_must_be_rejected`, `proof_duplicate_table_alias_must_be_rejected`, `proof_duplicate_select_alias_must_be_rejected`.
- **Post-fix (`--no-default-features`):** **`8 passed; 0 failed`** (`0.00s`).

## Verification Results (Linux x86-64 `boat.dev`)

```sh
export PATH="/usr/lib/llvm-23/bin:$PATH"
cargo check --locked -p slime-store --no-default-features
cargo check --locked -p slime-store --features pg
cargo check --locked -p slime-store --features mysql
cargo check --locked -p slime-store --features redis
cargo test --locked -p slime-store --features drivers -- --skip one_million_crash_injected_wal_and_cow_trials_preserve_serializability --skip million_simulated_power_cuts --skip one_gib_store_cold_recovery_under_one_second --nocapture
SLIME_Y04_PG_URL="postgres://slime:slime_ci_pw@127.0.0.1:5432/slime_y04" \
SLIME_Y04_MYSQL_URL="mysql://slime:slime_ci_pw@127.0.0.1:3306/slime_y04" \
SLIME_Y04_REDIS_URL="redis://127.0.0.1:6379" \
SLIME_PG_TEST_URL="postgres://slime:slime_ci_pw@127.0.0.1:5432/slime_y04" \
cargo test --locked -p slime-store --features drivers --test y04_live_servers --test pg_wire_qual -- --ignored --nocapture
cargo test --locked -p slime-lower --test t11_t12_t13_t14_t20_t21_parity t20_stored_and_sql_check_and_t21_embed -- --nocapture
cargo test --locked -p slime-lower --test t12_parity_part2 -- --nocapture
cargo test --locked -p slime-cli --test y04_data_apps -- --nocapture
bash tools/check_docs_codeblocks.sh
cargo clippy --locked -p slime-store --features drivers --all-targets -- -D warnings
cargo clippy --locked --workspace --all-targets -- -D warnings
```

- **Standalone feature matrix:** `--no-default-features`, `--features pg`, `--features mysql`, `--features redis` all **PASS** (`0` warnings).
- **`slime-store` existing regressions:** `embedded_qual` **3/3**, `pg_wire_qual` **2/2** (`+1/1` live PG **PASS**), `s06_powercut_million` (pool/migration/index) **1/1**, `s06_proof_first` **3/3**, `s06_review_store_adversarial` **10/10**, `t20_store_sql` **4/4**.
- **`y04_checked_queries_30`:** **4/4 PASS** — **46/46 distinct wrong-query kinds** refused at check time (exceeds the 30-kind raised bar), schema file inference & `slime_row_struct`, schema drift diff, provider semantics, migration checksum & rollback, `SLMDBR01` CRC tampering refusal & zero-DB replay rejecting mutated queries.
- **`y04_wire_fault_sweep`:** **3/3 PASS** — byte-by-byte broken-connection cuts across every read and write byte offset during PostgreSQL, MySQL, and Redis transactions (`0` lost, `0` doubled transactions; `CommitUncertain` after commit/EXEC bytes enter wire, clean non-ambiguous error before).
- **Live real servers (`y04_live_servers` + `pg_wire_qual`):**
  - **SQLite 3.45.1:** **PASS** (migration v1 + forced failure rollback, product tx, duplicate idemp rollback, 10,000-row batched bulk load, streaming JSON cancel after 25 rows, `PRAGMA table_info` schema drift check, bounded pool timeout, DB file deleted + offline `SLMDBR01` replay).
  - **PostgreSQL 16.16:** **PASS** (SCRAM-SHA-256, migration v1 + forced failure rollback, product tx, duplicate idemp rollback, `COPY FROM STDIN` 10,000 rows, streaming portal cursor cancel after 25 rows, catalog drift check, `CancelRequest`, bounded pool timeout).
  - **MariaDB 10.11.14:** **PASS** (`HandshakeV10` + `mysql_native_password`, migration v1 + forced failure keeping `schema_version=1`, product tx, duplicate idemp rollback, 10,000-row multi-row INSERT bulk load, row-by-row streaming cursor cancel after 25 rows, bounded pool timeout).
  - **Redis 7.0.15:** **PASS** (`PING`/`SET`/`GET`, `SCAN` streaming cancel, `MULTI`/`EXEC` tx, `XADD` stream, bounded pool timeout, zero-DB `SLMDBR01` replay).
- **`slime-lower` T20 parity:** `t20_stored_and_sql_check_and_t21_embed` **1/1 PASS**, `t12_parity_part2` **24/24 PASS**.
- **`slime-cli::y04_data_apps`:** **3/3 PASS** (`slime test --offline` across all 6 packages `db`/`db_sqlite`/`db_postgres`/`cache`/`queue`/`object_store`, native compiled SQLite `Db.*` app with forced migration failure rollback + product tx + duplicate idempotency rollback + cancel at 12 rows, and 4 dev-time `E0334` `sql_check.<Order>` checks).
- **`check_docs_codeblocks.sh`:** **95/95 OK** (`check=11, run=47, compile_fail=37, ignore=0`).
- **Clippy:** `slime-store --features drivers --all-targets -- -D warnings` **0 warnings**; workspace `--all-targets -- -D warnings` **0 warnings** (`26.63s`).
- **Post-clippy re-runs:** `y04_checked_queries_30` **4/4** (`0.00s`), `y04_live_servers` SQLite **1/1** (`0.13s`), `y04_wire_fault_sweep` **3/3** (`0.27s`), `y04_live_servers --ignored` PG16/MariaDB/Redis **3/3** (`3.21s`), `y04_data_apps` **3/3** (`0.85s`).

## Scorecard Mapping (`A01, A23, A24, A25, A26`)

- **A01 (Correctness):** 5/5 proof-first gaps fixed, 46/46 wrong-query kinds rejected at check time, byte-by-byte fault sweeps (PG/MySQL/Redis) show 0 lost / 0 doubled transactions, all 4 real servers green, zero warnings/stubs/`unsafe`. Honest caveat: macOS ARM64 rerun deferred per `#840`.
- **A23 (First-use success):** Offline `packages/db/dev_local.toml` profile requires zero external daemons; `slime check` flags schema mismatches with `E0334` + typo hints; 20-developer external study remains outside this order's scope.
- **A24 (Application breadth):** Ordinary capability-scoped packages ship for `db`, `db_sqlite`, `db_postgres`, `cache`, `queue`, and `object_store`, each exposing provider semantics explicitly; second-team registry publishing remains outside this order's scope.
- **A25 (Reason to switch):** Zero-dependency pure safe-Rust PG/MySQL/Redis clients + zero-DB `SLMDBR01` replay + compile-time SQL checking across 46 wrong-query kinds; full paired peer benchmarking against external ecosystems remains outside this order's scope.
- **A26 (Maintenance and trust):** Default-deny `Db`/`Fs` capability grants, `#![forbid(unsafe_code)]`, explicit `CommitUncertain` ambiguity handling, CRC32C-checked migrations and recordings, visible provider semantic differences (MySQL non-transactional DDL, Redis non-rollback `MULTI`/`EXEC`).

## Remaining Risks & Honest Disclosures

- **macOS ARM64:** not executed locally under `#840` host memory throttle.
- **MySQL `caching_sha2_password` full-auth:** fast-auth (`0x03`) and `mysql_native_password` are implemented; full-auth (`0x04`) returns an explicit `MysqlError::Auth` requiring TLS or pre-cached auth (no silent downgrade).
- **MySQL non-transactional DDL:** `ProviderSemantics::for_dialect(DbDialect::Mysql).transactional_ddl` is honestly `false`; `apply_migrations` runs optional `down_sql` on failure.
- **Redis `MULTI`/`EXEC`:** `tx_rollback_on_error` is honestly `false`; `SCAN` cursor is cooperative across batches.
- **Slime `packages/db_postgres`:** provides pure capability-free PGv3 wire framing and semantics; full `SCRAM-SHA-256` TCP/TLS pooling lives in `crates/slime-store::pg_wire`.
- **Slime `packages/cache` & `packages/queue`:** provide bounded zero-capability state machines + RESP2 codec; durable SQLite/Redis storage lives in `slime-store`.
- **`y04-databases.yml` CI workflow:** added for real `postgres:17`, `mariadb:11`, `redis:7` service containers; has not yet executed on GitHub Actions prior to PR creation.
- **Windows x86-64 / Linux ARM64:** unrun in this order.
- **`slime-store` full 1M crash & 1 GiB recovery tests:** skipped in the fast iteration command (`embedded_qual`, `s06_proof_first`, `s06_review_store_adversarial`, `t20_store_sql` non-1M all ran and passed; core `wal.rs`/`store.rs` were untouched by Y04).
- **Pre-existing non-Y04 `slime-lower` note:** `t12_conc_and_par_for_4_backend_parity`, `t14_secret_redaction_and_explicit_expose`, and `t18_scalar_asin_acos_parity_and_fast_math` failed only when `/usr/lib/llvm-23/bin` was absent from `PATH` (`wasm-ld-18` not installed).
