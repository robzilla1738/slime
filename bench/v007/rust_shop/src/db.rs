//! Minimal RAII SQLite WAL + FULL adapter using system libsqlite3 directly.

use std::ffi::{CStr, CString};
use std::io::{self, BufRead, Write};
use std::os::raw::{c_char, c_int, c_void};
use std::ptr;
use std::time::Instant;

use crate::json::{encode_error, encode_receipt, Checkout};

pub const CATALOG_SKU: u32 = 101;
pub const OPENING_STOCK: u32 = 10;
pub const PRICE_CENTS: u64 = 1500;

const SQLITE_OK: c_int = 0;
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
    fn sqlite3_bind_blob(
        stmt: *mut c_void,
        idx: c_int,
        val: *const c_void,
        n: c_int,
        dtor: Destructor,
    ) -> c_int;
    fn sqlite3_column_int64(stmt: *mut c_void, col: c_int) -> i64;
    fn sqlite3_column_blob(stmt: *mut c_void, col: c_int) -> *const c_void;
    fn sqlite3_column_bytes(stmt: *mut c_void, col: c_int) -> c_int;
    fn sqlite3_column_text(stmt: *mut c_void, col: c_int) -> *const c_char;
}

pub fn pause_at_barrier(stage: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{}", stage);
    let _ = out.flush();
    let mut line = String::new();
    let _ = io::stdin().lock().read_line(&mut line);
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
}

/// Persistent WAL + synchronous=FULL SQLite connection with cached prepared statements.
/// Statement fields are declared before `db` so Rust finalizes them before closing `db`.
pub struct Store {
    read_receipt: Stmt,
    read_balance: Stmt,
    insert_receipt: Stmt,
    update_balance: Stmt,
    db: Db,
}

// SAFETY: Access is serialized through Mutex<Store>, and SQLite NOMUTEX handles may move across threads.
unsafe impl Send for Store {}

struct Tx<'a> {
    db: &'a Db,
    active: bool,
}

impl<'a> Tx<'a> {
    fn begin_immediate(db: &'a Db) -> Result<Self, String> {
        db.exec("BEGIN IMMEDIATE")?;
        Ok(Self { db, active: true })
    }

    fn commit(mut self) -> Result<(), String> {
        self.db.exec("COMMIT")?;
        self.active = false;
        Ok(())
    }
}

impl Drop for Tx<'_> {
    fn drop(&mut self) {
        if self.active && unsafe { sqlite3_get_autocommit(self.db.raw) } == 0 {
            let _ = self.db.exec("ROLLBACK");
        }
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
        db.exec("PRAGMA synchronous=FULL")?;
        Ok(db)
    }

    fn errmsg(&self) -> String {
        if self.raw.is_null() {
            return "sqlite open failed".to_string();
        }
        unsafe { CStr::from_ptr(sqlite3_errmsg(self.raw)) }
            .to_string_lossy()
            .into_owned()
    }

    fn exec(&self, sql: &str) -> Result<(), String> {
        let c_sql = CString::new(sql).map_err(|_| "sql contains nul".to_string())?;
        let mut err = ptr::null_mut();
        let rc = unsafe { sqlite3_exec(self.raw, c_sql.as_ptr(), ptr::null(), ptr::null_mut(), &mut err) };
        if rc != SQLITE_OK {
            let msg = if err.is_null() {
                self.errmsg()
            } else {
                let s = unsafe { CStr::from_ptr(err) }.to_string_lossy().into_owned();
                unsafe { sqlite3_free(err.cast()) };
                s
            };
            return Err(msg);
        }
        Ok(())
    }

    fn prepare(&self, sql: &str) -> Result<Stmt, String> {
        let mut raw = ptr::null_mut();
        let rc = unsafe {
            sqlite3_prepare_v2(
                self.raw,
                sql.as_ptr().cast(),
                sql.len() as c_int,
                &mut raw,
                ptr::null_mut(),
            )
        };
        if rc != SQLITE_OK {
            return Err(self.errmsg());
        }
        Ok(Stmt { raw })
    }
}

pub fn init_database(path: &str, recovery_stop: &str) -> Result<Store, String> {
    let db = Db::open(path, 5000)?;
    let stmt = db.prepare("PRAGMA journal_mode=WAL")?;
    let rc = unsafe { sqlite3_step(stmt.raw) };
    if rc != SQLITE_ROW {
        return Err("failed to enable WAL mode".to_string());
    }
    let mode_ptr = unsafe { sqlite3_column_text(stmt.raw, 0) };
    let mode = if mode_ptr.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(mode_ptr) }.to_string_lossy().into_owned()
    };
    drop(stmt);
    if mode != "wal" {
        return Err(format!("SQLite WAL required, got {}", mode));
    }

    let tx = Tx::begin_immediate(&db)?;
    db.exec(
        "CREATE TABLE IF NOT EXISTS balance(\
            singleton INTEGER PRIMARY KEY CHECK(singleton=1),\
            stock INTEGER NOT NULL CHECK(stock>=0),\
            reserved INTEGER NOT NULL CHECK(reserved>=0),\
            ledger INTEGER NOT NULL CHECK(ledger>=0)\
        );\
        CREATE TABLE IF NOT EXISTS receipts(\
            id INTEGER PRIMARY KEY CHECK(id>0),\
            sku INTEGER NOT NULL,\
            qty INTEGER NOT NULL CHECK(qty>0),\
            response BLOB NOT NULL\
        );",
    )?;
    let stmt = db.prepare("INSERT OR IGNORE INTO balance VALUES (1, ?, 0, 0)")?;
    unsafe { sqlite3_bind_int64(stmt.raw, 1, OPENING_STOCK as i64) };
    if unsafe { sqlite3_step(stmt.raw) } != SQLITE_DONE {
        return Err(db.errmsg());
    }
    drop(stmt);
    if recovery_stop == "recovery_before_commit" {
        pause_at_barrier("recovery_before_commit");
    }
    tx.commit()?;
    let read_receipt = db.prepare("SELECT sku, qty, response FROM receipts WHERE id=?")?;
    let read_balance = db.prepare("SELECT stock, reserved, ledger FROM balance WHERE singleton=1")?;
    let insert_receipt = db.prepare("INSERT INTO receipts VALUES (?, ?, ?, ?)")?;
    let update_balance = db.prepare("UPDATE balance SET stock=?, reserved=?, ledger=? WHERE singleton=1")?;
    Ok(Store {
        read_receipt,
        read_balance,
        insert_receipt,
        update_balance,
        db,
    })
}

pub fn checkout(
    store: &std::sync::Mutex<Store>,
    order: Checkout,
    stop: &str,
    deadline: Instant,
    gate: impl Fn() -> Option<u16>,
) -> (u16, Vec<u8>) {
    if Instant::now() >= deadline {
        return (504, encode_error(504));
    }
    let guard = match store.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    match checkout_inner(&guard, order, stop, deadline, gate) {
        Ok(res) => res,
        Err(_) => {
            let status = if Instant::now() >= deadline { 504 } else { 503 };
            (status, encode_error(status))
        }
    }
}

fn checkout_inner(
    store: &Store,
    order: Checkout,
    stop: &str,
    deadline: Instant,
    gate: impl Fn() -> Option<u16>,
) -> Result<(u16, Vec<u8>), String> {
    let db = &store.db;
    let remaining_ms = deadline.saturating_duration_since(Instant::now()).as_millis().min(c_int::MAX as u128) as c_int;
    unsafe { sqlite3_busy_timeout(db.raw, remaining_ms.max(0)) };
    let checkpoint = |stage: &str| {
        if stop == stage {
            pause_at_barrier(stage);
        }
    };

    checkpoint("before_begin");
    let tx = Tx::begin_immediate(db)?;
    checkpoint("after_begin");
    if let Some(status) = gate() {
        return Ok((status, encode_error(status)));
    }

    let prior = read_receipt(store, order.id)?;
    let (stock, reserved, ledger) = read_balance(store)?;

    if let Some((prior_sku, prior_qty, response)) = prior {
        if prior_sku == order.sku && prior_qty == order.qty {
            return Ok((201, response));
        }
        return Ok((409, encode_error(409)));
    }

    if order.sku != CATALOG_SKU || order.qty > stock {
        return Ok((409, encode_error(409)));
    }
    let Some(amount) = (order.qty as u64).checked_mul(PRICE_CENTS) else {
        return Ok((409, encode_error(409)));
    };
    let Some(new_ledger) = ledger.checked_add(amount) else {
        return Ok((409, encode_error(409)));
    };
    let new_stock = stock - order.qty;
    let response = encode_receipt(order, amount, new_stock, reserved, new_ledger);

    store.insert_receipt.reset();
    unsafe {
        sqlite3_bind_int64(store.insert_receipt.raw, 1, order.id as i64);
        sqlite3_bind_int64(store.insert_receipt.raw, 2, order.sku as i64);
        sqlite3_bind_int64(store.insert_receipt.raw, 3, order.qty as i64);
        sqlite3_bind_blob(
            store.insert_receipt.raw,
            4,
            response.as_ptr().cast(),
            response.len() as c_int,
            sqlite_transient(),
        );
    }
    let ins_rc = unsafe { sqlite3_step(store.insert_receipt.raw) };
    store.insert_receipt.reset();
    if ins_rc != SQLITE_DONE {
        return Err(db.errmsg());
    }
    checkpoint("after_receipt");

    store.update_balance.reset();
    unsafe {
        sqlite3_bind_int64(store.update_balance.raw, 1, new_stock as i64);
        sqlite3_bind_int64(store.update_balance.raw, 2, reserved as i64);
        sqlite3_bind_int64(store.update_balance.raw, 3, new_ledger as i64);
    }
    let upd_rc = unsafe { sqlite3_step(store.update_balance.raw) };
    store.update_balance.reset();
    if upd_rc != SQLITE_DONE {
        return Err(db.errmsg());
    }
    checkpoint("before_commit");
    if let Some(status) = gate() {
        return Ok((status, encode_error(status)));
    }
    tx.commit()?;
    checkpoint("after_commit");
    Ok((201, response))
}

fn read_receipt(store: &Store, id: u32) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
    let stmt = &store.read_receipt;
    stmt.reset();
    unsafe { sqlite3_bind_int64(stmt.raw, 1, id as i64) };
    let rc = unsafe { sqlite3_step(stmt.raw) };
    let result = if rc == SQLITE_DONE {
        Ok(None)
    } else if rc != SQLITE_ROW {
        Err(store.db.errmsg())
    } else {
        let sku = unsafe { sqlite3_column_int64(stmt.raw, 0) } as u32;
        let qty = unsafe { sqlite3_column_int64(stmt.raw, 1) } as u32;
        let len = unsafe { sqlite3_column_bytes(stmt.raw, 2) } as usize;
        let ptr = unsafe { sqlite3_column_blob(stmt.raw, 2) }.cast::<u8>();
        let bytes = if len == 0 || ptr.is_null() {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec()
        };
        Ok(Some((sku, qty, bytes)))
    };
    stmt.reset();
    result
}

fn read_balance(store: &Store) -> Result<(u32, u32, u64), String> {
    let stmt = &store.read_balance;
    stmt.reset();
    let rc = unsafe { sqlite3_step(stmt.raw) };
    let result = if rc != SQLITE_ROW {
        Err("balance row missing".to_string())
    } else {
        let stock = unsafe { sqlite3_column_int64(stmt.raw, 0) } as u32;
        let reserved = unsafe { sqlite3_column_int64(stmt.raw, 1) } as u32;
        let ledger = unsafe { sqlite3_column_int64(stmt.raw, 2) } as u64;
        Ok((stock, reserved, ledger))
    };
    stmt.reset();
    result
}
