//! Crash-safe `stored` WAL/CoW engine, schema evolution, `comptime` SQL checker,
//! and pure safe-Rust PostgreSQL wire v3 client (T20 Phase A).

#![forbid(unsafe_code)]

pub mod crc;
pub mod migrate;
pub mod pg_wire;
pub mod sql_check;
pub mod store;
pub mod wal;

pub use crc::crc32c;
pub use migrate::{
    migrate_record, migrate_record_with, plan_migration, FieldType, MigrationError, SchemaField,
    SchemaPlan, SqlValue, StructSchema,
};
pub use pg_wire::{
    BackendMsg, FrontendMsg, PgClient, PgError, ScramClient, ScramServer,
};
pub use sql_check::{
    check_sql, parse_create_table, CheckedQuery, QueryKind, ResultColumn, SqlCheckError,
};
pub use store::{Store, StoreStats, Tx};
pub use wal::{
    decode_wal_frame, encode_wal_frame, MemStoreFs, OsStoreFs, StoreError, StoreFs, WalOp,
    WAL_FRAME_MAGIC,
};
