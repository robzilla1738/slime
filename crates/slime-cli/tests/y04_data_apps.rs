//! Y04 end-to-end CLI verification:
//! - Runs `slime test --offline` on all 6 ordinary data packages (`db`, `db_sqlite`,
//!   `db_postgres`, `cache`, `queue`, `object_store`)
//! - Compiles and runs a real SQLite native binary using `packages/db_sqlite` (`libsqlite3`)
//!   exercising migration failure rollback, product order transaction, duplicate idempotency
//!   rejection, bulk insert, streaming cancellation, and offline dev config validation
//! - Verifies `slime check` rejects schema mismatches (unknown column, duplicate INSERT column,
//!   multi-statement SQL tail) at dev time via `sql_check.<T>`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn run_slime(cwd: &Path, args: &[&str], grants: &[(&str, &str)]) -> std::process::Output {
    let mut cmd = Command::new(slime_bin());
    cmd.current_dir(cwd).args(args);
    for (k, v) in grants {
        cmd.env(k, v);
    }
    cmd.output().expect("run slime")
}

#[test]
fn y04_all_data_packages_pass_offline_tests() {
    let root = repo_root();
    for pkg in ["db", "db_sqlite", "db_postgres", "cache", "queue", "object_store"] {
        let dir = root.join("packages").join(pkg);
        let out = run_slime(&dir, &["test", ".", "--offline"], &[]);
        assert!(
            out.status.success(),
            "slime test --offline failed for packages/{pkg}:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn y04_sqlite_native_app_runs_migrations_tx_rollback_and_cancel() {
    let root = repo_root();
    let work = std::env::temp_dir().join(format!("slime_y04_app_{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(work.join("src")).expect("mkdir");
    let db_path = root.join("packages/db");
    let sq_path = root.join("packages/db_sqlite");
    let db_raw = db_path.display().to_string();
    let db_toml = db_raw.strip_prefix(r"\\?\").unwrap_or(&db_raw).replace('\\', "/");
    let sq_raw = sq_path.display().to_string();
    let sq_toml = sq_raw.strip_prefix(r"\\?\").unwrap_or(&sq_raw).replace('\\', "/");
    fs::write(
        work.join("slime.toml"),
        format!(
            "[package]\nname = \"y04_app\"\nedition = \"2026\"\n\n[dependencies]\ndb = {{ path = \"{db_toml}\", capabilities = [] }}\ndb_sqlite = {{ path = \"{sq_toml}\", capabilities = [\"Db\"] }}\n"
        ),
    )
    .expect("write toml");

    let src = r#"
use db.{CancelFlag}
use db_sqlite.{exec_sql, apply_step_tx, read_schema_version, place_order_tx, stream_count_with_cancel}

pub fn main() -> i32 uses { Db } {
    let dl = 18446744073709551615u64
    let conn = match Db.open(":memory:", dl) { Ok(c) => c, Err(_) => return 1 }
    defer { let _ = conn.close() }

    if apply_step_tx(conn, "CREATE TABLE shop_stock (sku INTEGER PRIMARY KEY, available INTEGER NOT NULL)", 1i64, dl).is_err() { return 2 }
    if apply_step_tx(conn, "CREATE TABLE shop_orders (id INTEGER PRIMARY KEY, sku INTEGER NOT NULL, qty INTEGER NOT NULL, idemp_key TEXT NOT NULL UNIQUE)", 2i64, dl).is_err() { return 3 }
    if exec_sql(conn, "INSERT INTO shop_stock (sku, available) VALUES (101, 50)", dl).is_err() { return 4 }

    // Forced migration failure must roll back leaving schema version at 2.
    let bad = apply_step_tx(conn, "INVALID SQL SYNTAX", 3i64, dl)
    if bad.is_ok() { return 5 }
    match read_schema_version(conn, dl) {
        Ok(v) => if v != 2i64 { return 6 },
        Err(_) => return 7,
    }

    // Valid product transaction commits cleanly (50 - 4 = 46).
    if place_order_tx(conn, 1i64, 101i64, 4i64, "k-1", dl).is_err() { return 8 }
    // Duplicate idemp_key rolls back stock debit cleanly.
    if place_order_tx(conn, 2i64, 101i64, 9i64, "k-1", dl).is_ok() { return 9 }
    // Overselling stock (available=46, qty=999) must fail and leave no unbacked order.
    if place_order_tx(conn, 3i64, 101i64, 999i64, "k-over", dl).is_ok() { return 13 }

    // Bulk seed 100 rows and verify streaming cancellation stops early at 12 rows.
    for i in 10i64..110i64 {
        let mut key = String.from("b-")
        key.push_u64_dec(i.to_u64())
        if place_order_tx(conn, i, 101i64, 0i64, key.as_str(), dl).is_err() { return 10 }
    }
    let mut cflag = CancelFlag.new()
    match stream_count_with_cancel(conn, "SELECT id FROM shop_orders ORDER BY id", 12u32, mut cflag, dl) {
        Ok((cnt, cancelled)) => {
            if cnt != 12u32 || !cancelled { return 11 }
        },
        Err(_) => return 12,
    }
    // Read actual persisted stock balance & order counts directly from SQLite.
    let q_bal = match conn.prepare("SELECT available FROM shop_stock WHERE sku = 101") { Ok(s) => s, Err(_) => return 14 }
    let bal_rows = match q_bal.query(dl) { Ok(r) => r, Err(_) => { let _ = q_bal.finalize(); return 15 } }
    let actual_bal = match bal_rows.cell_i64(0u32, 0u32) { Ok(v) => v, Err(_) => { let _ = bal_rows.free(); let _ = q_bal.finalize(); return 16 } }
    let _ = bal_rows.free()
    let _ = q_bal.finalize()

    let q_cnt = match conn.prepare("SELECT COUNT(*) FROM shop_orders") { Ok(s) => s, Err(_) => return 17 }
    let cnt_rows = match q_cnt.query(dl) { Ok(r) => r, Err(_) => { let _ = q_cnt.finalize(); return 18 } }
    let order_cnt = match cnt_rows.cell_i64(0u32, 0u32) { Ok(v) => v, Err(_) => { let _ = cnt_rows.free(); let _ = q_cnt.finalize(); return 19 } }
    let _ = cnt_rows.free()
    let _ = q_cnt.finalize()

    if actual_bal != 46i64 || order_cnt != 101i64 { return 20 }
    println(actual_bal)
    0
}
"#;
    fs::write(work.join("src/main.slime"), src).expect("write main.slime");

    let run = run_slime(
        &work,
        &["run", ".", "--backend", "native", "--no-record", "--grant-db", ":memory:"],
        &[],
    );
    let _ = fs::remove_dir_all(&work);
    assert!(
        run.status.success(),
        "y04 sqlite app failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "46\n0");
}

#[test]
fn y04_slime_check_refuses_schema_mismatches_in_dev() {
    let cases = [
        ("unknown_col", "sql_check.<Order>(\"SELECT bad_col FROM orders WHERE id = :id\")"),
        ("dup_insert", "sql_check.<Order>(\"INSERT INTO orders (id, id) VALUES (1, 2)\")"),
        ("multi_stmt", "sql_check.<Order>(\"SELECT id FROM orders; DROP TABLE orders\")"),
        ("bad_update_set", "sql_check.<Order>(\"UPDATE orders SET nope = 1 WHERE id = :id\")"),
        ("dup_select_alias_matches_col", "sql_check.<Order>(\"SELECT id AS qty, id AS qty FROM orders\")"),
        ("dup_update_set_col", "sql_check.<Order>(\"UPDATE orders SET qty = 1, qty = 2 WHERE id = :id\")"),
    ];
    for (name, call) in cases {
        let dir = std::env::temp_dir().join(format!("slime_y04_chk_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).expect("mkdir");
        fs::write(
            dir.join("slime.toml"),
            format!("[package]\nname = \"y04_{name}\"\nedition = \"2026\"\n"),
        )
        .expect("toml");
        fs::write(
            dir.join("src/main.slime"),
            format!("struct Order {{ id: i64, qty: i64 }}\npub fn q() -> str {{ {call} }}\npub fn main() -> i32 {{ 0 }}\n"),
        )
        .expect("src");
        let chk = run_slime(&dir, &["check", "."], &[]);
        let _ = fs::remove_dir_all(&dir);
        assert!(
            !chk.status.success() && String::from_utf8_lossy(&chk.stderr).contains("E0334"),
            "expected E0334 for {name}, got status={:?}\n{}",
            chk.status,
            String::from_utf8_lossy(&chk.stderr)
        );
    }
}
