//! Crash-safe `stored` WAL/CoW engine, schema evolution, `comptime` SQL checker,
//! independent on-disk inspector, strict JSON canonicalizer, and optional
//! feature-gated (`pg`) pure safe-Rust PostgreSQL wire v3 client.

#![forbid(unsafe_code)]

pub mod crc;
pub mod inspect;
pub mod json_canon;
pub mod migrate;
#[cfg(feature = "pg")]
pub mod pg_wire;
pub mod pool;
pub mod sql_check;
pub mod store;
pub mod wal;

pub use crc::crc32c;
pub use inspect::{inspect_bytes, inspect_dir, verify_index_invariants, InspectedStore};
pub use json_canon::{canonicalize_json, JsonCanonError};
pub use migrate::{
    decode_schema, encode_schema, migrate_record, migrate_record_with, plan_migration, FieldType,
    MigrationError, SchemaField, SchemaPlan, SqlValue, StructSchema,
};
#[cfg(feature = "pg")]
pub use pg_wire::{
    BackendMsg, FrontendMsg, PgClient, PgConnectConfig, PgError, PgParam, PgPool, PgQueryResult,
    PgTlsConfig, PgTlsConnector, PgTx, PgValue, ScramClient, ScramServer, SslMode,
};
pub use pool::{StoreLease, StorePool};
pub use sql_check::{
    check_sql, parse_create_table, CheckedQuery, QueryKind, ResultColumn, SqlCheckError,
};
pub use store::{CommitOutcome, IdempotencyOutcome, IdempotencyRecord, Store, StoreStats, Tx};
pub use wal::{
    decode_wal_frame, encode_wal_frame, MemStoreFs, OsStoreFs, StoreError, StoreFs, WalOp,
    WAL_FRAME_MAGIC,
};
