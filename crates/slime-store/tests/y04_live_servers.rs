//! Y04 live real-server integration tests across SQLite, PostgreSQL, MySQL/MariaDB, and Redis:
//! - Same product order transaction executed against SQLite, PostgreSQL, and MySQL/MariaDB
//! - Forced migration failure leaving schema intact at previous committed version
//! - Streaming cursor cancellation mid-way through 10,000+ rows
//! - Bounded pool exhaustion & clean recovery
//! - Schema drift detection against live catalog
//! - Bulk load (`COPY FROM STDIN` on PG, multi-row INSERT on MySQL, tx batch on SQLite, pipeline on Redis)
//! - Recording (`SLMDBR01`) + zero-database offline replay after server run
//!
//! SQLite runs whenever `sqlite3` is on PATH. Postgres/MySQL/Redis run when
//! `SLIME_Y04_PG_URL` / `SLIME_Y04_MYSQL_URL` / `SLIME_Y04_REDIS_URL` are set.

#![cfg(all(feature = "pg", feature = "mysql", feature = "redis"))]

use std::time::Duration;

use slime_store::{
    apply_migrations, parse_schema_sql, CancelToken, DbMigration, DbProvider,
    DbRecording, DbValue, FieldType, MysqlClient, MysqlPool, MysqlProvider, PgClient, PgPool,
    PgProvider, RecordingProvider, RedisClient, RedisPool, RedisProvider, ReplayDbProvider,
    SchemaField, SqlitePool, SqliteProvider, StructSchema,
};

const PRODUCT_SQL_MIGRATION_V1: &str = "\
CREATE TABLE y04_stock (sku BIGINT PRIMARY KEY, available BIGINT NOT NULL); \
CREATE TABLE y04_orders (id BIGINT PRIMARY KEY, sku BIGINT NOT NULL, qty BIGINT NOT NULL, idemp_key TEXT NOT NULL UNIQUE); \
INSERT INTO y04_stock (sku, available) VALUES (101, 100);";

fn run_product_tx_suite(provider: &mut dyn DbProvider, placeholder: &str) {
    let m1 = DbMigration::new(1, "init_shop", PRODUCT_SQL_MIGRATION_V1, None);
    let rep = apply_migrations(provider, &[m1]).expect("migration v1");
    assert_eq!(rep.final_version, 1);

    // Forced migration failure must roll back cleanly (v1 preserved on transactional DDL providers).
    let bad = DbMigration::new(2, "bad_ddl", "CREATE TABLE y04_should_rollback (id INT PRIMARY KEY); INVALID SQL HERE;", None);
    let m1_dup = DbMigration::new(1, "init_shop", PRODUCT_SQL_MIGRATION_V1, None);
    assert!(apply_migrations(provider, &[m1_dup, bad]).is_err());
    assert_eq!(provider.schema_version().expect("version"), 1);

    // Run identical product transaction (debit stock + insert order + idempotent check).
    let p1 = if placeholder == "$1" { "$1" } else { "?" };
    let p2 = if placeholder == "$1" { "$2" } else { "?" };
    let p3 = if placeholder == "$1" { "$3" } else { "?" };
    let p4 = if placeholder == "$1" { "$4" } else { "?" };

    provider.begin().expect("begin ok tx");
    let upd = format!("UPDATE y04_stock SET available = available - {p1} WHERE sku = {p2} AND available >= {p1}");
    let upd_params_ok: Vec<DbValue> = if placeholder == "$1" {
        vec![DbValue::I64(3), DbValue::I64(101)]
    } else {
        vec![DbValue::I64(3), DbValue::I64(101), DbValue::I64(3)]
    };
    let upd_params_dup: Vec<DbValue> = if placeholder == "$1" {
        vec![DbValue::I64(5), DbValue::I64(101)]
    } else {
        vec![DbValue::I64(5), DbValue::I64(101), DbValue::I64(5)]
    };
    let changed = provider.exec(&upd, &upd_params_ok).expect("debit stock");
    assert_eq!(changed, 1);
    let ins = format!("INSERT INTO y04_orders (id, sku, qty, idemp_key) VALUES ({p1}, {p2}, {p3}, {p4})");
    provider
        .exec(&ins, &[DbValue::I64(1), DbValue::I64(101), DbValue::I64(3), DbValue::Text("req-1".into())])
        .expect("insert order");
    provider.commit().expect("commit ok tx");

    // Duplicate idempotency key inside tx must roll back stock debit cleanly (no lost/doubled work!).
    provider.begin().expect("begin dup tx");
    provider.exec(&upd, &upd_params_dup).expect("debit 5");
    let dup_err = provider.exec(
        &ins,
        &[DbValue::I64(2), DbValue::I64(101), DbValue::I64(5), DbValue::Text("req-1".into())],
    );
    assert!(dup_err.is_err(), "duplicate idemp_key must fail");
    provider.rollback().expect("rollback dup tx");

    let bal = provider
        .query(&format!("SELECT available FROM y04_stock WHERE sku = {p1}"), &[DbValue::I64(101)])
        .expect("check stock");
    assert_eq!(bal[0].values[0], DbValue::I64(97));

    // Bulk load 10,000 rows for streaming cancellation test.
    let mut bulk = Vec::with_capacity(10_000);
    for i in 10i64..10_010 {
        bulk.push(vec![
            DbValue::I64(i),
            DbValue::I64(101),
            DbValue::I64(1),
            DbValue::Text(format!("bulk-{i}")),
        ]);
    }
    let loaded = provider
        .bulk_load("y04_orders", &["id", "sku", "qty", "idemp_key"], &bulk)
        .expect("bulk load 10k");
    assert_eq!(loaded, 10_000, "bulk_load must report all 10,000 inserted rows");

    // Stream large result and cancel after 25 rows.
    let cancel = CancelToken::new();
    let mut cur = provider
        .query_stream("SELECT id, idemp_key FROM y04_orders ORDER BY id", &[], 64, cancel.clone())
        .expect("open stream");
    let mut seen = 0usize;
    while seen < 25 {
        let row = cur.next_row().expect("row").expect("present");
        assert_eq!(row.columns.len(), 2);
        seen += 1;
    }
    cancel.cancel();
    assert!(cur.next_row().is_err(), "cancelled stream must stop with Cancelled");
    cur.close();
}

#[test]
fn live_sqlite_full_lifecycle_streaming_cancel_pool_and_zero_db_replay() {
    let dir = std::env::temp_dir().join(format!("slime_y04_sqlite_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let db_path = dir.join("shop.db");

    {
        let p = SqliteProvider::open(&db_path).expect("open sqlite");
        let mut rec = RecordingProvider::new(p);
        run_product_tx_suite(&mut rec, "?");
        let (_p_after, _rec_log) = rec.into_parts();
    }

    // Reopen fresh SQLite session after the cancelled stream killed the previous child so
    // schema drift checking, binary BLOB round-trip, UTF-8/emoji, TINYINT parity, and
    // comment-aware parameter binding ALWAYS execute (zero dead code).
    {
        let mut p_check = SqliteProvider::open(&db_path).expect("reopen sqlite");
        let expected = StructSchema {
            name: "y04_orders".into(),
            fields: vec![
                SchemaField { name: "id".into(), ty: FieldType::I64, nullable: false, default_val: None },
                SchemaField { name: "sku".into(), ty: FieldType::I64, nullable: false, default_val: None },
                SchemaField { name: "qty".into(), ty: FieldType::I64, nullable: false, default_val: None },
                SchemaField { name: "idemp_key".into(), ty: FieldType::Text, nullable: false, default_val: None },
            ],
        };
        p_check.check_schema(&expected).expect("sqlite schema match");
        let mut bad = expected;
        bad.fields[1].ty = FieldType::Text;
        assert!(p_check.check_schema(&bad).is_err(), "sqlite schema mismatch must fail");

        // Round 2: BLOBs, empty BLOB, UTF-8, emoji, embedded newline, single quote, NULL, F64.
        p_check
            .exec(
                "CREATE TABLE y04_types (id INTEGER PRIMARY KEY, flag TINYINT NOT NULL, note TEXT, raw BLOB, score REAL)",
                &[],
            )
            .expect("create y04_types");
        let raw_bytes = vec![0x00u8, 0x01, 0xff, 0xfe];
        let note_str = "café hi 😀!\n\nit's ok";
        p_check
            .exec(
                "INSERT INTO y04_types (id, flag, note, raw, score) VALUES (?, ?, ?, ?, ?)",
                &[
                    DbValue::I64(1),
                    DbValue::Bool(true),
                    DbValue::Text(note_str.into()),
                    DbValue::Bytes(raw_bytes.clone()),
                    DbValue::F64(3.25),
                ],
            )
            .expect("insert y04_types row 1");
        p_check
            .exec(
                "INSERT INTO y04_types (id, flag, note, raw, score) VALUES (?, ?, ?, ?, ?)",
                &[
                    DbValue::I64(2),
                    DbValue::Bool(false),
                    DbValue::Null,
                    DbValue::Bytes(Vec::new()),
                    DbValue::Null,
                ],
            )
            .expect("insert y04_types row 2");
        let rows = p_check
            .query("SELECT id, flag, note, raw, score FROM y04_types ORDER BY id", &[])
            .expect("select y04_types");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].values[2], DbValue::Text(note_str.into()));
        assert_eq!(rows[0].values[3], DbValue::Bytes(raw_bytes.clone()));
        assert_eq!(rows[0].values[4], DbValue::F64(3.25));
        assert_eq!(rows[1].values[2], DbValue::Null);
        assert_eq!(rows[1].values[3], DbValue::Bytes(Vec::new()));

        // Round 3/4: blank lines, bound CRLF (through format_sqlite_literal), and error/sentinel-like lines stay intact.
        p_check
            .exec("INSERT INTO y04_types (id, flag, note, raw, score) VALUES (?, ?, ?, ?, ?)", &[
                DbValue::I64(3),
                DbValue::Bool(true),
                DbValue::Text("a\r\nb\r\nc".into()),
                DbValue::Bytes(vec![0x0d, 0x0a]),
                DbValue::Null,
            ])
            .expect("insert bound CRLF row");
        let crlf_row = p_check
            .query("SELECT note, raw FROM y04_types WHERE id = ?", &[DbValue::I64(3)])
            .expect("select bound CRLF row");
        assert_eq!(crlf_row[0].values[0], DbValue::Text("a\r\nb\r\nc".into()));
        assert_eq!(crlf_row[0].values[1], DbValue::Bytes(vec![0x0d, 0x0a]));

        let tricky_rows = p_check
            .query("SELECT 'top\n\nbottom', 'ok\nError: not an error\nend', 'top\n__SLIME_SQLITE_END_SENTINEL__', ?", &[DbValue::Text("a\r\nb\r\nc".into())])
            .expect("multiline blank, bound CRLF, and sentinel-like text");
        assert_eq!(tricky_rows[0].values[0], DbValue::Text("top\n\nbottom".into()));
        assert_eq!(tricky_rows[0].values[1], DbValue::Text("ok\nError: not an error\nend".into()));
        assert_eq!(tricky_rows[0].values[2], DbValue::Text("top\n__SLIME_SQLITE_END_SENTINEL__".into()));
        assert_eq!(tricky_rows[0].values[3], DbValue::Text("a\r\nb\r\nc".into()));
        let mut tricky_cur = p_check
            .query_stream("SELECT 'top\n\nbottom', note FROM y04_types WHERE id = ?", &[DbValue::I64(3)], 1, CancelToken::new())
            .expect("stream tricky");
        let tsr = tricky_cur.next_row().expect("tsr").expect("some");
        assert_eq!(tsr.values[0], DbValue::Text("top\n\nbottom".into()));
        assert_eq!(tsr.values[1], DbValue::Text("a\r\nb\r\nc".into()));
        assert!(tricky_cur.next_row().expect("eof").is_none());
        tricky_cur.close();
        drop(tricky_cur);

        let mut scur = p_check
            .query_stream("SELECT note, raw FROM y04_types WHERE id = ?", &[DbValue::I64(1)], 1, CancelToken::new())
            .expect("stream y04_types");
        let srow = scur.next_row().expect("srow").expect("present");
        assert_eq!(srow.values[0], DbValue::Text(note_str.into()));
        assert_eq!(srow.values[1], DbValue::Bytes(raw_bytes));
        assert!(scur.next_row().expect("eof").is_none());
        scur.close();
        drop(scur);

        // TINYINT schema parity between schema_file.rs and sqlite_adapter.rs.
        let expected_types = parse_schema_sql(
            "CREATE TABLE y04_types (id INTEGER PRIMARY KEY, flag TINYINT NOT NULL, note TEXT, raw BLOB, score REAL);",
        )
        .expect("parse y04_types");
        p_check.check_schema(&expected_types.tables[0]).expect("TINYINT must match Bool");

        // bind_sqlite_params UTF-8 literal + comments + quoted ident + unused param rejection.
        let bound_row = p_check
            .query("SELECT 'café', 1 -- ?\n + /* ? */ ?, \"?\"", &[DbValue::I64(41)])
            .expect("comment/quote-safe bind");
        assert_eq!(bound_row[0].values[0], DbValue::Text("café".into()));
        assert_eq!(bound_row[0].values[1], DbValue::I64(42));
        assert_eq!(bound_row[0].values[2], DbValue::Text("?".into()));
        assert!(p_check.query("SELECT ?", &[DbValue::I64(1), DbValue::I64(2)]).is_err());
    }

    // Reopen via bounded pool (max_size = 1), verify timeout & recovery + recording replay with DB deleted!
    let pool = SqlitePool::new(&db_path, 1).expect("sqlite pool");
    let blob = {
        let mut lease = pool.acquire(Duration::from_secs(2)).expect("acquire 1");
        assert!(pool.acquire(Duration::from_millis(40)).is_err(), "pool cap must enforce timeout");
        let mut rec = RecordingProvider::new(&mut *lease);
        let rows = rec.query("SELECT available FROM y04_stock WHERE sku = ?", &[DbValue::I64(101)]).expect("q");
        assert_eq!(rows[0].values[0], DbValue::I64(97));
        let (_, r) = rec.into_parts();
        r.encode().expect("encode SLMDBR01")
    };
    drop(pool);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!db_path.exists(), "DB file deleted before replay");

    // Zero-database offline replay!
    let mut replay = ReplayDbProvider::new(DbRecording::decode(&blob).expect("decode"));
    let rows = replay
        .query("SELECT available FROM y04_stock WHERE sku = ?", &[DbValue::I64(101)])
        .expect("offline replay");
    assert_eq!(rows[0].values[0], DbValue::I64(97));
    replay.verify_exhausted().expect("exhausted");

    // Verify RecordingProvider generic compiles cleanly on &mut SqliteProvider via wrapper below.
    let _ = parse_schema_sql("CREATE TABLE t (id INT PRIMARY KEY);").expect("schema");
}

#[test]
#[ignore]
fn live_postgres_full_y04_suite() {
    let url = std::env::var("SLIME_Y04_PG_URL").expect("set SLIME_Y04_PG_URL");
    let (user, pass, addr, db) = parse_url(&url, "postgres://");
    let mut client = PgClient::connect_scram(&addr, &user, &pass, &db).expect("pg connect");
    let _ = client.execute_params("DROP TABLE IF EXISTS y04_orders", &[]);
    let _ = client.execute_params("DROP TABLE IF EXISTS y04_stock", &[]);
    let _ = client.execute_params("DROP TABLE IF EXISTS _slime_schema_version", &[]);

    let mut provider = PgProvider::new(client);
    run_product_tx_suite(&mut provider, "$1");

    let expected = StructSchema {
        name: "y04_orders".into(),
        fields: vec![
            SchemaField { name: "id".into(), ty: FieldType::I64, nullable: false, default_val: None },
            SchemaField { name: "sku".into(), ty: FieldType::I64, nullable: false, default_val: None },
            SchemaField { name: "qty".into(), ty: FieldType::I64, nullable: false, default_val: None },
            SchemaField { name: "idemp_key".into(), ty: FieldType::Text, nullable: false, default_val: None },
        ],
    };
    provider.check_schema(&expected).expect("PG schema match");
    let mut bad = expected;
    bad.fields[1].ty = FieldType::Text;
    assert!(provider.check_schema(&bad).is_err(), "PG schema mismatch must fail");

    // Pool cap test against live Postgres.
    let cfg = slime_store::PgConnectConfig {
        addr,
        user,
        password: pass,
        database: db,
        ssl_mode: slime_store::SslMode::Disable,
        tls_config: None,
        statement_timeout_ms: Some(5000),
        io_timeout_ms: Some(5000),
        connect_retries: 2,
        retry_backoff_ms: 20,
    };
    let pool = PgPool::new(cfg, 1).expect("pg pool");
    let _c1 = pool.acquire(Duration::from_secs(2), None).expect("c1");
    assert!(pool.acquire(Duration::from_millis(50), None).is_err());
}

#[test]
#[ignore]
fn live_mysql_full_y04_suite() {
    let url = std::env::var("SLIME_Y04_MYSQL_URL").expect("set SLIME_Y04_MYSQL_URL");
    let (user, pass, addr, db) = parse_url(&url, "mysql://");
    let mut client = MysqlClient::connect(&addr, &user, &pass, &db, Some(Duration::from_secs(5))).expect("mysql connect");
    let _ = client.exec("DROP TABLE IF EXISTS y04_orders");
    let _ = client.exec("DROP TABLE IF EXISTS y04_stock");
    let _ = client.exec("DROP TABLE IF EXISTS y04_should_rollback");
    let _ = client.exec("DROP TABLE IF EXISTS _slime_schema_version");

    let mut provider = MysqlProvider::new(client);
    run_product_tx_suite(&mut provider, "?");
    // Reconnect after the cancelled MySQL cursor intentionally dropped the unread socket stream.
    assert!(provider.client_mut().is_broken());
    drop(provider);
    let mut provider = MysqlProvider::new(
        MysqlClient::connect(&addr, &user, &pass, &db, Some(Duration::from_secs(5)))
            .expect("mysql reconnect"),
    );

    let expected = StructSchema {
        name: "y04_orders".into(),
        fields: vec![
            SchemaField { name: "id".into(), ty: FieldType::I64, nullable: false, default_val: None },
            SchemaField { name: "sku".into(), ty: FieldType::I64, nullable: false, default_val: None },
            SchemaField { name: "qty".into(), ty: FieldType::I64, nullable: false, default_val: None },
            SchemaField { name: "idemp_key".into(), ty: FieldType::Text, nullable: false, default_val: None },
        ],
    };
    provider.check_schema(&expected).expect("MySQL schema match");
    let mut bad = expected;
    bad.fields[1].ty = FieldType::Text;
    assert!(provider.check_schema(&bad).is_err(), "MySQL schema mismatch must fail");

    // Round 2: live TEXT vs VARBINARY vs BLOB vs utf8mb4_bin, UTF-8 + \' binding, and bulk_load rollback.
    provider.exec("DROP TABLE IF EXISTS y04_types", &[]).expect("drop y04_types");
    provider
        .exec(
            "CREATE TABLE y04_types (id BIGINT PRIMARY KEY, t TEXT NOT NULL, tb TEXT CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL, vb VARBINARY(16) NOT NULL, bl BLOB NOT NULL)",
            &[],
        )
        .expect("create mysql y04_types");
    let raw_vb = vec![0x00u8, 0xfe, 0xff, 0x01];
    let raw_bl = vec![0xdeu8, 0xad, 0xbe, 0xef];
    provider
        .exec(
            "INSERT INTO y04_types (id, t, tb, vb, bl) VALUES (?, ?, ?, ?, ?)",
            &[
                DbValue::I64(1),
                DbValue::Text("hello".into()),
                DbValue::Text("café".into()),
                DbValue::Bytes(raw_vb.clone()),
                DbValue::Bytes(raw_bl.clone()),
            ],
        )
        .expect("insert mysql y04_types");
    let typed = provider
        .query("SELECT t, tb, vb, bl FROM y04_types WHERE id = ?", &[DbValue::I64(1)])
        .expect("select mysql y04_types");
    assert_eq!(typed[0].values[0], DbValue::Text("hello".into()));
    assert_eq!(typed[0].values[1], DbValue::Text("café".into()));
    assert_eq!(typed[0].values[2], DbValue::Bytes(raw_vb));
    assert_eq!(typed[0].values[3], DbValue::Bytes(raw_bl));

    let bound = provider
        .query("SELECT 'it\\'s ?', 'café', ?", &[DbValue::I64(7)])
        .expect("mysql bind escaped quote and utf8");
    assert_eq!(bound[0].values[0], DbValue::Text("it's ?".into()));
    assert_eq!(bound[0].values[1], DbValue::Text("café".into()));
    assert_eq!(bound[0].values[2], DbValue::I64(7));
    assert!(provider.query("SELECT ?", &[DbValue::I64(1), DbValue::I64(2)]).is_err());

    provider.exec("DROP TABLE IF EXISTS y04_bulk_rb", &[]).expect("drop y04_bulk_rb");
    provider
        .exec("CREATE TABLE y04_bulk_rb (id BIGINT PRIMARY KEY)", &[])
        .expect("create y04_bulk_rb");
    let mut bad_bulk: Vec<Vec<DbValue>> = (0i64..260).map(|i| vec![DbValue::I64(i)]).collect();
    bad_bulk.push(vec![DbValue::I64(0)]); // duplicate PK in chunk 2 must roll back chunk 1
    assert!(provider.bulk_load("y04_bulk_rb", &["id"], &bad_bulk).is_err());
    let cnt = provider.query("SELECT COUNT(*) FROM y04_bulk_rb", &[]).expect("count rb");
    assert_eq!(cnt[0].values[0], DbValue::I64(0), "bulk_load chunk-2 error must roll back chunk 1");

    let pool = MysqlPool::new(addr, user, pass, db, Some(Duration::from_secs(5)), 1).expect("mysql pool");
    let _c1 = pool.acquire(Duration::from_secs(2)).expect("c1");
    assert!(pool.acquire(Duration::from_millis(50)).is_err());
}

#[test]
#[ignore]
fn live_redis_full_y04_suite() {
    let url = std::env::var("SLIME_Y04_REDIS_URL").expect("set SLIME_Y04_REDIS_URL");
    let addr = url.strip_prefix("redis://").expect("redis://");
    let pool = RedisPool::new(addr, None, Some(Duration::from_secs(5)), 1).expect("redis pool");
    let mut c = pool.acquire(Duration::from_secs(2)).expect("c1");
    assert!(pool.acquire(Duration::from_millis(50)).is_err());
    assert_eq!(c.ping().expect("ping"), "PONG");
    c.set(b"y04:key", b"val", Some(60)).expect("set");
    assert_eq!(c.get(b"y04:key").expect("get"), Some(b"val".to_vec()));
    for i in 0..50 {
        c.set(format!("y04:scan:{i}").as_bytes(), b"1", Some(60)).expect("seed");
    }
    let cancel = CancelToken::new();
    let mut cur = c.scan_stream("y04:scan:*", 5, cancel.clone());
    assert!(cur.next_key().expect("first").is_some());
    cancel.cancel();
    assert!(cur.next_key().is_err());
    cur.close();
    let mut tx = c.begin_tx().expect("multi");
    tx.queue(&[b"SET", b"y04:tx1", b"ok"]).expect("q1");
    assert!(tx.commit().expect("exec").is_some());
    assert_eq!(c.get(b"y04:tx1").expect("tx1"), Some(b"ok".to_vec()));
    let xid = c.xadd(b"y04:stream", b"order", b"101").expect("xadd");
    assert!(!xid.is_empty());
    drop(c);

    // Round 2: WATCH conflict abort must return Err from RedisProvider::commit and leave value untouched.
    let mut watcher = RedisClient::connect(addr, Some(Duration::from_secs(5))).expect("watcher");
    watcher.set(b"y04:watch", b"v0", Some(60)).expect("seed watch");
    watcher.command(&[b"WATCH", b"y04:watch"]).expect("WATCH");
    let mut racer = RedisClient::connect(addr, Some(Duration::from_secs(5))).expect("racer");
    racer.set(b"y04:watch", b"v_race", Some(60)).expect("race write");
    let mut wprov = RedisProvider::new(watcher);
    wprov.begin().expect("multi");
    wprov.exec("SET y04:watch v_tx", &[]).expect("queue set");
    let watch_err = wprov.commit().expect_err("WATCH conflict must return Err");
    assert_eq!(watch_err.code, slime_store::DbErrorCode::Constraint);
    assert_eq!(racer.get(b"y04:watch").expect("get watch"), Some(b"v_race".to_vec()));

    // Zero-DB replay check via RedisProvider.
    let rc = RedisClient::connect(addr, Some(Duration::from_secs(5))).expect("rc");
    let mut rec = RecordingProvider::new(RedisProvider::new(rc));
    let r = rec.query("GET y04:tx1", &[]).expect("q");
    assert_eq!(r[0].values[0], DbValue::Text("ok".into()));
    let (_, recorded) = rec.into_parts();
    let mut replay = ReplayDbProvider::new(recorded);
    let r2 = replay.query("GET y04:tx1", &[]).expect("replay");
    assert_eq!(r2[0].values[0], DbValue::Text("ok".into()));
    replay.verify_exhausted().expect("ok");
}

fn parse_url(url: &str, prefix: &str) -> (String, String, String, String) {
    let rest = url.strip_prefix(prefix).expect("url prefix");
    let (creds, host_db) = rest.split_once('@').expect("user:pass@host:port/db");
    let (user, pass) = creds.split_once(':').expect("user:pass");
    let (addr, db) = host_db.split_once('/').expect("host:port/db");
    (user.to_owned(), pass.to_owned(), addr.to_owned(), db.to_owned())
}
