//! Pure safe-Rust SQLite adapter (`#![forbid(unsafe_code)]`, zero external crates)
//! driving a persistent `sqlite3` process with WAL + `synchronous=FULL`, strict
//! typed literal/hex-blob binding, row-by-row JSON streaming cursors with early
//! cancellation, transactional migrations, bulk load batching, `PRAGMA table_info`
//! schema drift checking, and `CommitUncertain` tracking on sudden process loss.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::db_iface::{
    CancelToken, DbCursor, DbDialect, DbErr, DbErrorCode, DbProvider, DbRow, DbValue,
};
use crate::migrate::{FieldType, SchemaField, StructSchema};

const SENTINEL: &str = "__SLIME_SQLITE_END_SENTINEL__";

/// Pure safe-Rust SQLite session wrapping a persistent `sqlite3` child process.
pub struct SqliteClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    in_tx: bool,
    broken: bool,
    seq: u64,
}

impl SqliteClient {
    /// Opens an on-disk or `":memory:"` SQLite database with WAL + `synchronous=FULL`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, DbErr> {
        let p = path.as_ref();
        // Merge stderr into stdout via `exec ... 2>&1` with argv `$1` (zero shell interpolation)
        // so SQLite error lines arrive strictly ordered before the per-command `.print` sentinel
        // while keeping the connection and active transaction open for clean `ROLLBACK`.
        let mut child = Command::new("sh")
            .arg("-c")
            .arg("exec sqlite3 -batch -noheader \"$1\" 2>&1")
            .arg("slime-sqlite")
            .arg(p)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| DbErr::new(DbErrorCode::Io, format!("failed to launch sqlite3: {e}")))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| DbErr::new(DbErrorCode::Io, "sqlite3 stdin unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| DbErr::new(DbErrorCode::Io, "sqlite3 stdout unavailable"))?;
        let mut client = Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            in_tx: false,
            broken: false,
            seq: 0,
        };
        let is_mem = p == Path::new(":memory:");
        let preamble = if is_mem {
            ".mode json\nPRAGMA foreign_keys=ON;\nPRAGMA busy_timeout=5000;\n"
        } else {
            ".mode json\nPRAGMA journal_mode=WAL;\nPRAGMA synchronous=FULL;\nPRAGMA foreign_keys=ON;\nPRAGMA busy_timeout=5000;\n"
        };
        client.write_raw(preamble, false)?;
        let _ = client.drain_until_sentinel(false)?;
        Ok(client)
    }

    /// Returns whether this process session experienced an I/O fault or cancellation kill.
    pub fn is_broken(&self) -> bool {
        self.broken
    }

    /// Returns whether an explicit transaction is open.
    pub fn in_tx(&self) -> bool {
        self.in_tx
    }

    fn next_marker(&mut self) -> String {
        self.seq = self.seq.wrapping_add(1);
        format!("{SENTINEL}_{}", self.seq)
    }

    fn write_raw(&mut self, script: &str, is_commit: bool) -> Result<String, DbErr> {
        let marker = self.next_marker();
        let payload = format!("{script}\n.print {marker}\n");
        if let Err(e) = self.stdin.write_all(payload.as_bytes()).and_then(|()| self.stdin.flush()) {
            self.broken = true;
            if is_commit {
                return Err(DbErr::new(
                    DbErrorCode::CommitUncertain,
                    format!("sqlite3 pipe failed during COMMIT: {e}"),
                ));
            }
            return Err(DbErr::new(DbErrorCode::Io, format!("sqlite3 write failed: {e}")));
        }
        Ok(marker)
    }

    fn drain_until_sentinel(&mut self, is_commit: bool) -> Result<Vec<String>, DbErr> {
        let marker = format!("{SENTINEL}_{}", self.seq);
        let mut lines: Vec<String> = Vec::new();
        loop {
            let mut line = String::new();
            match self.stdout.read_line(&mut line) {
                Ok(0) => {
                    self.broken = true;
                    let stderr_msg = self.read_stderr_excerpt();
                    if is_commit {
                        return Err(DbErr::new(
                            DbErrorCode::CommitUncertain,
                            format!("sqlite3 exited during COMMIT: {stderr_msg}"),
                        ));
                    }
                    return Err(map_sqlite_err(&stderr_msg));
                }
                Ok(_) => {
                    let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
                    if trimmed == marker {
                        if let Some(err_line) = lines.iter().find(|l| is_sqlite_error_line(l)) {
                            return Err(map_sqlite_err(err_line));
                        }
                        let stderr_check = self.check_exited_stderr();
                        if let Some(msg) = stderr_check {
                            return Err(map_sqlite_err(&msg));
                        }
                        return Ok(lines);
                    }
                    if !trimmed.is_empty() {
                        lines.push(trimmed.to_owned());
                    }
                }
                Err(e) => {
                    self.broken = true;
                    if is_commit {
                        return Err(DbErr::new(
                            DbErrorCode::CommitUncertain,
                            format!("sqlite3 read failed during COMMIT: {e}"),
                        ));
                    }
                    return Err(DbErr::new(DbErrorCode::Io, e.to_string()));
                }
            }
        }
    }

    fn check_exited_stderr(&mut self) -> Option<String> {
        if let Ok(Some(_)) = self.child.try_wait() {
            self.broken = true;
            return Some(self.read_stderr_excerpt());
        }
        None
    }

    fn read_stderr_excerpt(&mut self) -> String {
        use std::io::Read;
        let mut buf = String::new();
        if let Some(mut se) = self.child.stderr.take() {
            let _ = se.read_to_string(&mut buf);
        }
        buf.trim().to_owned()
    }

    /// Runs a single SQL script with safe typed parameter binding (no SQL interpolation of user values).
    fn exec_bound(&mut self, sql: &str, params: &[DbValue], is_commit: bool) -> Result<u64, DbErr> {
        let bound = bind_sqlite_params(sql, params)?;
        let script = format!("{bound};\nSELECT changes() AS _changes;");
        self.write_raw(&script, is_commit)?;
        let lines = self.drain_until_sentinel(is_commit)?;
        let joined = lines.join("\n");
        let rows = parse_json_rows(&joined)?;
        if let Some(last) = rows.last() {
            if let Some(DbValue::I64(n)) = last.values.first() {
                return Ok((*n).max(0) as u64);
            }
        }
        Ok(0)
    }

    /// Runs a query and returns all decoded rows.
    fn query_bound(&mut self, sql: &str, params: &[DbValue]) -> Result<Vec<DbRow>, DbErr> {
        let bound = bind_sqlite_params(sql, params)?;
        // Wrap in sub-marker check via sqlite3's JSON mode (emits `[{...},{...}]` on stdout).
        let script = format!("{bound};");
        self.write_raw(&script, false)?;
        let lines = self.drain_until_sentinel(false)?;
        parse_json_rows(&lines.join("\n"))
    }
}

impl Drop for SqliteClient {
    fn drop(&mut self) {
        let _ = self.stdin.write_all(b".quit\n");
        let _ = self.stdin.flush();
        let _ = self.child.wait();
    }
}

/// Binds `?` / `?1` positional parameters with lossless SQLite literals (`X'...'` for blobs).
pub fn bind_sqlite_params(sql: &str, params: &[DbValue]) -> Result<String, DbErr> {
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len() + params.len() * 16);
    let mut i = 0usize;
    let mut next_idx = 0usize;
    let mut in_single = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            out.push(b as char);
            if b == b'\'' {
                if bytes.get(i + 1) == Some(&b'\'') {
                    out.push('\'');
                    i += 2;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            continue;
        }
        if b == b'\'' {
            in_single = true;
            out.push('\'');
            i += 1;
            continue;
        }
        if b == b'?' || b == b'$' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            let pidx = if j > i + 1 {
                let n: usize = sql[i + 1..j]
                    .parse()
                    .ok()
                    .filter(|&v| v >= 1)
                    .ok_or_else(|| DbErr::new(DbErrorCode::InvalidSql, "invalid SQL parameter index"))?;
                n - 1
            } else if b == b'?' {
                let idx = next_idx;
                next_idx += 1;
                idx
            } else {
                out.push(b as char);
                i += 1;
                continue;
            };
            let val = params.get(pidx).ok_or_else(|| {
                DbErr::new(
                    DbErrorCode::InvalidSql,
                    format!("missing SQL parameter #{}", pidx + 1),
                )
            })?;
            out.push_str(&format_sqlite_literal(val)?);
            i = j;
            continue;
        }
        let ch = sql[i..]
            .chars()
            .next()
            .ok_or_else(|| DbErr::new(DbErrorCode::InvalidSql, "invalid UTF-8 in SQL"))?;
        out.push(ch);
        i += ch.len_utf8();
    }
    Ok(out)
}

fn format_sqlite_literal(v: &DbValue) -> Result<String, DbErr> {
    match v {
        DbValue::Null => Ok("NULL".into()),
        DbValue::Bool(b) => Ok(if *b { "1".into() } else { "0".into() }),
        DbValue::I64(i) => Ok(i.to_string()),
        DbValue::F64(f) => {
            if f.is_finite() {
                Ok(format!("{f:?}"))
            } else {
                Err(DbErr::new(DbErrorCode::RangeError, "non-finite f64 in SQLite binding"))
            }
        }
        DbValue::Text(s) => {
            if s.bytes().any(|b| b == 0) {
                // Use CAST(X'...' AS TEXT) so embedded NULs never truncate inside sqlite3 CLI.
                let hex = bytes_to_hex(s.as_bytes());
                return Ok(format!("CAST(X'{hex}' AS TEXT)"));
            }
            Ok(format!("'{}'", s.replace('\'', "''")))
        }
        DbValue::Bytes(b) => Ok(format!("X'{}'", bytes_to_hex(b))),
    }
}

fn bytes_to_hex(data: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(data.len() * 2);
    for &b in data {
        out.push(H[(b >> 4) as usize] as char);
        out.push(H[(b & 0xf) as usize] as char);
    }
    out
}

fn is_sqlite_error_line(line: &str) -> bool {
    line.starts_with("Error:")
        || line.starts_with("Parse error")
        || line.starts_with("Runtime error")
}

fn map_sqlite_err(msg: &str) -> DbErr {
    let lo = msg.to_ascii_lowercase();
    if lo.contains("unique constraint") || lo.contains("primary key") {
        DbErr::new(DbErrorCode::UniqueConflict, msg)
    } else if lo.contains("not null constraint") {
        DbErr::new(DbErrorCode::NullViolation, msg)
    } else if lo.contains("constraint") {
        DbErr::new(DbErrorCode::Constraint, msg)
    } else if lo.contains("busy") {
        DbErr::new(DbErrorCode::Busy, msg)
    } else if lo.contains("locked") {
        DbErr::new(DbErrorCode::Locked, msg)
    } else if lo.contains("syntax error") || lo.contains("no such table") || lo.contains("no such column") {
        DbErr::new(DbErrorCode::InvalidSql, msg)
    } else {
        DbErr::new(DbErrorCode::Io, if msg.is_empty() { "sqlite3 exited unexpectedly" } else { msg })
    }
}

/// Streaming cursor over a live `sqlite3` `.mode json` stdout pipe; kills child cleanly on early cancel.
pub struct SqliteCursor<'a> {
    client: &'a mut SqliteClient,
    marker: String,
    columns: Vec<String>,
    cancel: CancelToken,
    done: bool,
    closed: bool,
}

impl DbCursor for SqliteCursor<'_> {
    fn columns(&self) -> &[String] {
        &self.columns
    }

    fn next_row(&mut self) -> Result<Option<DbRow>, DbErr> {
        if self.closed {
            return Err(DbErr::new(DbErrorCode::FinalizedHandle, "sqlite cursor closed"));
        }
        if self.done {
            return Ok(None);
        }
        loop {
            if self.cancel.is_cancelled() {
                self.close();
                return Err(DbErr::new(DbErrorCode::Cancelled, "sqlite stream cancelled"));
            }
            let mut line = String::new();
            let n = self
                .client
                .stdout
                .read_line(&mut line)
                .map_err(|e| DbErr::new(DbErrorCode::Io, e.to_string()))?;
            if n == 0 {
                self.client.broken = true;
                self.done = true;
                let msg = self.client.read_stderr_excerpt();
                if !msg.is_empty() {
                    return Err(map_sqlite_err(&msg));
                }
                return Ok(None);
            }
            let t = line.trim();
            if t == self.marker {
                self.done = true;
                if let Some(msg) = self.client.check_exited_stderr() {
                    return Err(map_sqlite_err(&msg));
                }
                return Ok(None);
            }
            if is_sqlite_error_line(t) {
                self.done = true;
                return Err(map_sqlite_err(t));
            }
            let trimmed = t.trim_start_matches('[').trim_end_matches(&[',', ']'][..]).trim();
            if trimmed.is_empty() || !trimmed.starts_with('{') {
                continue;
            }
            let row = parse_json_object_row(trimmed)?;
            if self.columns.is_empty() {
                self.columns = row.columns.clone();
            }
            return Ok(Some(row));
        }
    }

    fn cancel(&mut self) {
        self.cancel.cancel();
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        if !self.done {
            // Drain quickly when uncancelled; terminate child immediately when cancelled mid-stream.
            if self.cancel.is_cancelled() {
                self.client.broken = true;
                let _ = self.client.child.kill();
                let _ = self.client.child.wait();
            } else {
                while !self.done {
                    let mut line = String::new();
                    match self.client.stdout.read_line(&mut line) {
                        Ok(0) | Err(_) => {
                            self.client.broken = true;
                            break;
                        }
                        Ok(_) => {
                            if line.trim() == self.marker {
                                self.done = true;
                            }
                        }
                    }
                }
            }
        }
    }
}

impl Drop for SqliteCursor<'_> {
    fn drop(&mut self) {
        self.close();
    }
}

/// [`DbProvider`] backed by [`SqliteClient`].
pub struct SqliteProvider {
    client: SqliteClient,
}

impl SqliteProvider {
    /// Opens a file or `":memory:"` SQLite provider.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, DbErr> {
        Ok(Self {
            client: SqliteClient::open(path)?,
        })
    }

    /// Returns whether the underlying `sqlite3` session is still healthy.
    pub fn is_broken(&self) -> bool {
        self.client.is_broken()
    }
}

impl DbProvider for SqliteProvider {
    fn dialect(&self) -> DbDialect {
        DbDialect::Sqlite
    }

    fn exec(&mut self, sql: &str, params: &[DbValue]) -> Result<u64, DbErr> {
        self.client.exec_bound(sql, params, false)
    }

    fn query(&mut self, sql: &str, params: &[DbValue]) -> Result<Vec<DbRow>, DbErr> {
        self.client.query_bound(sql, params)
    }

    fn query_stream<'a>(
        &'a mut self,
        sql: &str,
        params: &[DbValue],
        _batch_size: u32,
        cancel: CancelToken,
    ) -> Result<Box<dyn DbCursor + 'a>, DbErr> {
        let bound = bind_sqlite_params(sql, params)?;
        let marker = self.client.write_raw(&format!("{bound};"), false)?;
        Ok(Box::new(SqliteCursor {
            client: &mut self.client,
            marker,
            columns: Vec::new(),
            cancel,
            done: false,
            closed: false,
        }))
    }

    fn bulk_load(
        &mut self,
        table: &str,
        columns: &[&str],
        rows: &[Vec<DbValue>],
    ) -> Result<u64, DbErr> {
        if rows.is_empty() {
            return Ok(0);
        }
        let col_list = columns.join(", ");
        let already_tx = self.client.in_tx;
        if !already_tx {
            self.begin()?;
        }
        let mut count = 0u64;
        for chunk in rows.chunks(256) {
            let mut sql = format!("INSERT INTO {table} ({col_list}) VALUES ");
            let mut flat = Vec::with_capacity(chunk.len() * columns.len());
            for (ri, row) in chunk.iter().enumerate() {
                if ri > 0 {
                    sql.push_str(", ");
                }
                sql.push('(');
                sql.push_str(&vec!["?"; columns.len()].join(", "));
                sql.push(')');
                flat.extend_from_slice(row);
            }
            if let Err(e) = self.exec(&sql, &flat) {
                if !already_tx {
                    let _ = self.rollback();
                }
                return Err(e);
            }
            count += chunk.len() as u64;
        }
        if !already_tx {
            self.commit()?;
        }
        Ok(count)
    }

    fn begin(&mut self) -> Result<(), DbErr> {
        let _ = self.client.exec_bound("BEGIN IMMEDIATE", &[], false)?;
        self.client.in_tx = true;
        Ok(())
    }

    fn commit(&mut self) -> Result<(), DbErr> {
        let res = self.client.exec_bound("COMMIT", &[], true);
        self.client.in_tx = false;
        res.map(|_| ())
    }

    fn rollback(&mut self) -> Result<(), DbErr> {
        let res = self.client.exec_bound("ROLLBACK", &[], false);
        self.client.in_tx = false;
        res.map(|_| ())
    }

    fn schema_version(&mut self) -> Result<u32, DbErr> {
        let rows = self.client.query_bound("PRAGMA user_version", &[])?;
        match rows.first().and_then(|r| r.values.first()) {
            Some(DbValue::I64(v)) => Ok((*v).max(0) as u32),
            _ => Ok(0),
        }
    }

    fn set_schema_version(&mut self, version: u32) -> Result<(), DbErr> {
        let _ = self
            .client
            .exec_bound(&format!("PRAGMA user_version = {version}"), &[], false)?;
        Ok(())
    }

    fn inspect_table(&mut self, table: &str) -> Result<StructSchema, DbErr> {
        let sql = format!("PRAGMA table_info(\"{}\")", table.replace('"', "\"\""));
        let rows = self.client.query_bound(&sql, &[])?;
        if rows.is_empty() {
            return Err(DbErr::new(
                DbErrorCode::SchemaMismatch,
                format!("SQLite table `{table}` not found"),
            ));
        }
        let mut fields = Vec::with_capacity(rows.len());
        for row in rows {
            let name = match row.get_by_name("name") {
                Some(DbValue::Text(s)) => s.clone(),
                _ => return Err(DbErr::new(DbErrorCode::SchemaMismatch, "bad PRAGMA name")),
            };
            let ty_raw = match row.get_by_name("type") {
                Some(DbValue::Text(s)) => s.to_ascii_uppercase(),
                _ => String::new(),
            };
            let notnull = matches!(row.get_by_name("notnull"), Some(DbValue::I64(1)));
            let pk = matches!(row.get_by_name("pk"), Some(DbValue::I64(n)) if *n >= 1);
            let ty = if ty_raw.contains("INT") {
                FieldType::I64
            } else if ty_raw.contains("BOOL") {
                FieldType::Bool
            } else if ty_raw.contains("REAL") || ty_raw.contains("FLOA") || ty_raw.contains("DOUB") {
                FieldType::F64
            } else if ty_raw.contains("BLOB") {
                FieldType::Bytes
            } else {
                FieldType::Text
            };
            fields.push(SchemaField {
                name,
                ty,
                nullable: !(notnull || pk),
                default_val: None,
            });
        }
        Ok(StructSchema {
            name: table.to_owned(),
            fields,
        })
    }
}

impl DbRow {
    fn get_by_name(&self, name: &str) -> Option<&DbValue> {
        self.columns
            .iter()
            .position(|c| c == name)
            .and_then(|i| self.values.get(i))
    }
}

struct SqlitePoolInner {
    idle: Vec<SqliteProvider>,
    live: usize,
}

/// Bounded SQLite connection pool (single-writer-safe or multi-reader pool).
pub struct SqlitePool {
    path: PathBuf,
    max_size: usize,
    state: Arc<(Mutex<SqlitePoolInner>, Condvar)>,
}

impl SqlitePool {
    /// Creates a bounded SQLite pool over `path`.
    pub fn new(path: impl AsRef<Path>, max_size: usize) -> Result<Self, DbErr> {
        if max_size == 0 {
            return Err(DbErr::new(DbErrorCode::RangeError, "SqlitePool max_size must be >= 1"));
        }
        Ok(Self {
            path: path.as_ref().to_path_buf(),
            max_size,
            state: Arc::new((
                Mutex::new(SqlitePoolInner {
                    idle: Vec::new(),
                    live: 0,
                }),
                Condvar::new(),
            )),
        })
    }

    /// Acquires a healthy SQLite provider within `timeout`.
    pub fn acquire(&self, timeout: Duration) -> Result<SqlitePooled<'_>, DbErr> {
        let deadline = Instant::now().checked_add(timeout);
        loop {
            let (maybe, create) = {
                let (mu, cv) = &*self.state;
                let mut g = mu
                    .lock()
                    .map_err(|_| DbErr::new(DbErrorCode::Other, "sqlite pool poisoned"))?;
                if let Some(p) = g.idle.pop() {
                    (Some(p), false)
                } else if g.live < self.max_size {
                    g.live += 1;
                    (None, true)
                } else if let Some(dl) = deadline {
                    let now = Instant::now();
                    if now >= dl {
                        return Err(DbErr::new(DbErrorCode::TimedOut, "sqlite pool checkout timed out"));
                    }
                    let _ = cv.wait_timeout(g, dl - now);
                    continue;
                } else {
                    drop(cv.wait(g));
                    continue;
                }
            };
            if let Some(p) = maybe {
                if !p.is_broken() {
                    return Ok(SqlitePooled {
                        pool: self,
                        inner: Some(p),
                    });
                }
                self.decrement_live();
                continue;
            }
            if create {
                match SqliteProvider::open(&self.path) {
                    Ok(p) => {
                        return Ok(SqlitePooled {
                            pool: self,
                            inner: Some(p),
                        });
                    }
                    Err(e) => {
                        self.decrement_live();
                        return Err(e);
                    }
                }
            }
        }
    }

    /// Returns `(idle, live)`.
    pub fn counts(&self) -> (usize, usize) {
        let (mu, _) = &*self.state;
        let g = mu.lock().unwrap_or_else(|p| p.into_inner());
        (g.idle.len(), g.live)
    }

    fn decrement_live(&self) {
        let (mu, cv) = &*self.state;
        let mut g = mu.lock().unwrap_or_else(|p| p.into_inner());
        g.live = g.live.saturating_sub(1);
        cv.notify_one();
    }

    fn return_one(&self, mut p: SqliteProvider) {
        if !p.is_broken() && p.client.in_tx {
            let _ = p.rollback();
        }
        if p.is_broken() {
            self.decrement_live();
            return;
        }
        let (mu, cv) = &*self.state;
        let mut g = mu.lock().unwrap_or_else(|p| p.into_inner());
        g.idle.push(p);
        cv.notify_one();
    }
}

/// Pooled SQLite lease guard.
pub struct SqlitePooled<'a> {
    pool: &'a SqlitePool,
    inner: Option<SqliteProvider>,
}

impl std::ops::Deref for SqlitePooled<'_> {
    type Target = SqliteProvider;
    fn deref(&self) -> &Self::Target {
        self.inner.as_ref().expect("active sqlite lease")
    }
}

impl std::ops::DerefMut for SqlitePooled<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.inner.as_mut().expect("active sqlite lease")
    }
}

impl Drop for SqlitePooled<'_> {
    fn drop(&mut self) {
        if let Some(p) = self.inner.take() {
            self.pool.return_one(p);
        }
    }
}

// --- Minimal strict JSON row parser for `sqlite3 -mode json` ---

fn parse_json_rows(raw: &str) -> Result<Vec<DbRow>, DbErr> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(Vec::new());
    }
    let mut rows = Vec::new();
    for line in s.lines() {
        let t = line.trim().trim_start_matches('[').trim_end_matches(&[',', ']'][..]).trim();
        if t.is_empty() || !t.starts_with('{') {
            continue;
        }
        rows.push(parse_json_object_row(t)?);
    }
    Ok(rows)
}

fn parse_json_object_row(obj: &str) -> Result<DbRow, DbErr> {
    let bytes = obj.as_bytes();
    let mut i = 0usize;
    skip_ws(bytes, &mut i);
    if bytes.get(i) != Some(&b'{') {
        return Err(DbErr::new(DbErrorCode::InvalidSql, "expected JSON object row"));
    }
    i += 1;
    let mut columns = Vec::new();
    let mut values = Vec::new();
    loop {
        skip_ws(bytes, &mut i);
        if bytes.get(i) == Some(&b'}') {
            break;
        }
        let key = parse_json_str(obj, &mut i)?;
        skip_ws(bytes, &mut i);
        if bytes.get(i) != Some(&b':') {
            return Err(DbErr::new(DbErrorCode::InvalidSql, "expected `:` in JSON row"));
        }
        i += 1;
        skip_ws(bytes, &mut i);
        let val = parse_json_val(obj, &mut i)?;
        columns.push(key);
        values.push(val);
        skip_ws(bytes, &mut i);
        if bytes.get(i) == Some(&b',') {
            i += 1;
        } else if bytes.get(i) == Some(&b'}') {
            break;
        } else {
            return Err(DbErr::new(DbErrorCode::InvalidSql, "expected `,` or `}` in JSON row"));
        }
    }
    Ok(DbRow { columns, values })
}

fn skip_ws(b: &[u8], i: &mut usize) {
    while *i < b.len() && b[*i].is_ascii_whitespace() {
        *i += 1;
    }
}

fn parse_json_str(s: &str, i: &mut usize) -> Result<String, DbErr> {
    let b = s.as_bytes();
    if b.get(*i) != Some(&b'"') {
        return Err(DbErr::new(DbErrorCode::InvalidSql, "expected JSON string"));
    }
    *i += 1;
    let mut out = String::new();
    while *i < b.len() {
        let ch = s[*i..]
            .chars()
            .next()
            .ok_or_else(|| DbErr::new(DbErrorCode::InvalidSql, "invalid UTF-8 in JSON"))?;
        *i += ch.len_utf8();
        match ch {
            '"' => return Ok(out),
            '\\' => {
                let esc = s[*i..]
                    .chars()
                    .next()
                    .ok_or_else(|| DbErr::new(DbErrorCode::InvalidSql, "truncated JSON escape"))?;
                *i += esc.len_utf8();
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000c}'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'u' => {
                        let hex = s.get(*i..*i + 4).ok_or_else(|| {
                            DbErr::new(DbErrorCode::InvalidSql, "short \\u escape")
                        })?;
                        *i += 4;
                        let code = u32::from_str_radix(hex, 16).map_err(|_| {
                            DbErr::new(DbErrorCode::InvalidSql, "bad \\u escape")
                        })?;
                        let c = char::from_u32(code).unwrap_or('\u{fffd}');
                        out.push(c);
                    }
                    other => out.push(other),
                }
            }
            c => out.push(c),
        }
    }
    Err(DbErr::new(DbErrorCode::InvalidSql, "unterminated JSON string"))
}

fn parse_json_val(s: &str, i: &mut usize) -> Result<DbValue, DbErr> {
    let b = s.as_bytes();
    match b.get(*i).copied() {
        Some(b'"') => Ok(DbValue::Text(parse_json_str(s, i)?)),
        Some(b'n') if s[*i..].starts_with("null") => {
            *i += 4;
            Ok(DbValue::Null)
        }
        Some(b't') if s[*i..].starts_with("true") => {
            *i += 4;
            Ok(DbValue::Bool(true))
        }
        Some(b'f') if s[*i..].starts_with("false") => {
            *i += 5;
            Ok(DbValue::Bool(false))
        }
        Some(b'-' | b'0'..=b'9') => {
            let start = *i;
            while *i < b.len() && matches!(b[*i], b'-' | b'+' | b'0'..=b'9' | b'.' | b'e' | b'E') {
                *i += 1;
            }
            let num = &s[start..*i];
            if num.contains('.') || num.contains('e') || num.contains('E') {
                num.parse::<f64>()
                    .map(DbValue::F64)
                    .map_err(|_| DbErr::new(DbErrorCode::InvalidSql, "bad JSON float"))
            } else {
                num.parse::<i64>()
                    .map(DbValue::I64)
                    .map_err(|_| DbErr::new(DbErrorCode::InvalidSql, "bad JSON int"))
            }
        }
        _ => Err(DbErr::new(DbErrorCode::InvalidSql, "unexpected JSON value")),
    }
}
