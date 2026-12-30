//! Unified database interface, provider semantics, transactional migrations,
//! bounded pool metrics, streaming cursors with cancellation, and deterministic
//! offline database recordings (`SLMDBR01`) so servers replay with zero database.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::crc::crc32c;
use crate::migrate::{plan_migration, SchemaPlan, StructSchema};

/// Supported database and data-store provider dialects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DbDialect {
    /// Embedded or local file SQLite (WAL + `synchronous=FULL`).
    Sqlite = 1,
    /// PostgreSQL wire protocol v3.
    Postgres = 2,
    /// MySQL / MariaDB wire protocol v4.1+.
    Mysql = 3,
    /// Redis RESP2 / RESP3 key-value and stream store.
    Redis = 4,
}

impl DbDialect {
    /// Canonical lowercase name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sqlite => "sqlite",
            Self::Postgres => "postgres",
            Self::Mysql => "mysql",
            Self::Redis => "redis",
        }
    }

    fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            1 => Some(Self::Sqlite),
            2 => Some(Self::Postgres),
            3 => Some(Self::Mysql),
            4 => Some(Self::Redis),
            _ => None,
        }
    }
}

/// Explicit provider semantics exposed to callers so portability never hides behavior differences.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProviderSemantics {
    /// Provider dialect.
    pub dialect: DbDialect,
    /// Parameter placeholder syntax expected by the provider.
    pub placeholder_style: &'static str,
    /// Whether DDL (`CREATE`/`ALTER`/`DROP`) participates in transaction rollback.
    pub transactional_ddl: bool,
    /// Whether `INSERT`/`UPDATE`/`DELETE ... RETURNING` is supported.
    pub supports_returning: bool,
    /// Whether nested savepoints are supported.
    pub supports_savepoints: bool,
    /// Whether out-of-band query cancellation is supported.
    pub supports_cancel_oob: bool,
    /// Native bulk ingestion protocol.
    pub bulk_load_protocol: &'static str,
    /// Native streaming cursor mechanism.
    pub streaming_mechanism: &'static str,
    /// Default isolation / atomicity model.
    pub default_isolation: &'static str,
    /// Whether a runtime error inside a transaction aborts/allows rollback of earlier writes.
    pub tx_rollback_on_runtime_error: bool,
    /// Whether offline zero-server local development is natively supported without a daemon.
    pub offline_local_supported: bool,
    /// Summary of durability and recovery semantics.
    pub durability_note: &'static str,
}

impl ProviderSemantics {
    /// Returns the explicit behavioral contract for `dialect`.
    pub fn for_dialect(dialect: DbDialect) -> Self {
        match dialect {
            DbDialect::Sqlite => Self {
                dialect,
                placeholder_style: "? / ?1 / :name",
                transactional_ddl: true,
                supports_returning: true,
                supports_savepoints: true,
                supports_cancel_oob: true,
                bulk_load_protocol: "transactional-batch-insert",
                streaming_mechanism: "step-row-json-cursor",
                default_isolation: "SERIALIZABLE (single-writer WAL)",
                tx_rollback_on_runtime_error: true,
                offline_local_supported: true,
                durability_note: "WAL + synchronous=FULL fsync; single writer, concurrent readers",
            },
            DbDialect::Postgres => Self {
                dialect,
                placeholder_style: "$1, $2, ...",
                transactional_ddl: true,
                supports_returning: true,
                supports_savepoints: true,
                supports_cancel_oob: true,
                bulk_load_protocol: "COPY-FROM-STDIN",
                streaming_mechanism: "extended-query-portal-suspended",
                default_isolation: "READ COMMITTED (MVCC)",
                tx_rollback_on_runtime_error: true,
                offline_local_supported: false,
                durability_note: "WAL fsync commit; failed statement enters aborted tx state (25P02)",
            },
            DbDialect::Mysql => Self {
                dialect,
                placeholder_style: "?",
                transactional_ddl: false,
                supports_returning: false,
                supports_savepoints: true,
                supports_cancel_oob: true,
                bulk_load_protocol: "multi-row-insert-batch",
                streaming_mechanism: "row-by-row-net-stream",
                default_isolation: "REPEATABLE READ (InnoDB MVCC)",
                tx_rollback_on_runtime_error: true,
                offline_local_supported: false,
                durability_note: "InnoDB redo log; DDL statements trigger implicit commit",
            },
            DbDialect::Redis => Self {
                dialect,
                placeholder_style: "command-args",
                transactional_ddl: false,
                supports_returning: false,
                supports_savepoints: false,
                supports_cancel_oob: false,
                bulk_load_protocol: "pipelined-mset-or-xadd",
                streaming_mechanism: "scan-cursor",
                default_isolation: "single-threaded-command (MULTI/EXEC has no rollback)",
                tx_rollback_on_runtime_error: false,
                offline_local_supported: false,
                durability_note: "AOF/RDB persistence optional; TTL expiry and maxmemory eviction possible",
            },
        }
    }
}

/// Canonical database error codes aligned with `contracts/v007_ops.toml` `[db_errors]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DbErrorCode {
    /// Server or writer lock busy (safe to retry after rollback).
    Busy = 1,
    /// Table/row locked (safe to retry after rollback).
    Locked = 2,
    /// Generic integrity constraint failure.
    Constraint = 3,
    /// Primary-key or UNIQUE conflict.
    UniqueConflict = 4,
    /// `NOT NULL` constraint violation.
    NullViolation = 5,
    /// Numeric or length range error.
    RangeError = 6,
    /// Storage full (`ENOSPC`).
    NoSpace = 7,
    /// I/O or broken socket before commit bytes hit the wire.
    Io = 8,
    /// Commit durability is unknown (connection broke after commit sent); reconcile before retry.
    CommitUncertain = 9,
    /// Schema mismatch, drift, or replay request mismatch.
    SchemaMismatch = 10,
    /// Syntax, type, or unsupported SQL error.
    InvalidSql = 11,
    /// Connection still has active open statements/cursors.
    ActiveStatements = 12,
    /// Attempted use of a finalized statement/cursor.
    FinalizedHandle = 13,
    /// Attempted use of a stale/closed handle.
    StaleHandle = 14,
    /// Transaction already committed or rolled back.
    TxAlreadyClosed = 15,
    /// Operation cancelled by caller [`CancelToken`] or OOB cancel.
    Cancelled = 16,
    /// Timeout expired (safe to retry only if non-ambiguous).
    TimedOut = 17,
    /// Auth or capability grant denied.
    PermissionDenied = 18,
    /// Other uncategorized provider error.
    Other = 255,
}

impl DbErrorCode {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Busy,
            2 => Self::Locked,
            3 => Self::Constraint,
            4 => Self::UniqueConflict,
            5 => Self::NullViolation,
            6 => Self::RangeError,
            7 => Self::NoSpace,
            8 => Self::Io,
            9 => Self::CommitUncertain,
            10 => Self::SchemaMismatch,
            11 => Self::InvalidSql,
            12 => Self::ActiveStatements,
            13 => Self::FinalizedHandle,
            14 => Self::StaleHandle,
            15 => Self::TxAlreadyClosed,
            16 => Self::Cancelled,
            17 => Self::TimedOut,
            18 => Self::PermissionDenied,
            _ => Self::Other,
        }
    }

    /// Returns `true` when safe to retry after rollback (`Busy`, `Locked`, `TimedOut`).
    pub fn is_retryable(self) -> bool {
        matches!(self, Self::Busy | Self::Locked | Self::TimedOut)
    }

    /// Returns `true` when commit durability is unknown (`CommitUncertain = 9`).
    pub fn is_ambiguous(self) -> bool {
        matches!(self, Self::CommitUncertain)
    }
}

/// Structured error returned by all [`DbProvider`] implementations and recordings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbErr {
    /// Canonical error code.
    pub code: DbErrorCode,
    /// Optional provider-native SQLSTATE / numeric code.
    pub provider_code: Option<String>,
    /// Human-readable message.
    pub message: String,
}

impl DbErr {
    /// Constructs a new [`DbErr`].
    pub fn new(code: DbErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            provider_code: None,
            message: message.into(),
        }
    }

    /// Attaches a provider-specific error code (e.g., SQLSTATE `"23505"`).
    pub fn with_provider_code(mut self, code: impl Into<String>) -> Self {
        self.provider_code = Some(code.into());
        self
    }

    /// Returns `true` when safe to retry after rollback.
    pub fn is_retryable(&self) -> bool {
        self.code.is_retryable()
    }

    /// Returns `true` when commit outcome is ambiguous and must be reconciled by durable ID.
    pub fn is_ambiguous(&self) -> bool {
        self.code.is_ambiguous()
    }
}

impl fmt::Display for DbErr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.provider_code {
            Some(pc) => write!(f, "{:?} ({pc}): {}", self.code, self.message),
            None => write!(f, "{:?}: {}", self.code, self.message),
        }
    }
}

impl std::error::Error for DbErr {}

/// Provider-neutral typed parameter and cell value.
#[derive(Clone, Debug, PartialEq)]
pub enum DbValue {
    /// SQL `NULL` / Redis nil.
    Null,
    /// Boolean value.
    Bool(bool),
    /// Signed 64-bit integer.
    I64(i64),
    /// 64-bit IEEE-754 floating-point value.
    F64(f64),
    /// UTF-8 text.
    Text(String),
    /// Raw byte buffer.
    Bytes(Vec<u8>),
}

/// One typed row yielded by query or streaming cursor APIs.
#[derive(Clone, Debug, PartialEq)]
pub struct DbRow {
    /// Column names aligned with `values`.
    pub columns: Vec<String>,
    /// Cell values aligned with `columns`.
    pub values: Vec<DbValue>,
}

/// Cooperative cancellation token shared with streaming cursors and long operations.
#[derive(Clone, Debug, Default)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
}

impl CancelToken {
    /// Creates a new uncancelled token.
    pub fn new() -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Signals cancellation.
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
    }

    /// Returns whether cancellation has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
}

/// Streaming row cursor returned by [`DbProvider::query_stream`].
pub trait DbCursor {
    /// Column names for yielded rows.
    fn columns(&self) -> &[String];
    /// Fetches the next row, returning `Ok(None)` at end-of-stream or `Err(Cancelled)` when cancelled.
    fn next_row(&mut self) -> Result<Option<DbRow>, DbErr>;
    /// Requests cancellation of the active stream.
    fn cancel(&mut self);
    /// Closes the cursor and releases server/process resources cleanly.
    fn close(&mut self);
}

/// In-memory streaming cursor honoring [`CancelToken`] (used by replay and buffered adapters).
pub struct VecCursor {
    columns: Vec<String>,
    rows: std::vec::IntoIter<DbRow>,
    cancel: CancelToken,
    closed: bool,
}

impl VecCursor {
    /// Wraps already-decoded rows behind the streaming [`DbCursor`] interface.
    pub fn new(columns: Vec<String>, rows: Vec<DbRow>, cancel: CancelToken) -> Self {
        Self {
            columns,
            rows: rows.into_iter(),
            cancel,
            closed: false,
        }
    }
}

impl DbCursor for VecCursor {
    fn columns(&self) -> &[String] {
        &self.columns
    }

    fn next_row(&mut self) -> Result<Option<DbRow>, DbErr> {
        if self.closed {
            return Err(DbErr::new(DbErrorCode::FinalizedHandle, "cursor already closed"));
        }
        if self.cancel.is_cancelled() {
            self.closed = true;
            return Err(DbErr::new(DbErrorCode::Cancelled, "streaming cursor cancelled"));
        }
        Ok(self.rows.next())
    }

    fn cancel(&mut self) {
        self.cancel.cancel();
    }

    fn close(&mut self) {
        self.closed = true;
    }
}

/// Bounded pool configuration shared across adapters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbPoolConfig {
    /// Maximum concurrent live connections.
    pub max_connections: usize,
    /// Maximum callers permitted to queue waiting for a connection.
    pub max_waiters: usize,
    /// Timeout before checkout fails with [`DbErrorCode::TimedOut`].
    pub acquire_timeout: Duration,
    /// Optional server-side statement timeout.
    pub statement_timeout: Option<Duration>,
}

/// Snapshot of pool resource usage for observability and leak verification.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoolMetrics {
    /// Connections currently idle in the pool.
    pub idle: usize,
    /// Total live connections (idle + checked out).
    pub live: usize,
    /// Callers currently blocked waiting for a lease.
    pub waiters: usize,
    /// Broken/unhealthy connections evicted.
    pub evicted: u64,
    /// Rejections due to waiter saturation (`Overloaded`/`Busy`).
    pub overload_rejections: u64,
    /// Checkout timeouts.
    pub timeouts: u64,
}

/// Versioned SQL migration protected by a CRC32C integrity checksum.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbMigration {
    /// Strictly increasing sequential version (`1, 2, 3, ...`).
    pub version: u32,
    /// Human-readable migration name.
    pub name: String,
    /// Forward SQL statements.
    pub up_sql: String,
    /// Optional rollback SQL (used if provider lacks transactional DDL).
    pub down_sql: Option<String>,
    /// Castagnoli CRC32C checksum over `up_sql`.
    pub checksum: u32,
}

impl DbMigration {
    /// Creates a migration computing its CRC32C checksum automatically.
    pub fn new(
        version: u32,
        name: impl Into<String>,
        up_sql: impl Into<String>,
        down_sql: Option<String>,
    ) -> Self {
        let up = up_sql.into();
        let checksum = crc32c(up.as_bytes());
        Self {
            version,
            name: name.into(),
            up_sql: up,
            down_sql,
            checksum,
        }
    }

    /// Verifies that `self.checksum` still matches `up_sql` and is non-zero.
    pub fn verify_checksum(&self) -> bool {
        self.checksum != 0 && crc32c(self.up_sql.as_bytes()) == self.checksum
    }
}

/// Result returned by [`apply_migrations`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationReport {
    /// Versions committed during this run.
    pub applied_versions: Vec<u32>,
    /// Committed schema version after the run completes.
    pub final_version: u32,
}

/// Unified database provider interface implemented by SQLite, PostgreSQL, MySQL, Redis,
/// [`RecordingProvider`], and [`ReplayDbProvider`].
pub trait DbProvider {
    /// Returns this provider's dialect.
    fn dialect(&self) -> DbDialect;

    /// Exposes this provider's explicit behavioral semantics.
    fn semantics(&self) -> ProviderSemantics {
        ProviderSemantics::for_dialect(self.dialect())
    }

    /// Executes a statement returning affected row count.
    fn exec(&mut self, sql: &str, params: &[DbValue]) -> Result<u64, DbErr>;

    /// Executes a query returning all rows.
    fn query(&mut self, sql: &str, params: &[DbValue]) -> Result<Vec<DbRow>, DbErr>;

    /// Executes a query returning a streaming cursor honoring `batch_size` and `cancel`.
    fn query_stream<'a>(
        &'a mut self,
        sql: &str,
        params: &[DbValue],
        batch_size: u32,
        cancel: CancelToken,
    ) -> Result<Box<dyn DbCursor + 'a>, DbErr>;

    /// Performs a provider-native bulk load into `table (columns)`.
    fn bulk_load(
        &mut self,
        table: &str,
        columns: &[&str],
        rows: &[Vec<DbValue>],
    ) -> Result<u64, DbErr>;

    /// Begins a transaction.
    fn begin(&mut self) -> Result<(), DbErr>;

    /// Commits the active transaction.
    fn commit(&mut self) -> Result<(), DbErr>;

    /// Rolls back the active transaction.
    fn rollback(&mut self) -> Result<(), DbErr>;

    /// Reads the persisted schema migration version (`0` when uninitialized).
    fn schema_version(&mut self) -> Result<u32, DbErr>;

    /// Persists the schema migration version inside the active migration transaction.
    fn set_schema_version(&mut self, version: u32) -> Result<(), DbErr>;

    /// Introspects a live table schema for drift detection.
    fn inspect_table(&mut self, table: &str) -> Result<StructSchema, DbErr>;

    /// Checks whether the live catalog matches `expected`.
    fn check_schema(&mut self, expected: &StructSchema) -> Result<SchemaPlan, DbErr> {
        let live = self.inspect_table(&expected.name)?;
        plan_migration(&live, expected).map_err(|e| DbErr::new(DbErrorCode::SchemaMismatch, e.to_string()))
    }
}

impl<T: DbProvider + ?Sized> DbProvider for &mut T {
    fn dialect(&self) -> DbDialect {
        (**self).dialect()
    }
    fn exec(&mut self, sql: &str, params: &[DbValue]) -> Result<u64, DbErr> {
        (**self).exec(sql, params)
    }
    fn query(&mut self, sql: &str, params: &[DbValue]) -> Result<Vec<DbRow>, DbErr> {
        (**self).query(sql, params)
    }
    fn query_stream<'a>(
        &'a mut self,
        sql: &str,
        params: &[DbValue],
        batch_size: u32,
        cancel: CancelToken,
    ) -> Result<Box<dyn DbCursor + 'a>, DbErr> {
        (**self).query_stream(sql, params, batch_size, cancel)
    }
    fn bulk_load(
        &mut self,
        table: &str,
        columns: &[&str],
        rows: &[Vec<DbValue>],
    ) -> Result<u64, DbErr> {
        (**self).bulk_load(table, columns, rows)
    }
    fn begin(&mut self) -> Result<(), DbErr> {
        (**self).begin()
    }
    fn commit(&mut self) -> Result<(), DbErr> {
        (**self).commit()
    }
    fn rollback(&mut self) -> Result<(), DbErr> {
        (**self).rollback()
    }
    fn schema_version(&mut self) -> Result<u32, DbErr> {
        (**self).schema_version()
    }
    fn set_schema_version(&mut self, version: u32) -> Result<(), DbErr> {
        (**self).set_schema_version(version)
    }
    fn inspect_table(&mut self, table: &str) -> Result<StructSchema, DbErr> {
        (**self).inspect_table(table)
    }
}

/// Validates and applies pending [`DbMigration`] steps sequentially, rolling back on failure
/// so the database stays at the last committed version.
pub fn apply_migrations(
    provider: &mut dyn DbProvider,
    migrations: &[DbMigration],
) -> Result<MigrationReport, DbErr> {
    let mut prev = 0u32;
    for m in migrations {
        if m.version == 0 || m.version <= prev || (prev != 0 && m.version != prev + 1) {
            return Err(DbErr::new(
                DbErrorCode::SchemaMismatch,
                format!("migration versions must be contiguous and strictly increasing (saw {prev} -> {})", m.version),
            ));
        }
        if !m.verify_checksum() {
            return Err(DbErr::new(
                DbErrorCode::SchemaMismatch,
                format!("migration v{} ({}) checksum mismatch", m.version, m.name),
            ));
        }
        prev = m.version;
    }
    let current = provider.schema_version()?;
    let mut applied = Vec::new();
    let mut final_version = current;
    for m in migrations {
        if m.version <= current {
            continue;
        }
        provider.begin()?;
        let step_res = (|| -> Result<(), DbErr> {
            for stmt in split_sql_statements(&m.up_sql) {
                provider.exec(&stmt, &[])?;
            }
            provider.set_schema_version(m.version)?;
            Ok(())
        })();
        match step_res {
            Ok(()) => {
                if let Err(commit_err) = provider.commit() {
                    if !commit_err.is_ambiguous() {
                        let _ = provider.rollback();
                    }
                    return Err(commit_err);
                }
                final_version = m.version;
                applied.push(m.version);
            }
            Err(e) => {
                let _ = provider.rollback();
                if let Some(down) = &m.down_sql {
                    if !provider.semantics().transactional_ddl {
                        for stmt in split_sql_statements(down) {
                            let _ = provider.exec(&stmt, &[]);
                        }
                    }
                }
                return Err(e);
            }
        }
    }
    Ok(MigrationReport {
        applied_versions: applied,
        final_version,
    })
}

/// Returns `true` when `sql` is a transaction commit statement (ignoring whitespace, comments, trailing `;`).
pub(crate) fn is_commit_sql(sql: &str) -> bool {
    let stripped = strip_leading_and_trailing_sql_trivia(sql);
    let upper = stripped.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "COMMIT" | "COMMIT WORK" | "COMMIT TRANSACTION" | "END" | "END WORK" | "END TRANSACTION"
    )
}

fn strip_leading_and_trailing_sql_trivia(sql: &str) -> String {
    let bytes = sql.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if (bytes[i] == b'-' && bytes.get(i + 1) == Some(&b'-')) || bytes[i] == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    let s = String::from_utf8_lossy(&out);
    let trimmed = s.trim().trim_end_matches(';').trim();
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Splits a multi-statement SQL migration script on top-level `;`, respecting
/// single/double quotes, backslash escapes (`\'`), PG dollar-quoting (`$$`/`$tag$`),
/// and `--`, `#`, and `/* */` comments.
pub fn split_sql_statements(sql: &str) -> Vec<String> {
    let bytes = sql.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut dollar_tag: Option<Vec<u8>> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(ref tag) = dollar_tag {
            if bytes[i..].starts_with(tag) {
                i += tag.len();
                dollar_tag = None;
                continue;
            }
            i += 1;
            continue;
        }
        if in_single {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'\'' {
                if bytes.get(i + 1) == Some(&b'\'') {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if b == b'"' {
                if bytes.get(i + 1) == Some(&b'"') {
                    i += 2;
                    continue;
                }
                in_double = false;
            }
            i += 1;
            continue;
        }
        if b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if b == b'$' {
            if let Some(end) = bytes[i + 1..].iter().position(|&c| c == b'$') {
                let mid = &bytes[i + 1..i + 1 + end];
                let valid = mid.is_empty()
                    || ((mid[0].is_ascii_alphabetic() || mid[0] == b'_')
                        && mid.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_'));
                if valid {
                    dollar_tag = Some(bytes[i..=i + 1 + end].to_vec());
                    i += end + 2;
                    continue;
                }
            }
        }
        if b == b'\'' {
            in_single = true;
            i += 1;
        } else if b == b'"' {
            in_double = true;
            i += 1;
        } else if b == b';' {
            let stmt = sql[start..i].trim();
            if !stmt.is_empty() {
                out.push(stmt.to_owned());
            }
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    let tail = sql[start..].trim();
    if !tail.is_empty() {
        out.push(tail.to_owned());
    }
    out
}

/// Operation kind recorded in a [`DbRecording`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RecordedOp {
    /// `exec`.
    Exec = 1,
    /// `query`.
    Query = 2,
    /// `query_stream` (records yielded rows).
    Stream = 3,
    /// `bulk_load`.
    BulkLoad = 4,
    /// `begin`.
    Begin = 5,
    /// `commit`.
    Commit = 6,
    /// `rollback`.
    Rollback = 7,
    /// `schema_version`.
    SchemaVersion = 8,
    /// `set_schema_version`.
    SetSchemaVersion = 9,
    /// `inspect_table`.
    InspectTable = 10,
}

impl RecordedOp {
    fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            1 => Some(Self::Exec),
            2 => Some(Self::Query),
            3 => Some(Self::Stream),
            4 => Some(Self::BulkLoad),
            5 => Some(Self::Begin),
            6 => Some(Self::Commit),
            7 => Some(Self::Rollback),
            8 => Some(Self::SchemaVersion),
            9 => Some(Self::SetSchemaVersion),
            10 => Some(Self::InspectTable),
            _ => None,
        }
    }
}

/// Recorded response payload stored in a [`DbRecording`].
#[derive(Clone, Debug, PartialEq)]
pub enum RecordedReply {
    /// Affected row count (`exec` / `bulk_load`).
    Affected(u64),
    /// Row set (`query` / `query_stream`).
    Rows {
        /// Column metadata.
        columns: Vec<String>,
        /// Rows returned.
        rows: Vec<DbRow>,
    },
    /// Unit success (`begin` / `commit` / `rollback` / `set_schema_version`).
    Unit,
    /// Numeric schema version (`schema_version`).
    Version(u32),
    /// Serialized `SLMSCH01` table schema (`inspect_table`).
    Schema(Vec<u8>),
    /// Recorded error.
    Error(DbErr),
}

/// One deterministic database call + reply stored in a [`DbRecording`].
#[derive(Clone, Debug, PartialEq)]
pub struct RecordingEntry {
    /// Monotonic call sequence number starting at `0`.
    pub seq: u64,
    /// Operation kind.
    pub op: RecordedOp,
    /// SQL text, table name, or Redis command string.
    pub sql: String,
    /// Typed parameters bound at call time.
    pub params: Vec<DbValue>,
    /// Recorded reply or error.
    pub reply: RecordedReply,
}

/// Serializable database interaction recording (`SLMDBR01` + CRC32C trailer).
#[derive(Clone, Debug, PartialEq)]
pub struct DbRecording {
    /// Provider dialect recorded.
    pub dialect: DbDialect,
    /// Ordered call log.
    pub entries: Vec<RecordingEntry>,
}

const REC_MAGIC: &[u8; 8] = b"SLMDBR01";

impl DbRecording {
    /// Creates an empty recording for `dialect`.
    pub fn new(dialect: DbDialect) -> Self {
        Self {
            dialect,
            entries: Vec::new(),
        }
    }

    /// Encodes the recording into deterministic bytes protected by CRC32C.
    pub fn encode(&self) -> Result<Vec<u8>, DbErr> {
        let mut buf = Vec::new();
        buf.extend_from_slice(REC_MAGIC);
        buf.push(self.dialect as u8);
        let count = u32::try_from(self.entries.len())
            .map_err(|_| DbErr::new(DbErrorCode::RangeError, "too many recording entries"))?;
        buf.extend_from_slice(&count.to_le_bytes());
        for e in &self.entries {
            buf.extend_from_slice(&e.seq.to_le_bytes());
            buf.push(e.op as u8);
            enc_str(&mut buf, &e.sql)?;
            enc_u32(&mut buf, e.params.len())?;
            for p in &e.params {
                enc_val(&mut buf, p)?;
            }
            match &e.reply {
                RecordedReply::Affected(n) => {
                    buf.push(1);
                    buf.extend_from_slice(&n.to_le_bytes());
                }
                RecordedReply::Rows { columns, rows } => {
                    buf.push(2);
                    enc_u32(&mut buf, columns.len())?;
                    for c in columns {
                        enc_str(&mut buf, c)?;
                    }
                    enc_u32(&mut buf, rows.len())?;
                    for r in rows {
                        enc_u32(&mut buf, r.columns.len())?;
                        for c in &r.columns {
                            enc_str(&mut buf, c)?;
                        }
                        enc_u32(&mut buf, r.values.len())?;
                        for v in &r.values {
                            enc_val(&mut buf, v)?;
                        }
                    }
                }
                RecordedReply::Unit => buf.push(3),
                RecordedReply::Version(v) => {
                    buf.push(4);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                RecordedReply::Schema(raw) => {
                    buf.push(5);
                    enc_bytes(&mut buf, raw)?;
                }
                RecordedReply::Error(err) => {
                    buf.push(6);
                    buf.push(err.code as u8);
                    match &err.provider_code {
                        Some(pc) => {
                            buf.push(1);
                            enc_str(&mut buf, pc)?;
                        }
                        None => buf.push(0),
                    }
                    enc_str(&mut buf, &err.message)?;
                }
            }
        }
        let crc = crc32c(&buf);
        buf.extend_from_slice(&crc.to_le_bytes());
        Ok(buf)
    }

    /// Decodes and CRC32C-verifies a `SLMDBR01` byte buffer.
    pub fn decode(bytes: &[u8]) -> Result<Self, DbErr> {
        if bytes.len() < 17 || &bytes[..8] != REC_MAGIC {
            return Err(DbErr::new(DbErrorCode::SchemaMismatch, "invalid SLMDBR01 header"));
        }
        let payload = &bytes[..bytes.len() - 4];
        let expected_crc = u32::from_le_bytes(
            bytes[bytes.len() - 4..]
                .try_into()
                .map_err(|_| DbErr::new(DbErrorCode::SchemaMismatch, "short CRC"))?,
        );
        if crc32c(payload) != expected_crc {
            return Err(DbErr::new(DbErrorCode::SchemaMismatch, "SLMDBR01 CRC32C mismatch"));
        }
        let mut cur = &payload[8..];
        let dialect = DbDialect::from_tag(dec_u8(&mut cur)?)
            .ok_or_else(|| DbErr::new(DbErrorCode::SchemaMismatch, "unknown recording dialect"))?;
        let count = dec_u32(&mut cur)? as usize;
        let mut entries = Vec::with_capacity(count.min(1024));
        for _ in 0..count {
            let seq = dec_u64(&mut cur)?;
            let op = RecordedOp::from_tag(dec_u8(&mut cur)?)
                .ok_or_else(|| DbErr::new(DbErrorCode::SchemaMismatch, "unknown recorded op"))?;
            let sql = dec_str(&mut cur)?;
            let pcount = dec_u32(&mut cur)? as usize;
            let mut params = Vec::with_capacity(pcount.min(256));
            for _ in 0..pcount {
                params.push(dec_val(&mut cur)?);
            }
            let reply = match dec_u8(&mut cur)? {
                1 => RecordedReply::Affected(dec_u64(&mut cur)?),
                2 => {
                    let ccount = dec_u32(&mut cur)? as usize;
                    let mut columns = Vec::with_capacity(ccount.min(256));
                    for _ in 0..ccount {
                        columns.push(dec_str(&mut cur)?);
                    }
                    let rcount = dec_u32(&mut cur)? as usize;
                    let mut rows = Vec::with_capacity(rcount.min(1024));
                    for _ in 0..rcount {
                        let rc = dec_u32(&mut cur)? as usize;
                        let mut rcols = Vec::with_capacity(rc.min(256));
                        for _ in 0..rc {
                            rcols.push(dec_str(&mut cur)?);
                        }
                        let vc = dec_u32(&mut cur)? as usize;
                        let mut rvals = Vec::with_capacity(vc.min(256));
                        for _ in 0..vc {
                            rvals.push(dec_val(&mut cur)?);
                        }
                        rows.push(DbRow {
                            columns: rcols,
                            values: rvals,
                        });
                    }
                    RecordedReply::Rows { columns, rows }
                }
                3 => RecordedReply::Unit,
                4 => RecordedReply::Version(dec_u32(&mut cur)?),
                5 => RecordedReply::Schema(dec_bytes(&mut cur)?),
                6 => {
                    let code = DbErrorCode::from_u8(dec_u8(&mut cur)?);
                    let provider_code = match dec_u8(&mut cur)? {
                        0 => None,
                        1 => Some(dec_str(&mut cur)?),
                        _ => return Err(DbErr::new(DbErrorCode::SchemaMismatch, "bad provider_code tag")),
                    };
                    let message = dec_str(&mut cur)?;
                    RecordedReply::Error(DbErr {
                        code,
                        provider_code,
                        message,
                    })
                }
                other => {
                    return Err(DbErr::new(
                        DbErrorCode::SchemaMismatch,
                        format!("unknown reply tag {other}"),
                    ));
                }
            };
            entries.push(RecordingEntry {
                seq,
                op,
                sql,
                params,
                reply,
            });
        }
        if !cur.is_empty() {
            return Err(DbErr::new(DbErrorCode::SchemaMismatch, "trailing bytes in SLMDBR01"));
        }
        Ok(Self { dialect, entries })
    }
}

/// Wraps any live [`DbProvider`] and records every call and answer into a [`DbRecording`].
pub struct RecordingProvider<P: DbProvider> {
    inner: P,
    recording: DbRecording,
}

impl<P: DbProvider> RecordingProvider<P> {
    /// Creates a recording wrapper over `inner`.
    pub fn new(inner: P) -> Self {
        let dialect = inner.dialect();
        Self {
            inner,
            recording: DbRecording::new(dialect),
        }
    }

    /// Consumes the wrapper and returns `(inner, recording)`.
    pub fn into_parts(self) -> (P, DbRecording) {
        (self.inner, self.recording)
    }

    /// Returns a snapshot reference to the recording accumulated so far.
    pub fn recording(&self) -> &DbRecording {
        &self.recording
    }

    fn push(&mut self, op: RecordedOp, sql: &str, params: &[DbValue], reply: RecordedReply) {
        let seq = self.recording.entries.len() as u64;
        self.recording.entries.push(RecordingEntry {
            seq,
            op,
            sql: sql.to_owned(),
            params: params.to_vec(),
            reply,
        });
    }
}

impl<P: DbProvider> DbProvider for RecordingProvider<P> {
    fn dialect(&self) -> DbDialect {
        self.inner.dialect()
    }

    fn exec(&mut self, sql: &str, params: &[DbValue]) -> Result<u64, DbErr> {
        let res = self.inner.exec(sql, params);
        let reply = match &res {
            Ok(n) => RecordedReply::Affected(*n),
            Err(e) => RecordedReply::Error(e.clone()),
        };
        self.push(RecordedOp::Exec, sql, params, reply);
        res
    }

    fn query(&mut self, sql: &str, params: &[DbValue]) -> Result<Vec<DbRow>, DbErr> {
        let res = self.inner.query(sql, params);
        let reply = match &res {
            Ok(rows) => RecordedReply::Rows {
                columns: rows.first().map(|r| r.columns.clone()).unwrap_or_default(),
                rows: rows.clone(),
            },
            Err(e) => RecordedReply::Error(e.clone()),
        };
        self.push(RecordedOp::Query, sql, params, reply);
        res
    }

    fn query_stream<'a>(
        &'a mut self,
        sql: &str,
        params: &[DbValue],
        batch_size: u32,
        cancel: CancelToken,
    ) -> Result<Box<dyn DbCursor + 'a>, DbErr> {
        let cursor = match self.inner.query_stream(sql, params, batch_size, cancel) {
            Ok(c) => c,
            Err(e) => {
                self.recording.entries.push(RecordingEntry {
                    seq: self.recording.entries.len() as u64,
                    op: RecordedOp::Stream,
                    sql: sql.to_owned(),
                    params: params.to_vec(),
                    reply: RecordedReply::Error(e.clone()),
                });
                return Err(e);
            }
        };
        let columns = cursor.columns().to_vec();
        Ok(Box::new(RecordingCursor {
            inner: cursor,
            recording: &mut self.recording,
            sql: sql.to_owned(),
            params: params.to_vec(),
            columns,
            rows: Vec::new(),
            err: None,
            flushed: false,
        }))
    }

    fn bulk_load(
        &mut self,
        table: &str,
        columns: &[&str],
        rows: &[Vec<DbValue>],
    ) -> Result<u64, DbErr> {
        let desc = format!("{table}({})", columns.join(","));
        let mut flat = Vec::new();
        for row in rows {
            flat.extend_from_slice(row);
        }
        let res = self.inner.bulk_load(table, columns, rows);
        let reply = match &res {
            Ok(n) => RecordedReply::Affected(*n),
            Err(e) => RecordedReply::Error(e.clone()),
        };
        self.push(RecordedOp::BulkLoad, &desc, &flat, reply);
        res
    }

    fn begin(&mut self) -> Result<(), DbErr> {
        let res = self.inner.begin();
        let reply = match &res {
            Ok(()) => RecordedReply::Unit,
            Err(e) => RecordedReply::Error(e.clone()),
        };
        self.push(RecordedOp::Begin, "BEGIN", &[], reply);
        res
    }

    fn commit(&mut self) -> Result<(), DbErr> {
        let res = self.inner.commit();
        let reply = match &res {
            Ok(()) => RecordedReply::Unit,
            Err(e) => RecordedReply::Error(e.clone()),
        };
        self.push(RecordedOp::Commit, "COMMIT", &[], reply);
        res
    }

    fn rollback(&mut self) -> Result<(), DbErr> {
        let res = self.inner.rollback();
        let reply = match &res {
            Ok(()) => RecordedReply::Unit,
            Err(e) => RecordedReply::Error(e.clone()),
        };
        self.push(RecordedOp::Rollback, "ROLLBACK", &[], reply);
        res
    }

    fn schema_version(&mut self) -> Result<u32, DbErr> {
        let res = self.inner.schema_version();
        let reply = match &res {
            Ok(v) => RecordedReply::Version(*v),
            Err(e) => RecordedReply::Error(e.clone()),
        };
        self.push(RecordedOp::SchemaVersion, "SCHEMA_VERSION", &[], reply);
        res
    }

    fn set_schema_version(&mut self, version: u32) -> Result<(), DbErr> {
        let res = self.inner.set_schema_version(version);
        let params = [DbValue::I64(i64::from(version))];
        let reply = match &res {
            Ok(()) => RecordedReply::Unit,
            Err(e) => RecordedReply::Error(e.clone()),
        };
        self.push(RecordedOp::SetSchemaVersion, "SET_SCHEMA_VERSION", &params, reply);
        res
    }

    fn inspect_table(&mut self, table: &str) -> Result<StructSchema, DbErr> {
        let res = self.inner.inspect_table(table);
        let reply = match &res {
            Ok(schema) => match crate::migrate::encode_schema(schema) {
                Ok(raw) => RecordedReply::Schema(raw),
                Err(e) => RecordedReply::Error(DbErr::new(DbErrorCode::SchemaMismatch, e.to_string())),
            },
            Err(e) => RecordedReply::Error(e.clone()),
        };
        self.push(RecordedOp::InspectTable, table, &[], reply);
        res
    }
}

/// Wraps a connected [`DbProvider`] and records every call and answer into a [`DbRecording`].
struct RecordingCursor<'a> {
    inner: Box<dyn DbCursor + 'a>,
    recording: &'a mut DbRecording,
    sql: String,
    params: Vec<DbValue>,
    columns: Vec<String>,
    rows: Vec<DbRow>,
    err: Option<DbErr>,
    flushed: bool,
}

impl RecordingCursor<'_> {
    fn flush_record(&mut self) {
        if self.flushed {
            return;
        }
        self.flushed = true;
        let reply = if let Some(e) = self.err.take() {
            RecordedReply::Error(e)
        } else {
            RecordedReply::Rows {
                columns: self.columns.clone(),
                rows: std::mem::take(&mut self.rows),
            }
        };
        let seq = self.recording.entries.len() as u64;
        self.recording.entries.push(RecordingEntry {
            seq,
            op: RecordedOp::Stream,
            sql: std::mem::take(&mut self.sql),
            params: std::mem::take(&mut self.params),
            reply,
        });
    }
}

impl DbCursor for RecordingCursor<'_> {
    fn columns(&self) -> &[String] {
        self.inner.columns()
    }

    fn next_row(&mut self) -> Result<Option<DbRow>, DbErr> {
        match self.inner.next_row() {
            Ok(Some(row)) => {
                if self.columns.is_empty() {
                    self.columns = row.columns.clone();
                }
                self.rows.push(row.clone());
                Ok(Some(row))
            }
            Ok(None) => {
                self.flush_record();
                Ok(None)
            }
            Err(e) => {
                self.err = Some(e.clone());
                self.flush_record();
                Err(e)
            }
        }
    }

    fn cancel(&mut self) {
        self.inner.cancel();
    }

    fn close(&mut self) {
        self.inner.close();
        self.flush_record();
    }
}

impl Drop for RecordingCursor<'_> {
    fn drop(&mut self) {
        self.inner.close();
        self.flush_record();
    }
}

/// Deny-by-default offline replay provider: serves recorded database answers with ZERO
/// database server, socket, or disk file, and flags any changed or unexpected request.
pub struct ReplayDbProvider {
    recording: DbRecording,
    cursor: usize,
}

impl ReplayDbProvider {
    /// Creates a replay provider from a decoded [`DbRecording`].
    pub fn new(recording: DbRecording) -> Self {
        Self {
            recording,
            cursor: 0,
        }
    }

    /// Returns `Ok(())` only if every single recorded entry was consumed exactly once.
    pub fn verify_exhausted(&self) -> Result<(), DbErr> {
        if self.cursor != self.recording.entries.len() {
            return Err(DbErr::new(
                DbErrorCode::SchemaMismatch,
                format!(
                    "replay did not consume all recorded DB entries ({} / {})",
                    self.cursor,
                    self.recording.entries.len()
                ),
            ));
        }
        Ok(())
    }

    fn next_expected(
        &mut self,
        op: RecordedOp,
        sql: &str,
        params: &[DbValue],
    ) -> Result<&RecordedReply, DbErr> {
        let idx = self.cursor;
        let Some(entry) = self.recording.entries.get(idx) else {
            return Err(DbErr::new(
                DbErrorCode::SchemaMismatch,
                format!("replay exhausted at seq {idx}: unexpected {op:?} `{sql}`"),
            ));
        };
        if entry.op != op || entry.sql != sql || entry.params != params {
            return Err(DbErr::new(
                DbErrorCode::SchemaMismatch,
                format!(
                    "replay request mismatch at seq {idx}: expected ({:?}, `{}`), got ({op:?}, `{sql}`)",
                    entry.op, entry.sql
                ),
            ));
        }
        self.cursor += 1;
        Ok(&entry.reply)
    }
}

impl DbProvider for ReplayDbProvider {
    fn dialect(&self) -> DbDialect {
        self.recording.dialect
    }

    fn exec(&mut self, sql: &str, params: &[DbValue]) -> Result<u64, DbErr> {
        match self.next_expected(RecordedOp::Exec, sql, params)? {
            RecordedReply::Affected(n) => Ok(*n),
            RecordedReply::Error(e) => Err(e.clone()),
            other => Err(DbErr::new(
                DbErrorCode::SchemaMismatch,
                format!("unexpected recorded reply for exec: {other:?}"),
            )),
        }
    }

    fn query(&mut self, sql: &str, params: &[DbValue]) -> Result<Vec<DbRow>, DbErr> {
        match self.next_expected(RecordedOp::Query, sql, params)? {
            RecordedReply::Rows { rows, .. } => Ok(rows.clone()),
            RecordedReply::Error(e) => Err(e.clone()),
            other => Err(DbErr::new(
                DbErrorCode::SchemaMismatch,
                format!("unexpected recorded reply for query: {other:?}"),
            )),
        }
    }

    fn query_stream<'a>(
        &'a mut self,
        sql: &str,
        params: &[DbValue],
        _batch_size: u32,
        cancel: CancelToken,
    ) -> Result<Box<dyn DbCursor + 'a>, DbErr> {
        match self.next_expected(RecordedOp::Stream, sql, params)? {
            RecordedReply::Rows { columns, rows } => {
                Ok(Box::new(VecCursor::new(columns.clone(), rows.clone(), cancel)))
            }
            RecordedReply::Error(e) => Err(e.clone()),
            other => Err(DbErr::new(
                DbErrorCode::SchemaMismatch,
                format!("unexpected recorded reply for stream: {other:?}"),
            )),
        }
    }

    fn bulk_load(
        &mut self,
        table: &str,
        columns: &[&str],
        rows: &[Vec<DbValue>],
    ) -> Result<u64, DbErr> {
        let desc = format!("{table}({})", columns.join(","));
        let mut flat = Vec::new();
        for row in rows {
            flat.extend_from_slice(row);
        }
        match self.next_expected(RecordedOp::BulkLoad, &desc, &flat)? {
            RecordedReply::Affected(n) => Ok(*n),
            RecordedReply::Error(e) => Err(e.clone()),
            other => Err(DbErr::new(
                DbErrorCode::SchemaMismatch,
                format!("unexpected recorded reply for bulk_load: {other:?}"),
            )),
        }
    }

    fn begin(&mut self) -> Result<(), DbErr> {
        match self.next_expected(RecordedOp::Begin, "BEGIN", &[])? {
            RecordedReply::Unit => Ok(()),
            RecordedReply::Error(e) => Err(e.clone()),
            other => Err(DbErr::new(
                DbErrorCode::SchemaMismatch,
                format!("unexpected recorded reply for begin: {other:?}"),
            )),
        }
    }

    fn commit(&mut self) -> Result<(), DbErr> {
        match self.next_expected(RecordedOp::Commit, "COMMIT", &[])? {
            RecordedReply::Unit => Ok(()),
            RecordedReply::Error(e) => Err(e.clone()),
            other => Err(DbErr::new(
                DbErrorCode::SchemaMismatch,
                format!("unexpected recorded reply for commit: {other:?}"),
            )),
        }
    }

    fn rollback(&mut self) -> Result<(), DbErr> {
        match self.next_expected(RecordedOp::Rollback, "ROLLBACK", &[])? {
            RecordedReply::Unit => Ok(()),
            RecordedReply::Error(e) => Err(e.clone()),
            other => Err(DbErr::new(
                DbErrorCode::SchemaMismatch,
                format!("unexpected recorded reply for rollback: {other:?}"),
            )),
        }
    }

    fn schema_version(&mut self) -> Result<u32, DbErr> {
        match self.next_expected(RecordedOp::SchemaVersion, "SCHEMA_VERSION", &[])? {
            RecordedReply::Version(v) => Ok(*v),
            RecordedReply::Error(e) => Err(e.clone()),
            other => Err(DbErr::new(
                DbErrorCode::SchemaMismatch,
                format!("unexpected recorded reply for schema_version: {other:?}"),
            )),
        }
    }

    fn set_schema_version(&mut self, version: u32) -> Result<(), DbErr> {
        let params = [DbValue::I64(i64::from(version))];
        match self.next_expected(RecordedOp::SetSchemaVersion, "SET_SCHEMA_VERSION", &params)? {
            RecordedReply::Unit => Ok(()),
            RecordedReply::Error(e) => Err(e.clone()),
            other => Err(DbErr::new(
                DbErrorCode::SchemaMismatch,
                format!("unexpected recorded reply for set_schema_version: {other:?}"),
            )),
        }
    }

    fn inspect_table(&mut self, table: &str) -> Result<StructSchema, DbErr> {
        match self.next_expected(RecordedOp::InspectTable, table, &[])? {
            RecordedReply::Schema(raw) => crate::migrate::decode_schema(raw)
                .ok_or_else(|| DbErr::new(DbErrorCode::SchemaMismatch, "corrupt SLMSCH01 in recording")),
            RecordedReply::Error(e) => Err(e.clone()),
            other => Err(DbErr::new(
                DbErrorCode::SchemaMismatch,
                format!("unexpected recorded reply for inspect_table: {other:?}"),
            )),
        }
    }
}

fn enc_u32(buf: &mut Vec<u8>, v: usize) -> Result<(), DbErr> {
    let n = u32::try_from(v).map_err(|_| DbErr::new(DbErrorCode::RangeError, "length overflow"))?;
    buf.extend_from_slice(&n.to_le_bytes());
    Ok(())
}

fn enc_str(buf: &mut Vec<u8>, s: &str) -> Result<(), DbErr> {
    enc_bytes(buf, s.as_bytes())
}

fn enc_bytes(buf: &mut Vec<u8>, b: &[u8]) -> Result<(), DbErr> {
    enc_u32(buf, b.len())?;
    buf.extend_from_slice(b);
    Ok(())
}

fn enc_val(buf: &mut Vec<u8>, v: &DbValue) -> Result<(), DbErr> {
    match v {
        DbValue::Null => buf.push(0),
        DbValue::Bool(b) => {
            buf.push(1);
            buf.push(u8::from(*b));
        }
        DbValue::I64(i) => {
            buf.push(2);
            buf.extend_from_slice(&i.to_le_bytes());
        }
        DbValue::F64(f) => {
            buf.push(3);
            buf.extend_from_slice(&f.to_bits().to_le_bytes());
        }
        DbValue::Text(s) => {
            buf.push(4);
            enc_str(buf, s)?;
        }
        DbValue::Bytes(b) => {
            buf.push(5);
            enc_bytes(buf, b)?;
        }
    }
    Ok(())
}

fn dec_u8(cur: &mut &[u8]) -> Result<u8, DbErr> {
    let b = *cur
        .first()
        .ok_or_else(|| DbErr::new(DbErrorCode::SchemaMismatch, "truncated SLMDBR01 byte"))?;
    *cur = &cur[1..];
    Ok(b)
}

fn dec_u32(cur: &mut &[u8]) -> Result<u32, DbErr> {
    let s = cur
        .get(..4)
        .ok_or_else(|| DbErr::new(DbErrorCode::SchemaMismatch, "truncated SLMDBR01 u32"))?;
    *cur = &cur[4..];
    let arr: [u8; 4] = s
        .try_into()
        .map_err(|_| DbErr::new(DbErrorCode::SchemaMismatch, "bad u32"))?;
    Ok(u32::from_le_bytes(arr))
}

fn dec_u64(cur: &mut &[u8]) -> Result<u64, DbErr> {
    let s = cur
        .get(..8)
        .ok_or_else(|| DbErr::new(DbErrorCode::SchemaMismatch, "truncated SLMDBR01 u64"))?;
    *cur = &cur[8..];
    let arr: [u8; 8] = s
        .try_into()
        .map_err(|_| DbErr::new(DbErrorCode::SchemaMismatch, "bad u64"))?;
    Ok(u64::from_le_bytes(arr))
}

fn dec_bytes(cur: &mut &[u8]) -> Result<Vec<u8>, DbErr> {
    let len = dec_u32(cur)? as usize;
    let s = cur
        .get(..len)
        .ok_or_else(|| DbErr::new(DbErrorCode::SchemaMismatch, "truncated SLMDBR01 bytes"))?;
    *cur = &cur[len..];
    Ok(s.to_vec())
}

fn dec_str(cur: &mut &[u8]) -> Result<String, DbErr> {
    let b = dec_bytes(cur)?;
    String::from_utf8(b)
        .map_err(|_| DbErr::new(DbErrorCode::SchemaMismatch, "non-UTF-8 string in SLMDBR01"))
}

fn dec_val(cur: &mut &[u8]) -> Result<DbValue, DbErr> {
    match dec_u8(cur)? {
        0 => Ok(DbValue::Null),
        1 => Ok(DbValue::Bool(dec_u8(cur)? != 0)),
        2 => {
            let s = cur
                .get(..8)
                .ok_or_else(|| DbErr::new(DbErrorCode::SchemaMismatch, "truncated i64"))?;
            *cur = &cur[8..];
            let arr: [u8; 8] = s
                .try_into()
                .map_err(|_| DbErr::new(DbErrorCode::SchemaMismatch, "bad i64"))?;
            Ok(DbValue::I64(i64::from_le_bytes(arr)))
        }
        3 => Ok(DbValue::F64(f64::from_bits(dec_u64(cur)?))),
        4 => Ok(DbValue::Text(dec_str(cur)?)),
        5 => Ok(DbValue::Bytes(dec_bytes(cur)?)),
        other => Err(DbErr::new(
            DbErrorCode::SchemaMismatch,
            format!("unknown DbValue tag {other}"),
        )),
    }
}
