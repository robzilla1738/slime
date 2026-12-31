//! Single-writer SQLite WAL + synchronous=FULL engine using system libsqlite3.

use std::ffi::{CStr, CString};
use std::fmt::Write as _;
use std::fs;
use std::os::raw::{c_char, c_int, c_void};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::http::encode_error;
use crate::validate::ImportPayload;

const SQLITE_OK: c_int = 0;
const SQLITE_BUSY: c_int = 5;
const SQLITE_LOCKED: c_int = 6;
const SQLITE_IOERR: c_int = 10;
const SQLITE_FULL: c_int = 13;
const SQLITE_ROW: c_int = 100;
const SQLITE_DONE: c_int = 101;
const SQLITE_OPEN_READWRITE: c_int = 0x0000_0002;
const SQLITE_OPEN_CREATE: c_int = 0x0000_0004;
const SQLITE_OPEN_NOMUTEX: c_int = 0x0000_8000;

type Destructor = Option<extern "C" fn(*mut c_void)>;

fn sqlite_transient() -> Destructor {
    // SAFETY: SQLITE_TRANSIENT is defined by sqlite3.h as (sqlite3_destructor_type)-1.
    unsafe { std::mem::transmute::<isize, Destructor>(-1) }
}

#[link(name = "sqlite3")]
extern "C" {
    fn sqlite3_open_v2(
        filename: *const c_char,
        pp_db: *mut *mut c_void,
        flags: c_int,
        z_vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close_v2(db: *mut c_void) -> c_int;
    fn sqlite3_busy_timeout(db: *mut c_void, ms: c_int) -> c_int;
    fn sqlite3_get_autocommit(db: *mut c_void) -> c_int;
    fn sqlite3_extended_errcode(db: *mut c_void) -> c_int;
    fn sqlite3_exec(
        db: *mut c_void,
        sql: *const c_char,
        cb: *const c_void,
        arg: *mut c_void,
        errmsg: *mut *mut c_char,
    ) -> c_int;
    fn sqlite3_free(ptr: *mut c_void);
    fn sqlite3_errmsg(db: *mut c_void) -> *const c_char;
    fn sqlite3_prepare_v2(
        db: *mut c_void,
        z_sql: *const c_char,
        n_byte: c_int,
        pp_stmt: *mut *mut c_void,
        pz_tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_finalize(stmt: *mut c_void) -> c_int;
    fn sqlite3_reset(stmt: *mut c_void) -> c_int;
    fn sqlite3_clear_bindings(stmt: *mut c_void) -> c_int;
    fn sqlite3_step(stmt: *mut c_void) -> c_int;
    fn sqlite3_bind_int64(stmt: *mut c_void, idx: c_int, val: i64) -> c_int;
    fn sqlite3_bind_text(
        stmt: *mut c_void,
        idx: c_int,
        val: *const c_char,
        n: c_int,
        dtor: Destructor,
    ) -> c_int;
    fn sqlite3_column_int64(stmt: *mut c_void, col: c_int) -> i64;
    fn sqlite3_column_text(stmt: *mut c_void, col: c_int) -> *const c_char;
    fn sqlite3_column_bytes(stmt: *mut c_void, col: c_int) -> c_int;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FaultMode {
    None,
    Pause,
    Uncommitted,
    Lost,
    Full,
    Split,
}

impl FaultMode {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "none" | "" => Ok(Self::None),
            "pause" => Ok(Self::Pause),
            "uncommitted" => Ok(Self::Uncommitted),
            "lost" => Ok(Self::Lost),
            "full" => Ok(Self::Full),
            "split" => Ok(Self::Split),
            _ => Err(format!("unknown --fault mode: {}", s)),
        }
    }
}

pub enum JobKind {
    Import(ImportPayload),
    GetOrder(String),
    GetRequest(String),
    Shutdown,
}

pub struct WriterJob {
    pub kind: JobKind,
    pub conn_slot: usize,
    pub conn_gen: u64,
    pub job_slot: usize,
    pub deadline: Instant,
    pub keep_alive: bool,
}

pub struct WriterReply {
    pub conn_slot: usize,
    pub conn_gen: u64,
    pub job_slot: usize,
    pub status: u16,
    pub body: String,
    pub keep_alive: bool,
}

struct Db {
    raw: *mut c_void,
}

impl Drop for Db {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { sqlite3_close_v2(self.raw) };
        }
    }
}

struct Stmt {
    raw: *mut c_void,
}

impl Drop for Stmt {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { sqlite3_finalize(self.raw) };
        }
    }
}

impl Stmt {
    fn reset(&self) {
        unsafe {
            sqlite3_reset(self.raw);
            sqlite3_clear_bindings(self.raw);
        }
    }

    fn bind_text(&self, idx: c_int, s: &str) -> Result<(), c_int> {
        let rc = unsafe {
            sqlite3_bind_text(self.raw, idx, s.as_ptr().cast(), s.len() as c_int, sqlite_transient())
        };
        if rc == SQLITE_OK { Ok(()) } else { Err(rc) }
    }

    fn bind_i64(&self, idx: c_int, v: i64) -> Result<(), c_int> {
        let rc = unsafe { sqlite3_bind_int64(self.raw, idx, v) };
        if rc == SQLITE_OK { Ok(()) } else { Err(rc) }
    }

    fn column_text(&self, col: c_int) -> String {
        let ptr = unsafe { sqlite3_column_text(self.raw, col) }.cast::<u8>();
        let len = unsafe { sqlite3_column_bytes(self.raw, col) } as usize;
        if ptr.is_null() || len == 0 {
            return String::new();
        }
        let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
        String::from_utf8_lossy(slice).into_owned()
    }
}

impl Db {
    fn open(path: &str, busy_ms: c_int) -> Result<Self, String> {
        let c_path = CString::new(path).map_err(|_| "invalid db path".to_string())?;
        let mut raw = ptr::null_mut();
        let rc = unsafe {
            sqlite3_open_v2(
                c_path.as_ptr(),
                &mut raw,
                SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_NOMUTEX,
                ptr::null(),
            )
        };
        let db = Self { raw };
        if rc != SQLITE_OK {
            return Err(db.errmsg());
        }
        unsafe { sqlite3_busy_timeout(db.raw, busy_ms.max(0)) };
        Ok(db)
    }

    fn set_busy_timeout(&self, ms: c_int) {
        unsafe { sqlite3_busy_timeout(self.raw, ms.max(0)) };
    }

    fn is_in_tx(&self) -> bool {
        unsafe { sqlite3_get_autocommit(self.raw) == 0 }
    }

    fn errmsg(&self) -> String {
        if self.raw.is_null() {
            return "sqlite open failed".to_string();
        }
        unsafe { CStr::from_ptr(sqlite3_errmsg(self.raw)) }
            .to_string_lossy()
            .into_owned()
    }

    fn exec_rc(&self, sql: &str) -> Result<(), c_int> {
        let c_sql = CString::new(sql).map_err(|_| 1)?;
        let mut err = ptr::null_mut();
        let rc = unsafe { sqlite3_exec(self.raw, c_sql.as_ptr(), ptr::null(), ptr::null_mut(), &mut err) };
        if !err.is_null() {
            unsafe { sqlite3_free(err.cast()) };
        }
        if rc == SQLITE_OK {
            Ok(())
        } else {
            let ext = unsafe { sqlite3_extended_errcode(self.raw) };
            Err(if ext != 0 { ext } else { rc })
        }
    }

    fn exec(&self, sql: &str) -> Result<(), String> {
        self.exec_rc(sql).map_err(|_| self.errmsg())
    }

    fn prepare(&self, sql: &str) -> Result<Stmt, String> {
        let mut raw = ptr::null_mut();
        let rc = unsafe {
            sqlite3_prepare_v2(self.raw, sql.as_ptr().cast(), sql.len() as c_int, &mut raw, ptr::null_mut())
        };
        if rc != SQLITE_OK {
            return Err(self.errmsg());
        }
        Ok(Stmt { raw })
    }

    fn query_i64(&self, sql: &str) -> Result<i64, String> {
        let stmt = self.prepare(sql)?;
        if unsafe { sqlite3_step(stmt.raw) } != SQLITE_ROW {
            return Err(self.errmsg());
        }
        Ok(unsafe { sqlite3_column_int64(stmt.raw, 0) })
    }

    fn query_text(&self, sql: &str) -> Result<String, String> {
        let stmt = self.prepare(sql)?;
        if unsafe { sqlite3_step(stmt.raw) } != SQLITE_ROW {
            return Err(self.errmsg());
        }
        Ok(stmt.column_text(0))
    }
}

fn is_storage_err(rc: c_int) -> bool {
    matches!(rc & 0xff, SQLITE_BUSY | SQLITE_LOCKED | SQLITE_IOERR | SQLITE_FULL)
}

fn pause_at_fault(db_path: &str, stage: &str) {
    let paused = format!("{}.paused", db_path);
    let resume = format!("{}.resume", db_path);
    let _ = fs::write(&paused, stage);
    let deadline = Instant::now() + Duration::from_secs(15);
    while !Path::new(&resume).exists() {
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

struct Prepared {
    get_req: Stmt,
    ins_req: Stmt,
    get_ord: Stmt,
    ins_ord: Stmt,
    get_bal: Stmt,
    upd_bal: Stmt,
    sp_begin: Stmt,
    sp_rel: Stmt,
    sp_rb: Stmt,
}

impl Prepared {
    fn new(db: &Db) -> Result<Self, String> {
        Ok(Self {
            get_req: db.prepare("SELECT payload_hash, outcome FROM requests WHERE req_id=?")?,
            ins_req: db.prepare("INSERT INTO requests VALUES(?,?,?)")?,
            get_ord: db.prepare("SELECT cents FROM orders WHERE id=?")?,
            ins_ord: db.prepare("INSERT INTO orders VALUES(?,?)")?,
            get_bal: db.prepare("SELECT total FROM ledger WHERE id=1")?,
            upd_bal: db.prepare("UPDATE ledger SET total=? WHERE id=1")?,
            sp_begin: db.prepare("SAVEPOINT job")?,
            sp_rel: db.prepare("RELEASE job")?,
            sp_rb: db.prepare("ROLLBACK TO job")?,
        })
    }
}

enum JobOutcome {
    Staged(WriterReply),
    Problem(WriterReply),
    StorageErr,
}

fn is_cancelled(cancel: &[AtomicBool], slot: usize) -> bool {
    cancel[slot].load(Ordering::Acquire)
}

fn exec_stmt_rc(db: &Db, stmt: &Stmt) -> Result<(), c_int> {
    let rc = unsafe { sqlite3_step(stmt.raw) };
    stmt.reset();
    if rc == SQLITE_DONE {
        Ok(())
    } else {
        let ext = unsafe { sqlite3_extended_errcode(db.raw) };
        Err(if ext != 0 { ext } else { rc })
    }
}

fn reply(job: &WriterJob, status: u16, body: String) -> WriterReply {
    WriterReply {
        conn_slot: job.conn_slot,
        conn_gen: job.conn_gen,
        job_slot: job.job_slot,
        status,
        body,
        keep_alive: job.keep_alive && status < 400,
    }
}

fn run_read(db: &Db, stmts: &Prepared, job: WriterJob, cancel: &[AtomicBool]) -> WriterReply {
    if is_cancelled(cancel, job.job_slot) || Instant::now() >= job.deadline {
        return reply(&job, 504, encode_error("deadline"));
    }
    let (stmt, key, missing_err, is_order) = match &job.kind {
        JobKind::GetOrder(id) => {
            let canon = id.parse::<u64>().map(|v| v.to_string()).unwrap_or_else(|_| id.clone());
            (&stmts.get_ord, canon, "unknown_order", true)
        }
        JobKind::GetRequest(id) => (&stmts.get_req, id.clone(), "unknown_request", false),
        _ => unreachable!(),
    };
    stmt.reset();
    if let Err(rc) = stmt.bind_text(1, &key) {
        stmt.reset();
        return error_reply(&job, rc);
    }
    let rc = unsafe { sqlite3_step(stmt.raw) };
    let out = if rc == SQLITE_ROW {
        if is_order {
            let cents = unsafe { sqlite3_column_int64(stmt.raw, 0) };
            reply(&job, 200, format!("{{\"id\":\"{}\",\"cents\":\"{}\"}}", key, cents))
        } else {
            reply(&job, 200, stmt.column_text(1))
        }
    } else if rc == SQLITE_DONE {
        reply(&job, 404, encode_error(missing_err))
    } else {
        let ext = unsafe { sqlite3_extended_errcode(db.raw) };
        error_reply(&job, if ext != 0 { ext } else { rc })
    };
    stmt.reset();
    out
}

fn error_reply(job: &WriterJob, rc: c_int) -> WriterReply {
    if is_storage_err(rc) {
        reply(job, 503, encode_error("storage_unavailable"))
    } else {
        reply(job, 500, encode_error("internal"))
    }
}

fn apply_import(
    db: &Db,
    stmts: &Prepared,
    job: &WriterJob,
    payload: &ImportPayload,
    cancel: &[AtomicBool],
    fault: FaultMode,
) -> JobOutcome {
    if is_cancelled(cancel, job.job_slot) || Instant::now() >= job.deadline {
        return JobOutcome::Problem(reply(job, 504, encode_error("deadline")));
    }

    stmts.get_req.reset();
    if let Err(rc) = stmts.get_req.bind_text(1, &payload.req_id) {
        stmts.get_req.reset();
        return map_import_err(job, rc);
    }
    let prev_rc = unsafe { sqlite3_step(stmts.get_req.raw) };
    if prev_rc == SQLITE_ROW {
        let p_hash = stmts.get_req.column_text(0);
        let p_outcome = stmts.get_req.column_text(1);
        stmts.get_req.reset();
        if p_hash == payload.hash {
            return JobOutcome::Staged(reply(job, 200, p_outcome));
        }
        return JobOutcome::Problem(reply(job, 409, encode_error("payload_conflict")));
    }
    stmts.get_req.reset();
    if prev_rc != SQLITE_DONE {
        let ext = unsafe { sqlite3_extended_errcode(db.raw) };
        return map_import_err(job, if ext != 0 { ext } else { prev_rc });
    }

    stmts.get_bal.reset();
    let bal_rc = unsafe { sqlite3_step(stmts.get_bal.raw) };
    if bal_rc != SQLITE_ROW {
        stmts.get_bal.reset();
        let ext = unsafe { sqlite3_extended_errcode(db.raw) };
        return map_import_err(job, if ext != 0 { ext } else { bal_rc });
    }
    let mut total = unsafe { sqlite3_column_int64(stmts.get_bal.raw, 0) };
    stmts.get_bal.reset();

    let mut inserted = 0u64;
    let mut decisions = String::with_capacity(payload.rows.len() * 2);
    for (idx, (id, cents)) in payload.rows.iter().enumerate() {
        if is_cancelled(cancel, job.job_slot) || Instant::now() >= job.deadline {
            return JobOutcome::Problem(reply(job, 504, encode_error("deadline")));
        }
        let dcode = if *cents < 0 {
            let (code, _) = crate::slime_policy::decide_row(*cents, None, total);
            code
        } else {
            stmts.get_ord.reset();
            if let Err(rc) = stmts.get_ord.bind_text(1, id) {
                stmts.get_ord.reset();
                return map_import_err(job, rc);
            }
            let orc = unsafe { sqlite3_step(stmts.get_ord.raw) };
            let existing = if orc == SQLITE_ROW {
                Some(unsafe { sqlite3_column_int64(stmts.get_ord.raw, 0) })
            } else if orc == SQLITE_DONE {
                None
            } else {
                stmts.get_ord.reset();
                let ext = unsafe { sqlite3_extended_errcode(db.raw) };
                return map_import_err(job, if ext != 0 { ext } else { orc });
            };
            stmts.get_ord.reset();
            let (code, next_total) = crate::slime_policy::decide_row(*cents, existing, total);
            match code {
                5 => return JobOutcome::Problem(reply(job, 422, encode_error("total_overflow"))),
                1 => {
                    stmts.ins_ord.reset();
                    if let Err(rc) = stmts.ins_ord.bind_text(1, id).and_then(|_| stmts.ins_ord.bind_i64(2, *cents)) {
                        stmts.ins_ord.reset();
                        return map_import_err(job, rc);
                    }
                    if let Err(rc) = exec_stmt_rc(db, &stmts.ins_ord) {
                        return map_import_err(job, rc);
                    }
                    total = next_total;
                    inserted += 1;
                    1u8
                }
                other => other,
            }
        };
        if idx > 0 {
            decisions.push(',');
        }
        let _ = write!(decisions, "{}", dcode);
    }

    let outcome = format!(
        "{{\"req_id\":\"{}\",\"decisions\":[{}],\"total_cents\":\"{}\"}}",
        payload.req_id, decisions, total
    );
    if inserted > 0 {
        stmts.upd_bal.reset();
        if let Err(rc) = stmts.upd_bal.bind_i64(1, total) {
            stmts.upd_bal.reset();
            return map_import_err(job, rc);
        }
        if let Err(rc) = exec_stmt_rc(db, &stmts.upd_bal) {
            return map_import_err(job, rc);
        }
    }

    // Negative control: commit orders + ledger without recording the request id.
    if fault == FaultMode::Split {
        return JobOutcome::Staged(reply(job, 200, outcome));
    }

    stmts.ins_req.reset();
    if let Err(rc) = stmts
        .ins_req
        .bind_text(1, &payload.req_id)
        .and_then(|_| stmts.ins_req.bind_text(2, &payload.hash))
        .and_then(|_| stmts.ins_req.bind_text(3, &outcome))
    {
        stmts.ins_req.reset();
        return map_import_err(job, rc);
    }
    if let Err(rc) = exec_stmt_rc(db, &stmts.ins_req) {
        return map_import_err(job, rc);
    }
    JobOutcome::Staged(reply(job, 200, outcome))
}

fn map_import_err(job: &WriterJob, rc: c_int) -> JobOutcome {
    if is_storage_err(rc) {
        JobOutcome::StorageErr
    } else {
        JobOutcome::Problem(reply(job, 500, encode_error("internal")))
    }
}

fn execute_write_batch(
    db: &Db,
    stmts: &Prepared,
    db_path: &str,
    batch: Vec<WriterJob>,
    cancel: &[AtomicBool],
    fault: FaultMode,
    busy_ms: c_int,
) -> Vec<WriterReply> {
    let mut replies = Vec::with_capacity(batch.len());
    let mut live = Vec::with_capacity(batch.len());
    for job in batch {
        if is_cancelled(cancel, job.job_slot) || Instant::now() >= job.deadline {
            replies.push(reply(&job, 504, encode_error("deadline")));
        } else {
            live.push(job);
        }
    }
    if live.is_empty() {
        return replies;
    }

    if fault == FaultMode::Full {
        if let Ok(pages) = db.query_i64("PRAGMA page_count") {
            let _ = db.exec(&format!("PRAGMA max_page_count={}", pages));
        }
    }

    let rem_ms = live[0]
        .deadline
        .saturating_duration_since(Instant::now())
        .as_millis()
        .min(busy_ms.max(0) as u128) as c_int;
    db.set_busy_timeout(rem_ms);
    if let Err(rc) = db.exec_rc("BEGIN IMMEDIATE") {
        let status = if Instant::now() >= live[0].deadline {
            (504, "deadline")
        } else if is_storage_err(rc) {
            (503, "storage_unavailable")
        } else {
            (500, "internal")
        };
        for job in live {
            replies.push(reply(&job, status.0, encode_error(status.1)));
        }
        return replies;
    }
    if fault == FaultMode::Pause {
        pause_at_fault(db_path, "BEGIN IMMEDIATE");
    }

    let use_sp = live.len() > 1;
    let mut staged = 0usize;
    let mut storage_failed = false;
    let mut staged_replies = Vec::with_capacity(live.len());

    for job in &live {
        let JobKind::Import(payload) = &job.kind else {
            continue;
        };
        if use_sp && exec_stmt_rc(db, &stmts.sp_begin).is_err() {
            storage_failed = true;
            break;
        }
        match apply_import(db, stmts, job, payload, cancel, fault) {
            JobOutcome::Staged(rep) => {
                if use_sp && exec_stmt_rc(db, &stmts.sp_rel).is_err() {
                    storage_failed = true;
                    break;
                }
                staged += 1;
                staged_replies.push(rep);
            }
            JobOutcome::Problem(rep) => {
                if use_sp && db.is_in_tx() {
                    let _ = exec_stmt_rc(db, &stmts.sp_rb);
                    let _ = exec_stmt_rc(db, &stmts.sp_rel);
                }
                replies.push(rep);
            }
            JobOutcome::StorageErr => {
                storage_failed = true;
                break;
            }
        }
    }

    if fault == FaultMode::Uncommitted {
        pause_at_fault(db_path, "COMMIT");
    }

    if storage_failed {
        if db.is_in_tx() {
            let _ = db.exec_rc("ROLLBACK");
        }
        replies.clear();
        for job in live {
            replies.push(reply(&job, 503, encode_error("storage_unavailable")));
        }
        return replies;
    }

    if staged == 0 {
        if db.is_in_tx() {
            let _ = db.exec_rc("ROLLBACK");
        }
        return replies;
    }

    if let Err(rc) = db.exec_rc("COMMIT") {
        if db.is_in_tx() {
            let _ = db.exec_rc("ROLLBACK");
        }
        let code = if is_storage_err(rc) {
            (503, "storage_unavailable")
        } else {
            (500, "internal")
        };
        replies.clear();
        for job in live {
            replies.push(reply(&job, code.0, encode_error(code.1)));
        }
        return replies;
    }

    if fault == FaultMode::Lost {
        pause_at_fault(db_path, "COMMIT");
    }
    if fault == FaultMode::Split {
        std::process::exit(1);
    }
    replies.extend(staged_replies);
    replies
}

pub fn run_writer(
    db_path: String,
    fault: FaultMode,
    busy_ms: c_int,
    capacity: usize,
    job_rx: Receiver<WriterJob>,
    reply_tx: Sender<WriterReply>,
    ready_tx: Sender<Result<(), String>>,
    cancel: Arc<Vec<AtomicBool>>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let init = (|| -> Result<(Db, Prepared), String> {
        let db = Db::open(&db_path, busy_ms)?;
        db.exec(&format!("PRAGMA busy_timeout={}", busy_ms.max(0)))?;
        db.exec("PRAGMA journal_mode=WAL")?;
        db.exec("PRAGMA synchronous=FULL")?;
        db.exec(
            "CREATE TABLE IF NOT EXISTS orders (id TEXT PRIMARY KEY, cents INTEGER NOT NULL) STRICT;\
             CREATE TABLE IF NOT EXISTS requests (\
               req_id TEXT PRIMARY KEY, payload_hash TEXT NOT NULL, outcome TEXT NOT NULL\
             ) STRICT;\
             CREATE TABLE IF NOT EXISTS ledger (id INTEGER PRIMARY KEY CHECK(id=1), total INTEGER NOT NULL) STRICT;\
             INSERT OR IGNORE INTO ledger VALUES(1,0);",
        )?;
        let journal = db.query_text("PRAGMA journal_mode")?;
        let sync = db.query_i64("PRAGMA synchronous")?;
        if journal != "wal" || sync != 2 {
            return Err(format!("SQLite WAL + synchronous=FULL required (got {}, {})", journal, sync));
        }
        let stmts = Prepared::new(&db)?;
        Ok((db, stmts))
    })();

    let (db, stmts) = match init {
        Ok(pair) => {
            let _ = ready_tx.send(Ok(()));
            pair
        }
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    let mut pending: Option<WriterJob> = None;
    loop {
        let first = match pending.take() {
            Some(j) => j,
            None => match job_rx.recv() {
                Ok(j) => j,
                Err(_) => break,
            },
        };
        match first.kind {
            JobKind::Shutdown => break,
            JobKind::GetOrder(_) | JobKind::GetRequest(_) => {
                let rep = run_read(&db, &stmts, first, &cancel);
                if reply_tx.send(rep).is_ok() {
                    wake();
                }
            }
            JobKind::Import(_) => {
                let mut batch = Vec::with_capacity(capacity.min(16));
                batch.push(first);
                if fault == FaultMode::None {
                    while batch.len() < capacity {
                        match job_rx.try_recv() {
                            Ok(nxt) => match nxt.kind {
                                JobKind::Import(_) => batch.push(nxt),
                                _ => {
                                    pending = Some(nxt);
                                    break;
                                }
                            },
                            Err(_) => break,
                        }
                    }
                }
                let out = execute_write_batch(&db, &stmts, &db_path, batch, &cancel, fault, busy_ms);
                let mut sent = false;
                for rep in out {
                    if reply_tx.send(rep).is_ok() {
                        sent = true;
                    }
                }
                if sent {
                    wake();
                }
            }
        }
    }
}
