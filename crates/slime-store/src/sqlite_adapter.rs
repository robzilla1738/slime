//! Pure safe-Rust SQLite adapter (`#![forbid(unsafe_code)]`, zero external crates)
//! driving a persistent `sqlite3` process with WAL + `synchronous=FULL`, strict
//! typed literal/hex-blob binding, lossless `.mode quote` row-by-row streaming cursors
//! with early cancellation, transactional migrations, bulk load batching,
//! `PRAGMA table_info` schema drift checking, and `CommitUncertain` tracking on sudden
//! process loss.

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
            .arg("exec sqlite3 -batch \"$1\" 2>&1")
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
            ".mode quote\n.headers on\nPRAGMA foreign_keys=ON;\nPRAGMA busy_timeout=5000;\n"
        } else {
            ".mode quote\n.headers on\nPRAGMA journal_mode=WAL;\nPRAGMA synchronous=FULL;\nPRAGMA foreign_keys=ON;\nPRAGMA busy_timeout=5000;\n"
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
        let mut in_quote = false;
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
                    let no_lf = line.strip_suffix('\n').unwrap_or(&line);
                    let no_crlf = no_lf.strip_suffix('\r').unwrap_or(no_lf);
                    if !in_quote && no_crlf == marker {
                        let mut scan_q = false;
                        for l in &lines {
                            if !scan_q && is_sqlite_error_line(l) {
                                return Err(map_sqlite_err(l));
                            }
                            update_quote_state(l, &mut scan_q);
                        }
                        let stderr_check = self.check_exited_stderr();
                        if let Some(msg) = stderr_check {
                            return Err(map_sqlite_err(&msg));
                        }
                        return Ok(lines);
                    }
                    let was_in_quote = in_quote;
                    update_quote_state(no_lf, &mut in_quote);
                    if was_in_quote || in_quote {
                        // Preserve `\r` verbatim inside multi-line quoted TEXT values.
                        lines.push(no_lf.to_owned());
                    } else if !no_crlf.is_empty() {
                        lines.push(no_crlf.to_owned());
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
        let sep = if bound.trim_end().ends_with(';') { "" } else { ";" };
        let script = format!("{bound}{sep}\nSELECT changes() AS _changes;");
        self.write_raw(&script, is_commit)?;
        let lines = self.drain_until_sentinel(is_commit)?;
        let rows = parse_quote_rows(&lines)?;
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
        let sep = if bound.trim_end().ends_with(';') { "" } else { ";" };
        let script = format!("{bound}{sep}");
        self.write_raw(&script, false)?;
        let lines = self.drain_until_sentinel(false)?;
        parse_quote_rows(&lines)
    }
}

impl Drop for SqliteClient {
    fn drop(&mut self) {
        let _ = self.stdin.write_all(b".quit\n");
        let _ = self.stdin.flush();
        let _ = self.child.wait();
    }
}

/// Binds `?` / `?1` / `$1` positional parameters with lossless SQLite literals (`X'...'` for blobs).
pub fn bind_sqlite_params(sql: &str, params: &[DbValue]) -> Result<String, DbErr> {
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len() + params.len() * 16);
    let mut i = 0usize;
    let mut next_idx = 0usize;
    let mut used = vec![false; params.len()];
    while i < bytes.len() {
        let b = bytes[i];
        // Line comment: `-- ... \n`
        if b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            while i < bytes.len() {
                let ch = sql[i..]
                    .chars()
                    .next()
                    .ok_or_else(|| DbErr::new(DbErrorCode::InvalidSql, "invalid UTF-8 in SQL"))?;
                out.push(ch);
                i += ch.len_utf8();
                if ch == '\n' {
                    break;
                }
            }
            continue;
        }
        // Block comment: `/* ... */`
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            out.push_str("/*");
            i += 2;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    out.push_str("*/");
                    i += 2;
                    closed = true;
                    break;
                }
                let ch = sql[i..]
                    .chars()
                    .next()
                    .ok_or_else(|| DbErr::new(DbErrorCode::InvalidSql, "invalid UTF-8 in SQL"))?;
                out.push(ch);
                i += ch.len_utf8();
            }
            if !closed {
                return Err(DbErr::new(DbErrorCode::InvalidSql, "unterminated block comment in SQL"));
            }
            continue;
        }
        // Quoted strings / identifiers: `'...'`, `"..."`, `` `...` ``
        if b == b'\'' || b == b'"' || b == b'`' {
            let q = b as char;
            out.push(q);
            i += 1;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b {
                    if bytes.get(i + 1) == Some(&b) {
                        out.push(q);
                        out.push(q);
                        i += 2;
                        continue;
                    }
                    out.push(q);
                    i += 1;
                    closed = true;
                    break;
                }
                let ch = sql[i..]
                    .chars()
                    .next()
                    .ok_or_else(|| DbErr::new(DbErrorCode::InvalidSql, "invalid UTF-8 in SQL"))?;
                out.push(ch);
                i += ch.len_utf8();
            }
            if !closed {
                return Err(DbErr::new(DbErrorCode::InvalidSql, "unterminated quote in SQL"));
            }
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
            used[pidx] = true;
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
    if let Some(unused_idx) = used.iter().position(|&u| !u) {
        return Err(DbErr::new(
            DbErrorCode::InvalidSql,
            format!("unused SQL parameter #{}", unused_idx + 1),
        ));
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
            if s.bytes().any(|b| b == 0 || b == b'\r') {
                // Use CAST(X'...' AS TEXT) so embedded NULs never truncate and `\r` is not stripped by sqlite3 stdin.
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

/// Streaming cursor over a live `sqlite3` `.mode quote` stdout pipe; kills child cleanly on early cancel.
pub struct SqliteCursor<'a> {
    client: &'a mut SqliteClient,
    marker: String,
    columns: Vec<String>,
    header_seen: bool,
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
            let Some(record) = read_quote_record(&mut self.client.stdout, &self.marker)? else {
                self.done = true;
                if let Some(msg) = self.client.check_exited_stderr() {
                    return Err(map_sqlite_err(&msg));
                }
                return Ok(None);
            };
            let trimmed = record.trim_end_matches(&['\r', '\n'][..]);
            if trimmed.is_empty() {
                continue;
            }
            if is_sqlite_error_line(trimmed) {
                self.done = true;
                return Err(map_sqlite_err(trimmed));
            }
            if !self.header_seen {
                self.header_seen = true;
                self.columns = parse_quote_header(trimmed)?;
                continue;
            }
            let values = parse_quote_values(trimmed)?;
            if values.len() != self.columns.len() {
                self.done = true;
                return Err(DbErr::new(
                    DbErrorCode::InvalidSql,
                    format!(
                        "SQLite row column count {} != header count {}",
                        values.len(),
                        self.columns.len()
                    ),
                ));
            }
            return Ok(Some(DbRow {
                columns: self.columns.clone(),
                values,
            }));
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
        let is_commit = crate::db_iface::is_commit_sql(sql);
        self.client.exec_bound(sql, params, is_commit)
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
        let sep = if bound.trim_end().ends_with(';') { "" } else { ";" };
        let marker = self.client.write_raw(&format!("{bound}{sep}"), false)?;
        Ok(Box::new(SqliteCursor {
            client: &mut self.client,
            marker,
            columns: Vec::new(),
            header_seen: false,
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
        if res.is_ok() || self.client.broken {
            self.client.in_tx = false;
        }
        res.map(|_| ())
    }

    fn rollback(&mut self) -> Result<(), DbErr> {
        let res = self.client.exec_bound("ROLLBACK", &[], false);
        if res.is_ok() || self.client.broken {
            self.client.in_tx = false;
        }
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
            let ty = if ty_raw.contains("BOOL") || ty_raw.contains("TINYINT") {
                FieldType::Bool
            } else if ty_raw.contains("INT") {
                FieldType::I64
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

// --- Lossless `.mode quote` + `.headers on` row parser for `sqlite3` ---

fn update_quote_state(chunk: &str, in_quote: &mut bool) {
    let bytes = chunk.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            if *in_quote && bytes.get(i + 1) == Some(&b'\'') {
                i += 2;
                continue;
            }
            *in_quote = !*in_quote;
        }
        i += 1;
    }
}

fn read_quote_record<R: BufRead>(r: &mut R, marker: &str) -> Result<Option<String>, DbErr> {
    let mut rec = String::new();
    let mut in_quote = false;
    loop {
        let mut line = String::new();
        let n = r
            .read_line(&mut line)
            .map_err(|e| DbErr::new(DbErrorCode::Io, e.to_string()))?;
        if n == 0 {
            if rec.is_empty() {
                return Err(DbErr::new(
                    DbErrorCode::Io,
                    "sqlite3 exited unexpectedly before end sentinel",
                ));
            }
            return Err(DbErr::new(
                DbErrorCode::Io,
                "unterminated quoted SQLite record before EOF",
            ));
        }
        if !in_quote && rec.is_empty() && line.trim_end_matches(&['\r', '\n'][..]) == marker {
            return Ok(None);
        }
        update_quote_state(&line, &mut in_quote);
        rec.push_str(&line);
        if !in_quote {
            return Ok(Some(rec));
        }
    }
}

fn parse_quote_rows(lines: &[String]) -> Result<Vec<DbRow>, DbErr> {
    let joined = lines.join("\n");
    if joined.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut records = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    for line in lines {
        if !cur.is_empty() {
            cur.push('\n');
        }
        cur.push_str(line);
        update_quote_state(line, &mut in_quote);
        if !in_quote {
            if !cur.trim().is_empty() {
                records.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        }
    }
    if in_quote {
        return Err(DbErr::new(
            DbErrorCode::InvalidSql,
            "unterminated quoted string in SQLite output",
        ));
    }
    if records.is_empty() {
        return Ok(Vec::new());
    }
    let columns = parse_quote_header(&records[0])?;
    let mut rows = Vec::with_capacity(records.len().saturating_sub(1));
    for rec in &records[1..] {
        let values = parse_quote_values(rec)?;
        if values.len() != columns.len() {
            return Err(DbErr::new(
                DbErrorCode::InvalidSql,
                format!(
                    "SQLite row column count {} != header count {}",
                    values.len(),
                    columns.len()
                ),
            ));
        }
        rows.push(DbRow {
            columns: columns.clone(),
            values,
        });
    }
    Ok(rows)
}

fn parse_quote_header(line: &str) -> Result<Vec<String>, DbErr> {
    let bytes = line.as_bytes();
    let mut cols = Vec::new();
    let mut i = 0usize;
    loop {
        if i >= bytes.len() {
            cols.push(String::new());
            break;
        }
        let col = if bytes[i] == b'\'' || bytes[i] == b'"' {
            let q = bytes[i];
            i += 1;
            let mut s = String::new();
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == q {
                    if bytes.get(i + 1) == Some(&q) {
                        s.push(q as char);
                        i += 2;
                        continue;
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                let ch = line[i..]
                    .chars()
                    .next()
                    .ok_or_else(|| DbErr::new(DbErrorCode::InvalidSql, "invalid UTF-8 in header"))?;
                s.push(ch);
                i += ch.len_utf8();
            }
            if !closed {
                return Err(DbErr::new(DbErrorCode::InvalidSql, "unterminated SQLite header name"));
            }
            s
        } else {
            let start = i;
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            line[start..i].to_owned()
        };
        cols.push(col);
        if i < bytes.len() && bytes[i] == b',' {
            i += 1;
        } else if i >= bytes.len() {
            break;
        } else {
            return Err(DbErr::new(DbErrorCode::InvalidSql, "unexpected trailing char in SQLite header"));
        }
    }
    Ok(cols)
}

fn parse_quote_values(line: &str) -> Result<Vec<DbValue>, DbErr> {
    let bytes = line.as_bytes();
    let mut vals = Vec::new();
    let mut i = 0usize;
    loop {
        let val = match bytes.get(i).copied() {
            Some(b'\'') => {
                i += 1;
                let mut s = String::new();
                let mut closed = false;
                while i < bytes.len() {
                    if bytes[i] == b'\'' {
                        if bytes.get(i + 1) == Some(&b'\'') {
                            s.push('\'');
                            i += 2;
                            continue;
                        }
                        i += 1;
                        closed = true;
                        break;
                    }
                    let ch = line[i..].chars().next().ok_or_else(|| {
                        DbErr::new(DbErrorCode::InvalidSql, "invalid UTF-8 in SQLite TEXT")
                    })?;
                    s.push(ch);
                    i += ch.len_utf8();
                }
                if !closed {
                    return Err(DbErr::new(DbErrorCode::InvalidSql, "unterminated SQLite TEXT literal"));
                }
                DbValue::Text(s)
            }
            Some(b'X' | b'x') if bytes.get(i + 1) == Some(&b'\'') => {
                i += 2;
                let start = i;
                while i < bytes.len() && bytes[i] != b'\'' {
                    i += 1;
                }
                if bytes.get(i) != Some(&b'\'') {
                    return Err(DbErr::new(DbErrorCode::InvalidSql, "unterminated SQLite BLOB literal"));
                }
                let hex = &line[start..i];
                i += 1;
                DbValue::Bytes(hex_to_bytes(hex)?)
            }
            _ => {
                let start = i;
                while i < bytes.len() && bytes[i] != b',' {
                    i += 1;
                }
                let raw = line[start..i].trim();
                if raw == "NULL" {
                    DbValue::Null
                } else if let Ok(v) = raw.parse::<i64>() {
                    DbValue::I64(v)
                } else if let Ok(f) = raw.parse::<f64>() {
                    DbValue::F64(f)
                } else {
                    return Err(DbErr::new(
                        DbErrorCode::InvalidSql,
                        format!("unexpected SQLite quote token `{raw}`"),
                    ));
                }
            }
        };
        vals.push(val);
        if i < bytes.len() && bytes[i] == b',' {
            i += 1;
        } else if i >= bytes.len() {
            break;
        } else {
            return Err(DbErr::new(
                DbErrorCode::InvalidSql,
                format!("unexpected trailing character in SQLite row near `{}`", &line[i..]),
            ));
        }
    }
    Ok(vals)
}

fn hex_to_bytes(hex: &str) -> Result<Vec<u8>, DbErr> {
    if hex.len() % 2 != 0 {
        return Err(DbErr::new(DbErrorCode::InvalidSql, "odd-length SQLite BLOB hex literal"));
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    let b = hex.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        let pair = &hex[i..i + 2];
        let byte = u8::from_str_radix(pair, 16)
            .map_err(|_| DbErr::new(DbErrorCode::InvalidSql, "invalid hex byte in SQLite BLOB"))?;
        out.push(byte);
        i += 2;
    }
    Ok(out)
}
