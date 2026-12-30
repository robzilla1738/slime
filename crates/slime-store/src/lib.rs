//! Crash-safe `stored` WAL/CoW engine, schema evolution, multi-dialect `comptime`
//! SQL checker & project schema files, unified database interface with offline
//! recordings (`SLMDBR01`), independent on-disk inspector, strict JSON canonicalizer,
//! SQLite adapter, and feature-gated pure safe-Rust PostgreSQL (`pg`), MySQL/MariaDB
//! (`mysql`), and Redis (`redis`) wire clients.

#![forbid(unsafe_code)]

pub mod crc;
pub mod db_iface;
pub mod inspect;
pub mod json_canon;
pub mod migrate;
#[cfg(feature = "mysql")]
pub mod mysql_wire;
#[cfg(feature = "pg")]
pub mod pg_wire;
pub mod pool;
#[cfg(feature = "redis")]
pub mod redis_wire;
pub mod schema_file;
pub mod sql_check;
pub mod sqlite_adapter;
pub mod store;
pub mod wal;

pub use crc::crc32c;
pub use db_iface::{
    apply_migrations, split_sql_statements, CancelToken, DbCursor, DbDialect, DbErr, DbErrorCode,
    DbMigration, DbPoolConfig, DbProvider, DbRecording, DbRow, DbValue, MigrationReport,
    PoolMetrics, ProviderSemantics, RecordedOp, RecordedReply, RecordingEntry, RecordingProvider,
    ReplayDbProvider, VecCursor,
};
pub use inspect::{inspect_bytes, inspect_dir, verify_index_invariants, InspectedStore};
pub use json_canon::{canonicalize_json, JsonCanonError};
pub use migrate::{
    decode_schema, encode_schema, migrate_record, migrate_record_with, plan_migration, FieldType,
    MigrationError, SchemaField, SchemaPlan, SqlValue, StructSchema,
};
#[cfg(feature = "mysql")]
pub use mysql_wire::{
    mysql_native_scramble, mysql_sha2_scramble, read_packet as read_mysql_packet,
    write_packet as write_mysql_packet, MysqlClient, MysqlColumn, MysqlCursor, MysqlError,
    MysqlPool, MysqlPooledConn, MysqlProvider, MysqlTx,
};
#[cfg(feature = "pg")]
pub use pg_wire::{
    BackendMsg, FrontendMsg, PgClient, PgConnectConfig, PgCursor, PgError, PgParam, PgPool,
    PgProvider, PgQueryResult, PgTlsConfig, PgTlsConnector, PgTx, PgValue, ScramClient,
    ScramServer, SslMode,
};
pub use pool::{StoreLease, StorePool};
#[cfg(feature = "redis")]
pub use redis_wire::{
    encode_resp_command, read_resp_value, RedisClient, RedisError, RedisPool, RedisPooledConn,
    RedisProvider, RedisScanCursor, RedisTx, RespValue,
};
pub use schema_file::{
    check_query_against_schema_file, diff_schemas, load_schema_file, parse_schema_sql,
    slime_row_struct, ColumnDiff, ForeignKeyDef, IndexDef, SchemaDiff, SchemaFile,
};
pub use sql_check::{
    check_sql, check_sql_dialect, parse_create_table, CheckedQuery, QueryKind, ResultColumn,
    SqlCheckError, SqlDialect,
};
pub use sqlite_adapter::{
    bind_sqlite_params, SqliteClient, SqliteCursor, SqlitePool, SqlitePooled, SqliteProvider,
};
pub use store::{CommitOutcome, IdempotencyOutcome, IdempotencyRecord, Store, StoreStats, Tx};
pub use wal::{
    decode_wal_frame, encode_wal_frame, MemStoreFs, OsStoreFs, StoreError, StoreFs, WalOp,
    WAL_FRAME_MAGIC,
};
